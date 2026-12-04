//! Zed extension for Bazel.
//!
//! - Starts `zbazel lsp` for BUILD/.bzl and Java files: auto sync of the Java
//!   projects (`zbazel java sync`) on startup and when BUILD files change.
//! - Configures jdtls (Zed's Java extension) for a Bazel workspace. The Java
//!   projects come from `zbazel java sync`, which writes Eclipse project files
//!   from what Bazel computed; jdtls imports them unmodified.

pub mod jdtls;

use zed_extension_api::{
    self as zed,
    serde_json::{json, Value},
    settings::LspSettings,
    LanguageServerId, Worktree,
};

const SERVER_ID: &str = "bazel-ls";
const WORKSPACE_FILES: &[&str] = &["MODULE.bazel", "REPO.bazel", "WORKSPACE.bazel", "WORKSPACE"];

struct BazelExtension;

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
        Self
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
