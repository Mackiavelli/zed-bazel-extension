//! Behavior of the extension's tree-sitter queries on fixture files.

use std::collections::BTreeSet;

use bazel_extension_query_tests::{captures, compile, fixture, matches, repo_root};

/// Query files Zed understands (crates/language_core/src/queries.rs).
/// `zed-extension` rejects any other `.scm` file in a language directory.
const ZED_QUERY_FILES: &[&str] = &[
    "highlights",
    "brackets",
    "outline",
    "indents",
    "injections",
    "overrides",
    "redactions",
    "runnables",
    "debugger",
    "textobjects",
];

#[test]
fn every_query_file_is_known_to_zed_and_compiles() {
    let dir = repo_root().join("languages/bazel");
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().and_then(|e| e.to_str()) != Some("scm") {
            continue;
        }
        let stem = path.file_stem().unwrap().to_str().unwrap().to_string();
        assert!(
            ZED_QUERY_FILES.contains(&stem.as_str()),
            "{stem}.scm is not a Zed query file"
        );
        compile(&stem);
        seen += 1;
    }
    assert!(seen >= 5, "expected the query files, found {seen}");
}

/// target name → (rule text, tags)
fn runnables(source: &str) -> Vec<(String, String, BTreeSet<String>)> {
    let mut by_target: Vec<(String, String, BTreeSet<String>)> = Vec::new();
    for m in matches("runnables", source) {
        let target = m
            .text("bazel_target_name")
            .expect("target name capture")
            .to_string();
        let rule = m.text("bazel_rule").expect("rule capture").to_string();
        assert_eq!(m.row("run"), m.row("bazel_rule"), "▶ sits on the rule name");
        let tag = m
            .properties
            .get("tag")
            .expect("every runnable pattern sets a tag")
            .clone();
        match by_target.iter_mut().find(|(t, _, _)| *t == target) {
            Some((_, _, tags)) => {
                tags.insert(tag);
            }
            None => by_target.push((target, rule, BTreeSet::from([tag]))),
        }
    }
    by_target
}

fn tags(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn runnables_on_build_targets() {
    let found = runnables(&fixture("BUILD.bazel"));
    let expected = vec![
        ("platform", "java_library", tags(&["bazel-target"])),
        (
            "PlatformTest",
            "java_test",
            tags(&["bazel-target", "bazel-test"]),
        ),
        (
            "server",
            "java_binary",
            tags(&["bazel-target", "bazel-binary"]),
        ),
        (
            "integration",
            "acme_junit5_test",
            tags(&["bazel-target", "bazel-test"]),
        ),
        (
            "all_tests",
            "test_suite",
            tags(&["bazel-target", "bazel-test"]),
        ),
        ("native_lib", "native.cc_library", tags(&["bazel-target"])),
    ];
    let expected: Vec<_> = expected
        .into_iter()
        .map(|(t, r, g)| (t.to_string(), r.to_string(), g))
        .collect();
    // `name = NAME` (not a literal), load(), package() and exports_files() get no button.
    assert_eq!(found, expected);
}

#[test]
fn no_runnables_for_macro_bodies_with_computed_names() {
    assert!(runnables(&fixture("defs.bzl")).is_empty());
}

#[test]
fn outline_lists_targets_macros_and_constants() {
    let items = |file: &str| -> Vec<(String, String)> {
        matches("outline", &fixture(file))
            .into_iter()
            .map(|m| {
                (
                    m.text("context").unwrap_or("").to_string(),
                    m.text("name").unwrap().to_string(),
                )
            })
            .collect()
    };
    let build = items("BUILD.bazel");
    for expected in [
        ("java_library", "platform"),
        ("java_test", "PlatformTest"),
        ("java_binary", "server"),
        ("acme_junit5_test", "integration"),
        ("native.cc_library", "native_lib"),
        ("", "NAME"),
    ] {
        assert!(
            build.contains(&(expected.0.to_string(), expected.1.to_string())),
            "missing {expected:?} in {build:?}"
        );
    }
    let defs = items("defs.bzl");
    assert!(
        defs.contains(&("def".into(), "acme_junit5_test".into())),
        "{defs:?}"
    );
    assert!(
        defs.contains(&("".into(), "DEFAULT_JVM_FLAGS".into())),
        "{defs:?}"
    );
}

fn has_capture(caps: &[(String, String)], name: &str, text: &str) -> bool {
    caps.iter().any(|(n, t)| n == name && t == text)
}

#[test]
fn highlights_bazel_specifics() {
    let caps = captures("highlights", &fixture("BUILD.bazel"));
    // Labels in strings
    for label in [
        "//libs/json",
        ":util",
        "@maven//:org_projectlombok_lombok",
        "//visibility:public",
    ] {
        assert!(
            has_capture(&caps, "string.special", label),
            "label {label} not highlighted"
        );
    }
    // Plain strings are not labels
    assert!(!has_capture(
        &caps,
        "string.special",
        "src/main/java/**/*.java"
    ));
    assert!(!has_capture(
        &caps,
        "string.special",
        "com.acme.PlatformTest"
    ));
    // Target names, rules, attributes, builtins, load
    assert!(has_capture(&caps, "label", "platform"));
    assert!(has_capture(&caps, "function", "java_library"));
    assert!(has_capture(&caps, "property", "srcs"));
    assert!(has_capture(&caps, "function.builtin", "glob"));
    assert!(has_capture(&caps, "keyword", "load"));

    let module = captures("highlights", &fixture("MODULE.bazel"));
    assert!(has_capture(&module, "function.builtin", "bazel_dep"));
    assert!(has_capture(&module, "function.builtin", "use_repo"));

    let defs = captures("highlights", &fixture("defs.bzl"));
    assert!(has_capture(&defs, "keyword", "def"));
    assert!(has_capture(&defs, "function.builtin", "fail"));
    assert!(has_capture(&defs, "constant", "DEFAULT_JVM_FLAGS"));
}

#[test]
fn brackets_pair_up() {
    let source = fixture("BUILD.bazel");
    let pairs = matches("brackets", &source);
    assert!(!pairs.is_empty());
    for m in pairs {
        let open = m.text("open").unwrap();
        let close = m.text("close").unwrap();
        assert!(
            matches!((open, close), ("(", ")") | ("[", "]") | ("{", "}")),
            "{open}{close}"
        );
    }
}
