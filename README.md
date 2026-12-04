# Bazel for Zed

Bazel support for [Zed](https://zed.dev), aimed at large multi-language
monorepos with Java as the main language. Status: **iteration 2: Java support from Bazel** (on top of running Bazel
from the editor). See [docs/ANALYSIS.md](docs/ANALYSIS.md) and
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
- **Task picker** (`task: spawn`), for build and for test:
  - the target(s) of the current file, the current package, or the current
    project (`//pkg/...`: package of the file and everything below it);
  - the **whole repository** (`//...`);
  - **every subproject as its own task**, so Zed's task picker works as a
    project list: open it (`task: spawn`, `alt-shift-t` on Linux) and type e.g.
    `build orders` to get `bazel build: //services/orders/...`. Listed: every
    package with everything below it, top-level areas (`//services/...`) and
    every `.bazelproject` file. Choosing one also makes it the "last chosen
    subproject". New projects appear after running the task **"bazel: refresh
    subproject list"** (it regenerates `.zed/tasks.json` only if zbazel wrote
    it). The list is capped at 2000 subprojects (`zbazel init
    --max-subprojects N`; the refresh task uses the default);
  - **choose a subproject…** (terminal): an interactive chooser in the task terminal
    listing `//...`, every `.bazelproject` file in the repo (IntelliJ's
    `.ijwb/` included) and every directory that contains packages
    (`//services/...`, `//services/orders/...`). It uses `fzf` if installed,
    otherwise a built-in "type words to filter, pick a number" menu;
  - **last chosen subproject**: reruns the previous choice without asking. Bind
    it to a key with `task::Spawn {"task_name": "bazel: build last chosen subproject"}`.

Bazel is always started from the workspace root through your shell, exactly
like in a terminal. It reuses the same Bazel server, output base, disk cache
and `.bazelrc`, so nothing is rebuilt because it was started from Zed.

## Java support (iteration 2)

Java files get their classpath from Bazel: imports of Bazel dependencies
resolve, Lombok works, and Ctrl+click on a class from another project in the
project view (e.g. the shared platform library) opens its real source file.

How it works: Zed's Java extension runs jdtls. This extension adds the
[Bazel JDT Language Server](https://github.com/salesforce/bazel-eclipse) bundles
to it (downloaded on first use) and turns off its Maven/Gradle importers. jdtls
then imports what `.eclipse/.bazelproject` lists, running Bazel with the
IntelliJ aspects to compute classpaths, using the same Bazel server and caches
as your terminal.

Setup:

1. Install Zed's **Java** extension. It needs a recent JDK to run jdtls (see
   its docs; `lsp.jdtls.settings.java_home`).
2. Install `zbazel` (below) and pick the slice of the monorepo to import:
   ```sh
   zbazel java init                       # uses .ijwb/.bazelproject or the only team view
   zbazel java init --view tools/ide/orders.bazelproject   # or choose one
   ```
   This writes `.eclipse/.bazelproject` with `import <your view>`. Add
   `.eclipse/` to `.gitignore`. In Zed the same is available as tasks
   ("bazel: use project view for Java: …"). If you skip this step, the
   extension runs `zbazel java init` itself before jdtls starts, and it never
   lets jdtls import the whole repository: without a project view, Bazel
   support stays off.
3. Open the **monorepo root** in Zed and open a Java file. The first import
   runs a Bazel build of the view's targets and can take a while.
4. Recommended `.bazelrc` entries (also used by the sample in
   `testdata/java-monorepo`):
   ```
   build --output_groups=+_source_jars   # sources for dependencies outside the view
   common --explicit_java_test_deps       # no implicit JUnit on the classpath
   ```

The import follows changes to `BUILD` and `MODULE.bazel` files automatically.
After switching the project view, restart the language server
(`editor: restart language server`).

Settings (`lsp.bazel-ls.settings.java`): `enabled` (default `true`),
`bundles_url` (another p2 repository archive), `bundles_dir` (a local
`plugins/` directory with the bundles, e.g. a mirror without internet).

The end-to-end CI job checks this setup on `testdata/java-monorepo` with Bazel
9.3.1 and jdtls: import, no errors in a service using the Lombok platform
library, and Ctrl+click from the service into the platform source.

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
zbazel build|test|run [--file PATH] [--target //pkg:name | :name] [--whole-package | --recursive]
                      [--scope //...|//dir/...|view:FILE.bazelproject] [--last]
                      [--java-package P] [--outer-class O] [--class C] [--method M]
                      [--filter-style regex|plain] [--dry-run] [-- <extra bazel flags>]
zbazel pick build|test [-- <extra bazel flags>]
zbazel targets --file PATH [--tests]
zbazel init [--dir PATH] [--force | --refresh] [--max-subprojects N]
```

- Owning target: the nearest BUILD package of the file, then
  `tests(same_pkg_direct_rdeps(file))` (falls back to tests in the package that
  depend on it transitively, e.g. for test helpers).
- Test filter (default `regex`): `^com\.acme\.FooTest#testBar\b` for a method,
  `^com\.acme\.FooTest#` for a class. Bazel's JUnit 4 runner and common JUnit 5
  runners search this in `Class#method`. If your runner wants plain names, set
  `ZBAZEL_FILTER_STYLE=plain` (gives `com.acme.FooTest#testBar`).
- Scopes: `--scope=//...`, any target pattern, or `--scope=view:path/x.bazelproject`
  (uses `directories` with `-dir` exclusions, `targets`,
  `derive_targets_from_directories`, `import`/`try_import`). `--recursive`
  builds the package of `--file` and everything below. `zbazel pick build|test`
  chooses interactively and remembers the choice for `--last`; the choice is
  stored outside the repo, in `~/.cache/zbazel`.
- Bazel binary: `$ZBAZEL_BAZEL`, else `bazel`, else `bazelisk` on `PATH`.
- `--dry-run` prints the command instead of running it.

## Development and tests

There's no way to run an extension inside Zed in CI, so tests cover each
layer separately. All of it runs in GitHub Actions (`.github/workflows/ci.yml`):

| Layer | What is checked | Run locally |
|---|---|---|
| `zbazel` | Unit tests plus end-to-end tests against a fake `bazel` that records the exact commands; includes a test that mimics Zed's task-variable substitution | `cd tools/zbazel && cargo test` |
| Queries & task files | Every `.scm` is a Zed query file and compiles against the grammar commit pinned in `extension.toml`; run buttons, outline and highlights asserted on fixture BUILD/.bzl/MODULE.bazel files; task files use existing tags and `--opt=value` args | `cd tools/query-tests && cargo test` |
| Zed packaging | Zed's own `zed-extension` CLI (the build the official registry uses) validates the manifest, compiles the grammar to WebAssembly and loads every query with Zed's tree-sitter; the packaged extension is uploaded as a build artifact | see the `zed-extension` job |

Both Rust crates also run `cargo fmt --check` and `clippy -D warnings`.

## Not yet

The detailed roadmap is in `docs/BUILD_AND_JAVA.md` §6. Main gaps:

| Missing | Effect today | Planned |
|---|---|---|
| Build errors and failed tests as diagnostics | Errors only in the terminal (paths are clickable) | Iteration 3 (`bazel-ls` reading Bazel's build event stream) |
| Automatic install of `zbazel` | `cargo install` by hand, `zbazel init` per worktree | With iteration 2: the extension downloads release binaries |
| BUILD file intelligence: go to label, label/target completion, hover, find target | Highlighting and outline only | Iteration 3 |
| Formatting BUILD files | Configure buildifier yourself (see below) | Built in with iteration 3 |
| Fast ▶ (file → target cache) | Each ▶ runs a `bazel query` first and waits if a build holds the Bazel lock | Iteration 3 |
| `.bazelrc` / `.bazelproject` syntax support | Plain text | Small, any time |
| Ctrl+click into libraries outside the project view | Decompiled/read-only | Later |
| Debugging (Java attach/launch) | None | Later |
| Test results tree, target tree | Not possible in Zed today (no extension UI) | Terminal UI or generated views; see docs/ANALYSIS.md |
| macOS | Untested | After Linux |

Formatting BUILD files with buildifier today (Zed settings):

```json
{
  "languages": {
    "Bazel": {
      "formatter": {
        "external": { "command": "buildifier", "arguments": ["--path={buffer_path}"] }
      }
    }
  }
}
```
