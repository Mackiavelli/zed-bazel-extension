//! End-to-end tests of the zbazel binary against a fake `bazel` script that
//! records its arguments and answers `bazel query` from a fixture table.

#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

const FAKE_BAZEL: &str = r#"#!/bin/sh
dir=$(dirname "$0")
printf '%s\n' "$(pwd)" >> "$dir/cwd.log"
for a in "$@"; do printf '%s\037' "$a" >> "$dir/args.log"; done
printf '\n' >> "$dir/args.log"
if [ "$1" = "query" ]; then
  # Pass the expression via the environment: `awk -v` would unescape
  # backslashes (gawk turns \. into .), corrupting regex-bearing queries.
  QUERY_EXPR="$3" awk -F '\t' '$1 == ENVIRON["QUERY_EXPR"] { print $2 }' "$dir/responses.tsv"
fi
exit 0
"#;

struct Fixture {
    root: PathBuf,
    bin: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let base = std::env::temp_dir().join(format!("zbazel-test-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let root = base.join("repo");
        let bin = base.join("bin");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&bin).unwrap();
        fs::write(root.join("MODULE.bazel"), "module(name = \"repo\")\n").unwrap();
        let fake = bin.join("bazel");
        fs::write(&fake, FAKE_BAZEL).unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(bin.join("responses.tsv"), "").unwrap();
        Self { root, bin }
    }

    fn file(&self, rel: &str, content: &str) -> PathBuf {
        let path = self.root.join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        path
    }

    fn respond(&self, expr: &str, labels: &[&str]) {
        let mut table = fs::read_to_string(self.bin.join("responses.tsv")).unwrap();
        for label in labels {
            table.push_str(&format!("{expr}\t{label}\n"));
        }
        fs::write(self.bin.join("responses.tsv"), table).unwrap();
    }

    fn zbazel(&self, args: &[&str]) -> Output {
        self.zbazel_with_input(args, "")
    }

    /// Runs zbazel with `input` on stdin (for the built-in picker).
    fn zbazel_with_input(&self, args: &[&str], input: &str) -> Output {
        use std::io::Write;
        let mut child = Command::new(env!("CARGO_BIN_EXE_zbazel"))
            .args(args)
            .current_dir(&self.root)
            .env("ZBAZEL_BAZEL", self.bin.join("bazel"))
            .env("ZBAZEL_PICKER", "builtin")
            .env("XDG_CACHE_HOME", self.bin.join("cache"))
            .env_remove("ZBAZEL_FILTER_STYLE")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    /// Every Bazel invocation, as argument vectors.
    fn calls(&self) -> Vec<Vec<String>> {
        fs::read_to_string(self.bin.join("args.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| {
                l.split('\u{1f}')
                    .filter(|a| !a.is_empty())
                    .map(String::from)
                    .collect()
            })
            .collect()
    }

    fn cwds(&self) -> Vec<PathBuf> {
        fs::read_to_string(self.bin.join("cwd.log"))
            .unwrap_or_default()
            .lines()
            .map(PathBuf::from)
            .collect()
    }
}

fn s(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn assert_ok(out: &Output) {
    assert!(
        out.status.success(),
        "zbazel failed: {}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn test_method_in_maven_style_project() {
    let fx = Fixture::new();
    fx.file("services/orders/BUILD.bazel", "");
    let file = fx.file("services/orders/src/test/java/com/acme/OrderTest.java", "");
    fx.respond(
        "tests(same_pkg_direct_rdeps(\"//services/orders:src/test/java/com/acme/OrderTest.java\"))",
        &["//services/orders:OrderTest"],
    );

    let out = fx.zbazel(&[
        "test",
        "--file",
        s(&file),
        "--java-package",
        "com.acme",
        "--outer-class",
        "",
        "--class",
        "OrderTest",
        "--method",
        "createsOrder",
    ]);
    assert_ok(&out);

    let calls = fx.calls();
    assert_eq!(calls.len(), 2, "{calls:?}");
    assert_eq!(calls[0][0], "query");
    assert_eq!(
        calls[1],
        [
            "test",
            r"--test_filter=^com\.acme\.OrderTest#createsOrder\b",
            "--",
            "//services/orders:OrderTest"
        ]
    );
    // Bazel always runs from the workspace root (same server and output base as the CLI).
    assert!(
        fx.cwds().iter().all(|c| c.ends_with("repo")),
        "{:?}",
        fx.cwds()
    );
}

#[test]
fn nested_test_class_uses_binary_name() {
    let fx = Fixture::new();
    fx.file("lib/BUILD", "");
    let file = fx.file("lib/src/test/java/a/FooTest.java", "");
    fx.respond(
        "tests(same_pkg_direct_rdeps(\"//lib:src/test/java/a/FooTest.java\"))",
        &["//lib:tests"],
    );

    let out = fx.zbazel(&[
        "test",
        "--file",
        s(&file),
        "--java-package",
        "a",
        "--outer-class",
        "FooTest",
        "--class",
        "WhenEmpty",
        "--filter-style",
        "plain",
    ]);
    assert_ok(&out);
    assert_eq!(
        fx.calls()[1],
        [
            "test",
            "--test_filter=a.FooTest$WhenEmpty",
            "--",
            "//lib:tests"
        ]
    );
}

#[test]
fn falls_back_to_package_rdeps_for_test_helpers() {
    let fx = Fixture::new();
    fx.file("lib/BUILD.bazel", "");
    let file = fx.file("lib/src/test/java/a/Helper.java", "");
    fx.respond(
        "tests(rdeps(//lib:*, \"//lib:src/test/java/a/Helper.java\"))",
        &["//lib:AllTests", "//lib:OtherTest"],
    );

    let out = fx.zbazel(&["test", "--file", s(&file)]);
    assert_ok(&out);
    let calls = fx.calls();
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[2],
        ["test", "--", "//lib:AllTests", "//lib:OtherTest"]
    );
}

#[test]
fn target_from_build_file_runnable() {
    let fx = Fixture::new();
    let build = fx.file("services/orders/BUILD.bazel", "");
    let out = fx.zbazel(&["test", "--file", s(&build), "--target", ":OrderTest"]);
    assert_ok(&out);
    assert_eq!(fx.calls(), [["test", "--", "//services/orders:OrderTest"]]);
}

#[test]
fn root_package_label() {
    let fx = Fixture::new();
    let build = fx.file("BUILD.bazel", "");
    let out = fx.zbazel(&["build", "--file", s(&build), "--target", ":all_things"]);
    assert_ok(&out);
    assert_eq!(fx.calls(), [["build", "--", "//:all_things"]]);
}

#[test]
fn whole_package_and_extra_flags() {
    let fx = Fixture::new();
    fx.file("svc/BUILD", "");
    let file = fx.file("svc/src/main/java/a/App.java", "");
    let out = fx.zbazel(&[
        "build",
        "--file",
        s(&file),
        "--whole-package",
        "--",
        "--config=dev",
        "-k",
    ]);
    assert_ok(&out);
    assert_eq!(
        fx.calls(),
        [["build", "--config=dev", "-k", "--", "//svc:all"]]
    );
}

#[test]
fn run_main_class_prefers_matching_binary() {
    let fx = Fixture::new();
    fx.file("svc/BUILD", "");
    let file = fx.file("svc/src/main/java/com/acme/App.java", "");
    fx.respond(
        r#"kind(".*_binary rule", attr(main_class, "^com\.acme\.App$", //svc:*))"#,
        &["//svc:server"],
    );
    let out = fx.zbazel(&[
        "run",
        "--file",
        s(&file),
        "--java-package",
        "com.acme",
        "--class",
        "App",
    ]);
    assert_ok(&out);
    assert_eq!(fx.calls()[1], ["run", "--", "//svc:server"]);
}

#[test]
fn run_refuses_ambiguous_binaries() {
    let fx = Fixture::new();
    fx.file("svc/BUILD", "");
    let file = fx.file("svc/src/main/java/App.java", "");
    fx.respond(
        r#"kind(".*_binary rule", rdeps(//svc:*, "//svc:src/main/java/App.java"))"#,
        &["//svc:a", "//svc:b"],
    );
    let out = fx.zbazel(&["run", "--file", s(&file)]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("several binaries"));
}

#[test]
fn no_owning_target_is_a_clear_error() {
    let fx = Fixture::new();
    fx.file("svc/BUILD", "");
    let file = fx.file("svc/Orphan.java", "");
    let out = fx.zbazel(&["test", "--file", s(&file)]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("no test target found for //svc:Orphan.java")
    );
}

#[test]
fn outside_workspace_is_a_clear_error() {
    let dir = std::env::temp_dir().join(format!("zbazel-nows-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_zbazel"))
        .args(["build", "--file", s(&dir.join("x.java")), "--dry-run"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("no Bazel workspace"));
}

#[test]
fn dry_run_prints_command() {
    let fx = Fixture::new();
    let build = fx.file("a/BUILD", "");
    let out = fx.zbazel(&[
        "test",
        "--file",
        s(&build),
        "--target",
        ":t",
        "--class",
        "T",
        "--method",
        "m",
        "--dry-run",
    ]);
    assert_ok(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(r"'--test_filter=^T#m\b' -- //a:t"),
        "{stdout}"
    );
    assert!(fx.calls().is_empty());
}

#[test]
fn init_writes_tasks_and_protects_existing() {
    let fx = Fixture::new();
    let out = fx.zbazel(&["init"]);
    assert_ok(&out);
    let tasks = fs::read_to_string(fx.root.join(".zed/tasks.json")).unwrap();
    assert!(tasks.contains("\"java-test-method\""));

    let again = fx.zbazel(&["init"]);
    assert_eq!(again.status.code(), Some(1));

    let forced = fx.zbazel(&["init", "--force"]);
    assert_ok(&forced);
    assert!(fx.root.join(".zed/tasks.json.bak").exists());
}

/// Exactly the argument vector Zed produces for the generated
/// "test method" task on a non-nested class (empty optional args dropped).
#[test]
fn zed_style_arguments_for_test_method() {
    let fx = Fixture::new();
    fx.file("svc/BUILD.bazel", "");
    let file = fx.file("svc/src/test/java/com/acme/OrderTest.java", "");
    fx.respond(
        "tests(same_pkg_direct_rdeps(\"//svc:src/test/java/com/acme/OrderTest.java\"))",
        &["//svc:OrderTest"],
    );
    let file_arg = format!("--file={}", s(&file));
    let out = fx.zbazel(&[
        "test",
        &file_arg,
        "--java-package=com.acme",
        "--outer-class=",
        "--class=OrderTest",
        "--method=createsOrder",
    ]);
    assert_ok(&out);
    assert_eq!(
        fx.calls()[1],
        [
            "test",
            r"--test_filter=^com\.acme\.OrderTest#createsOrder\b",
            "--",
            "//svc:OrderTest"
        ]
    );
}

#[test]
fn whole_repository_scope() {
    let fx = Fixture::new();
    let out = fx.zbazel(&["build", "--scope=//..."]);
    assert_ok(&out);
    assert_eq!(fx.calls(), [["build", "--", "//..."]]);
}

#[test]
fn current_project_recursive() {
    let fx = Fixture::new();
    fx.file("services/orders/BUILD.bazel", "");
    let file = fx.file("services/orders/src/main/java/a/App.java", "");
    let out = fx.zbazel(&["test", &format!("--file={}", s(&file)), "--recursive"]);
    assert_ok(&out);
    assert_eq!(fx.calls(), [["test", "--", "//services/orders/..."]]);
}

#[test]
fn project_view_scope() {
    let fx = Fixture::new();
    fx.file(
        "tools/ij/orders.bazelproject",
        "directories:\n  services/orders\n  -services/orders/legacy\n",
    );
    let out = fx.zbazel(&["test", "--scope=view:tools/ij/orders.bazelproject"]);
    assert_ok(&out);
    assert_eq!(
        fx.calls(),
        [[
            "test",
            "--",
            "//services/orders/...",
            "-//services/orders/legacy/..."
        ]]
    );
}

#[test]
fn pick_then_reuse_last_choice() {
    let fx = Fixture::new();
    fx.file("services/orders/BUILD.bazel", "");
    fx.file("services/billing/BUILD.bazel", "");
    fx.file("platform/BUILD.bazel", "");

    // Filter for "billing", then take the first (only) entry.
    let out = fx.zbazel_with_input(&["pick", "build", "--", "--config=dev"], "billing\n1\n");
    assert_ok(&out);
    let shown = String::from_utf8_lossy(&out.stderr);
    assert!(shown.contains("1) //services/billing/..."), "{shown}");
    assert_eq!(
        fx.calls(),
        [["build", "--config=dev", "--", "//services/billing/..."]]
    );

    // "Rebuild last" reuses it, also for test.
    let out = fx.zbazel(&["test", "--last"]);
    assert_ok(&out);
    assert_eq!(fx.calls()[1], ["test", "--", "//services/billing/..."]);
}

#[test]
fn pick_nothing_runs_nothing() {
    let fx = Fixture::new();
    fx.file("a/BUILD", "");
    let out = fx.zbazel_with_input(&["pick", "test"], "\n");
    assert_ok(&out);
    assert!(fx.calls().is_empty());
}

#[test]
fn last_without_previous_choice_explains() {
    let fx = Fixture::new();
    let out = fx.zbazel(&["build", "--last"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("zbazel pick build"));
}

#[test]
fn run_rejects_scopes() {
    let fx = Fixture::new();
    let out = fx.zbazel(&["run", "--scope=//..."]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("single target"));
}

/// Parses the generated JSON-with-comments `.zed/tasks.json`.
fn generated_tasks(fx: &Fixture) -> Vec<serde_json::Value> {
    let text = fs::read_to_string(fx.root.join(".zed/tasks.json")).unwrap();
    let json: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join("\n");
    serde_json::from_str::<serde_json::Value>(&json)
        .unwrap()
        .as_array()
        .unwrap()
        .clone()
}

fn labels(tasks: &[serde_json::Value]) -> Vec<String> {
    tasks
        .iter()
        .map(|t| t["label"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn init_lists_subprojects_as_tasks() {
    let fx = Fixture::new();
    fx.file("services/orders/BUILD.bazel", "");
    fx.file("services/billing/BUILD.bazel", "");
    fx.file("platform/BUILD", "");
    fx.file(
        "tools/ij/orders.bazelproject",
        "directories:\n  services/orders\n",
    );
    assert_ok(&fx.zbazel(&["init"]));

    let tasks = generated_tasks(&fx);
    let labels = labels(&tasks);
    for expected in [
        "bazel build: //services/orders/...",
        "bazel test: //services/orders/...",
        "bazel build: //services/...",
        "bazel build: //platform/...",
        "bazel build: view: tools/ij/orders.bazelproject",
        "bazel: build whole repository (//...)",
        "bazel: refresh subproject list",
        "bazel: use project view for Java: tools/ij/orders.bazelproject",
    ] {
        assert!(
            labels.contains(&expected.to_string()),
            "missing {expected}: {labels:?}"
        );
    }
    let orders = tasks
        .iter()
        .find(|t| t["label"] == "bazel test: //services/orders/...")
        .unwrap();
    assert_eq!(
        orders["args"],
        serde_json::json!(["test", "--scope=//services/orders/...", "--remember"])
    );
}

#[test]
fn subproject_task_becomes_last_choice() {
    let fx = Fixture::new();
    // What the "bazel build: //services/orders/..." task runs:
    assert_ok(&fx.zbazel(&["build", "--scope=//services/orders/...", "--remember"]));
    assert_ok(&fx.zbazel(&["test", "--last"]));
    assert_eq!(
        fx.calls(),
        [
            ["build", "--", "//services/orders/..."],
            ["test", "--", "//services/orders/..."]
        ]
    );
}

#[test]
fn refresh_picks_up_new_subprojects_but_never_overwrites_foreign_files() {
    let fx = Fixture::new();
    fx.file("a/BUILD", "");
    assert_ok(&fx.zbazel(&["init"]));
    fx.file("b/BUILD", "");
    assert_ok(&fx.zbazel(&["init", "--refresh"]));
    assert!(labels(&generated_tasks(&fx)).contains(&"bazel build: //b/...".to_string()));

    // A hand-written tasks.json is left alone.
    fs::write(fx.root.join(".zed/tasks.json"), "[]\n").unwrap();
    let out = fx.zbazel(&["init", "--refresh"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("not generated by zbazel"));
    assert_eq!(
        fs::read_to_string(fx.root.join(".zed/tasks.json")).unwrap(),
        "[]\n"
    );
}

#[test]
fn java_init_imports_the_only_team_view() {
    let fx = Fixture::new();
    fx.file(
        "tools/ide/orders.bazelproject",
        "directories:\n  services/orders\n",
    );
    assert_ok(&fx.zbazel(&["java", "init"]));
    let view = fs::read_to_string(fx.root.join(".eclipse/.bazelproject")).unwrap();
    assert!(
        view.contains("\nimport tools/ide/orders.bazelproject\n"),
        "{view}"
    );
    // Running it again (as the extension does on every jdtls start) keeps it.
    assert_ok(&fx.zbazel(&["java", "init", "--quiet"]));
    assert_eq!(
        fs::read_to_string(fx.root.join(".eclipse/.bazelproject")).unwrap(),
        view
    );
}
