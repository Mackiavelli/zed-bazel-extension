//! Where `zbazel` comes from: the `lsp.bazel-ls.binary.path` setting, else
//! the release binary matching this extension's version (downloaded from
//! GitHub on first use), else `zbazel` on `PATH`.
//! Pure parts here, so they can be unit-tested on the host.

/// GitHub repository whose releases carry the `zbazel` binaries.
pub const REPO: &str = "mackiavelli/zed-bazel-extension";

/// Version of this extension; its release has the matching `zbazel`.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Release tag for this extension version.
pub fn release_tag() -> String {
    format!("v{VERSION}")
}

/// Directory (inside the extension's work directory) for this version.
pub fn install_dir() -> String {
    format!("zbazel-{}", release_tag())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Platform {
    LinuxX86_64,
    LinuxAarch64,
    MacX86_64,
    MacAarch64,
    Other,
}

/// Rust target triple of the release binary for a platform. Linux builds are
/// static (musl), so they run on any distribution.
pub fn target(platform: Platform) -> Option<&'static str> {
    match platform {
        Platform::LinuxX86_64 => Some("x86_64-unknown-linux-musl"),
        Platform::LinuxAarch64 => Some("aarch64-unknown-linux-musl"),
        Platform::MacX86_64 => Some("x86_64-apple-darwin"),
        Platform::MacAarch64 => Some("aarch64-apple-darwin"),
        Platform::Other => None,
    }
}

/// Name of the release asset (a `.tar.gz` holding a single `zbazel`).
pub fn asset_name(platform: Platform) -> Option<String> {
    target(platform).map(|t| format!("zbazel-{t}.tar.gz"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The release workflow builds exactly these targets; keep them in sync.
    #[test]
    fn assets_match_release_workflow() {
        let workflow = include_str!("../.github/workflows/release.yml");
        for p in [
            Platform::LinuxX86_64,
            Platform::LinuxAarch64,
            Platform::MacX86_64,
            Platform::MacAarch64,
        ] {
            let t = target(p).unwrap();
            assert!(workflow.contains(&format!("target: {t}")), "{t} not built");
        }
        assert_eq!(asset_name(Platform::Other), None);
        assert_eq!(
            asset_name(Platform::LinuxX86_64).unwrap(),
            "zbazel-x86_64-unknown-linux-musl.tar.gz"
        );
    }

    #[test]
    fn versions_match() {
        let manifest = include_str!("../extension.toml");
        assert!(
            manifest.contains(&format!("\nversion = \"{VERSION}\"\n")),
            "extension.toml version differs from Cargo.toml {VERSION}"
        );
        let zbazel = include_str!("../tools/zbazel/Cargo.toml");
        assert!(
            zbazel.contains(&format!("\nversion = \"{VERSION}\"\n")),
            "tools/zbazel version differs from {VERSION}"
        );
        assert_eq!(install_dir(), format!("zbazel-v{VERSION}"));
    }
}
