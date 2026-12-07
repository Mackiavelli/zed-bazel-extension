//! `zbazel lsp`: the language server Zed starts for BUILD/.bzl and Java files.
//!
//! Its job today is **auto sync** of the Java projects jdtls imports
//! (`zbazel java sync`):
//! - on startup (creating `.eclipse/.bazelproject` with `zbazel java init`'s
//!   rules if it is missing),
//! - when a `BUILD`, `BUILD.bazel`, `MODULE.bazel`, `.bzl` or `.bazelproject`
//!   file changes (file watchers registered with Zed, plus saves),
//! - when the project view or a file it imports changes (polled, because
//!   `.eclipse/` is usually git-ignored and Zed may not report changes there).
//!
//! Changes are debounced and coalesced: a burst of saves gives one sync, and
//! changes during a sync give one more afterwards. Bazel's output goes to
//! `.eclipse/zbazel/sync.log` (stdout is the LSP channel); progress is shown in
//! Zed's status bar, problems as notifications.
//!
//! Its presence also lets the Zed extension register a language server, which
//! is how Zed asks the extension for settings to pass to jdtls.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde_json::{json, Value};

use crate::java_sync::{self, BazelOutput, SyncReport, ViewState};
use crate::{cli_link, init, java, jdtls_link, scope, sync_yield, workspace};

/// Runs a sync; a trait so tests don't need Bazel.
pub trait Syncer: Send + Sync {
    fn sync(&self, root: &Path, progress: &dyn Fn(&str)) -> Result<SyncReport, String>;
    /// Packages to add to an automatic view for files in `packages`.
    fn java_deps(&self, root: &Path, packages: &[String]) -> Result<Vec<String>, String>;
}

struct BazelSyncer;

impl Syncer for BazelSyncer {
    fn sync(&self, root: &Path, progress: &dyn Fn(&str)) -> Result<SyncReport, String> {
        let log = BazelOutput::Log(root.join(java_sync::LOG_FILE));
        java_sync::sync(root, &[], &log, progress)
    }

    fn java_deps(&self, root: &Path, packages: &[String]) -> Result<Vec<String>, String> {
        java_sync::java_dep_packages(root, packages)
    }
}

#[derive(Clone, Copy)]
pub struct Timing {
    /// Quiet time after the last change before a sync starts.
    pub debounce: Duration,
    /// How often the project view files are checked.
    pub poll: Duration,
    /// How long to wait for the client to accept a progress token.
    pub reply: Duration,
    /// Wait before resuming a sync that gave way to a user command.
    pub resume: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            debounce: Duration::from_millis(1500),
            poll: Duration::from_secs(2),
            reply: Duration::from_secs(2),
            resume: Duration::from_secs(3),
        }
    }
}

pub fn serve() -> Result<ExitCode, String> {
    let stdin = std::io::stdin();
    let mut input = BufReader::new(stdin.lock());
    run(
        &mut input,
        Box::new(std::io::stdout()),
        Arc::new(BazelSyncer),
        Timing::default(),
    )
}

/// Reads one `Content-Length`-framed message; `None` at end of input.
fn read_message(input: &mut dyn BufRead) -> Result<Option<Value>, String> {
    let mut length: Option<usize> = None;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            length = Some(
                v.trim()
                    .parse()
                    .map_err(|_| format!("bad header: {line}"))?,
            );
        }
    }
    let length = length.ok_or("missing Content-Length")?;
    let mut body = vec![0; length];
    input.read_exact(&mut body).map_err(|e| e.to_string())?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| e.to_string())
}

fn write_message(output: &mut dyn Write, message: &Value) -> Result<(), String> {
    let body = message.to_string();
    write!(output, "Content-Length: {}\r\n\r\n{body}", body.len()).map_err(|e| e.to_string())?;
    output.flush().map_err(|e| e.to_string())
}

const MSG_ERROR: u8 = 1;
const MSG_WARNING: u8 = 2;
const MSG_INFO: u8 = 3;

/// The connection to Zed, shared by the reader loop and the sync worker.
#[derive(Clone)]
struct Client {
    out: Arc<Mutex<Box<dyn Write + Send>>>,
    replies: Arc<(Mutex<BTreeSet<String>>, Condvar)>,
    next_id: Arc<AtomicU64>,
    last_warning: Arc<Mutex<Option<String>>>,
}

impl Client {
    fn new(out: Box<dyn Write + Send>) -> Self {
        Self {
            out: Arc::new(Mutex::new(out)),
            replies: Arc::new((Mutex::new(BTreeSet::new()), Condvar::new())),
            next_id: Arc::new(AtomicU64::new(1)),
            last_warning: Arc::new(Mutex::new(None)),
        }
    }

    fn send(&self, message: &Value) {
        let mut out = self.out.lock().unwrap();
        // A closed pipe means Zed is gone; the reader loop will end.
        let _ = write_message(&mut **out, message);
    }

    fn notify(&self, method: &str, params: Value) {
        self.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    /// Sends a request; returns its id.
    fn request(&self, method: &str, params: Value) -> String {
        let id = format!("zbazel-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        id
    }

    fn got_reply(&self, id: &str) {
        let (set, cond) = &*self.replies;
        set.lock().unwrap().insert(id.to_string());
        cond.notify_all();
    }

    fn wait_reply(&self, id: &str, timeout: Duration) -> bool {
        let (set, cond) = &*self.replies;
        let deadline = Instant::now() + timeout;
        let mut guard = set.lock().unwrap();
        loop {
            if guard.remove(id) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            guard = cond.wait_timeout(guard, deadline - now).unwrap().0;
        }
    }

    fn log(&self, kind: u8, message: &str) {
        self.notify(
            "window/logMessage",
            json!({"type": kind, "message": message}),
        );
    }

    fn show(&self, kind: u8, message: &str) {
        self.log(kind, message);
        self.notify(
            "window/showMessage",
            json!({"type": kind, "message": message}),
        );
    }

    /// Shows a warning unless it is the same as the last one (a BUILD file
    /// saved twice while broken shouldn't pop up twice).
    fn warn_once(&self, message: &str) {
        let mut last = self.last_warning.lock().unwrap();
        if last.as_deref() == Some(message) {
            self.log(MSG_WARNING, message);
        } else {
            self.show(MSG_WARNING, message);
            *last = Some(message.to_string());
        }
    }

    fn clear_warning(&self) {
        *self.last_warning.lock().unwrap() = None;
    }
}

/// What `initialize` told us.
#[derive(Clone, Debug, Default)]
struct Session {
    root: Option<PathBuf>,
    /// The folder Zed opened (the Java extension's proxy is keyed by it).
    worktree: Option<PathBuf>,
    /// Where the Java extension's proxy writes its port (from the Zed extension).
    jdtls_proxy_dir: Option<PathBuf>,
    auto_sync: bool,
    /// Link zbazel into ~/.local/bin for Zed's tasks (the Zed extension sets
    /// `link_cli: true` unless the user turned it off).
    link_cli: bool,
    /// Keep `.zed/tasks.json` up to date (`tasks: false` turns it off).
    manage_tasks: bool,
    progress: bool,
    watchers: bool,
}

/// Decodes a `file://` URI into a path.
fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&rest[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8(out).ok()?))
}

fn session_from(params: &Value) -> Session {
    let worktree = params
        .get("rootUri")
        .and_then(Value::as_str)
        .and_then(uri_to_path)
        .or_else(|| {
            params
                .pointer("/workspaceFolders/0/uri")
                .and_then(Value::as_str)
                .and_then(uri_to_path)
        })
        .or_else(|| {
            params
                .get("rootPath")
                .and_then(Value::as_str)
                .map(PathBuf::from)
        });
    let root = worktree.as_deref().and_then(workspace::find_workspace_root);
    let option = |key: &str| {
        params
            .pointer(&format!("/initializationOptions/java/{key}"))
            .and_then(Value::as_bool)
    };
    let capability = |pointer: &str| {
        params
            .pointer(pointer)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    };
    Session {
        auto_sync: root.is_some()
            && option("enabled").unwrap_or(true)
            && option("auto_sync").unwrap_or(true),
        root,
        worktree,
        jdtls_proxy_dir: params
            .pointer("/initializationOptions/java/jdtls_proxy_dir")
            .and_then(Value::as_str)
            .map(PathBuf::from),
        link_cli: params
            .pointer("/initializationOptions/link_cli")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        manage_tasks: params
            .pointer("/initializationOptions/tasks")
            .and_then(Value::as_bool)
            .unwrap_or(true),
        progress: capability("/capabilities/window/workDoneProgress"),
        watchers: capability("/capabilities/workspace/didChangeWatchedFiles/dynamicRegistration"),
    }
}

/// Files whose change can change the Java projects.
const WATCHED: &[&str] = &[
    "**/BUILD",
    "**/BUILD.bazel",
    "**/MODULE.bazel",
    "**/*.bzl",
    "**/*.bazelproject",
];

fn is_sync_input(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let mut components = rel.components().map(|c| c.as_os_str().to_string_lossy());
    let first = components.next().unwrap_or_default();
    // Bazel's symlinks and our own files (the aspect's BUILD.bazel) aren't inputs.
    if first.starts_with("bazel-") || rel.starts_with(java_sync::ASPECT_DIR) {
        return false;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    matches!(name.as_str(), "BUILD" | "BUILD.bazel" | "MODULE.bazel")
        || name.ends_with(".bzl")
        || name.ends_with(".bazelproject")
}

enum Event {
    Trigger,
    Shutdown,
}

/// Modification times of the project view and its imports.
fn view_signature(root: &Path) -> Vec<(PathBuf, Option<SystemTime>)> {
    let file = root.join(java::VIEW_PATH);
    let files = scope::read_project_view(root, &file)
        .map(|v| v.files)
        .unwrap_or_else(|_| vec![file]);
    files
        .into_iter()
        .map(|f| {
            let modified = std::fs::metadata(&f).and_then(|m| m.modified()).ok();
            (f, modified)
        })
        .collect()
}

fn report_summary(r: &SyncReport) -> String {
    format!(
        "{} Java projects from {} targets ({} updated)",
        r.projects, r.targets, r.written
    )
}

/// Runs one sync; returns true if it gave way to a user command (and must
/// be resumed).
fn run_sync(client: &Client, session: &Session, syncer: &dyn Syncer, timing: Timing) -> bool {
    let Some(root) = &session.root else {
        return false;
    };
    let token = session.progress.then(|| {
        let token = format!("zbazel-sync-{}", client.next_id.fetch_add(1, Ordering::Relaxed));
        let id = client.request("window/workDoneProgress/create", json!({"token": token}));
        client.wait_reply(&id, timing.reply);
        client.notify(
            "$/progress",
            json!({"token": token, "value": {"kind": "begin", "title": "Bazel sync", "message": "starting"}}),
        );
        token
    });
    let progress = |step: &str| {
        if let Some(token) = &token {
            client.notify(
                "$/progress",
                json!({"token": token, "value": {"kind": "report", "message": step}}),
            );
        }
    };
    let result = syncer.sync(root, &progress);
    let interrupted = matches!(&result, Err(e) if e == sync_yield::INTERRUPTED);
    let end = match &result {
        Ok(r) if r.build_ok => report_summary(r),
        Ok(r) => format!("{} (with Bazel errors)", report_summary(r)),
        Err(_) if interrupted => "paused for your Bazel command; resumes after it".to_string(),
        Err(_) => "failed".to_string(),
    };
    let log = java_sync::LOG_FILE;
    match result {
        Ok(r) => {
            client.log(
                MSG_INFO,
                &format!("zbazel: sync done: {}", report_summary(&r)),
            );
            if r.build_ok {
                client.clear_warning();
            } else {
                let kept = if r.kept.is_empty() {
                    String::new()
                } else {
                    format!(" Kept the previous projects of: {}.", r.kept.join(", "))
                };
                client.warn_once(&format!(
                    "Bazel sync had errors; Java projects were updated from what succeeded.{kept} \
                     Bazel's output: {log}"
                ));
            }
            progress("updating jdtls");
            let worktree = session.worktree.as_deref().unwrap_or(root);
            let dirs = jdtls_link::proxy_dirs(session.jdtls_proxy_dir.as_deref());
            let outcome = jdtls_link::reconcile(&dirs, worktree, &r.project_dirs, &r.removed_dirs);
            match &outcome {
                jdtls_link::Outcome::Sent { imported, removed } => client.log(
                    MSG_INFO,
                    &format!("zbazel: told jdtls: {imported} new, {removed} removed projects"),
                ),
                jdtls_link::Outcome::Failed(e) => {
                    client.log(MSG_WARNING, &format!("zbazel: could not reach jdtls: {e}"))
                }
                _ => {}
            }
            let restart = matches!(
                outcome,
                jdtls_link::Outcome::NoJdtls | jdtls_link::Outcome::Failed(_)
            );
            if restart && !r.added.is_empty() {
                client.show(
                    MSG_INFO,
                    &format!(
                        "New Java projects: {}. jdtls loads new projects on start: restart it \
                         (`editor: restart language server`) to use them.",
                        r.added.join(", ")
                    ),
                );
            }
        }
        Err(_) if interrupted => client.log(
            MSG_INFO,
            "zbazel: sync paused for a Bazel command you started; it resumes afterwards",
        ),
        Err(e) => client.warn_once(&format!("Bazel sync failed: {e}. Bazel's output: {log}")),
    }
    // Ended last, so the status bar also covers updating jdtls and every
    // message about this sync precedes the end.
    if let Some(token) = &token {
        client.notify(
            "$/progress",
            json!({"token": token, "value": {"kind": "end", "message": end}}),
        );
    }
    interrupted
}

/// The sync worker: debounces triggers and runs one sync at a time.
fn worker(
    rx: mpsc::Receiver<Event>,
    client: Client,
    session: Session,
    syncer: Arc<dyn Syncer>,
    timing: Timing,
) {
    loop {
        match rx.recv() {
            Ok(Event::Trigger) => {}
            Ok(Event::Shutdown) | Err(_) => return,
        }
        loop {
            match rx.recv_timeout(timing.debounce) {
                Ok(Event::Trigger) => continue,
                Ok(Event::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
        // A sync that gave way to a user command is retried; the retry waits
        // in Bazel's queue behind that command.
        while run_sync(&client, &session, syncer.as_ref(), timing) {
            match rx.recv_timeout(timing.resume) {
                Ok(Event::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Event::Trigger) | Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }
}

fn poller(root: PathBuf, tx: Sender<Event>, stop: Arc<AtomicBool>, interval: Duration) {
    let mut last = view_signature(&root);
    while !stop.load(Ordering::Relaxed) {
        std::thread::sleep(interval);
        let now = view_signature(&root);
        if now != last {
            last = now;
            if tx.send(Event::Trigger).is_err() {
                return;
            }
        }
    }
}

/// Makes `zbazel` reachable for Zed's tasks (see `cli_link`).
fn link_cli(client: &Client) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let home = std::env::var_os("HOME").map(PathBuf::from);
    match cli_link::ensure(std::env::var_os("PATH").as_deref(), home.as_deref(), &exe) {
        cli_link::Linked::Created(link) => client.show(
            MSG_INFO,
            &format!(
                "zbazel is now on PATH as {} (a link to the extension's copy), for use in a \
                 terminal.",
                link.display()
            ),
        ),
        cli_link::Linked::Updated(link) => {
            client.log(MSG_INFO, &format!("zbazel: updated {}", link.display()))
        }
        cli_link::Linked::NotOnPath { suggested } => client.log(
            MSG_INFO,
            &format!(
                "zbazel: not linked onto PATH ({} isn't on PATH); tasks use {} directly",
                suggested.display(),
                exe.display()
            ),
        ),
        cli_link::Linked::Failed(e) => client.log(
            MSG_WARNING,
            &format!("zbazel: could not link zbazel onto PATH: {e}"),
        ),
        cli_link::Linked::AlreadyOnPath(_) | cli_link::Linked::UpToDate(_) => {}
    }
}

/// After `initialized`: watchers, project view, first sync, poller.
fn start_auto_sync(
    client: &Client,
    session: &Session,
    tx: &Sender<Event>,
    stop: &Arc<AtomicBool>,
    timing: Timing,
) {
    let Some(root) = session.root.clone() else {
        return;
    };
    if java_sync::view_state(&root) == ViewState::Missing {
        if let Err(e) = java::ensure(&root, None, false) {
            client.log(MSG_ERROR, &format!("zbazel java init: {e}"));
        }
    }
    match java_sync::view_state(&root) {
        ViewState::Ready => {
            let _ = tx.send(Event::Trigger);
        }
        ViewState::Empty if java::is_automatic(&root) => client.log(
            MSG_INFO,
            "zbazel: automatic Java project view; it grows with the Java files you open",
        ),
        ViewState::Empty => client.show(
            MSG_INFO,
            "Java: .eclipse/.bazelproject imports nothing. List directories in it, or use the \
             task \"bazel: use project view for Java: …\"; zbazel then syncs automatically.",
        ),
        ViewState::Missing => {}
    }
    let tx = tx.clone();
    let stop = stop.clone();
    std::thread::spawn(move || poller(root, tx, stop, timing.poll));
}

fn register_watchers(client: &Client) {
    let watchers: Vec<Value> = WATCHED.iter().map(|g| json!({"globPattern": g})).collect();
    client.request(
        "client/registerCapability",
        json!({"registrations": [{
            "id": "zbazel-sync-inputs",
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": {"watchers": watchers}
        }]}),
    );
}

/// Keeps `.zed/tasks.json` up to date: at startup, then (debounced) when
/// packages or project views are added or removed.
fn tasks_worker(rx: mpsc::Receiver<()>, client: Client, root: PathBuf, debounce: Duration) {
    let command = init::task_command();
    let mut first = true;
    loop {
        if !first {
            if rx.recv().is_err() {
                return;
            }
            while rx.recv_timeout(debounce).is_ok() {}
        }
        match init::ensure(&root, &command) {
            Ok(init::Ensured::Created) => client.show(
                MSG_INFO,
                "Bazel tasks are set up for this checkout (.zed/tasks.json, hidden from git): \
                 ▶ next to Java tests and main methods runs Bazel, and `task: spawn` lists \
                 build and test for every subproject.",
            ),
            Ok(init::Ensured::Updated) => client.log(MSG_INFO, "zbazel: updated .zed/tasks.json"),
            Ok(init::Ensured::NotOurs) if first => client.show(
                MSG_WARNING,
                ".zed/tasks.json wasn't written by zbazel, so it is left as it is and ▶ next to \
                 Java tests keeps running Maven/Gradle. To run Bazel there, rename or delete \
                 that file (zbazel then generates its own) or copy zbazel's tasks into it.",
            ),
            Ok(_) => {}
            Err(e) => client.log(MSG_WARNING, &format!("zbazel: .zed/tasks.json: {e}")),
        }
        first = false;
    }
}

/// Grows an automatic project view with the packages of opened Java files
/// and their direct in-repo dependencies, then triggers a sync.
fn auto_view_worker(
    rx: mpsc::Receiver<PathBuf>,
    client: Client,
    root: PathBuf,
    syncer: Arc<dyn Syncer>,
    sync_tx: Sender<Event>,
    debounce: Duration,
) {
    while let Ok(first) = rx.recv() {
        let mut files = vec![first];
        while let Ok(f) = rx.recv_timeout(debounce) {
            files.push(f);
        }
        if !java::is_automatic(&root) {
            continue;
        }
        let view = scope::read_project_view(&root, &root.join(java::VIEW_PATH))
            .map(|v| v.directories)
            .unwrap_or_default();
        let mut packages: Vec<String> = files
            .iter()
            .filter_map(|f| workspace::find_package_dir(&root, f))
            .filter_map(|d| {
                d.strip_prefix(&root)
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned())
            })
            .filter(|p| {
                !p.is_empty()
                    && !view
                        .iter()
                        .any(|d| p == d || p.starts_with(&format!("{d}/")))
            })
            .collect();
        packages.sort();
        packages.dedup();
        if packages.is_empty() {
            continue;
        }
        let mut wanted = packages.clone();
        let mut deps = syncer.java_deps(&root, &packages);
        for _ in 0..20 {
            match &deps {
                Err(e) if e == sync_yield::INTERRUPTED => {
                    std::thread::sleep(Duration::from_secs(3));
                    deps = syncer.java_deps(&root, &packages);
                }
                _ => break,
            }
        }
        match deps {
            // Main-repository packages only.
            Ok(deps) => wanted.extend(
                deps.into_iter()
                    .filter(|d| !d.contains('@') && !d.contains(':')),
            ),
            Err(e) => client.log(MSG_WARNING, &format!("zbazel: {e}")),
        }
        match java::add_to_automatic(&root, &wanted) {
            Ok(added) if !added.is_empty() => {
                client.log(
                    MSG_INFO,
                    &format!(
                        "zbazel: added to the automatic Java view: {}",
                        added.join(", ")
                    ),
                );
                let _ = sync_tx.send(Event::Trigger);
            }
            Ok(_) => {}
            Err(e) => client.log(MSG_WARNING, &format!("zbazel: automatic view: {e}")),
        }
    }
}

/// A package or project view was added or removed (the task list changes).
fn changes_structure(root: &Path, params: &Value) -> bool {
    params
        .get("changes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|c| matches!(c.get("type").and_then(Value::as_u64), Some(1 | 3)))
        .filter_map(|c| c.get("uri").and_then(Value::as_str).and_then(uri_to_path))
        .any(|p| {
            is_sync_input(root, &p)
                && p.file_name().is_some_and(|n| {
                    let n = n.to_string_lossy();
                    n == "BUILD" || n == "BUILD.bazel" || n.ends_with(".bazelproject")
                })
        })
}

fn changed_paths(params: &Value) -> Vec<PathBuf> {
    params
        .get("changes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| c.get("uri").and_then(Value::as_str).and_then(uri_to_path))
        .collect()
}

pub fn run(
    input: &mut dyn BufRead,
    output: Box<dyn Write + Send>,
    syncer: Arc<dyn Syncer>,
    timing: Timing,
) -> Result<ExitCode, String> {
    let client = Client::new(output);
    let (tx, rx) = mpsc::channel::<Event>();
    let mut rx = Some(rx);
    let mut tasks_tx: Option<Sender<()>> = None;
    let mut auto_tx: Option<Sender<PathBuf>> = None;
    let stop = Arc::new(AtomicBool::new(false));
    let mut session = Session::default();
    let mut shutdown_requested = false;

    let finish = |code: ExitCode| {
        stop.store(true, Ordering::Relaxed);
        let _ = tx.send(Event::Shutdown);
        Ok(code)
    };

    while let Some(message) = read_message(input)? {
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let id = message.get("id").cloned();
        let params = message.get("params").cloned().unwrap_or(Value::Null);
        match (method, id) {
            ("", Some(id)) => {
                // A reply to one of our requests.
                let id = id.as_str().map(str::to_string).unwrap_or(id.to_string());
                client.got_reply(&id);
            }
            ("initialize", Some(id)) => {
                session = session_from(&params);
                client.send(&json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "capabilities": {
                            // Saves of BUILD files trigger a sync when the
                            // client has no file watchers.
                            "textDocumentSync": {"openClose": true, "change": 0, "save": {"includeText": false}}
                        },
                        "serverInfo": { "name": "zbazel", "version": env!("CARGO_PKG_VERSION") }
                    }
                }));
            }
            ("initialized", _) => {
                if session.link_cli {
                    link_cli(&client);
                }
                if session.watchers && (session.auto_sync || session.manage_tasks) {
                    register_watchers(&client);
                }
                if let Some(root) = session.root.clone().filter(|_| session.manage_tasks) {
                    let (ttx, trx) = mpsc::channel();
                    tasks_tx = Some(ttx);
                    let client = client.clone();
                    let debounce = timing.debounce;
                    std::thread::spawn(move || tasks_worker(trx, client, root, debounce));
                }
                if session.auto_sync {
                    if let Some(rx) = rx.take() {
                        let (client, session, syncer) =
                            (client.clone(), session.clone(), syncer.clone());
                        std::thread::spawn(move || worker(rx, client, session, syncer, timing));
                    }
                    start_auto_sync(&client, &session, &tx, &stop, timing);
                    if let Some(root) = session.root.clone() {
                        let (atx, arx) = mpsc::channel();
                        auto_tx = Some(atx);
                        let (client, syncer, sync_tx) =
                            (client.clone(), syncer.clone(), tx.clone());
                        let debounce = timing.debounce;
                        std::thread::spawn(move || {
                            auto_view_worker(arx, client, root, syncer, sync_tx, debounce)
                        });
                    }
                }
            }
            ("workspace/didChangeWatchedFiles", _) | ("textDocument/didSave", _) => {
                let paths = if method == "textDocument/didSave" {
                    params
                        .pointer("/textDocument/uri")
                        .and_then(Value::as_str)
                        .and_then(uri_to_path)
                        .into_iter()
                        .collect()
                } else {
                    changed_paths(&params)
                };
                if let Some(root) = session.root.as_deref().filter(|_| session.auto_sync) {
                    if paths.iter().any(|p| is_sync_input(root, p)) {
                        let _ = tx.send(Event::Trigger);
                    }
                }
                if let (Some(root), Some(ttx)) = (session.root.as_deref(), &tasks_tx) {
                    if changes_structure(root, &params) {
                        let _ = ttx.send(());
                    }
                }
            }
            ("textDocument/didOpen", _) => {
                let file = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .and_then(uri_to_path);
                if let (Some(file), Some(atx), Some(root)) = (file, &auto_tx, &session.root) {
                    let rel_ok = file
                        .strip_prefix(root)
                        .is_ok_and(|r| !r.to_string_lossy().starts_with("bazel-"));
                    if rel_ok && file.extension().is_some_and(|e| e == "java") {
                        let _ = atx.send(file);
                    }
                }
            }
            ("shutdown", Some(id)) => {
                shutdown_requested = true;
                client.send(&json!({"jsonrpc": "2.0", "id": id, "result": null}));
            }
            ("exit", _) => {
                return finish(if shutdown_requested {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                })
            }
            // Requests we don't implement get a proper error; notifications are ignored.
            (_, Some(id)) => client.send(&json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("method not found: {method}") }
            })),
            _ => {}
        }
    }
    finish(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn frame(v: Value) -> String {
        let body = v.to_string();
        format!("Content-Length: {}\r\n\r\n{body}", body.len())
    }

    fn messages(raw: &[u8]) -> Vec<Value> {
        let mut input = std::io::Cursor::new(raw.to_vec());
        let mut out = Vec::new();
        while let Ok(Some(v)) = read_message(&mut input) {
            out.push(v);
        }
        out
    }

    #[derive(Clone, Default)]
    struct Buffer(Arc<Mutex<Vec<u8>>>);

    impl Write for Buffer {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(data);
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Buffer {
        fn messages(&self) -> Vec<Value> {
            messages(&self.0.lock().unwrap())
        }
        fn wait_for(&self, what: &str, pred: impl Fn(&[Value]) -> bool) -> Vec<Value> {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let m = self.messages();
                if pred(&m) {
                    return m;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for {what}: {m:#?}"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    #[derive(Default)]
    struct FakeSyncer {
        calls: AtomicUsize,
        queried: Mutex<Vec<String>>,
        /// The first sync gives way to a user command.
        interrupt_first: bool,
    }

    impl Syncer for FakeSyncer {
        fn sync(&self, _root: &Path, progress: &dyn Fn(&str)) -> Result<SyncReport, String> {
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            progress("analyzing the project view");
            if self.interrupt_first && n == 1 {
                return Err(sync_yield::INTERRUPTED.to_string());
            }
            Ok(SyncReport {
                targets: 3,
                projects: 2,
                written: 2,
                added: if n == 1 {
                    vec!["platform".into()]
                } else {
                    vec![]
                },
                project_dirs: vec![PathBuf::from("/nonexistent/platform")],
                build_ok: true,
                ..Default::default()
            })
        }

        fn java_deps(&self, _root: &Path, packages: &[String]) -> Result<Vec<String>, String> {
            self.queried
                .lock()
                .unwrap()
                .extend(packages.iter().cloned());
            Ok(vec!["platform".into(), "@@maven//".into()])
        }
    }

    fn fast() -> Timing {
        Timing {
            debounce: Duration::from_millis(100),
            poll: Duration::from_millis(50),
            reply: Duration::from_millis(50),
            resume: Duration::from_millis(100),
        }
    }

    fn workspace(name: &str, view: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("zbazel-lsp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join(".eclipse")).unwrap();
        std::fs::write(root.join("MODULE.bazel"), "").unwrap();
        std::fs::write(root.join(java::VIEW_PATH), view).unwrap();
        root
    }

    struct Server {
        input: std::io::PipeWriter,
        out: Buffer,
        syncer: Arc<FakeSyncer>,
        thread: std::thread::JoinHandle<ExitCode>,
    }

    impl Server {
        fn start() -> Self {
            Self::with(FakeSyncer::default())
        }
        fn with(fake: FakeSyncer) -> Self {
            let (reader, input) = std::io::pipe().unwrap();
            let out = Buffer::default();
            let syncer = Arc::new(fake);
            let (o, s) = (out.clone(), syncer.clone());
            let thread = std::thread::spawn(move || {
                run(&mut BufReader::new(reader), Box::new(o), s, fast()).unwrap()
            });
            Self {
                input,
                out,
                syncer,
                thread,
            }
        }
        fn send(&mut self, v: Value) {
            self.input.write_all(frame(v).as_bytes()).unwrap();
        }
        fn initialize(&mut self, root: &Path) {
            let uri = format!("file://{}", root.display());
            self.send(
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                    "rootUri": uri,
                    "capabilities": {
                        "window": {"workDoneProgress": true},
                        "workspace": {"didChangeWatchedFiles": {"dynamicRegistration": true}}
                    }
                }}),
            );
            self.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
        }
        fn calls(&self) -> usize {
            self.syncer.calls.load(Ordering::SeqCst)
        }
        fn stop(mut self) -> (ExitCode, Vec<Value>) {
            self.send(json!({"jsonrpc":"2.0","id":99,"method":"shutdown"}));
            self.send(json!({"jsonrpc":"2.0","method":"exit"}));
            let code = self.thread.join().unwrap();
            (code, self.out.messages())
        }
    }

    fn methods(m: &[Value], name: &str) -> Vec<Value> {
        m.iter().filter(|v| v["method"] == name).cloned().collect()
    }

    fn progress_ends(m: &[Value]) -> usize {
        methods(m, "$/progress")
            .iter()
            .filter(|v| v["params"]["value"]["kind"] == "end")
            .count()
    }

    #[test]
    fn handshake_and_shutdown_without_workspace() {
        let mut server = Server::start();
        server.send(
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
        );
        server.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
        server.send(json!({"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{}}));
        let calls = server.calls();
        let (code, replies) = server.stop();
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(calls, 0);
        assert_eq!(replies.len(), 3, "{replies:#?}");
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "zbazel");
        assert_eq!(replies[1]["error"]["code"], -32601);
        assert!(replies[2]["result"].is_null());
    }

    #[test]
    fn exit_without_shutdown_is_an_error_code() {
        let mut input =
            std::io::Cursor::new(frame(json!({"jsonrpc":"2.0","method":"exit"})).into_bytes());
        let code = run(
            &mut input,
            Box::new(Buffer::default()),
            Arc::new(FakeSyncer::default()),
            fast(),
        )
        .unwrap();
        assert_eq!(code, ExitCode::from(1));
    }

    #[test]
    fn syncs_on_startup_and_on_build_file_changes() {
        let root = workspace("auto", "directories:\n  a\n");
        let mut server = Server::start();
        server.initialize(&root);

        // Startup sync, with progress and a note about the new project.
        let m = server
            .out
            .wait_for("startup sync", |m| progress_ends(m) == 1);
        assert_eq!(server.calls(), 1);
        let register = methods(&m, "client/registerCapability");
        let watchers = &register[0]["params"]["registrations"][0]["registerOptions"]["watchers"];
        assert!(
            watchers.to_string().contains("**/BUILD.bazel"),
            "{watchers}"
        );
        let progress = methods(&m, "$/progress");
        assert_eq!(progress[0]["params"]["value"]["kind"], "begin");
        assert_eq!(
            progress.last().unwrap()["params"]["value"]["message"],
            "2 Java projects from 3 targets (2 updated)"
        );
        let shown = methods(&m, "window/showMessage");
        assert!(
            shown.iter().any(|v| v["params"]["message"]
                .to_string()
                .contains("New Java projects: platform")),
            "{shown:#?}"
        );

        // A burst of BUILD changes gives one sync; other files none.
        let uri = |p: &str| format!("file://{}/{p}", root.display());
        for _ in 0..3 {
            server.send(
                json!({"jsonrpc":"2.0","method":"workspace/didChangeWatchedFiles","params":{
                "changes":[{"uri": uri("a/BUILD.bazel"), "type": 2}]}}),
            );
        }
        server.send(json!({"jsonrpc":"2.0","method":"workspace/didChangeWatchedFiles","params":{
            "changes":[{"uri": uri("a/Foo.java"), "type": 2}, {"uri": uri("bazel-out/x/BUILD"), "type": 1}]}}));
        server
            .out
            .wait_for("second sync", |m| progress_ends(m) == 2);

        // Changing the project view (polled) gives another.
        std::thread::sleep(Duration::from_millis(20)); // distinct mtime
        std::fs::write(root.join(java::VIEW_PATH), "directories:\n  a\n  b\n").unwrap();
        server.out.wait_for("view sync", |m| progress_ends(m) == 3);

        // A save of a .bzl file (clients without watchers).
        server.send(
            json!({"jsonrpc":"2.0","method":"textDocument/didSave","params":{
            "textDocument":{"uri": uri("tools/defs.bzl")}}}),
        );
        server.out.wait_for("save sync", |m| progress_ends(m) == 4);

        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(server.calls(), 4);
        let (code, _) = server.stop();
        assert_eq!(code, ExitCode::SUCCESS);
    }

    #[test]
    fn automatic_view_grows_with_opened_java_files() {
        // Two team views and no personal one: nothing to choose automatically.
        let root = std::env::temp_dir().join(format!("zbazel-lsp-autoview-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for d in [
            "services/orders/src/main/java/com/acme",
            "platform",
            "tools",
        ] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        std::fs::write(root.join("MODULE.bazel"), "").unwrap();
        std::fs::write(root.join("services/orders/BUILD.bazel"), "").unwrap();
        std::fs::write(root.join("platform/BUILD.bazel"), "").unwrap();
        std::fs::write(root.join("tools/a.bazelproject"), "directories:\n  a\n").unwrap();
        std::fs::write(root.join("tools/b.bazelproject"), "directories:\n  b\n").unwrap();

        let mut server = Server::start();
        server.initialize(&root);
        server.out.wait_for("registration", |m| {
            !methods(m, "client/registerCapability").is_empty()
        });
        assert!(java::is_automatic(&root));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(
            server.calls(),
            0,
            "empty automatic view: nothing to sync yet"
        );

        let file = root.join("services/orders/src/main/java/com/acme/OrderService.java");
        std::fs::write(&file, "package com.acme;").unwrap();
        for f in [&file, &root.join("services/orders/BUILD.bazel")] {
            server.send(json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
                "textDocument": {"uri": format!("file://{}", f.display()), "languageId": "java", "version": 1, "text": ""}}}));
        }
        server.out.wait_for("sync", |m| progress_ends(m) >= 1);
        assert_eq!(*server.syncer.queried.lock().unwrap(), ["services/orders"]);
        let view = scope::read_project_view(&root, &root.join(java::VIEW_PATH)).unwrap();
        assert_eq!(view.directories, ["platform", "services/orders"]);

        // A file in a package that is already covered changes nothing.
        let platform_file = root.join("platform/Money.java");
        std::fs::write(&platform_file, "").unwrap();
        server.send(json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{
            "textDocument": {"uri": format!("file://{}", platform_file.display()), "languageId": "java", "version": 1, "text": ""}}}));
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(server.syncer.queried.lock().unwrap().len(), 1);
        assert_eq!(server.stop().0, ExitCode::SUCCESS);
    }

    #[test]
    fn a_sync_that_gave_way_resumes_without_a_warning() {
        let root = workspace("resume", "directories:\n  a\n");
        let mut server = Server::with(FakeSyncer {
            interrupt_first: true,
            ..Default::default()
        });
        server.initialize(&root);
        let m = server
            .out
            .wait_for("resumed sync", |m| progress_ends(m) >= 2);
        let ends: Vec<String> = methods(&m, "$/progress")
            .iter()
            .filter(|v| v["params"]["value"]["kind"] == "end")
            .map(|v| {
                v["params"]["value"]["message"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect();
        assert_eq!(ends[0], "paused for your Bazel command; resumes after it");
        assert_eq!(ends[1], "2 Java projects from 3 targets (2 updated)");
        assert!(
            !methods(&m, "window/showMessage")
                .iter()
                .any(|v| v["params"]["message"].to_string().contains("failed")),
            "an interrupted sync must not warn"
        );
        assert_eq!(server.calls(), 2);
        assert_eq!(server.stop().0, ExitCode::SUCCESS);
    }

    #[test]
    fn keeps_zed_tasks_up_to_date() {
        let root = workspace("tasks", "directories:\n  a\n");
        std::fs::create_dir_all(root.join("services/orders")).unwrap();
        std::fs::write(root.join("services/orders/BUILD.bazel"), "").unwrap();
        let mut server = Server::start();
        server.initialize(&root);
        let tasks = root.join(".zed/tasks.json");
        server.out.wait_for("tasks message", |m| {
            methods(m, "window/showMessage").iter().any(|v| {
                v["params"]["message"]
                    .to_string()
                    .contains("Bazel tasks are set up")
            })
        });
        let content = std::fs::read_to_string(&tasks).unwrap();
        assert!(content.contains("bazel build: //services/orders/..."));
        assert!(content.contains("\"java-test-method\""));

        // A new package: the task list is refreshed.
        std::fs::create_dir_all(root.join("services/billing")).unwrap();
        std::fs::write(root.join("services/billing/BUILD"), "").unwrap();
        server.send(json!({"jsonrpc":"2.0","method":"workspace/didChangeWatchedFiles","params":{
            "changes":[{"uri": format!("file://{}/services/billing/BUILD", root.display()), "type": 1}]}}));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !std::fs::read_to_string(&tasks)
            .unwrap()
            .contains("//services/billing/...")
        {
            assert!(Instant::now() < deadline, "tasks.json not refreshed");
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(server.stop().0, ExitCode::SUCCESS);
    }

    #[test]
    fn placeholder_view_asks_for_a_choice_and_does_not_sync() {
        let root = workspace("empty", "# choose a view\n");
        let mut server = Server::start();
        server.initialize(&root);
        let m = server
            .out
            .wait_for("message", |m| !methods(m, "window/showMessage").is_empty());
        assert!(methods(&m, "window/showMessage")[0]["params"]["message"]
            .to_string()
            .contains("use project view for Java"));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(server.calls(), 0);
        assert_eq!(server.stop().0, ExitCode::SUCCESS);
    }

    #[test]
    fn auto_sync_can_be_turned_off() {
        let root = workspace("off", "directories:\n  a\n");
        let mut server = Server::start();
        server.send(
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "rootUri": format!("file://{}", root.display()),
                "initializationOptions": {"java": {"auto_sync": false}},
                "capabilities": {}
            }}),
        );
        server.send(json!({"jsonrpc":"2.0","method":"initialized","params":{}}));
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(server.calls(), 0);
        assert_eq!(server.stop().0, ExitCode::SUCCESS);
    }

    #[test]
    fn uris_and_inputs() {
        assert_eq!(
            uri_to_path("file:///a%20b/BUILD").unwrap(),
            PathBuf::from("/a b/BUILD")
        );
        let root = Path::new("/r");
        assert!(is_sync_input(root, Path::new("/r/x/BUILD")));
        assert!(is_sync_input(root, Path::new("/r/MODULE.bazel")));
        assert!(is_sync_input(
            root,
            Path::new("/r/tools/ide/x.bazelproject")
        ));
        assert!(!is_sync_input(root, Path::new("/r/x/Foo.java")));
        assert!(!is_sync_input(root, Path::new("/r/bazel-r/x/BUILD")));
        assert!(!is_sync_input(
            root,
            Path::new("/r/.eclipse/zbazel/BUILD.bazel")
        ));
        assert!(!is_sync_input(root, Path::new("/elsewhere/BUILD")));
    }
}
