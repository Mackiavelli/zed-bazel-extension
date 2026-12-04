//! Consistency checks across extension.toml, language config and task files.

use std::collections::BTreeSet;

use bazel_extension_query_tests::{query_source, repo_root};

fn read(rel: &str) -> String {
    std::fs::read_to_string(repo_root().join(rel)).unwrap()
}

/// Value of `key = "…"` in the first line that starts with `key`.
fn toml_string(source: &str, key: &str) -> String {
    let line = source
        .lines()
        .find(|l| {
            l.trim_start().starts_with(&format!("{key} "))
                || l.trim_start().starts_with(&format!("{key}="))
        })
        .unwrap_or_else(|| panic!("no {key} line"));
    line.split('"').nth(1).unwrap().to_string()
}

#[test]
fn test_grammar_matches_extension_grammar() {
    let manifest = read("extension.toml");
    let section = manifest
        .split("[grammars.starlark]")
        .nth(1)
        .expect("grammar section");
    let rev = toml_string(section, "rev");
    let cargo = read("tools/query-tests/Cargo.toml");
    assert!(
        cargo.contains(&format!("rev = \"{rev}\"")),
        "tools/query-tests/Cargo.toml must test the grammar commit pinned in extension.toml ({rev})"
    );
}

#[test]
fn language_config_points_at_declared_grammar() {
    let config = read("languages/bazel/config.toml");
    let grammar = toml_string(&config, "grammar");
    assert!(read("extension.toml").contains(&format!("[grammars.{grammar}]")));
}

#[test]
fn path_suffixes_do_not_claim_bazel_wrapper_scripts() {
    // Zed compares suffixes with the extension *and* the whole file name, so a
    // bare "bazel" would turn `tools/bazel` (the wrapper script) into Starlark.
    let config = read("languages/bazel/config.toml");
    let line = config
        .lines()
        .find(|l| l.starts_with("path_suffixes"))
        .unwrap();
    assert!(!line.contains("\"bazel\""), "{line}");
    for name in ["BUILD", "BUILD.bazel", "MODULE.bazel", "WORKSPACE", "bzl"] {
        assert!(
            line.contains(&format!("\"{name}\"")),
            "{name} missing: {line}"
        );
    }
}

#[test]
fn language_tasks_are_valid_and_bound_to_existing_tags() {
    let tasks: serde_json::Value =
        serde_json::from_str(&read("languages/bazel/tasks.json")).unwrap();
    let runnables = query_source("runnables");
    let defined_tags: BTreeSet<&str> = runnables
        .lines()
        .filter_map(|l| l.trim().strip_prefix("(#set! tag "))
        .map(|rest| rest.trim_end_matches(')').trim())
        .collect();
    assert!(!defined_tags.is_empty());

    for task in tasks.as_array().unwrap() {
        let label = task["label"].as_str().unwrap();
        assert_eq!(task["command"], "zbazel", "{label}");
        for tag in task["tags"].as_array().into_iter().flatten() {
            let tag = tag.as_str().unwrap();
            assert!(
                defined_tags.contains(tag),
                "{label}: tag {tag} not set by runnables.scm"
            );
        }
        for arg in task["args"].as_array().unwrap() {
            let arg = arg.as_str().unwrap();
            // Zed drops arguments that substitute to "", which would shift a
            // separate value argument; variables must use the --opt=value form.
            assert!(
                !arg.starts_with('$'),
                "{label}: argument {arg:?} must be written as --option={arg}"
            );
        }
    }
}
