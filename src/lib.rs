//! Zed extension for Bazel.
//!
//! - Starts `zbazel lsp` for BUILD/.bzl and Java files: auto sync of the Java
//!   projects (`zbazel java sync`) on startup and when BUILD files change.
//! - Configures jdtls (Zed's Java extension) for a Bazel workspace. The Java
//!   projects come from `zbazel java sync`, which writes Eclipse project files
//!   from what Bazel computed; jdtls imports them unmodified.

pub mod binary;
pub mod jdtls;

use zed_extension_api::{
    self as zed,
    serde_json::{json, Value},
    settings::LspSettings,
    Architecture, LanguageServerId, LanguageServerInstallationStatus, Os, Worktree,
};

use binary::Platform;

const SERVER_ID: &str = "bazel-ls";
const WORKSPACE_FILES: &[&str] = &["MODULE.bazel", "REPO.bazel", "WORKSPACE.bazel", "WORKSPACE"];

struct BazelExtension {
    /// Absolute path of the downloaded `zbazel`, once known.
    downloaded: Option<String>,
}

fn platform() -> Platform {
    match zed::current_platform() {
        (Os::Linux, Architecture::X8664) => Platform::LinuxX86_64,
        (Os::Linux, Architecture::Aarch64) => Platform::LinuxAarch64,
        (Os::Mac, Architecture::X8664) => Platform::MacX86_64,
        (Os::Mac, Architecture::Aarch64) => Platform::MacAarch64,
        _ => Platform::Other,
    }
}

impl BazelExtension {
    /// The release `zbazel` for this extension version, downloaded into the
    /// extension's work directory on first use. Older versions are removed.
    fn download(&mut self, id: &LanguageServerId) -> Result<String, String> {
        if let Some(path) = &self.downloaded {
            if std::fs::metadata(path).is_ok_and(|m| m.is_file()) {
                return Ok(path.clone());
            }
        }
        let dir = binary::install_dir();
        let relative = format!("{dir}/zbazel");
        let absolute = std::env::current_dir()
            .map_err(|e| e.to_string())?
            .join(&relative)
            .to_string_lossy()
            .into_owned();
        if !std::fs::metadata(&relative).is_ok_and(|m| m.is_file()) {
            let asset_name =
                binary::asset_name(platform()).ok_or("no prebuilt zbazel for this platform")?;
            zed::set_language_server_installation_status(
                id,
                &LanguageServerInstallationStatus::CheckingForUpdate,
            );
            let release = zed::github_release_by_tag_name(binary::REPO, &binary::release_tag())
                .map_err(|e| {
                    format!("release {} of {}: {e}", binary::release_tag(), binary::REPO)
                })?;
            let asset = release
                .assets
                .iter()
                .find(|a| a.name == asset_name)
                .ok_or_else(|| format!("release {} has no {asset_name}", release.version))?;
            zed::set_language_server_installation_status(
                id,
                &LanguageServerInstallationStatus::Downloading,
            );
            zed::download_file(&asset.download_url, &dir, zed::DownloadedFileType::GzipTar)
                .map_err(|e| format!("downloading {}: {e}", asset.download_url))?;
            zed::make_file_executable(&relative)?;
            // Remove binaries of other versions.
            for entry in std::fs::read_dir(".").into_iter().flatten().flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("zbazel-v") && name != dir {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
            zed::set_language_server_installation_status(
                id,
                &LanguageServerInstallationStatus::None,
            );
        }
        self.downloaded = Some(absolute.clone());
        Ok(absolute)
    }

    fn zbazel(&mut self, id: &LanguageServerId, worktree: &Worktree) -> Result<String, String> {
        if let Some(path) = LspSettings::for_worktree(SERVER_ID, worktree)
            .ok()
            .and_then(|s| s.binary)
            .and_then(|b| b.path)
        {
            return Ok(path);
        }
        match self.download(id) {
            Ok(path) => Ok(path),
            Err(error) => worktree.which("zbazel").ok_or_else(|| {
                let message = format!(
                    "Could not get zbazel ({error}) and it is not on PATH. Install it with \
                     `cargo install --path tools/zbazel` from {}, or set \
                     lsp.bazel-ls.binary.path.",
                    binary::REPO
                );
                zed::set_language_server_installation_status(
                    id,
                    &LanguageServerInstallationStatus::Failed(message.clone()),
                );
                message
            }),
        }
    }
}

/// `lsp.bazel-ls.settings.java.enabled` in Zed settings (default true).
fn java_enabled(worktree: &Worktree) -> bool {
    LspSettings::for_worktree(SERVER_ID, worktree)
        .ok()
        .and_then(|s| s.settings)
        .and_then(|s| s.pointer("/java/enabled").and_then(Value::as_bool))
        .unwrap_or(true)
}

fn is_bazel_workspace(worktree: &Worktree) -> bool {
    WORKSPACE_FILES
        .iter()
        .any(|f| worktree.read_text_file(f).is_ok())
}

fn configures_jdtls(target: &LanguageServerId, worktree: &Worktree) -> bool {
    target.as_ref() == jdtls::JDTLS_ID && java_enabled(worktree) && is_bazel_workspace(worktree)
}

impl zed::Extension for BazelExtension {
    fn new() -> Self {
        Self { downloaded: None }
    }

    fn language_server_command(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> zed::Result<zed::Command> {
        if language_server_id.as_ref() != SERVER_ID {
            return Err(format!("unknown language server {language_server_id}"));
        }
        let binary = self.zbazel(language_server_id, worktree)?;
        Ok(zed::Command {
            command: binary,
            args: vec!["lsp".to_string()],
            env: worktree.shell_env(),
        })
    }

    /// `lsp.bazel-ls.settings` (e.g. `{"java": {"auto_sync": false}}`) as
    /// zbazel's initialization options, plus where Zed's Java extension keeps
    /// its proxy port files (`java.jdtls_proxy_dir`), so zbazel can ask the
    /// running jdtls to import projects a sync added.
    fn language_server_initialization_options(
        &mut self,
        language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> zed::Result<Option<Value>> {
        if language_server_id.as_ref() != SERVER_ID {
            return Ok(None);
        }
        let mut options = LspSettings::for_worktree(SERVER_ID, worktree)
            .ok()
            .and_then(|s| s.settings)
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({}));
        // zbazel links itself onto PATH for Zed's tasks unless turned off.
        options
            .as_object_mut()
            .unwrap()
            .entry("link_cli")
            .or_insert(json!(true));
        // Extensions run in their own work directory; the Java extension's
        // ("java") is its sibling.
        if let Some(dir) = std::env::current_dir()
            .ok()
            .and_then(|d| d.parent().map(|p| p.join("java").join("proxy")))
        {
            let java = options
                .as_object_mut()
                .unwrap()
                .entry("java")
                .or_insert_with(|| json!({}));
            if let Some(java) = java.as_object_mut() {
                java.entry("jdtls_proxy_dir")
                    .or_insert_with(|| json!(dir.to_string_lossy()));
            }
        }
        Ok(Some(options))
    }

    fn language_server_additional_initialization_options(
        &mut self,
        _language_server_id: &LanguageServerId,
        target_language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> zed::Result<Option<Value>> {
        Ok(configures_jdtls(target_language_server_id, worktree)
            .then(jdtls::initialization_options))
    }

    fn language_server_additional_workspace_configuration(
        &mut self,
        _language_server_id: &LanguageServerId,
        target_language_server_id: &LanguageServerId,
        worktree: &Worktree,
    ) -> zed::Result<Option<Value>> {
        Ok(configures_jdtls(target_language_server_id, worktree)
            .then(jdtls::workspace_configuration))
    }
}

zed::register_extension!(BazelExtension);
