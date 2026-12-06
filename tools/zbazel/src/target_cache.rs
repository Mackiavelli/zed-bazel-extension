//! The file → target map that makes ▶ fast.
//!
//! Every sync knows each Java target's sources and dependencies (from the
//! aspect), so it writes them to `.eclipse/zbazel/targets.json`. `zbazel
//! build|test|run --file` looks the file up there instead of running
//! `bazel query`, which costs a Bazel invocation per click and waits for the
//! Bazel lock while another command runs.
//!
//! An entry is only trusted while the package's BUILD file is unchanged since
//! the sync (its modification time is recorded). Otherwise, and for files the
//! sync didn't cover, the caller falls back to `bazel query`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde_json::{json, Value};

use crate::java_sync::JavaTarget;

pub const CACHE_FILE: &str = ".eclipse/zbazel/targets.json";
const VERSION: u64 = 1;

/// `@@//pkg:name` → `//pkg:name` (what users see and type).
fn short_label(label: &str) -> String {
    label
        .strip_prefix("@@//")
        .or_else(|| label.strip_prefix("@//"))
        .map(|rest| format!("//{rest}"))
        .unwrap_or_else(|| label.to_string())
}

/// Modification time (ns since the epoch) of the package's BUILD file.
fn build_file_mtime(root: &Path, package: &str) -> Option<u64> {
    let dir = root.join(package);
    ["BUILD.bazel", "BUILD"].iter().find_map(|name| {
        std::fs::metadata(dir.join(name))
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as u64)
    })
}

fn target_json(t: &JavaTarget) -> Value {
    let labels = |v: &[String]| v.iter().map(|l| short_label(l)).collect::<Vec<_>>();
    json!({
        "label": short_label(&t.label),
        "kind": t.kind,
        "srcs": t.srcs,
        "deps": labels(&t.deps),
        "exports": labels(&t.exports),
        "runtime_deps": labels(&t.runtime_deps),
        "main_class": t.main_class,
    })
}

/// Writes the cache for the main-repository targets of a sync. With
/// `keep_others`, packages of the previous cache that this sync didn't
/// produce are kept (a failed analysis yields no targets for them).
pub fn write(root: &Path, targets: &[JavaTarget], keep_others: bool) -> Result<(), String> {
    let mut packages: BTreeMap<String, Vec<&JavaTarget>> = BTreeMap::new();
    for t in targets.iter().filter(|t| t.workspace_root.is_empty()) {
        packages.entry(t.package.clone()).or_default().push(t);
    }
    let mut out = serde_json::Map::new();
    if keep_others {
        if let Some(Value::Object(old)) = read(root).and_then(|v| v.get("packages").cloned()) {
            for (pkg, entry) in old {
                if !packages.contains_key(&pkg) {
                    out.insert(pkg, entry);
                }
            }
        }
    }
    for (pkg, list) in packages {
        let Some(mtime) = build_file_mtime(root, &pkg) else {
            continue;
        };
        out.insert(
            pkg,
            json!({
                "build_mtime": mtime,
                "targets": list.iter().map(|t| target_json(t)).collect::<Vec<_>>(),
            }),
        );
    }
    let content = json!({"version": VERSION, "packages": out}).to_string();
    let path = root.join(CACHE_FILE);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    // Write then rename, so a concurrent ▶ never reads half a file.
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, content).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))
}

fn read(root: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(root.join(CACHE_FILE)).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    (v.get("version").and_then(Value::as_u64) == Some(VERSION)).then_some(v)
}

/// What a ▶ wants to run for a file.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Want {
    Build,
    Test,
    /// A binary; with the main class's binary name if known.
    Run,
}

struct Target {
    label: String,
    kind: String,
    srcs: Vec<String>,
    edges: Vec<String>,
    main_class: Option<String>,
}

fn targets_of(entry: &Value) -> Vec<Target> {
    let strings = |v: &Value, k: &str| -> Vec<String> {
        v.get(k)
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default()
    };
    entry
        .get("targets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|t| {
            let mut edges = strings(t, "deps");
            edges.extend(strings(t, "exports"));
            edges.extend(strings(t, "runtime_deps"));
            Target {
                label: t
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                kind: t
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                srcs: strings(t, "srcs"),
                edges,
                main_class: t
                    .get("main_class")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            }
        })
        .collect()
}

/// Targets of the package that reach one of `owners` through dependencies
/// inside the package (like `rdeps(//pkg:*, file)`), owners included.
fn reaching(targets: &[Target], owners: &BTreeSet<&str>) -> BTreeSet<String> {
    let mut reach: BTreeSet<String> = owners.iter().map(|s| s.to_string()).collect();
    loop {
        let before = reach.len();
        for t in targets {
            if !reach.contains(&t.label) && t.edges.iter().any(|e| reach.contains(e)) {
                reach.insert(t.label.clone());
            }
        }
        if reach.len() == before {
            return reach;
        }
    }
}

/// Targets for a ▶ on `file` (workspace-relative path) in `package`, or
/// `None` if the cache can't answer (then use `bazel query`).
pub fn lookup(
    root: &Path,
    package: &str,
    file: &str,
    want: Want,
    main_class: Option<&str>,
) -> Option<Vec<String>> {
    let cache = read(root)?;
    let entry = cache.get("packages")?.get(package)?;
    let recorded = entry.get("build_mtime").and_then(Value::as_u64)?;
    if build_file_mtime(root, package)? != recorded {
        return None; // BUILD file changed since the sync
    }
    let targets = targets_of(entry);
    let owners: BTreeSet<&str> = targets
        .iter()
        .filter(|t| t.srcs.iter().any(|s| s == file))
        .map(|t| t.label.as_str())
        .collect();
    if owners.is_empty() {
        return None; // e.g. a new file the sync hasn't seen
    }
    let is_test = |t: &Target| t.kind.ends_with("_test");
    let is_binary = |t: &Target| t.main_class.is_some() || t.kind.ends_with("_binary");
    let found: Vec<String> = match want {
        Want::Build => owners.iter().map(|s| s.to_string()).collect(),
        Want::Test => {
            let direct: Vec<String> = targets
                .iter()
                .filter(|t| owners.contains(t.label.as_str()) && is_test(t))
                .map(|t| t.label.clone())
                .collect();
            if !direct.is_empty() {
                direct
            } else {
                // A test helper: the tests of the package that depend on it.
                let reach = reaching(&targets, &owners);
                targets
                    .iter()
                    .filter(|t| is_test(t) && reach.contains(&t.label))
                    .map(|t| t.label.clone())
                    .collect()
            }
        }
        Want::Run => {
            let by_main: Vec<String> = main_class
                .map(|m| {
                    targets
                        .iter()
                        .filter(|t| t.main_class.as_deref() == Some(m))
                        .map(|t| t.label.clone())
                        .collect()
                })
                .unwrap_or_default();
            if !by_main.is_empty() {
                by_main
            } else {
                let reach = reaching(&targets, &owners);
                targets
                    .iter()
                    .filter(|t| is_binary(t) && reach.contains(&t.label))
                    .map(|t| t.label.clone())
                    .collect()
            }
        }
    };
    (!found.is_empty()).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(label: &str, kind: &str, srcs: &[&str], deps: &[&str]) -> JavaTarget {
        let package = label
            .trim_start_matches('@')
            .trim_start_matches("//")
            .split(':')
            .next()
            .unwrap()
            .to_string();
        JavaTarget {
            label: label.into(),
            kind: kind.into(),
            package,
            srcs: srcs.iter().map(|s| s.to_string()).collect(),
            deps: deps.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    fn repo(name: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!("zbazel-cache-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("svc")).unwrap();
        std::fs::write(root.join("svc/BUILD.bazel"), "").unwrap();
        root
    }

    fn sample() -> Vec<JavaTarget> {
        let mut server = t("@@//svc:server", "java_binary", &[], &[]);
        server.runtime_deps = vec!["@@//svc:lib".into()];
        server.main_class = Some("com.acme.Server".into());
        let mut other = t("@@//svc:tool", "java_binary", &[], &[]);
        other.main_class = Some("com.acme.Tool".into());
        other.runtime_deps = vec!["@@//svc:lib".into()];
        vec![
            t(
                "@@//svc:lib",
                "java_library",
                &["svc/src/Lib.java", "svc/src/Server.java"],
                &["@@//platform:platform"],
            ),
            t(
                "@@//svc:testutil",
                "java_library",
                &["svc/test/Util.java"],
                &["@@//svc:lib"],
            ),
            t(
                "@@//svc:LibTest",
                "java_test",
                &["svc/test/LibTest.java"],
                &["@@//svc:lib", "@@//svc:testutil"],
            ),
            t(
                "@@//svc:OtherTest",
                "java_test",
                &["svc/test/OtherTest.java"],
                &["@@//svc:lib"],
            ),
            server,
            other,
            t("@@maven//:junit", "jvm_import", &[], &[]),
        ]
    }

    #[test]
    fn answers_build_test_and_run_from_the_sync() {
        let root = repo("answers");
        write(&root, &sample(), false).unwrap();
        let look = |file: &str, want, main: Option<&str>| lookup(&root, "svc", file, want, main);

        assert_eq!(
            look("svc/src/Lib.java", Want::Build, None).unwrap(),
            ["//svc:lib"]
        );
        // A test file: its own test target.
        assert_eq!(
            look("svc/test/LibTest.java", Want::Test, None).unwrap(),
            ["//svc:LibTest"]
        );
        // A test helper: the tests of the package that use it.
        assert_eq!(
            look("svc/test/Util.java", Want::Test, None).unwrap(),
            ["//svc:LibTest"]
        );
        // Main class picks its binary; otherwise every binary using the file.
        assert_eq!(
            look("svc/src/Server.java", Want::Run, Some("com.acme.Server")).unwrap(),
            ["//svc:server"]
        );
        assert_eq!(
            look("svc/src/Lib.java", Want::Run, Some("com.acme.Lib")).unwrap(),
            ["//svc:server", "//svc:tool"]
        );
        // Unknown file: the caller queries Bazel.
        assert_eq!(look("svc/src/New.java", Want::Build, None), None);
        assert_eq!(
            lookup(&root, "other", "other/A.java", Want::Build, None),
            None
        );
    }

    #[test]
    fn a_changed_build_file_invalidates_its_package() {
        let root = repo("stale");
        write(&root, &sample(), false).unwrap();
        assert!(lookup(&root, "svc", "svc/src/Lib.java", Want::Build, None).is_some());
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(root.join("svc/BUILD.bazel"), "# edited").unwrap();
        assert_eq!(
            lookup(&root, "svc", "svc/src/Lib.java", Want::Build, None),
            None
        );
    }

    #[test]
    fn failed_syncs_keep_other_packages() {
        let root = repo("keep");
        std::fs::create_dir_all(root.join("platform")).unwrap();
        std::fs::write(root.join("platform/BUILD"), "").unwrap();
        let mut all = sample();
        all.push(t(
            "@@//platform:platform",
            "java_library",
            &["platform/Money.java"],
            &[],
        ));
        write(&root, &all, false).unwrap();
        // The next sync only produced svc (platform failed analysis).
        write(&root, &sample(), true).unwrap();
        assert!(lookup(&root, "platform", "platform/Money.java", Want::Build, None).is_some());
        // A successful sync replaces everything.
        write(&root, &sample(), false).unwrap();
        assert!(lookup(&root, "platform", "platform/Money.java", Want::Build, None).is_none());
    }
}
