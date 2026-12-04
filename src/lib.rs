//! Zed extension for Bazel.
//!
//! - Starts `zbazel lsp` for BUILD/.bzl files.
//! - Adds Bazel support to jdtls (Zed's Java extension): the Bazel JDT
//!   Language Server bundles and settings, so the Java classpath comes from
//!   Bazel and the imported slice comes from `.eclipse/.bazelproject`.

pub mod jdtls;

use std::path::{Path, PathBuf};

use zed_extension_api::{
    self as zed, process::Command as Process, serde_json::Value, settings::LspSettings,
    LanguageServerId, Worktree,
};

const SERVER_ID: &str = "bazel-ls";
const BUNDLES_DIR: &str = "bazel-jdtls";
const WORKSPACE_FILES: &[&str] = &["MODULE.bazel", "REPO.bazel", "WORKSPACE.bazel", "WORKSPACE"];
const PROJECT_VIEW: &str = ".eclipse/.bazelproject";

struct BazelExtension {
    bundles: Option<Vec<String>>,
}

/// `lsp.bazel-ls.settings.java` in Zed settings.
struct JavaSettings {
    enabled: bool,
    bundles_url: String,
    bundles_dir: Option<String>,
}

fn java_settings(worktree: &Worktree) -> JavaSettings {
    let java: Option<Value> = LspSettings::for_worktree(SERVER_ID, worktree)
        .ok()
        .and_then(|s| s.settings)
        .and_then(|s| s.get("java").cloned());
    let get = |key: &str| java.as_ref().and_then(|j| j.get(key).cloned());
    JavaSettings {
        enabled: get("enabled").and_then(|v| v.as_bool()).unwrap_or(true),
        bundles_url: get("bundles_url")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| jdtls::BUNDLES_URL.to_string()),
        bundles_dir: get("bundles_dir").and_then(|v| v.as_str().map(str::to_string)),
    }
}

fn is_bazel_workspace(worktree: &Worktree) -> bool {
    WORKSPACE_FILES
        .iter()
        .any(|f| worktree.read_text_file(f).is_ok())
}

fn list_jars(dir: &Path) -> Result<Vec<String>, String> {
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect())
}

impl BazelExtension {
    /// Absolute paths of the Bazel JDT Language Server bundles, downloading
    /// them into the extension's work directory on first use.
    fn bundles(&mut self, settings: &JavaSettings) -> Result<Vec<String>, String> {
        if let Some(bundles) = &self.bundles {
            return Ok(bundles.clone());
        }
        let plugins: PathBuf = match &settings.bundles_dir {
            Some(dir) => PathBuf::from(dir),
            None => {
                let plugins = Path::new(BUNDLES_DIR).join("plugins");
                if !plugins.is_dir() {
                    zed::download_file(
                        &settings.bundles_url,
                        BUNDLES_DIR,
                        zed::DownloadedFileType::Zip,
                    )
                    .map_err(|e| format!("downloading {}: {e}", settings.bundles_url))?;
                }
                std::env::current_dir()
                    .map_err(|e| e.to_string())?
                    .join(plugins)
            }
        };
        let jars = jdtls::select_bundles(&list_jars(&plugins)?)?;
        // Dependencies first, then the Bazel bundles.
        let mut paths = self.extra_bundles(settings)?;
        paths.extend(
            jars.iter()
                .map(|j| plugins.join(j).to_string_lossy().into_owned()),
        );
        self.bundles = Some(paths.clone());
        Ok(paths)
    }

    /// Bundles missing from both the p2 repository and jdtls (see
    /// `jdtls::EXTRA_BUNDLES`), downloaded next to the p2 repository. With
    /// `bundles_dir` they must be in that directory.
    fn extra_bundles(&self, settings: &JavaSettings) -> Result<Vec<String>, String> {
        let dir = match &settings.bundles_dir {
            Some(dir) => PathBuf::from(dir),
            None => std::env::current_dir()
                .map_err(|e| e.to_string())?
                .join(BUNDLES_DIR)
                .join("extra"),
        };
        let mut paths = Vec::new();
        for bundle in jdtls::EXTRA_BUNDLES {
            let path = dir.join(bundle.file);
            if !path.is_file() {
                if settings.bundles_dir.is_some() {
                    return Err(format!("{} not found in bundles_dir", bundle.file));
                }
                let relative = Path::new(BUNDLES_DIR).join("extra").join(bundle.file);
                std::fs::create_dir_all(Path::new(BUNDLES_DIR).join("extra"))
                    .map_err(|e| e.to_string())?;
                zed::download_file(
                    bundle.url,
                    &relative.to_string_lossy(),
                    zed::DownloadedFileType::Uncompressed,
                )
                .map_err(|e| format!("downloading {}: {e}", bundle.url))?;
            }
            paths.push(path.to_string_lossy().into_owned());
        }
        Ok(paths)
    }

    /// Makes sure `.eclipse/.bazelproject` exists before jdtls imports the
    /// workspace; otherwise the Bazel importer would create one that imports
    /// the whole repository. Returns false if it can't be ensured.
    fn ensure_project_view(worktree: &Worktree) -> bool {
        if worktree.read_text_file(PROJECT_VIEW).is_ok() {
            return true;
        }
        let Some(zbazel) = worktree.which("zbazel") else {
            return false;
        };
        let root = worktree.root_path();
        Process::new(zbazel)
            .args(["java", "init", "--quiet", "--dir", root.as_str()])
            .envs(worktree.shell_env())
            .output()
            .map(|out| out.status == Some(0))
            .unwrap_or(false)
    }

    fn jdtls_enabled(&self, worktree: &Worktree) -> Option<JavaSettings> {
        let settings = java_settings(worktree);
        (settings.enabled && is_bazel_workspace(worktree)).then_some(settings)
    }
}

impl zed::Extension for BazelExtension {
    fn new() -> Self {
        Self { bundles: None }
    }

    fn language_server_command(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> zed::Result<zed::Command> {
        if language_server_id.as_ref() != SERVER_ID {
            return Err(format!("unknown language server {language_server_id}"));
        }
        let binary = LspSettings::for_worktree(SERVER_ID, worktree)
            .ok()
            .and_then(|s| s.binary)
            .and_then(|b| b.path)
            .or_else(|| worktree.which("zbazel"))
            .ok_or(
                "zbazel not found on PATH. Install it with \
                 `cargo install --path tools/zbazel` from the extension repository.",
            )?;
        Ok(zed::Command {
            command: binary,
            args: vec!["lsp".to_string()],
            env: worktree.shell_env(),
        })
    }

    fn language_server_additional_initialization_options(
        &mut self,
        _language_server_id: &LanguageServerId,
        target_language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> zed::Result<Option<Value>> {
        if target_language_server_id.as_ref() != jdtls::JDTLS_ID {
            return Ok(None);
        }
        let Some(settings) = self.jdtls_enabled(worktree) else {
            return Ok(None);
        };
        // Without a project view the Bazel importer would import everything:
        // rather leave jdtls without Bazel support than index a monorepo.
        if !Self::ensure_project_view(worktree) {
            return Ok(None);
        }
        let bundles = self.bundles(&settings)?;
        Ok(Some(jdtls::initialization_options(&bundles)))
    }

    fn language_server_additional_workspace_configuration(
        &mut self,
        _language_server_id: &LanguageServerId,
        target_language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> zed::Result<Option<Value>> {
        if target_language_server_id.as_ref() != jdtls::JDTLS_ID
            || self.jdtls_enabled(worktree).is_none()
        {
            return Ok(None);
        }
        Ok(Some(jdtls::workspace_configuration()))
    }
}

zed::register_extension!(BazelExtension);
