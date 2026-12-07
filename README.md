# Bazel for Zed

Bazel support for [Zed](https://zed.dev), aimed at large multi-language
monorepos with Java as the main language. Status: **iteration 2: Java support from Bazel** (on top of running Bazel
from the editor). See [docs/ANALYSIS.md](docs/ANALYSIS.md) and
[docs/BUILD_AND_JAVA.md](docs/BUILD_AND_JAVA.md) for the design, and
[docs/ROADMAP.md](docs/ROADMAP.md) for what's left.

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
    subproject". The list updates by itself when packages are added or
    removed. It is capped at 2000 subprojects;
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

How it works: `zbazel java sync` builds the project view's targets with a
small Bazel aspect (shipped inside `zbazel`), which reports the sources,
dependencies and jars of every Java target, and builds those jars. From that it
writes a standard Eclipse project per Bazel package with Java sources
(`.project`, `.classpath`, `.settings/org.eclipse.jdt.core.prefs` with the
toolchain's language level). Zed's Java extension runs unmodified jdtls,
which imports these projects natively. This extension only adjusts jdtls
settings (Maven/Gradle import off, Bazel's `bazel-*` symlinks excluded,
classpath changes applied without asking).

- Dependencies **inside the project view** become project references: jdtls
  compiles them from source, so navigation opens the real files and edits in
  the platform library are visible in a service immediately.
- Dependencies **outside the view** (other libraries in the monorepo, Maven
  jars) are the jars Bazel built, with their source jars attached.
- Source folders come from the `package` declarations
  (`src/main/java`, `src/test/java`, …); folders used only by `*_test` targets
  are marked as test sources.

Setup:

1. Install Zed's **Java** extension. It needs a recent JDK to run jdtls (see
   its docs; `lsp.jdtls.settings.java_home`). Lombok support is built in.
2. Open the **monorepo root** in Zed and open a Java file. The project view
   (the slice of the monorepo to import) is chosen without asking:
   - your `.ijwb/.bazelproject`, if you have one;
   - else the repository's team `.bazelproject`, if there is exactly one;
   - else an **automatic view**: it starts empty, and each Java file you open
     adds its Bazel package plus the in-repo packages its targets depend on
     directly (one `bazel query`), then syncs. Open a service and the platform
     library it uses comes in as source, so Ctrl+click opens the real files.
     It never imports the whole monorepo.

   To use a particular team view, run the task "bazel: use project view for
   Java: …" (`task: spawn`); that ends the automatic mode. The chosen view is
   recorded in `.eclipse/.bazelproject`. (Terminal equivalents: `zbazel java
   init [--view <file>]`, `zbazel java sync`.)
3. Nothing to add to `.gitignore`: the first sync adds the generated files
   (`.project`, `.classpath`, `.settings/`, `.zbazel-out/`, `.eclipse/`) to
   the repository's local `.git/info/exclude`, which is never committed and
   is shared by all worktrees. (Already tracked files of those names are not
   affected.)
4. Recommended `.bazelrc` entries (also used by the sample in
   `testdata/java-monorepo`):
   ```
   build --output_groups=+_source_jars   # sources for dependencies outside the view
   common --explicit_java_test_deps       # no implicit JUnit on the classpath
   build --nojava_header_compilation      # needed for Lombok with Bazel
   ```

**Auto sync.** The extension starts `zbazel lsp` whenever a Java or BUILD
file is open, and it keeps the projects in sync:

- on startup (if `.eclipse/.bazelproject` is missing it is created as by
  `zbazel java init`; if no view can be chosen automatically you get a
  notification asking you to pick one);
- when a `BUILD`, `BUILD.bazel`, `MODULE.bazel`, `.bzl` or `.bazelproject`
  file changes (saved in Zed or changed on disk, e.g. by `git pull`);
- when the project view or a file it imports changes, e.g. after the task
  "bazel: use project view for Java: …".

Changes are debounced (1.5 s), and changes during a sync give one more sync
afterwards. Progress ("Bazel sync") is shown in the status bar; Bazel's output
goes to `.eclipse/zbazel/sync.log`, and failures show a notification. The
sync only *analyzes* the code in your view (it never compiles it, so a
half-edited Java file can't make it fail) and builds the jars of libraries
outside the view. Bazel runs one command at a time, so the background sync
gives way to you: a ▶ build, test or run (or any `zbazel build|test|run`)
interrupts it like Ctrl+C, starts at once ("paused the Java sync for this
command"), and the sync resumes afterwards without applying anything half
done.

Changed projects are picked up by jdtls automatically. New and removed
projects too, without restarting anything: jdtls only imports projects by
itself at startup, so after a sync zbazel tells the running jdtls which
projects to import or drop (`java.project.changeImportedProjects`). It reaches
jdtls through the local HTTP port of `java-lsp-proxy`, the process Zed's Java
extension runs jdtls behind. CI checks this with the released proxy: a
package added while jdtls runs is imported and compiles, and removing it drops
the project. If jdtls can't be reached (e.g. a future Java extension release
changes the proxy), you get a notification to restart the Java language server
instead (`editor: restart language server`).
If a sync fails because a `BUILD` file has an error, the projects of the
packages that failed keep their previous configuration and no project is
removed, so jdtls keeps working while you fix the file.
The sync never overwrites a `.project`
it didn't write, and removes the projects it generated earlier that left the
view. `zbazel java sync` and the task "bazel: sync Java projects (for jdtls)"
still work for a manual sync.

Settings (`lsp.bazel-ls.settings.java` in Zed settings):

```json
{ "lsp": { "bazel-ls": { "settings": { "java": { "auto_sync": false } } } } }
```

`auto_sync` (default `true`) turns automatic syncs off; `enabled: false`
turns off everything Java-related (auto sync and the jdtls settings).

The end-to-end CI job checks this on `testdata/java-monorepo` with Bazel 9.3.1
and stock jdtls: sync, import, no errors in a service using the Lombok platform
library, and Ctrl+click from the service into the platform source (also on a
Lombok-generated getter).

## Installation (Linux, and Windows with WSL; macOS binaries are built but untested)

The extension isn't in Zed's extension registry yet; install it as a dev
extension from a release tag.

**Requirements**

- Zed 1.31 or newer (stable).
- Rust installed with [rustup](https://rustup.rs): Zed compiles dev
  extensions to WebAssembly with it. (Only Zed needs it; `zbazel` itself is
  downloaded prebuilt.)
- `bazel` or `bazelisk` on the `PATH` of your login shell.
- For Java: Zed's **Java** extension (Extensions page → search "Java"), which
  needs a recent JDK to run jdtls (see its docs; `lsp.jdtls.settings.java_home`).

**Steps**

1. Get the release:
   ```sh
   git clone --branch v0.1.0 https://github.com/mackiavelli/zed-bazel-extension.git
   ```
2. In Zed: command palette → `zed: install dev extension` → select the
   cloned folder. Zed builds the extension (the first build takes a minute).
3. Open your monorepo root in Zed and open a Java or BUILD file. Everything
   else happens by itself, with no commands to run:
   - the extension downloads `zbazel` for your platform from the
     [v0.1.0 release](https://github.com/mackiavelli/zed-bazel-extension/releases/tag/v0.1.0)
     (progress shows in the status bar) and starts it;
   - `zbazel` writes `.zed/tasks.json` for this checkout (hidden from git via
     `.git/info/exclude`) and keeps it up to date as packages come and go:
     ▶ next to Java tests and `main` methods runs Bazel, and `task: spawn`
     lists build and test for every subproject. If your repository already
     has a `.zed/tasks.json` that zbazel didn't write, it is left alone and a
     notification explains the choice;
   - for Java, it picks the project view and syncs the Java projects: your
     `.ijwb/.bazelproject`, else the repository's only team view, else an
     **automatic view** that grows with the Java files you open (see
     [Java support](#java-support-iteration-2)).
   **Zed on Windows with a WSL project:** Zed builds dev extensions on the
   Windows side. Clone this repository onto a Windows drive (e.g.
   `C:\src\zed-bazel-extension`, not a Box/OneDrive/Dropbox folder: Git
   can't fetch the grammar inside synced folders) with Git for Windows, and install Rust
   (rustup) on Windows too. Installing from a `\\wsl.localhost\...` folder
   is untested and likely fails at "compiling grammar 'starlark'" (Git for
   Windows distrusts such folders). Your monorepo stays in WSL (on its Linux file system, not
   `/mnt/c`): Bazel, `zbazel` (the Linux build) and jdtls all run there.
4. Optional: if `~/.local/bin` is on your `PATH`, `zbazel` links itself
   there so you can also use it in a terminal (`zbazel pick build`, …).
5. Recommended (one-time repository configuration, not required):
   - a `.bazelrc` entry, so builds started from Zed and from your terminal
     produce identical action keys (cache hits across worktrees too):
     ```
     build --incompatible_strict_action_env
     ```
   - Zed settings for a monorepo (`.zed/settings.json`):
     ```json
     { "file_scan_exclusions": ["**/.git", "**/bazel-*"] }
     ```

**Updating:** check out the new tag (`git fetch --tags && git checkout
vX.Y.Z`), then in Zed's Extensions page use "Rebuild" on the Bazel dev
extension. The extension downloads the matching `zbazel` and updates the
`~/.local/bin` link and the tasks' path to it.

**Settings** (Zed `settings.json`):

```json
{
  "lsp": {
    "bazel-ls": {
      // Use your own zbazel instead of the downloaded one.
      "binary": { "path": "/path/to/zbazel" },
      "settings": {
        "link_cli": true,               // link zbazel into ~/.local/bin (terminal use)
        "tasks": true,                  // keep .zed/tasks.json up to date
        "java": {
          "enabled": true,              // jdtls settings + auto sync
          "auto_sync": true
        }
      }
    }
  }
}
```

**Building `zbazel` yourself** (instead of the download): `cargo install
--path tools/zbazel`, then set `lsp.bazel-ls.binary.path` to it or put it on
`PATH` (the language server then doesn't link the downloaded one).

**Releasing** (maintainers): set the same version in `extension.toml`,
`Cargo.toml` and `tools/zbazel/Cargo.toml`, merge to `main`, then push a tag
`vX.Y.Z` (or create a release with the new tag `vX.Y.Z` on `main` on
GitHub's releases page). The Release workflow checks the versions, builds `zbazel` for
Linux (x86_64, arm64; static) and macOS (arm64, x86_64), and publishes them
with SHA-256 checksums.

## `zbazel`

```
zbazel build|test|run [--file PATH] [--target //pkg:name | :name] [--whole-package | --recursive]
                      [--scope //...|//dir/...|view:FILE.bazelproject] [--last]
                      [--java-package P] [--outer-class O] [--class C] [--method M]
                      [--filter-style regex|plain] [--dry-run] [-- <extra bazel flags>]
zbazel pick build|test [-- <extra bazel flags>]
zbazel targets --file PATH [--tests]
zbazel init [--dir PATH] [--force | --refresh] [--max-subprojects N]
zbazel java init [--view FILE.bazelproject] [--force]
zbazel java sync [-- <extra bazel flags>]
```

- Owning target: from the last sync's file → target map
  (`.eclipse/zbazel/targets.json`), so a ▶ starts Bazel right away; the
  output says "target from the last sync". For files the sync doesn't cover,
  or when the package's BUILD file changed since, a `bazel query`: the nearest
  BUILD package of the file, then `tests(same_pkg_direct_rdeps(file))` (falls
  back to tests in the package that depend on it transitively, e.g. for test
  helpers). `run` matches binaries by `main_class`.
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

Everything still missing for a production extension (with importance,
complexity and where the work happens) is in
[docs/ROADMAP.md](docs/ROADMAP.md). The most visible gaps today:

- Not in Zed's extension registry yet: installed as a dev extension.
- Bazel build errors and failed tests appear only in the terminal (paths are
  clickable), not as editor diagnostics.
- BUILD files have highlighting, outline and ▶ buttons, but no label
  navigation, completion or built-in formatting.
- No Java debugging; Ctrl+click into libraries outside the project view opens
  the source jar, not the workspace file.
- Tested on Linux only; macOS binaries are built but untested.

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

## License

Copyright (C) 2026 mackiavelli.

This program is free software: you can redistribute it and/or modify it under
the terms of the GNU General Public License as published by the Free Software
Foundation, version 3 of the License (GPL-3.0-only). It is distributed in the
hope that it will be useful, but WITHOUT ANY WARRANTY; without even the
implied warranty of MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See
[LICENSE](LICENSE) for the full text.
