//! The background sync gives way to the user's own Bazel commands.
//!
//! Bazel runs one command at a time per workspace. A sync started by the
//! language server would make a ▶ test wait until it finishes. So every Bazel
//! process of the background sync:
//! - carries `--tool_tag=zbazel-sync` on its command line, and
//! - has its process ID in `.eclipse/zbazel/sync.pid` while it runs.
//!
//! `zbazel build|test|run` (what ▶ and the tasks call) first interrupts that
//! process (SIGINT, like Ctrl+C: Bazel cancels the command) and waits for it
//! to exit. The sync sees exit code 8 ("interrupted"), writes nothing, and
//! the language server retries a few seconds later; its retry then waits in
//! Bazel's queue behind the user's command. A process is only interrupted if
//! its command line carries the tag, so a stale ID never hits anything else.

use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

pub const PID_FILE: &str = ".eclipse/zbazel/sync.pid";
/// `--tool_tag` of the background sync's Bazel commands.
pub const TOOL_TAG: &str = "zbazel-sync";
/// Error of a sync step whose Bazel command was interrupted for the user.
pub const INTERRUPTED: &str = "paused for a Bazel command you started";

/// Bazel's exit code for an interrupted command.
const EXIT_INTERRUPTED: i32 = 8;

/// The flag that marks the background sync's Bazel commands.
pub fn tool_tag_flag() -> String {
    format!("--tool_tag={TOOL_TAG}")
}

/// Runs `cmd` as an interruptible sync step: its process ID is recorded
/// while it runs. Returns its output, or `Err(INTERRUPTED)`.
pub fn run(root: &Path, cmd: &mut Command) -> Result<Output, String> {
    let child = cmd
        .spawn()
        .map_err(|e| format!("could not start Bazel: {e}"))?;
    let pid = child.id().to_string();
    let pid_file = root.join(PID_FILE);
    if let Some(dir) = pid_file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&pid_file, &pid);
    let result = child.wait_with_output();
    if std::fs::read_to_string(&pid_file).is_ok_and(|p| p.trim() == pid) {
        let _ = std::fs::remove_file(&pid_file);
    }
    let output = result.map_err(|e| e.to_string())?;
    match output.status.code() {
        Some(EXIT_INTERRUPTED) | None => Err(INTERRUPTED.to_string()),
        _ => Ok(output),
    }
}

/// The command line of a running process, if any (`ps` works on Linux and
/// macOS).
fn command_line(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        // No process to spawn: this is polled while waiting for the exit.
        // A zombie (exited, not yet reaped) has an empty command line.
        let raw = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let line = String::from_utf8_lossy(&raw).replace('\0', " ");
        let line = line.trim();
        return (!line.is_empty()).then(|| line.to_string());
    }
    #[allow(unreachable_code)]
    let out = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !line.is_empty()).then_some(line)
}

/// Interrupts a running background sync of the workspace at `root` and waits
/// (up to `timeout`) until its Bazel process has exited. Returns true if a
/// sync was interrupted.
pub fn yield_sync(root: &Path, timeout: Duration) -> bool {
    let pid_file = root.join(PID_FILE);
    let Some(pid) = std::fs::read_to_string(&pid_file)
        .ok()
        .and_then(|p| p.trim().parse::<u32>().ok())
    else {
        return false;
    };
    let ours = |pid| command_line(pid).is_some_and(|c| c.contains(TOOL_TAG));
    if !ours(pid) {
        // The process is gone (or the ID was reused): a leftover file.
        let _ = std::fs::remove_file(&pid_file);
        return false;
    }
    let _ = Command::new("kill")
        .args(["-INT", &pid.to_string()])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let deadline = Instant::now() + timeout;
    while ours(pid) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }
    true
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn root(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("zbazel-yield-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    /// Stands in for a Bazel client of the sync: tagged, exits 8 on SIGINT.
    fn tagged_sleeper() -> Command {
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "trap 'exit 8' INT; while :; do sleep 0.05; done",
            TOOL_TAG,
        ]);
        cmd
    }

    #[test]
    fn a_user_command_interrupts_the_sync_step() {
        let root = root("interrupt");
        let r = root.clone();
        let step = std::thread::spawn(move || run(&r, &mut tagged_sleeper()));
        let pid_file = root.join(PID_FILE);
        let deadline = Instant::now() + Duration::from_secs(5);
        while !pid_file.exists() {
            assert!(Instant::now() < deadline, "no pid file");
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(100));

        assert!(yield_sync(&root, Duration::from_secs(5)));
        assert_eq!(step.join().unwrap().unwrap_err(), INTERRUPTED);
        assert!(!pid_file.exists());
        // Nothing left to interrupt.
        assert!(!yield_sync(&root, Duration::from_secs(1)));
    }

    #[test]
    fn untagged_or_finished_processes_are_left_alone() {
        let root = root("stale");
        let mut other = Command::new("sleep").arg("5").spawn().unwrap();
        std::fs::create_dir_all(root.join(".eclipse/zbazel")).unwrap();
        std::fs::write(root.join(PID_FILE), other.id().to_string()).unwrap();
        assert!(!yield_sync(&root, Duration::from_secs(1)));
        assert!(
            other.try_wait().unwrap().is_none(),
            "untagged process was signalled"
        );
        assert!(
            !root.join(PID_FILE).exists(),
            "leftover pid file not removed"
        );
        let _ = other.kill();
        let _ = other.wait();
    }

    #[test]
    fn a_completed_step_returns_its_output() {
        let root = root("ok");
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo hello; exit 3"])
            .stdout(Stdio::piped());
        let out = run(&root, &mut cmd).unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "hello\n");
        assert_eq!(out.status.code(), Some(3));
        assert!(!root.join(PID_FILE).exists());
    }
}
