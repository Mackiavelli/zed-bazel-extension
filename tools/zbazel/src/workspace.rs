//! Bazel workspace and package discovery from file paths.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const WORKSPACE_MARKERS: &[&str] = &["MODULE.bazel", "REPO.bazel", "WORKSPACE.bazel", "WORKSPACE"];
const BUILD_FILES: &[&str] = &["BUILD.bazel", "BUILD"];

/// Returns the nearest ancestor directory (including `start` itself) that
/// contains a workspace marker file.
pub fn find_workspace_root(start: &Path) -> Option<PathBuf> {
    let mut dir = if start.is_dir() {
        Some(start)
    } else {
        start.parent()
    };
    while let Some(d) = dir {
        if WORKSPACE_MARKERS.iter().any(|m| d.join(m).is_file()) {
            return Some(d.to_path_buf());
        }
        dir = d.parent();
    }
    None
}

pub fn is_build_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| BUILD_FILES.contains(&n))
}

/// Returns the package directory owning `file`: the nearest ancestor
/// directory (not above `root`) that contains a BUILD file.
pub fn find_package_dir(root: &Path, file: &Path) -> Option<PathBuf> {
    let mut dir = if file.is_dir() {
        Some(file)
    } else {
        file.parent()
    };
    while let Some(d) = dir {
        if !d.starts_with(root) {
            return None;
        }
        if BUILD_FILES.iter().any(|b| d.join(b).is_file()) {
            return Some(d.to_path_buf());
        }
        if d == root {
            return None;
        }
        dir = d.parent();
    }
    None
}

fn to_slash(path: &Path) -> String {
    path.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// `//pkg/path` for a package directory.
pub fn package_label(root: &Path, package_dir: &Path) -> Option<String> {
    let rel = package_dir.strip_prefix(root).ok()?;
    Some(format!("//{}", to_slash(rel)))
}

/// `//pkg:relative/path/to/File.java` for a source file.
pub fn file_label(root: &Path, package_dir: &Path, file: &Path) -> Option<String> {
    let pkg = package_label(root, package_dir)?;
    let rel = file.strip_prefix(package_dir).ok()?;
    Some(format!("{pkg}:{}", to_slash(rel)))
}

/// Makes a path absolute against the current directory without touching the
/// file system (symlinks are kept, which matches what Zed passes as $ZED_FILE).
pub fn absolute(path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|c| c.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    }
}

/// Is the slash-separated relative path `path` equal to or below `dir`?
/// (`a/b` is within `a`, `ab` is not.) Allocation-free.
pub fn is_within(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Decodes `%XX` escapes (as in URIs); `None` if the result isn't UTF-8.
pub fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        // Bytes, not string slices: `%` before a multi-byte character
        // mustn't split it.
        let hex = |b: u8| (b as char).to_digit(16);
        if let (b'%', Some(&h), Some(&l)) = (bytes[i], bytes.get(i + 1), bytes.get(i + 2)) {
            if let (Some(h), Some(l)) = (hex(h), hex(l)) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(out).ok()
}

/// Runs git in `root`; its output if it succeeded.
pub fn git(root: &Path, args: &[&str]) -> Option<std::process::Output> {
    Command::new("git")
        .current_dir(root)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
}

/// The repository's local exclude file (`.git/info/exclude`: never
/// committed, shared by all worktrees), if `root` is in a git repository.
pub fn git_exclude_file(root: &Path) -> Option<PathBuf> {
    let out = git(root, &["rev-parse", "--git-path", "info/exclude"])?;
    Some(root.join(String::from_utf8_lossy(&out.stdout).trim()))
}

/// Appends `marker` and `entries` to the exclude file `path` unless the
/// marker is already there. Returns true if it wrote them.
pub fn add_git_excludes(path: &Path, marker: &str, entries: &[&str]) -> bool {
    let mut content = std::fs::read_to_string(path).unwrap_or_default();
    if content.contains(marker) {
        return false;
    }
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(marker);
    content.push('\n');
    for e in entries {
        content.push_str(e);
        content.push('\n');
    }
    path.parent().map(std::fs::create_dir_all);
    std::fs::write(path, content).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn within() {
        assert!(is_within("a/b", "a"));
        assert!(is_within("a", "a"));
        assert!(!is_within("ab", "a"));
        assert!(!is_within("b/a", "a"));
    }

    #[test]
    fn decoding() {
        assert_eq!(
            percent_decode("/a%20b/%C3%A9%2").as_deref(),
            Some("/a b/é%2")
        );
        assert_eq!(percent_decode("%FF"), None);
        // Used to panic (a string slice inside a multi-byte character).
        assert_eq!(percent_decode("/a%€b").as_deref(), Some("/a%€b"));
        assert_eq!(percent_decode("%aé").as_deref(), Some("%aé"));
        assert_eq!(percent_decode("%4").as_deref(), Some("%4"));
    }

    #[test]
    fn labels() {
        let root = Path::new("/repo");
        let pkg = Path::new("/repo/services/orders");
        let file = Path::new("/repo/services/orders/src/test/java/com/acme/OrderTest.java");
        assert_eq!(package_label(root, pkg).unwrap(), "//services/orders");
        assert_eq!(
            file_label(root, pkg, file).unwrap(),
            "//services/orders:src/test/java/com/acme/OrderTest.java"
        );
        assert_eq!(package_label(root, root).unwrap(), "//");
        assert_eq!(
            file_label(root, root, Path::new("/repo/BUILD")).unwrap(),
            "//:BUILD"
        );
    }
}
