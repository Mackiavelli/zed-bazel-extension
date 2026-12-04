//! Makes `zbazel` available on `PATH` for Zed's tasks.
//!
//! The ▶ buttons and Bazel tasks run `zbazel` through the user's shell. When
//! the extension downloaded zbazel into its own work directory, that binary
//! is not on `PATH`; the language server (started from it) then links it as
//! `~/.local/bin/zbazel`, if that directory is on `PATH`. A link that points
//! into an extension work directory is ours: it is updated when the
//! extension updates zbazel. Anything else named `zbazel` is left alone.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq)]
pub enum Linked {
    /// A `zbazel` that isn't our link is already on `PATH`.
    AlreadyOnPath(PathBuf),
    /// Our link already points at this binary.
    UpToDate(PathBuf),
    /// Created the link.
    Created(PathBuf),
    /// Pointed our existing link at this binary (extension update).
    Updated(PathBuf),
    /// Not on `PATH` and `~/.local/bin` isn't on `PATH` either.
    NotOnPath {
        suggested: PathBuf,
    },
    Failed(String),
}

/// A link we created points into Zed's extension work directory.
fn is_our_link(target: &Path) -> bool {
    let t = target.to_string_lossy();
    t.contains("/extensions/work/bazel/") || t.contains("/extensions/work/bazel\\")
}

pub fn ensure(path_var: Option<&OsStr>, home: Option<&Path>, exe: &Path) -> Linked {
    let dirs: Vec<PathBuf> = path_var
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default();
    let Some(home) = home else {
        return Linked::Failed("HOME is not set".into());
    };
    let link_dir = home.join(".local/bin");
    let link = link_dir.join("zbazel");

    // Our own link: keep it pointing at the current binary.
    if let Ok(target) = std::fs::read_link(&link) {
        if is_our_link(&target) {
            if target == exe {
                return Linked::UpToDate(link);
            }
            let _ = std::fs::remove_file(&link);
            return match symlink(exe, &link) {
                Ok(()) => Linked::Updated(link),
                Err(e) => Linked::Failed(e),
            };
        }
    }
    if let Some(found) = dirs.iter().map(|d| d.join("zbazel")).find(|p| p.is_file()) {
        return Linked::AlreadyOnPath(found);
    }
    if !dirs.iter().any(|d| d == &link_dir) {
        return Linked::NotOnPath {
            suggested: link_dir,
        };
    }
    if link.symlink_metadata().is_ok() {
        // Something else (e.g. a broken link of another tool): don't touch it.
        return Linked::Failed(format!("{} exists and isn't zbazel's", link.display()));
    }
    if let Err(e) = std::fs::create_dir_all(&link_dir) {
        return Linked::Failed(format!("{}: {e}", link_dir.display()));
    }
    match symlink(exe, &link) {
        Ok(()) => Linked::Created(link),
        Err(e) => Linked::Failed(e),
    }
}

#[cfg(unix)]
fn symlink(target: &Path, link: &Path) -> Result<(), String> {
    std::os::unix::fs::symlink(target, link).map_err(|e| format!("{}: {e}", link.display()))
}

#[cfg(not(unix))]
fn symlink(_target: &Path, link: &Path) -> Result<(), String> {
    Err(format!("{}: links are only made on Unix", link.display()))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::ffi::OsString;

    fn setup(name: &str) -> (PathBuf, PathBuf, PathBuf) {
        let base = std::env::temp_dir().join(format!("zbazel-link-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let home = base.join("home");
        let work = base.join("zed/extensions/work/bazel/zbazel-v0.1.0");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        let exe = work.join("zbazel");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        (base, home, exe)
    }

    fn path_of(dirs: &[&Path]) -> OsString {
        std::env::join_paths(dirs).unwrap()
    }

    #[test]
    fn links_into_local_bin_and_updates_on_new_version() {
        let (base, home, exe) = setup("create");
        let bin = home.join(".local/bin");
        let path = path_of(&[Path::new("/usr/bin"), &bin]);

        let link = bin.join("zbazel");
        assert_eq!(
            ensure(Some(&path), Some(&home), &exe),
            Linked::Created(link.clone())
        );
        assert_eq!(std::fs::read_link(&link).unwrap(), exe);
        assert_eq!(
            ensure(Some(&path), Some(&home), &exe),
            Linked::UpToDate(link.clone())
        );

        // The extension updated zbazel and removed the old version.
        let new_dir = base.join("zed/extensions/work/bazel/zbazel-v0.2.0");
        std::fs::create_dir_all(&new_dir).unwrap();
        let new_exe = new_dir.join("zbazel");
        std::fs::write(&new_exe, "").unwrap();
        std::fs::remove_file(&exe).unwrap();
        assert_eq!(
            ensure(Some(&path), Some(&home), &new_exe),
            Linked::Updated(link.clone())
        );
        assert_eq!(std::fs::read_link(&link).unwrap(), new_exe);
    }

    #[test]
    fn leaves_other_installations_alone() {
        let (base, home, exe) = setup("other");
        let cargo_bin = base.join("cargo/bin");
        std::fs::create_dir_all(&cargo_bin).unwrap();
        std::fs::write(cargo_bin.join("zbazel"), "").unwrap();
        let bin = home.join(".local/bin");
        let path = path_of(&[&cargo_bin, &bin]);
        assert_eq!(
            ensure(Some(&path), Some(&home), &exe),
            Linked::AlreadyOnPath(cargo_bin.join("zbazel"))
        );
        assert!(!bin.join("zbazel").exists());
    }

    #[test]
    fn reports_when_local_bin_is_not_on_path() {
        let (_base, home, exe) = setup("nopath");
        let path = path_of(&[Path::new("/usr/bin")]);
        assert_eq!(
            ensure(Some(&path), Some(&home), &exe),
            Linked::NotOnPath {
                suggested: home.join(".local/bin")
            }
        );
    }
}
