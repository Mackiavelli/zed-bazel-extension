//! What the Bazel extension contributes to jdtls (the Java language server of
//! Zed's Java extension): settings. The projects themselves are Eclipse
//! projects written by `zbazel java sync`, which stock jdtls imports.
//! Pure functions, so they can be unit-tested on the host and shared with the
//! end-to-end test (see `tests/jdtls-options.json`).

use zed_extension_api::serde_json::{json, Value};

/// Language server id of jdtls in Zed's Java extension.
pub const JDTLS_ID: &str = "jdtls";

/// jdtls `java.*` settings for a Bazel workspace.
pub fn java_settings() -> Value {
    json!({
        "import": {
            // Bazel is the source of truth; stray pom.xml / build.gradle files
            // in a monorepo must not become extra projects.
            "maven": { "enabled": false },
            "gradle": { "enabled": false },
            // jdtls's defaults plus Bazel's convenience symlinks: through
            // bazel-<workspace> the source tree (and its generated .project
            // files) appears a second time.
            "exclusions": [
                "**/node_modules/**",
                "**/.metadata/**",
                "**/archetype-resources/**",
                "**/META-INF/maven/**",
                "**/bazel-*/**"
            ]
        },
        "configuration": {
            // Pick up re-synced .classpath files without asking. The default
            // ("interactive") asks through a notification Zed can't show.
            "updateBuildConfiguration": "automatic"
        }
    })
}

/// Initialization options merged into jdtls's own.
pub fn initialization_options() -> Value {
    json!({ "settings": { "java": java_settings() } })
}

/// Workspace configuration merged into jdtls's (`workspace/configuration`).
pub fn workspace_configuration() -> Value {
    json!({ "java": java_settings() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The end-to-end test starts jdtls with exactly these options (from
    /// `tests/jdtls-options.json`); keep them in sync.
    #[test]
    fn matches_options_used_by_end_to_end_test() {
        let golden: Value =
            zed_extension_api::serde_json::from_str(include_str!("../tests/jdtls-options.json"))
                .unwrap();
        assert_eq!(initialization_options(), golden);
        assert_eq!(workspace_configuration(), golden["settings"]);
    }
}
