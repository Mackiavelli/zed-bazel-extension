//! Build scopes: the whole repository, a subproject (`//dir/...`) or the
//! directories/targets of a project view (`.bazelproject`).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::workspace;

/// One entry the user can choose from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    /// What the picker shows.
    pub display: String,
    /// What `--scope` receives (and what is remembered as "last").
    pub value: String,
}

const WORKSPACE_BOUNDARIES: &[&str] =
    &["MODULE.bazel", "REPO.bazel", "WORKSPACE.bazel", "WORKSPACE"];
/// Hidden directories where IDEs keep project views (IntelliJ, CLion,
/// Android Studio, Eclipse/BJLS). Only files directly inside are considered.
const PROJECT_VIEW_DIRS: &[&str] = &[".ijwb", ".clwb", ".aswb", ".eclipse"];
const SKIPPED_DIRS: &[&str] = &["node_modules"];

/// Packages (directories with a BUILD file) and project views of a workspace.
pub struct Discovery {
    pub package_dirs: BTreeSet<String>,
    pub views: BTreeSet<String>,
}

pub fn discover(root: &Path) -> Discovery {
    let ignored = bazelignore(root);
    let mut package_dirs = BTreeSet::new();
    let mut views = BTreeSet::new();
    walk(root, root, &ignored, &mut package_dirs, &mut views);
    Discovery {
        package_dirs,
        views,
    }
}

fn view_candidates(views: &BTreeSet<String>) -> impl Iterator<Item = Candidate> + '_ {
    views.iter().map(|view| Candidate {
        display: format!("view: {view}"),
        value: format!("view:{view}"),
    })
}

fn pattern_candidate(dir: &str) -> Candidate {
    let pattern = format!("//{dir}/...");
    Candidate {
        display: pattern.clone(),
        value: pattern,
    }
}

/// Subprojects offered as individual tasks in Zed's task picker: project
/// views, top-level areas (`//services/...`) and every package with
/// everything below it (`//services/orders/...`). At most `limit` entries;
/// shallow directories win when there are more.
pub fn subprojects(discovery: &Discovery, limit: usize) -> (Vec<Candidate>, usize) {
    let mut dirs: BTreeSet<String> = discovery.package_dirs.clone();
    dirs.extend(
        discovery
            .package_dirs
            .iter()
            .filter_map(|d| d.split('/').next().map(str::to_string)),
    );
    let total = discovery.views.len() + dirs.len();
    let mut out: Vec<Candidate> = view_candidates(&discovery.views).collect();
    let mut by_depth: Vec<&String> = dirs.iter().collect();
    by_depth.sort_by_key(|d| (d.matches('/').count(), (*d).clone()));
    let room = limit.saturating_sub(out.len());
    let mut chosen: Vec<&String> = by_depth.into_iter().take(room).collect();
    chosen.sort();
    out.extend(chosen.into_iter().map(|d| pattern_candidate(d)));
    (out, total)
}

/// Everything that can be chosen in the terminal picker, in display order:
/// whole repository, project views, then every directory that contains
/// Bazel packages as `//dir/...`.
pub fn candidates(root: &Path) -> Vec<Candidate> {
    let Discovery {
        package_dirs,
        views,
    } = discover(root);

    let mut out = vec![Candidate {
        display: "//...   (whole repository)".to_string(),
        value: "//...".to_string(),
    }];
    out.extend(view_candidates(&views));
    // Every ancestor of a package is a useful scope too (e.g. //services/...).
    let mut scopes: BTreeSet<String> = BTreeSet::new();
    for dir in &package_dirs {
        let mut prefix = String::new();
        for part in dir.split('/').filter(|p| !p.is_empty()) {
            if !prefix.is_empty() {
                prefix.push('/');
            }
            prefix.push_str(part);
            scopes.insert(prefix.clone());
        }
    }
    out.extend(scopes.iter().map(|d| pattern_candidate(d)));
    out
}

fn bazelignore(root: &Path) -> BTreeSet<PathBuf> {
    std::fs::read_to_string(root.join(".bazelignore"))
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| root.join(l.trim_end_matches('/')))
        .collect()
}

fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn walk(
    root: &Path,
    dir: &Path,
    ignored: &BTreeSet<PathBuf>,
    packages: &mut BTreeSet<String>,
    views: &mut BTreeSet<String>,
) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut subdirs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        // Skip symlinks entirely: bazel-* convenience links point into the output base.
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        if file_type.is_dir() {
            if PROJECT_VIEW_DIRS.contains(&name.as_str()) {
                collect_views_in(root, &path, views);
            } else if !name.starts_with('.') && !SKIPPED_DIRS.contains(&name.as_str()) {
                subdirs.push(path);
            }
        } else if name == "BUILD" || name == "BUILD.bazel" {
            if dir != root {
                packages.insert(rel(root, dir));
            }
        } else if name.ends_with(".bazelproject") {
            views.insert(rel(root, &path));
        }
    }
    for sub in subdirs {
        if ignored.contains(&sub) {
            continue;
        }
        // A nested workspace is a different repository; its packages aren't ours.
        if WORKSPACE_BOUNDARIES.iter().any(|m| sub.join(m).is_file()) {
            continue;
        }
        walk(root, &sub, ignored, packages, views);
    }
}

fn collect_views_in(root: &Path, dir: &Path, views: &mut BTreeSet<String>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .file_name()
                .is_some_and(|n| n.to_string_lossy().ends_with(".bazelproject"))
        {
            views.insert(rel(root, &path));
        }
    }
}

/// Turns a `--scope` value into Bazel target patterns.
///
/// Accepted: `//...`, `//dir/...`, any other target pattern (`//a:b`,
/// `@repo//x/...`), `view:<path>` or a path ending in `.bazelproject`
/// (relative to the workspace root).
pub fn resolve(root: &Path, scope: &str) -> Result<Vec<String>, String> {
    let scope = scope.trim();
    if let Some(view) = scope.strip_prefix("view:") {
        return project_view_patterns(root, &root.join(view.trim()));
    }
    if scope.ends_with(".bazelproject") {
        let path = workspace::absolute(Path::new(scope));
        let path = if Path::new(scope).is_absolute() || path.is_file() {
            path
        } else {
            root.join(scope)
        };
        return project_view_patterns(root, &path);
    }
    if scope.starts_with("//") || scope.starts_with('@') {
        return Ok(vec![scope.to_string()]);
    }
    Err(format!(
        "scope must be a target pattern like //services/..., or view:<file.bazelproject>; got '{scope}'"
    ))
}

#[derive(Debug, Default)]
pub struct ProjectView {
    pub directories: Vec<String>,
    pub excluded: Vec<String>,
    pub targets: Vec<String>,
    pub derive_targets: Option<bool>,
    /// The view file and every file it imports (that exists).
    pub files: Vec<PathBuf>,
}

/// Reads a project view, following `import` / `try_import`.
pub fn read_project_view(root: &Path, file: &Path) -> Result<ProjectView, String> {
    let mut view = ProjectView::default();
    let mut seen = BTreeSet::new();
    parse_view(root, file, &mut view, &mut seen, true)?;
    view.files = seen.into_iter().filter(|f| f.is_file()).collect();
    Ok(view)
}

/// Target patterns for a project view, following the IntelliJ format:
/// `directories` (with `-dir` exclusions), `targets`,
/// `derive_targets_from_directories` and `import`/`try_import`.
pub fn project_view_patterns(root: &Path, file: &Path) -> Result<Vec<String>, String> {
    let view = read_project_view(root, file)?;

    let dir_pattern = |d: &str| {
        let d = d.trim_matches('/');
        if d.is_empty() || d == "." {
            "//...".to_string()
        } else {
            format!("//{d}/...")
        }
    };
    let mut positive: Vec<String> = Vec::new();
    let mut negative: Vec<String> = Vec::new();
    for t in &view.targets {
        match t.strip_prefix('-') {
            Some(neg) => negative.push(format!("-{neg}")),
            None => positive.push(t.clone()),
        }
    }
    // IntelliJ derives targets from directories when asked to, or when no
    // targets are listed at all.
    if view.derive_targets.unwrap_or(false) || view.targets.is_empty() {
        positive.extend(view.directories.iter().map(|d| dir_pattern(d)));
    }
    negative.extend(view.excluded.iter().map(|d| format!("-{}", dir_pattern(d))));
    if positive.is_empty() {
        return Err(format!(
            "{} lists no directories or targets to build",
            file.display()
        ));
    }
    let mut seen_patterns = BTreeSet::new();
    Ok(positive
        .into_iter()
        .chain(negative)
        .filter(|p| seen_patterns.insert(p.clone()))
        .collect())
}

fn parse_view(
    root: &Path,
    file: &Path,
    view: &mut ProjectView,
    seen: &mut BTreeSet<PathBuf>,
    required: bool,
) -> Result<(), String> {
    if !seen.insert(file.to_path_buf()) {
        return Ok(()); // import cycle
    }
    let content = match std::fs::read_to_string(file) {
        Ok(c) => c,
        Err(_) if !required => return Ok(()),
        Err(e) => return Err(format!("cannot read {}: {e}", file.display())),
    };
    let mut section = String::new();
    for raw in content.lines() {
        let line = raw.trim_end();
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');
        if !indented {
            if let Some(path) = trimmed.strip_prefix("import ") {
                parse_view(root, &root.join(path.trim()), view, seen, true)?;
                section.clear();
                continue;
            }
            if let Some(path) = trimmed.strip_prefix("try_import ") {
                parse_view(root, &root.join(path.trim()), view, seen, false)?;
                section.clear();
                continue;
            }
            if let Some((key, value)) = trimmed.split_once(':') {
                section = key.trim().to_string();
                let value = value.trim();
                if section == "derive_targets_from_directories" {
                    view.derive_targets = Some(value == "true");
                } else if !value.is_empty() {
                    add_item(view, &section, value);
                }
            }
            continue;
        }
        add_item(view, &section, trimmed);
    }
    Ok(())
}

fn add_item(view: &mut ProjectView, section: &str, item: &str) {
    let item = item.split_whitespace().next().unwrap_or("");
    if item.is_empty() {
        return;
    }
    match section {
        "directories" => match item.strip_prefix('-') {
            Some(excluded) => view.excluded.push(excluded.to_string()),
            None => view.directories.push(item.to_string()),
        },
        "targets" => view.targets.push(item.to_string()),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn tmp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zbazel-scope-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(root: &Path, rel: &str, content: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    #[test]
    fn project_view_directories_and_exclusions() {
        let root = tmp("view");
        write(
            &root,
            "tools/ij/base.bazelproject",
            "directories:\n  platform\n",
        );
        write(
            &root,
            ".ijwb/.bazelproject",
            "# my view\nimport tools/ij/base.bazelproject\n\ndirectories:\n  services/orders/\n  -services/orders/legacy\n\nderive_targets_from_directories: true\n\ntargets:\n  //tools:formatter\n\nadditional_languages:\n  kotlin\n",
        );
        let patterns = project_view_patterns(&root, &root.join(".ijwb/.bazelproject")).unwrap();
        assert_eq!(
            patterns,
            [
                "//tools:formatter",
                "//platform/...",
                "//services/orders/...",
                "-//services/orders/legacy/..."
            ]
        );
    }

    #[test]
    fn explicit_targets_without_derive() {
        let root = tmp("targets");
        write(
            &root,
            "v.bazelproject",
            "directories:\n  a\ntargets:\n  //a:lib\n  -//a:broken\n",
        );
        assert_eq!(
            project_view_patterns(&root, &root.join("v.bazelproject")).unwrap(),
            ["//a:lib", "-//a:broken"]
        );
    }

    #[test]
    fn dot_directory_means_everything() {
        let root = tmp("dot");
        write(
            &root,
            "v.bazelproject",
            "directories:\n  .\n  -experimental\n",
        );
        assert_eq!(
            project_view_patterns(&root, &root.join("v.bazelproject")).unwrap(),
            ["//...", "-//experimental/..."]
        );
    }

    #[test]
    fn empty_view_is_an_error() {
        let root = tmp("empty");
        write(&root, "v.bazelproject", "workspace_type: java\n");
        assert!(project_view_patterns(&root, &root.join("v.bazelproject")).is_err());
    }

    #[test]
    fn import_cycles_and_missing_try_import() {
        let root = tmp("cycle");
        write(
            &root,
            "a.bazelproject",
            "import b.bazelproject\ntry_import missing.bazelproject\ndirectories:\n  a\n",
        );
        write(
            &root,
            "b.bazelproject",
            "import a.bazelproject\ndirectories:\n  b\n",
        );
        assert_eq!(
            project_view_patterns(&root, &root.join("a.bazelproject")).unwrap(),
            ["//b/...", "//a/..."]
        );
    }

    #[test]
    fn candidates_walk() {
        let root = tmp("walk");
        write(&root, "MODULE.bazel", "");
        write(&root, "BUILD.bazel", "");
        write(&root, "services/orders/BUILD.bazel", "");
        write(&root, "services/billing/core/BUILD", "");
        write(&root, "platform/BUILD", "");
        write(&root, "docs/readme.md", ""); // no BUILD: not a scope
        write(&root, "node_modules/x/BUILD", "");
        write(&root, ".git/BUILD", "");
        write(&root, "ignored/BUILD", "");
        write(&root, ".bazelignore", "ignored\n");
        write(&root, "examples/nested/MODULE.bazel", "");
        write(&root, "examples/nested/BUILD", "");
        write(&root, ".ijwb/.bazelproject", "directories:\n  .\n");
        write(
            &root,
            "tools/ij/orders.bazelproject",
            "directories:\n  services/orders\n",
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink(&root, root.join("bazel-out")).unwrap();

        let values: Vec<String> = candidates(&root).into_iter().map(|c| c.value).collect();
        assert_eq!(
            values,
            [
                "//...",
                "view:.ijwb/.bazelproject",
                "view:tools/ij/orders.bazelproject",
                "//platform/...",
                "//services/...",
                "//services/billing/...",
                "//services/billing/core/...",
                "//services/orders/...",
            ]
        );
    }

    #[test]
    fn subprojects_for_task_picker() {
        let root = tmp("subprojects");
        write(&root, "MODULE.bazel", "");
        write(&root, "services/orders/BUILD.bazel", "");
        write(&root, "services/billing/core/BUILD", "");
        write(&root, "platform/BUILD", "");
        write(
            &root,
            "tools/ij/orders.bazelproject",
            "directories:\n  services/orders\n",
        );
        let d = discover(&root);
        let (all, total) = subprojects(&d, 100);
        let values: Vec<_> = all.iter().map(|c| c.value.as_str()).collect();
        // Packages and top-level areas; intermediate dirs without BUILD
        // (services/billing) are left to the terminal picker.
        assert_eq!(
            values,
            [
                "view:tools/ij/orders.bazelproject",
                "//platform/...",
                "//services/...",
                "//services/billing/core/...",
                "//services/orders/...",
            ]
        );
        assert_eq!(total, 5);

        // With a limit, views and shallow directories are kept first.
        let (limited, total) = subprojects(&d, 3);
        let values: Vec<_> = limited.iter().map(|c| c.value.as_str()).collect();
        assert_eq!(
            values,
            [
                "view:tools/ij/orders.bazelproject",
                "//platform/...",
                "//services/..."
            ]
        );
        assert_eq!(total, 5);
    }

    #[test]
    fn resolve_forms() {
        let root = tmp("resolve");
        write(&root, "x.bazelproject", "directories:\n  x\n");
        assert_eq!(resolve(&root, "//...").unwrap(), ["//..."]);
        assert_eq!(resolve(&root, "@repo//a/...").unwrap(), ["@repo//a/..."]);
        assert_eq!(resolve(&root, "view:x.bazelproject").unwrap(), ["//x/..."]);
        assert_eq!(resolve(&root, "x.bazelproject").unwrap(), ["//x/..."]);
        assert!(resolve(&root, "services").is_err());
    }
}
