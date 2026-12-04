# Zed ↔ Bazel: capability analysis and integration design

Status: analysis, before implementation. Checked against Zed source at
`main` `e0c88ef` (2026-12-04; app version 1.33.0-dev). Current releases:
stable **1.31.0**, preview 1.32.0. Also checked: the current
`zed-extensions/java` extension (v6.8.31).

Versions: the Zed app version (1.x) and the extension API version
(`zed_extension_api` 0.x) are separate. **Stable and Preview Zed builds load
extensions up to API 0.7.0**; API 0.8.0 is accepted only by Dev/Nightly builds
and is not on crates.io. **This extension targets `zed_extension_api` 0.7.0.**
Everything this design uses (cross-server config injection, debug locators,
context servers, `process:exec`) is already in the 0.6/0.7 API. 0.8.0 only adds
settings JSON schemas, bzip2 downloads and IPv6 in the debugger API.

Goal: an IntelliJ-class Bazel experience in Zed for a large, multi-language
monorepo where Java is the main language.

---

## 1. What a Zed extension can do

An extension is a directory with `extension.toml`. It can also have a Rust
crate, compiled to WebAssembly (WASI preview 2), that runs inside Zed in a
sandbox. Here is what the manifest and the WIT interface
(`crates/extension_api/wit/since_v0.6.0/extension.wit`, the interface for API 0.6–0.7) allow:

| Contribution | How | Relevance to Bazel |
|---|---|---|
| **Languages** | `languages/<name>/config.toml` + tree-sitter queries | `BUILD`, `BUILD.bazel`, `*.bzl`, `WORKSPACE`, `MODULE.bazel`, `.bazelrc`, `.bazelproject` |
| **Grammars** | `[grammars.x]` pointing to a tree-sitter repo + commit | tree-sitter-starlark; a small bazelrc / project-view grammar |
| **Queries** | `highlights`, `brackets`, `outline`, `indents`, `injections`, `textobjects`, `overrides`, **`runnables.scm`** | Outline = list of targets in a BUILD file; runnables = ▶ gutter buttons on targets |
| **Language tasks** | `languages/<name>/tasks.json` (static templates) | `bazel build/test/run` for the target under the cursor in a BUILD file |
| **Language servers** | `[language_servers.x] languages = [...]`, Rust code returns the launch command | The main integration point (see §3). Can attach to **any** language by name, including `Java` from another extension |
| **Inject config into other servers** | `language_server_additional_initialization_options` / `..._additional_workspace_configuration(target_server_id)` | Our extension can configure **jdtls, gopls, clangd, pyright, rust-analyzer** for Bazel without forking their extensions (checked: `lsp_store.rs` merges these into the target's options) |
| **Debug adapters** | `[debug_adapters.x]` + `get_dap_binary` | Not needed. Reuse the Java / CodeLLDB / Delve / debugpy adapters |
| **Debug locators** | `[debug_locators.x]` + `dap_locator_create_scenario` / `run_dap_locator` | Turn a `bazel run/test` task into a debug session (build first, then resolve the binary) |
| **Context servers (MCP)** | `[context_servers.x]` | Bazel tools for Zed's agent: query, build, test, explain failures |
| **Slash commands / docs indexing** | `[slash_commands.x]` | Legacy text-thread feature. Low value |
| **Snippets, themes, icon themes** | static files | BUILD rule snippets; icons for BUILD files |

Host functions available to the WASM code:

- `worktree.read_text_file(path)`, `worktree.which(bin)`, `worktree.shell_env()`, `worktree.root_path()`
- `process::Command::run` (synchronous, gated by the `process:exec` capability)
- `download_file` (GitHub releases etc.), `make_file_executable`, `npm_install_package`
- `github_release_by_tag_name`, `latest_github_release`, `http_client`
- `get_settings` (read the user's `lsp.<id>.settings`, `binary`, etc.)
- `set_language_server_installation_status`

Tasks and runnables (the Zed side, not the extension API):

- Task templates support variables: `ZED_FILE`, `ZED_RELATIVE_FILE`,
  `ZED_RELATIVE_DIR`, `ZED_DIRNAME`, `ZED_STEM`, `ZED_SYMBOL`, `ZED_ROW`,
  `ZED_COLUMN`, `ZED_SELECTED_TEXT`, `ZED_WORKTREE_ROOT`, `ZED_RUNNABLE_SYMBOL`,
  git SHA/repo variables, and **`ZED_CUSTOM_<capture>`** for every named
  capture in a `runnables.scm` match.
- A task in a project or global `tasks.json` with `"tags": ["<runnable-tag>"]`
  **overrides the gutter ▶ action** for that tag, **in any language**,
  including languages owned by another extension. This is the main way to
  bring Bazel to Java test methods (see §4.2).
- Tasks run in Zed's terminal. Bazel's colored, streaming output works, and
  `path:line:col` locations in it are clickable.
- Hooks: currently only `create_worktree`.
- Users can bind tasks to keys with `task::Spawn {task_name}`.

LSP features Zed's client supports (checked in `crates/lsp/src/lsp.rs`):
diagnostics (push and pull), code actions, **code lens** (shown when
`"code_lens": "on"`; Zed already uses this for gopls "run test"),
`workspace/executeCommand`, inlay hints, semantic tokens, `$/progress` (work
done), `window/showMessageRequest`, `window/showDocument`,
`didChangeWatchedFiles`, workspace folders, workspace symbols, rename,
references, hover, completion, signature help, formatting.

## 2. What a Zed extension cannot do

These are hard limits today. Each one maps to a missing IntelliJ feature.

1. **No custom UI.** No tool windows, tree views, side panels, status-bar
   items, dialogs, webviews or file-tree decorations. So there is no target
   tree, no "Bazel sync" panel, no run-configuration editor, and **no
   test-results tree**. Zed has no test explorer at all.
2. **No editor actions or keybindings from extensions.** Extensions cannot
   register command-palette actions. The workarounds are tasks (shown in the
   task picker, can be bound to keys by the user), LSP code actions and LSP
   code lenses.
3. **Runnables and `tasks.json` apply only to languages the extension
   defines.** We cannot ship `runnables.scm` or language tasks for `Java`,
   because the Java extension owns that language. The workaround is to bind
   to the Java extension's **runnable tags** from a project
   `.zed/tasks.json`, or to use code lenses from our own language server.
4. **No dynamic task variables for extension languages.** Built-in languages
   (Rust, Go, Python) have a Rust `ContextProvider` that can compute
   variables. Extension languages only get static `tasks.json`
   (`ContextProviderWithTasks`). Anything computed, such as "which Bazel
   target owns this file", must happen when the task runs, in a helper CLI.
5. **The WASM code is a thin, short-lived controller.** `process::run` blocks
   and collects output. There is no background thread, no file watching, no
   long-lived state, and no writes outside the extension's own work
   directory. It **cannot write `.zed/tasks.json`** or edit settings. Real
   work must live in a **native process** that Zed launches: an LSP server,
   an MCP server, or a task command.
6. **Extensions cannot change Zed settings** such as `file_scan_exclusions`,
   `code_lens` or per-language `language_servers`. The user must set these.
   We document them, or a companion CLI writes `.zed/settings.json`.
7. **No shared project model.** Each language server builds its own view of
   the code. IntelliJ's single "sync, then every language plugin reads the
   model" design has to become "sync, then feed each language server what it
   needs" (classpath, compile_commands.json, GOPACKAGESDRIVER,
   rust-project.json, ...).
8. **No events for "build finished" or "file saved"** for extensions. A
   language server attached to the language gets `didSave` and
   `didChangeWatchedFiles`, which is enough.
9. **The task output is a terminal.** It is not structured. Structured results
   (failed tests, compile errors) can only come back as **LSP diagnostics**
   (shown in Zed's Project Diagnostics panel and inline). Our server can make
   them by reading Bazel's Build Event Protocol (BEP) and `test.xml`.

## 3. How IntelliJ's Bazel support maps onto Zed

There are two IntelliJ plugins: Google's "Bazel for IntelliJ" (aspect sync
and the newer *query sync*) and JetBrains' newer "Bazel" plugin (from the
`hirschgarten` repo, based on BSP). Their features, and the Zed mechanism for
each:

| IntelliJ feature | Zed mechanism | Feasibility |
|---|---|---|
| **Project view** (`.bazelproject`: directories, targets, `derive_targets_from_directories`, languages, build flags) | Our own language for highlighting. Our LSP parses it and uses it to scope the sync and every language server | ✅ Full |
| **Sync** (aspects collect the target graph, classpath, generated sources, source jars) | Native `bazel-ls` runs `bazel query`/`cquery` + aspects. Triggered on startup, on BUILD save, or by code lens/task "Bazel: Sync". Progress through `$/progress` | ✅ Full, but no sync UI (progress + diagnostics only) |
| **Java editing** (classpath, generated code, jump into deps) | jdtls with a **Bazel import plugin** (`bundles`), configured through `additional_initialization_options`. Candidate: Salesforce's `bazel-eclipse` jdtls bundle (it already reads `.bazelproject` project views). Fallback: generate Eclipse `.classpath` / a JDT project from aspect output. **Built:** the fallback (`zbazel java sync`, own aspect → Eclipse projects for stock jdtls); BJLS didn't work on Bazel 9, see BUILD_AND_JAVA.md §2.3 | ✅ The biggest work item and the biggest risk |
| **Kotlin / Scala** | Kotlin: kotlin-lsp + generated classpath. Scala: Metals over BSP (Bazel BSP) | 🟡 Later phase |
| **Go** | gopls + rules_go `gopackagesdriver`, set through injected gopls workspace config (`build.env.GOPACKAGESDRIVER`) | ✅ Known recipe |
| **C/C++** | clangd + `compile_commands.json` generated by the sync (Hedron-style aspect). Point clangd at it (`compilationDatabasePath`) | ✅ Known recipe |
| **Python** | pyright/basedpyright `extraPaths` from runfiles / `PyInfo` imports | 🟡 Workable, imperfect |
| **Rust** | rust-analyzer + `rust-project.json` (rules_rust `gen_rust_project`, or `discoverConfig`) | ✅ Known recipe |
| **TypeScript** | tsserver/vtsls with `rootDirs` into `bazel-bin` | 🟡 Depends on the repo's rules_ts setup |
| **BUILD / Starlark editing**: highlight, outline, label completion, go to label, find references, hover on rule docs, buildifier format and lint | tree-sitter + our LSP (labels, packages, targets, `load()`), optionally with **starpls** for Starlark type checking. buildifier as formatter (LSP formatting, or Zed `formatter.external`) | ✅ Full |
| **Gutter ▶ on BUILD targets** | `runnables.scm` in our Starlark language + `tasks.json` (`bazel build/test/run //pkg:$ZED_CUSTOM_target`) | ✅ Full |
| **Gutter ▶ on Java tests / main** | Project `.zed/tasks.json` bound to the Java extension's tags (`java-test-method`, `java-test-class`, `java-main`, `java-test-all`), running a helper that finds the owning target and runs `bazel test --test_filter=<fqcn>#<method>`. Also: code lenses from `bazel-ls` ("▶ Test", "Debug", "Build target") | ✅ Full (needs a generated `.zed/tasks.json`) |
| **Gutter ▶ for Go / Python / C++ / Rust tests** | Same tag-binding approach. Built-in languages also have tags (`go-test`, `rust-test`, `python-pytest-*`, ...) | ✅ |
| **Run configurations** | Tasks (picker, re-run last, keybindings) + `.zed/debug.json` | 🟡 No editor UI; tasks are JSON |
| **Test results tree** | ❌ Not possible. Second best: streamed terminal output + failed tests from `test.xml` as diagnostics at the failing line + "rerun failed" task | 🔴 Needs Zed upstream |
| **Problems view from build output** | BEP (`--build_event_json_file`) → `bazel-ls` → `publishDiagnostics` → Project Diagnostics panel | ✅ |
| **Debug Java** | Debug locator: `bazel test --java_debug` / `java_binary --debug` and **attach** the Java adapter on port 5005; or **launch** with the runtime classpath from cquery | 🟡 Needs a spike (attach timing, Java adapter attach support) |
| **Debug Go / C++ / Rust / Python** | Locator: `bazel build` → `cquery --output=files` → launch Delve / CodeLLDB / debugpy on `bazel-bin/...` | ✅ |
| **Target tree / "open BUILD file" / "copy label"** | Workspace symbols (targets), LSP code actions ("Copy label", "Open BUILD file", "Add directory to project view"), go to definition on labels | 🟡 No tree; code actions and symbol search instead |
| **Partial sync / working set** | Project view + `bazel-ls` syncs only the targets for opened directories (like query sync), adding on demand | ✅ Design choice |
| **Fast build / hotswap** | ❌ Out of scope | 🔴 |
| **Bazel-aware AI assistance** | MCP context server exposing query/build/test/BEP-failure tools to Zed's agent | ✅ (IntelliJ does not have this) |

## 4. Proposed architecture

```
┌──────────────────────────── Zed ────────────────────────────┐
│  zed-bazel extension (Rust → WASM)                          │
│   • languages: Starlark/BUILD, bazelrc, project view        │
│   • runnables.scm + tasks.json for BUILD targets            │
│   • language server "bazel-ls" attached to Starlark, Java,  │
│     Kotlin, Go, C++, Python, Rust, TS (opt-in per lang)     │
│   • injects config into jdtls / gopls / clangd / ...        │
│   • debug locator "bazel"                                    │
│   • context server "bazel-mcp"                               │
│   • downloads/locates the native binary below               │
└───────────────┬──────────────────────────────┬──────────────┘
                │ LSP (stdio)                  │ tasks (terminal)
      ┌─────────▼──────────┐          ┌────────▼──────────────┐
      │ bazel-ls (native)  │          │ zbazel CLI (same bin) │
      │ project model      │◄────────►│ target-for-file,      │
      │ sync, BEP→diags    │  cache   │ test with filter,     │
      │ BUILD lang feats   │          │ run, debug-prepare,   │
      │ code lens/actions  │          │ gen .zed/{tasks,debug,│
      │ per-lang artifacts │          │ settings}.json        │
      └─────────┬──────────┘          └───────────────────────┘
                │ bazel query / cquery / aspects / BEP
                ▼
             Bazel
```

### 4.1 Components

1. **Extension (WASM), small.** Manifest, grammars, queries, tasks and
   snippets, plus Rust code that:
   - finds `bazel-ls` (user setting → `$PATH` → GitHub release download),
   - finds the Bazel binary (`bazelisk`/`bazel` via `worktree.which`, or the
     setting),
   - returns `additional_initialization_options` for `jdtls` (bazel
     `bundles`, import settings, turn off the Maven/Gradle importers) and
     `additional_workspace_configuration` for `gopls`, `clangd`, `pyright`,
     `rust-analyzer`,
   - implements the `bazel` debug locator,
   - launches the MCP server.
2. **`bazel-ls`, native (Rust), does the real work.**
   - Workspace detection (`MODULE.bazel` / `WORKSPACE`), bzlmod repo mapping,
     output base.
   - Project view parsing → target set → query/aspect sync, with a cache in
     `~/.cache` keyed by workspace.
   - Starlark/BUILD language features: label completion/definition, target
     symbols, `load()` resolution, buildifier formatting and lint
     diagnostics.
   - For every language: code lenses above tests and mains ("Test",
     "Debug", "Build //pkg:target"), code actions ("Copy label", "Open BUILD",
     "Add to project view").
   - BEP watcher: compile errors and test failures → diagnostics.
   - Artifact generation for other servers: `compile_commands.json`,
     `rust-project.json`, Python paths, and the Java import (or
     `.classpath`).
   - Optional, through `executeCommand`: write `.zed/tasks.json` and
     `.zed/debug.json` with the tag bindings from §4.2, and suggest
     `.zed/settings.json` (exclusions, `code_lens: on`).
3. **`zbazel` CLI (same binary).** Called by tasks so builds stream in Zed's
   terminal. Example: `zbazel test --file $ZED_FILE --class
   $ZED_CUSTOM_java_class_name --method $ZED_CUSTOM_java_method_name`. It
   resolves the owning target (`attr(srcs, …)` query or the cached model),
   builds the language-specific `--test_filter`, and `exec`s Bazel with
   `--build_event_json_file` so `bazel-ls` picks up the results.

### 4.2 How Java test/run buttons get Bazel behavior

The Java extension already places ▶ buttons with tags and captures:

| Tag | Captures available as `ZED_CUSTOM_*` |
|---|---|
| `java-main` | `java_package_name`, `java_class_name` |
| `java-test-method` / `-nested` | `java_package_name`, `java_class_name`, `java_outer_class_name`, `java_method_name` |
| `java-test-class` / `-nested` | `java_package_name`, `java_class_name`, `java_outer_class_name` |
| `java-test-all` | — |

A project `.zed/tasks.json` (generated by `zbazel init`) with
`"tags": ["java-test-method", "java-test-method-nested"]` takes priority
over the extension's Maven/Gradle task. The ▶ button then runs `bazel test`
on the owning target. The same applies to Go/Rust/Python/C++ tags.

## 5. Risks and open questions

1. **Java import at monorepo scale.** jdtls holds the whole Java model in
   memory. A project view that limits directories and targets is required,
   exactly as with IntelliJ. We need a spike: Salesforce's bazel jdtls bundle
   vs. our own classpath generation, measured on your repo.
2. **Zed worktree scanning of a huge repo.** Zed indexes every file in the
   opened folder. Recommend opening the repo root with `file_scan_exclusions`
   for `bazel-*`, plus `.gitignore` as usual, and measure. Opening a
   subdirectory breaks label resolution unless `bazel-ls` finds the workspace
   root upward. It should.
3. **Java debug flow.** `--java_debug` blocks until a debugger attaches, but a
   locator's build step must *finish* first. This probably needs "launch with
   the computed classpath" instead of attach for `java_binary`, and
   "terminal task + attach scenario" for tests. Spike needed.
4. **No test tree.** Accept diagnostics plus terminal output, or contribute a
   test explorer upstream to Zed (large effort).
5. **API version.** Target `zed_extension_api` **0.7.0**: Stable and Preview
   Zed (1.30, 1.31, 1.32) refuse extensions built against 0.8.0, which is
   Dev/Nightly only and unpublished. Move up when 0.8.0 reaches stable.
6. **Remote development (SSH)**: language servers run on the remote host. The
   design works as long as `bazel-ls` is downloadable for that platform.

## 6. Suggested roadmap

| Phase | Delivers | Exit criterion |
|---|---|---|
| **0. Spikes** (1–2 wk) | jdtls + bazel bundle on a slice of the monorepo; `--test_filter` per language; Java debug attach | Go to definition across targets and a green `bazel test` from the Java ▶ button |
| **1. BUILD files** | Starlark/bazelrc/project-view languages, highlighting, outline, BUILD ▶ tasks, buildifier | Daily use when editing BUILD files |
| **2. `bazel-ls` core** | Workspace model, label navigation/completion, code lenses, `zbazel` CLI, `.zed/tasks.json` generation | Java tests run under Bazel from the gutter |
| **3. Java** | jdtls injection, project-view-driven import, BEP diagnostics | Red squiggles from `bazel build` in the Diagnostics panel; jdtls resolves deps |
| **4. Debugging** | `bazel` locator for Java, Go, C++ | One-click debug of a test |
| **5. Other languages** | gopls driver, clangd compdb, rust-project, pyright paths | Per language |
| **6. MCP** | Bazel tools for the agent | Agent can query, build and test |

## 7. Questions for you

1. Which languages besides Java matter, in priority order (Kotlin, Go, C++,
   Python, TS, Scala)?
2. Bzlmod (`MODULE.bazel`) or `WORKSPACE`? Which Bazel version? Is
   `bazelisk` used?
3. Do teams already keep `.bazelproject` files from IntelliJ? Reusing them is
   the cheapest way to scope the sync.
4. Test frameworks for Java (JUnit 4/5, and is a custom test runner in use)?
   This determines the `--test_filter` syntax.
5. Platforms: macOS/Linux only, or also Windows? Is remote development over
   SSH used?
