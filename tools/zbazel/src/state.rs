//! Remembers the last chosen scope per workspace, outside the repository
//! (`$XDG_CACHE_HOME/zbazel` or `~/.cache/zbazel`).

use std::path::{Path, PathBuf};

fn cache_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("XDG_CACHE_HOME").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(dir).join("zbazel"));
    }
    std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache/zbazel"))
}

fn file_for(root: &Path) -> Option<PathBuf> {
    let key: String = root
        .to_string_lossy()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    cache_dir().map(|d| d.join(format!("last-scope{key}")))
}

pub fn save_last_scope(root: &Path, scope: &str) {
    if let Some(file) = file_for(root) {
        if let Some(parent) = file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        // Remembering is a convenience; failing to write must not stop the build.
        let _ = std::fs::write(file, scope);
    }
}

pub fn last_scope(root: &Path) -> Option<String> {
    let content = std::fs::read_to_string(file_for(root)?).ok()?;
    let scope = content.trim();
    (!scope.is_empty()).then(|| scope.to_string())
}
