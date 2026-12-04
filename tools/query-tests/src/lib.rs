//! Helpers to run the extension's tree-sitter queries outside of Zed.
//!
//! Zed loads `languages/bazel/*.scm` with the grammar pinned in
//! `extension.toml`; these helpers do the same with the tree-sitter Rust
//! crate so query behavior can be asserted in tests and CI.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use streaming_iterator::StreamingIterator;
use tree_sitter::{Language, Parser, Query, QueryCursor};

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

pub fn language() -> Language {
    tree_sitter_starlark::LANGUAGE.into()
}

pub fn query_source(name: &str) -> String {
    let path = repo_root()
        .join("languages/bazel")
        .join(format!("{name}.scm"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub fn compile(name: &str) -> Query {
    Query::new(&language(), &query_source(name)).unwrap_or_else(|e| panic!("{name}.scm: {e}"))
}

/// One query match: its `#set!` properties and capture texts (with rows).
#[derive(Debug, Clone)]
pub struct Match {
    pub properties: BTreeMap<String, String>,
    pub captures: BTreeMap<String, (usize, String)>,
}

impl Match {
    pub fn text(&self, capture: &str) -> Option<&str> {
        self.captures.get(capture).map(|(_, t)| t.as_str())
    }
    pub fn row(&self, capture: &str) -> Option<usize> {
        self.captures.get(capture).map(|(r, _)| *r)
    }
}

pub fn matches(query_name: &str, source: &str) -> Vec<Match> {
    let query = compile(query_name);
    let mut parser = Parser::new();
    parser.set_language(&language()).unwrap();
    let tree = parser.parse(source, None).unwrap();
    assert!(
        !tree.root_node().has_error(),
        "fixture does not parse cleanly"
    );

    let mut cursor = QueryCursor::new();
    let mut found = Vec::new();
    let mut it = cursor.matches(&query, tree.root_node(), source.as_bytes());
    while let Some(m) = it.next() {
        let properties = query
            .property_settings(m.pattern_index)
            .iter()
            .map(|p| {
                (
                    p.key.to_string(),
                    p.value.as_deref().unwrap_or("").to_string(),
                )
            })
            .collect();
        let captures = m
            .captures
            .iter()
            .map(|c| {
                let name = query.capture_names()[c.index as usize].to_string();
                let text = c.node.utf8_text(source.as_bytes()).unwrap().to_string();
                (name, (c.node.start_position().row, text))
            })
            .collect();
        found.push(Match {
            properties,
            captures,
        });
    }
    found
}

/// All `(capture name, text)` pairs a query produces (for highlights).
pub fn captures(query_name: &str, source: &str) -> Vec<(String, String)> {
    let query = compile(query_name);
    let mut parser = Parser::new();
    parser.set_language(&language()).unwrap();
    let tree = parser.parse(source, None).unwrap();
    let mut cursor = QueryCursor::new();
    let mut out = Vec::new();
    let mut it = cursor.captures(&query, tree.root_node(), source.as_bytes());
    while let Some((m, i)) = it.next() {
        let c = m.captures[*i];
        out.push((
            query.capture_names()[c.index as usize].to_string(),
            c.node.utf8_text(source.as_bytes()).unwrap().to_string(),
        ));
    }
    out
}
