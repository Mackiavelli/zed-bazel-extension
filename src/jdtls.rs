//! What the Bazel extension contributes to jdtls (the Java language server of
//! Zed's Java extension): the Bazel JDT Language Server bundles and settings.
//! Pure functions, so they can be unit-tested on the host and shared with the
//! end-to-end test (see `tests/jdtls-options.json`).

use zed_extension_api::serde_json::{json, Value};

/// Language server id of jdtls in Zed's Java extension.
pub const JDTLS_ID: &str = "jdtls";

/// Published p2 repository of the Bazel JDT Language Server
/// (salesforce/bazel-eclipse), the same archive the VS Code integration uses.
pub const BUNDLES_URL: &str =
    "https://opensource.salesforce.com/bazel-eclipse/latest/p2-repository.zip";

/// Bundles jdtls must load, by OSGi symbolic name (from bazel-vscode-java's
/// `javaExtensions`). The rest of what they need ships with jdtls.
pub const BUNDLE_NAMES: &[&str] = &[
    "org.eclipse.equinox.event",
    "com.github.ben-manes.caffeine",
    "org.jsr-305",
    "org.fusesource.jansi",
    "com.google.protobuf",
    "com.salesforce.bazel.importedsource",
    "com.salesforce.bazel.sdk",
    "com.salesforce.bazel.eclipse.core",
    "com.salesforce.bazel.eclipse.jdtls",
];

/// A bundle the Bazel JDT Language Server needs that is neither in its p2
/// repository nor in current jdtls releases.
pub struct ExtraBundle {
    /// File name in p2 style (`<symbolic-name>_<version>.jar`).
    pub file: &'static str,
    pub url: &'static str,
}

/// jdtls 1.6x no longer ships the OSGi Event Admin API, which
/// `org.eclipse.equinox.event` and the Bazel bundles import
/// (`org.osgi.service.event` 1.4.x). Without it no Bazel bundle resolves.
pub const EXTRA_BUNDLES: &[ExtraBundle] = &[ExtraBundle {
    file: "org.osgi.service.event_1.4.1.jar",
    url: "https://repo1.maven.org/maven2/org/osgi/org.osgi.service.event/1.4.1/org.osgi.service.event-1.4.1.jar",
}];

/// Picks one jar per required bundle from a p2 `plugins/` listing
/// (`<symbolic-name>_<version>.jar`); the newest version wins.
pub fn select_bundles(file_names: &[String]) -> Result<Vec<String>, String> {
    let mut chosen = Vec::new();
    let mut missing = Vec::new();
    for name in BUNDLE_NAMES {
        let prefix = format!("{name}_");
        let best = file_names
            .iter()
            .filter(|f| f.starts_with(&prefix) && f.ends_with(".jar"))
            .max_by(|a, b| compare_versions(&a[prefix.len()..], &b[prefix.len()..]));
        match best {
            Some(jar) => chosen.push(jar.clone()),
            None => missing.push(*name),
        }
    }
    if missing.is_empty() {
        Ok(chosen)
    } else {
        Err(format!(
            "Bazel JDT Language Server bundles missing: {}",
            missing.join(", ")
        ))
    }
}

/// Compares `1.2.10.v2026…jar` style versions numerically where possible.
fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let parts = |s: &str| -> Vec<(u64, String)> {
        s.trim_end_matches(".jar")
            .split(['.', '-', '_'])
            .map(|p| (p.parse().unwrap_or(0), p.to_string()))
            .collect()
    };
    parts(a).cmp(&parts(b))
}

/// jdtls `java.*` settings for a Bazel workspace.
pub fn java_settings() -> Value {
    json!({
        "import": {
            // Bazel is the source of truth; stray pom.xml / build.gradle files
            // in a monorepo must not become extra projects.
            "maven": { "enabled": false },
            "gradle": { "enabled": false }
        },
        "configuration": {
            // Re-sync when BUILD / MODULE.bazel change. The default
            // ("interactive") asks through a notification Zed can't show.
            "updateBuildConfiguration": "automatic"
        }
    })
}

/// Initialization options merged into jdtls's own (arrays are appended, so
/// the Java extension's java-debug bundle stays).
pub fn initialization_options(bundle_paths: &[String]) -> Value {
    json!({
        "bundles": bundle_paths,
        "settings": { "java": java_settings() }
    })
}

/// Workspace configuration merged into jdtls's (`workspace/configuration`).
pub fn workspace_configuration() -> Value {
    json!({ "java": java_settings() })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn p2_listing() -> Vec<String> {
        names(&[
            "org.eclipse.equinox.event_1.7.300.v20250101.jar",
            "com.github.ben-manes.caffeine_3.2.0.jar",
            "org.jsr-305_3.0.2.jar",
            "org.fusesource.jansi_2.4.1.jar",
            "com.google.protobuf_4.29.3.jar",
            "com.google.protobuf_4.9.0.jar",
            "com.salesforce.bazel.importedsource_2.0.0.v20260602-1406.jar",
            "com.salesforce.bazel.sdk_2.0.0.v20260602-1406.jar",
            "com.salesforce.bazel.sdk.tests_2.0.0.v20260602-1406.jar",
            "com.salesforce.bazel.eclipse.core_2.0.0.v20260602-1406.jar",
            "com.salesforce.bazel.eclipse.jdtls_2.0.0.v20260602-1406.jar",
            "com.salesforce.bazel.eclipse.ui_2.0.0.v20260602-1406.jar",
            "artifacts.jar",
        ])
    }

    #[test]
    fn selects_one_jar_per_bundle_newest_first() {
        let chosen = select_bundles(&p2_listing()).unwrap();
        assert_eq!(chosen.len(), BUNDLE_NAMES.len());
        // 4.29.3 > 4.9.0 numerically (not lexicographically)
        assert!(chosen.contains(&"com.google.protobuf_4.29.3.jar".to_string()));
        // `sdk.tests` and the Eclipse UI bundle are not picked up
        assert!(!chosen
            .iter()
            .any(|c| c.contains(".tests_") || c.contains(".ui_")));
    }

    #[test]
    fn reports_missing_bundles() {
        let mut listing = p2_listing();
        listing.retain(|f| !f.starts_with("com.salesforce.bazel.eclipse.jdtls_"));
        let err = select_bundles(&listing).unwrap_err();
        assert!(err.contains("com.salesforce.bazel.eclipse.jdtls"), "{err}");
    }

    /// The end-to-end test starts jdtls with exactly these options (from
    /// `tests/jdtls-options.json`); keep them in sync.
    #[test]
    fn matches_options_used_by_end_to_end_test() {
        let golden: Value =
            zed_extension_api::serde_json::from_str(include_str!("../tests/jdtls-options.json"))
                .unwrap();
        let ours = initialization_options(&["<bundle>".to_string()]);
        assert_eq!(ours["settings"], golden["settings"]);
        assert_eq!(golden["bundles"], json!(["<bundle>"]));
    }
}
