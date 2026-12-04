//! Bazel workspace and package discovery from file paths.

use std::path::{Path, PathBuf};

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

#[cfg(test)]
mod tests {
    use super::*;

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
