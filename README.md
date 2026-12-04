# Bazel for Zed

Bazel support for [Zed](https://zed.dev), aimed at large multi-language
monorepos with Java as the main language. Status: **iteration 1: running
Bazel from the editor**. See [docs/ANALYSIS.md](docs/ANALYSIS.md) and
[docs/BUILD_AND_JAVA.md](docs/BUILD_AND_JAVA.md) for the design and roadmap.

## What works now

- **BUILD / `.bzl` / `MODULE.bazel` editing:** syntax highlighting, Bazel
  labels highlighted in strings, an outline of the targets in a BUILD file
  (`java_library platform`, `java_test FooTest`, …), bracket matching and
  indentation.
- **▶ on every target in a BUILD file:** *build* for every target, *test*
  for `*_test` rules and test macros, *run* for `*_binary`.
- **▶ next to Java tests and `main` methods runs Bazel:** `bazel test` on the
  owning target with `--test_filter` for that method or class, `bazel run`
  for the binary whose `main_class` matches. JUnit 4 and 5, nested classes.
- **Task picker** (`task: spawn`): build/test the target of the current file,
  build/test the current package.

Bazel is always started from the workspace root through your shell, exactly
like in a terminal. It reuses the same Bazel server, output base, disk cache
and `.bazelrc`, so nothing is rebuilt because it was started from Zed.

## Setup (Linux)

1. **Install `zbazel`** (Rust toolchain required):
   ```sh
   cargo install --path tools/zbazel
   ```
   Make sure `~/.cargo/bin` is on the `PATH` Zed sees.
2. **Install the extension** in Zed: command palette → `zed: install dev
   extension` → select this repository.
3. **Bind the Java ▶ buttons to Bazel** in each monorepo (or worktree):
   ```sh
   cd /path/to/monorepo && zbazel init
   ```
   This writes `.zed/tasks.json`. Project tasks take priority over the Java
   extension's Maven/Gradle tasks. If the file already exists, the tasks are
   printed instead; merge them by hand or use `zbazel init --force` (keeps a
   `.bak`).
4. Recommended `.bazelrc` entry, so builds started from Zed and from your
   terminal produce identical action keys (cache hits across worktrees too):
   ```
   build --incompatible_strict_action_env
   ```
5. Recommended Zed settings for a monorepo (`.zed/settings.json`):
   ```json
   { "file_scan_exclusions": ["**/.git", "**/bazel-*"] }
   ```

## `zbazel`

```
zbazel build|test|run [--file PATH] [--target //pkg:name | :name] [--whole-package]
                      [--java-package P] [--outer-class O] [--class C] [--method M]
                      [--filter-style regex|plain] [--dry-run] [-- <extra bazel flags>]
zbazel targets --file PATH [--tests]
zbazel init [--dir PATH] [--force]
```

- Owning target: the nearest BUILD package of the file, then
  `tests(same_pkg_direct_rdeps(file))` (falls back to tests in the package that
  depend on it transitively, e.g. for test helpers).
- Test filter (default `regex`): `^com\.acme\.FooTest#testBar\b` for a method,
  `^com\.acme\.FooTest#` for a class. Bazel's JUnit 4 runner and common JUnit 5
  runners search this in `Class#method`. If your runner wants plain names, set
  `ZBAZEL_FILTER_STYLE=plain` (gives `com.acme.FooTest#testBar`).
- Bazel binary: `$ZBAZEL_BAZEL`, else `bazel`, else `bazelisk` on `PATH`.
- `--dry-run` prints the command instead of running it.

## Development

```sh
cd tools/zbazel && cargo test        # unit + end-to-end tests (fake bazel)
```

Queries in `languages/bazel/*.scm` can be checked with the tree-sitter CLI
against the `tree-sitter-starlark` grammar pinned in `extension.toml`.

## Not yet

Java language support from Bazel (classpath, generated code) is iteration 2.
Build errors as diagnostics, Ctrl+click into libraries, debugging and macOS
come later; see the roadmap in `docs/BUILD_AND_JAVA.md`.
