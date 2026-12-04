# Deep dive: building from the editor, Java support, cross-project navigation

This covers the three top priorities:

1. **Run Bazel build/test/run from Zed, reusing the same Bazel cache as the
   command line** (and the team's remote cache).
2. **Java language support driven by what Bazel actually builds**: classpath,
   generated code, JDK level.
3. **Cross-project navigation.** Ctrl+click on a class from the shared
   *platform* library inside a microservice must open the real
   `platform/.../Foo.java`, not a decompiled class or a read-only copy.

Sources checked: Zed `main` (e0c88ef), `zed-extensions/java` (v6.8.31,
including its `java-lsp-proxy`), and `salesforce/bazel-eclipse`
(the Bazel JDT Language Server, "BJLS", updated June 2026).

## 0. Target setup (decided)

| Topic | Decision | Consequence for the design |
|---|---|---|
| Repo layout | One monorepo, **opened whole** in Zed; platform library in the same repo | Case A in §3: Ctrl+click into the platform's real source **is achievable** |
| Cache | **Local only**, one cache shared by all git worktrees | No Build-without-the-Bytes problems (§1.2 doesn't apply). Each worktree still has its own output base and Bazel server, so analysis isn't shared, but action outputs are, through the shared cache |
| Lombok | Used | Supported: the Java extension adds `-javaagent:lombok.jar` to jdtls in every launch mode, including a pinned `jdtls_home`. Point `lsp.jdtls.settings.lombok_jar` at the project's Lombok version |
| Bazel | **Bazel 3.x is the minimum** (WORKSPACE, no bzlmod) | See §0.1: **the current Salesforce plugin (BJLS) is not usable**. Our own Bazel-3-compatible aspect + generated Eclipse projects become the main path |
| Tests | **JUnit 4 and JUnit 5** | See §0.2: filter syntax depends on the test runner per target |
| OS | **Linux first**, macOS later | Build and test Linux x86_64/arm64 first; keep paths and shell usage POSIX; no Windows |

What follows from "whole monorepo + shared cache across worktrees":

- **The import must be scoped with a project view.** jdtls receives the
  repo root as its workspace folder, so without a `.bazelproject` BJLS would
  try to import everything. Default: the platform library + the service(s)
  you work on. The Maven/Gradle importers are turned off so stray
  `pom.xml`/`build.gradle` files in the monorepo are ignored.
- **One project view per worktree.** BJLS reads `.eclipse/.bazelproject`
  (gitignored, so new worktrees don't have it). The view should `import` a
  shared, committed file. Zed's `create_worktree` task hook can copy the
  personal view into each new worktree automatically. jdtls keeps one data
  directory per worktree path, so worktrees don't interfere.
- **Cross-worktree cache hits need stable action keys.** Keep absolute paths
  and leaking environment out of actions: `build --incompatible_strict_action_env`.
  Javac actions use execroot-relative paths, so Java hits the shared cache
  from any worktree.
- **Zed file scanning.** Exclude Bazel's convenience symlinks:
  `"file_scan_exclusions": ["**/bazel-*", ...defaults]`. Check `.gitignore`
  already lists them, and measure first-open time on the full monorepo.
- **Linux desktop launchers** (GNOME/KDE menu) can start Zed without your
  shell's `PATH`. Zed loads the login-shell environment for the worktree and
  tasks run in your shell, but the cache-sharing check in §5 step 1 must also
  be done with Zed started from the app menu.
- **Memory:** each open worktree means one Bazel server + one jdtls.
  Plan for this when several worktrees are open at once.

### 0.1 Bazel 3: what changes

Verified from the BJLS source (June 2026): it bundles the **2025 IntelliJ
aspects** (templated only for "Bazel 8+ / 9+"), gates `query --query_file`
on Bazel ≥ 6.2, and its aspect import is built with Bazel 8.1.1. Current
IntelliJ aspects use Starlark APIs that Bazel 3 doesn't have. **Current BJLS
is not an option on Bazel 3.** Older BJLS/BEF releases from the Bazel 3–4 era
would tie us to equally old jdtls versions, so they are not recommended either.

**New main path for Java (was the fallback):**

1. **Our own small aspect**, written for the Bazel 3 Starlark API and using
   feature detection (`hasattr`) so it also runs on newer Bazel. Per
   `java_*` target it writes a JSON file with: source dirs/files, output
   jars (class jar, ijar, source jar), generated-source jar (annotation
   processing), deps labels, compile classpath and runtime classpath. On
   Bazel 3 this uses `JavaInfo.outputs.jars`,
   `JavaInfo.annotation_processing`, `transitive_compile_time_jars`,
   `transitive_runtime_jars` and `struct.to_json()`. Newer Bazel versions
   need `json.encode` (Bazel ≥ 4) and `java_outputs`, so the aspect is
   templated per major version, as BJLS does.
2. **`bazel-ls` / `zbazel sync` generates Eclipse projects** (`.project`,
   `.classpath`, `.settings/org.eclipse.jdt.core.prefs`) for the targets
   or packages in the project view. **Stock jdtls imports Eclipse projects
   natively**, so there's no jdtls plugin and no jdtls version pinning.
   - In-view dependencies → `<classpathentry kind="src" path="/platform-core"/>`
     (a project reference). **This is what makes Ctrl+click open the real
     platform source.**
   - Out-of-view dependencies → `kind="lib"` jar + `sourcepath` = its
     `-src.jar`.
   - Generated sources → the gensrc jar as a library with source attachment.
   - JDK level from the Java toolchain → the JRE container (`JavaSE-8`/`-11`)
     mapped through jdtls `java.configuration.runtimes`. A JDK 8/11 for the
     project and a JDK 21+ to *run* jdtls must both be installed.
   - Where the files go: either next to the sources (simplest; gitignore
     `.project`, `.classpath`, `.settings/`) or in a shadow tree with Eclipse
     linked folders (no clutter; the prototype must show that jdtls then still
     reports real `file://` paths).
3. **jdtls**: the Java extension as is (latest jdtls, Lombok agent). Our
   extension only injects settings (Maven/Gradle import off, runtimes).

Effort for Java goes from "configure BJLS" to **our own aspect + project
generator**: a real component (estimate M–L), but it's Bazel-version-
independent and fully under our control.

**Other Bazel 3 points.** Items marked *(verify)* are from memory and must
be confirmed on your Bazel version during the prototype. I couldn't run
Bazel 3 here.

| Topic | Bazel 3 | Effect |
|---|---|---|
| `--test_filter` changes discard the analysis cache | Probably yes: `--trim_test_configuration` is **not on by default** before Bazel 6 *(verify: name and availability on 3.x)* | Running a single test may re-analyze. Measure; enable trimming in `.bazelrc` if available and safe |
| `--incompatible_strict_action_env`, `--disk_cache`, `--build_event_json_file`, `--java_debug` | Available | Cache sharing, BEP diagnostics and test debugging work as designed |
| `query` (`attr(srcs,…)`, `kind`, `rdeps`) | Available | Owning-target lookup works |
| `cquery --output=starlark`, `query --query_file` | Not usable *(verify starlark)* | Don't rely on them. Use aspects + plain `query` |
| WORKSPACE only (no bzlmod) | Yes | External jars from `rules_jvm_external`/`java_import` come from the aspect's classpath; source jars only if `fetch_sources = True` |
| JDK | Bazel 3 embeds JDK 11, projects typically Java 8/11 | jdtls runs on its own JDK 21+; the project JDK is configured separately |
| macOS later | Bazel 3 has **no native Apple-silicon build** | Runs under Rosetta 2 on M-series Macs. A note for the macOS phase |

### 0.2 JUnit 4 and JUnit 5

The **gutter buttons already cover both**: the Java extension matches any
annotation whose name ends in `Test` (`@Test` from either version,
`@ParameterizedTest`, `@RepeatedTest`), including nested classes. That
JUnit 5 `@Nested` classes produce `java-test-*-nested` tags with the outer
class captured needs verifying.

The **difference is in running the test**. `--test_filter` only sets
`TESTBRIDGE_TEST_ONLY`, and the *test runner* decides what that means:

| Runner on the target | Filter `zbazel` produces |
|---|---|
| Bazel's built-in runner (`java_test`, JUnit 4) | regex on `Class#method`: `com.foo.FooTest#testBar($\|\[)` (anchored, but allows `[0]` for Parameterized), class: `com.foo.FooTest#` |
| A JUnit 5 runner that reads `TESTBRIDGE_TEST_ONLY` (e.g. a custom or contrib runner) | that runner's syntax, usually `com.foo.FooTest#testBar` |
| JUnit 5 via `ConsoleLauncher` main class (`use_testrunner = False`) | `--test_filter` is **ignored**. Use `--test_arg=--select-method=com.foo.FooTest#testBar` |
| Nested classes | `Outer$Inner` binary name |

`zbazel` decides per target by inspecting it (`query --output=build`:
`use_testrunner`, `main_class`, generating macro). It also reads a small repo
config file that maps macros (e.g. your `junit5_test`) to a filter style.
Test results: both runners should write JUnit XML to `XML_OUTPUT_FILE`.
`ConsoleLauncher` doesn't by default, and then Bazel only records
pass/fail for the whole target. That determines how detailed the failure
diagnostics can be.

---

## 1. Running Bazel from the editor with a shared cache

### 1.1 What "shared cache" means, and what breaks it

There are three layers of caching. Running Bazel from Zed only reuses them
if Zed calls Bazel **exactly** the way your terminal does.

| Layer | Where it lives | What invalidates it when Zed runs Bazel |
|---|---|---|
| **Bazel server + in-memory analysis cache** | One server JVM per *(workspace, output base, startup options)* | Different **startup options** (`--output_base`, `--host_jvm_args`, a different `bazel` binary or version) start a *second server*. Different **build options** (`--config`, `-c`, `--define`, `--action_env`, ...) print *"discarding analysis cache"* and re-analyze |
| **Local action cache + output tree** (`bazel-out`) | Inside the output base | A different output base means a full rebuild. A different **action environment** (PATH etc. leaking into actions) gives new action keys, so everything re-executes |
| **Disk cache / remote cache** (`--disk_cache`, `--remote_cache`) | Shared directory or server | Different flags, toolchains or environment give different action keys, so cache misses |

What follows from this:

- **Run builds in Zed's terminal, through the user's shell, from the
  workspace root.** Zed tasks do exactly this. The same `bazel`/`bazelisk`
  binary, the same `.bazelrc`, and the same output base mean the **same
  server**. A `bazel build` started from Zed after one in your terminal
  is a no-op.
- **Environment leaks are the #1 cause of rebuilds.** On macOS, Zed started
  from the Dock or Spotlight can have a different `PATH` than your terminal.
  With `--incompatible_strict_action_env` off, `PATH` becomes part of the
  action keys, which means a full rebuild and remote-cache misses.
  Countermeasures:
  - add `build --incompatible_strict_action_env` to `.bazelrc`
    (recommended anyway for remote-cache hit rates);
  - Zed loads your login-shell environment for the worktree, and tasks run
    in your shell. We verify this in the prototype by comparing
    `bazel info` and `bazel aquery` action keys from Zed and from the
    terminal.
- **Changing flags that only affect tests is cheap.** `--test_filter`,
  `--test_arg`, `--java_debug` and `--test_output` are test options. Since
  Bazel 7, `--trim_test_configuration` (on by default) means they do **not**
  discard the analysis cache. So "run this one test method" costs nothing
  extra.
- **Changing these is also cheap:** `--aspects`, `--output_groups` and
  `--build_event_json_file` are not configuration options. IDE sync (aspects)
  and our result collection (BEP) therefore don't throw away your analysis
  cache.
- **Do not** let the IDE tooling use its own `--output_base` by default.
  That is what some IDE setups do to avoid lock contention, and it doubles
  disk use, memory (a second server JVM) and build time. Share the output
  base and queue commands instead (see 1.3).

### 1.2 Remote cache and "Build without the Bytes"

If you use a remote cache or remote execution, Bazel 7+ defaults to
`--remote_download_outputs=toplevel`. Intermediate outputs then **stay on the
server**. That is fine for builds and tests, but the IDE needs certain files
**on local disk**:

- dependency jars and source jars for jdtls,
- generated-source jars (annotation processors, protobuf),
- the runtime classpath for debugging.

For outputs requested through `--output_groups` on the top-level targets of
the sync, `toplevel` downloads them. That should be enough, but it needs
checking in the prototype. Fallback: add
`--remote_download_regex='.*\.(jar|srcjar)$'` to the IDE's sync flags only.

Recommended `.bazelrc` additions (to agree with the build owners):

```
build --incompatible_strict_action_env        # stable action keys → cache hits
build --output_groups=+_source_jars           # source jars for navigation into non-imported deps
common --explicit_java_test_deps              # no implicit JUnit on the classpath (confuses IDEs)
build:ide --remote_download_regex='.*\.(jar|srcjar)$'   # only if prototype shows missing jars
```

### 1.3 Contention: one Bazel command at a time

A Bazel server runs **one command at a time** per output base. A second
command prints *"Another command is running … Waiting"*. With a shared
output base, an IDE sync, your test run and your terminal build queue
behind each other. The design rules are:

- Sync is **never automatic for the whole view**. BJLS already follows this
  ("A sync can take very long time. Therefore BEF and BJLS will never sync
  automatically"). Only cheap, scoped classpath updates run automatically.
- `bazel-ls` serializes its own Bazel calls and shows "waiting for Bazel
  lock" as progress, not as an error.
- Background queries use `bazel query` (no build, fast) and keep results in
  a cache, so the gutter ▶ buttons don't need Bazel just to find a target.

### 1.4 Entry points in Zed

| Where | Mechanism | Command |
|---|---|---|
| ▶ on a target in `BUILD` | our `runnables.scm` + `tasks.json` (we own the Starlark language) | `bazel build/test/run //pkg:name` |
| ▶ on a Java test method/class | project `.zed/tasks.json` with `tags: ["java-test-method", ...]`, which overrides the Java extension's Maven/Gradle task | `zbazel test --file $ZED_FILE --class … --method …` → `bazel test //owning:target --test_filter=pkg.Class#method` |
| ▶ on `main` | tag `java-main` | `bazel run //owning:binary` |
| Task picker / keybinding | `.zed/tasks.json` | "Bazel: build current package", "test current package", "rerun last", "rerun failed", "sync" |
| Code lens (optional) | `bazel-ls` | Same commands, shown above classes |

`zbazel` is a small helper that:

1. maps a file to its owning target. It uses the `bazel-ls` cache when
   available, otherwise `bazel query 'attr(srcs, <file>, //pkg:*)'` in the
   nearest package. When several targets match it prefers `*_test`, then
   asks.
2. builds the test filter for the framework (JUnit 4/5:
   `pkg.Class#method`; nested classes are `Outer$Inner`).
3. `exec`s Bazel with the user's flags plus `--build_event_json_file`. The
   output streams live into Zed's terminal, with clickable
   `path:line` links.

`bazel-ls` watches the BEP file and turns compile errors and failed tests
into **diagnostics** (inline and in the Project Diagnostics panel). It clears
them on the next green run.

---

## 2. Java language support based on Bazel's outputs

### 2.1 What jdtls needs, and where Bazel has it

| jdtls needs | Bazel source | How it's obtained |
|---|---|---|
| Source folders per project | `srcs` of in-view `java_library`/`java_test`/`java_binary` | query + aspect |
| Compile classpath | `JavaInfo` of deps: jars (BJLS prefers full jars over header jars) | aspect on sync targets, output groups make Bazel build them |
| Sources of deps not in the view | `-src.jar` (`_source_jars` output group) | build with `--output_groups=+_source_jars` |
| Generated code (annotation processors, protobuf, gRPC) | `generated_source_jar` / gensrc jars, `java_proto_library` srcjars | aspect output groups |
| JDK + language level | `java_toolchain` / `java_runtime` | query `JavaToolchainInfo` |
| Test vs main classpath | test targets | mapped per project |
| Runtime classpath (debug/launch) | transitive runtime jars | aspect |

### 2.2 Recommendation: reuse BJLS inside the Java extension's jdtls

BJLS (Salesforce, EPL-2.0) is a set of jdtls plugin bundles. It provides
exactly this:

- a **Bazel project importer** for jdtls, driven by **`.bazelproject`
  project views** (the same format as IntelliJ, so existing team files can be
  `import`ed),
- classpath computation using **the aspects from the IntelliJ Bazel plugin**,
- **project-to-project wiring** (the basis for §3),
- source-jar attachment, generated sources, toolchain-derived JDK level,
- workspace commands `java.bazel.syncProjects` and
  `java.bazel.updateClasspaths`.

How it plugs into Zed without forking the Java extension:

1. Our extension downloads the BJLS bundle jars (from its releases).
2. Through `language_server_additional_initialization_options("jdtls")` we
   add `{"bundles": [<bjls jars>]}`. Zed's merge appends to arrays (checked:
   `union_json_value_into`), so this coexists with the Java extension's own
   java-debug bundle. We also add settings that turn off the Maven/Gradle
   importers for this workspace.
3. **Version pinning, a must.** BJLS is built against **jdtls 1.45**. The
   Java extension downloads the *latest* jdtls by default. jdtls plugins are
   OSGi bundles tied to Eclipse platform versions, so we pin: `lsp.jdtls.settings.jdtls_home`
   points at a matching jdtls (our extension can download it), with
   `check_updates: "never"`. The prototype must confirm which jdtls versions
   BJLS works with.
4. **Triggering sync.** jdtls workspace commands can only be sent by Zed
   when the user picks a jdtls code action or lens. Options, in order of
   preference:
   - initial import runs automatically when jdtls opens a fresh workspace,
   - BJLS's build support reacts to `BUILD` / `.bazelproject` changes
     (classpath update),
   - "Bazel: Sync Java" task: the task restarts jdtls with a cleared
     workspace data dir (crude but reliable),
   - if needed, a tiny wrapper around jdtls that adds a
     `java.bazel.syncProjects` call. The Java extension supports a custom
     launcher, so this needs no fork.

Fallback if BJLS fails the prototype: `bazel-ls` runs the same aspects
itself and writes Eclipse `.project`/`.classpath` files (in a shadow
directory with linked folders), which stock jdtls imports natively. This
means more work for us, but no dependence on BJLS's jdtls version.

### 2.3 How fresh the information is

- **Code in imported (in-view) projects:** JDT compiles it incrementally
  itself as you type. **No Bazel build is needed** to see changes across
  projects. This is what makes the IDE feel instant.
- **Jar dependencies (not in view):** current as of the last Bazel build of
  those targets. After `bazel build`, the jars in `bazel-bin` change in
  place, and a classpath update makes jdtls pick them up.
- **Annotation processors:** generated code comes from Bazel's gensrc jars,
  so it's stale until rebuilt. **Lombok** is handled live by the Java
  extension's agent. Dagger/AutoValue/MapStruct/Immutables are
  Bazel-refreshed. Which processors do you use?
- **Protobuf:** navigation goes to the *generated Java* inside the srcjar
  (read-only), not to the `.proto`. Going to the `.proto` would need extra
  work in `bazel-ls`.

### 2.4 Scale

jdtls keeps the full model of every imported project in memory. For a large
monorepo:

- **Import a slice**: your services + platform + whatever you actively edit
  (project view `directories`). Everything else comes in as jars.
- BJLS `target_provisioning_strategy`: `project-per-package` (one project
  per Bazel package, fewer projects, works well with Maven-style
  `glob(["src/main/java/**"])`) vs `project-per-target` (exact Bazel
  visibility, many more projects). Choose based on how your BUILD files look.
- jdtls heap: set `lsp.jdtls.settings.max_memory` (e.g. `8G`) and measure.

---

## 3. Ctrl+click into the platform library's real source

### 3.1 Why you get decompiled or read-only classes today

When jdtls sees a dependency as a **jar**, navigation goes to a `jdt://`
URI. The Java extension's proxy turns that into a temporary file holding
either attached source from a `-src.jar` or **decompiled** bytecode. That
file is a read-only copy: you can't edit it, rename across it, or find
references into the real code.

To land on the real file, the platform library must be a **source project
in jdtls**, and the microservice's project must **depend on that project**
instead of the platform jar.

### 3.2 What's needed, depending on where the platform lives

**Case A: the platform is in the same Bazel workspace (monorepo).** This
is the likely case, and it fully works.

- Put the platform directories in the project view:
  ```
  directories:
    services/my-service
    platform/
  derive_targets_from_directories: true
  ```
- BJLS resolves every dependency **project-first**: if the dep's target
  label belongs to an imported project, it wires a *project dependency*
  instead of the jar (from BJLS docs: *"Every dependency will be checked for
  a project first … If a project is found it will be used and wired as a
  dependency"*).
- Result: Ctrl+click opens `platform/src/main/java/.../Foo.java`, the
  real, editable file. Find-references and rename work across
  service↔platform. Edits to platform code are visible in the service
  **immediately** (JDT compiles them; no Bazel build needed).
- Cost: jdtls indexes the platform. For one shared library that is usually
  acceptable and it's exactly what IntelliJ does.
- Rule: a dependency **outside** the project view is a jar, and Ctrl+click
  opens attached source (read-only, from `-src.jar`) or a decompiled class
  if no source jar exists. So: **always include the platform in the view.**
  We can make this the default in a team `.bazelproject`. Also enable
  `--output_groups=+_source_jars` so that anything left out still shows
  real source rather than decompiled code.

**Case B: the platform is a separate repository / Bazel module** (e.g.
`bazel_dep(name = "platform")` or a Maven artifact via
`rules_jvm_external`). This is harder.

- As a **Maven artifact**, the best you get is the published `-sources.jar`
  (read-only). Opening the real checkout is not possible without an
  override.
- As a **Bazel module**, a `local_path_override(module_name = "platform",
  path = "../platform")` in your (uncommitted) `MODULE.bazel`, or
  `--override_module=platform=../platform` in a user `.bazelrc`, makes Bazel
  build from your local checkout. BJLS has *limited* support for external
  workspaces: the external workspace must also be imported. This needs a
  prototype. The alternative is a Zed project with both folders open and
  `bazel-ls` mapping `@platform//…` labels to the checkout.

### 3.3 A safety net we could build

For dependencies that remain jars (case A outside the view, or case B), a
`bazel-ls` feature could map class name → workspace file (from sync data)
and, on a decompiled or temp file, offer a code action **"Open real source
in workspace"**. This doesn't make Ctrl+click itself go there. Rewriting
jdtls's answers would require replacing the Java extension's proxy, so we
keep it as an optional later item.

---

## 4. What we build vs. what we reuse

| Piece | Build / reuse | Effort |
|---|---|---|
| Zed extension: BUILD/Starlark language, tasks, runnables, settings injection into jdtls, BJLS + pinned jdtls download | **Build** (Rust/WASM) | S–M |
| `zbazel` helper (owning target, test filter, exec Bazel + BEP) | **Build** | S |
| `.zed/tasks.json` generator (Java tag bindings) + recommended `.zed/settings.json` | **Build** (part of `zbazel init`) | S |
| BEP → diagnostics | **Build** (`bazel-ls`) | M |
| Java project import, classpath, project-to-project wiring, source jars, generated code | **Reuse BJLS** (fallback: generate Eclipse projects ourselves) | Prototype S, fallback L |
| Java language features (completion, navigation, refactoring) | **Reuse** jdtls through the Java extension | — |
| Java test debugging | Prototype, then locator | M |

## 5. Prototype plan (decides go/no-go)

Run against a slice of your real monorepo: one microservice + platform.

1. **Cache sharing**: `bazel build //svc/...` in the terminal, then the same
   build from a Zed task, must give *"0 processes"* / all cached, with no
   "discarding analysis cache". Repeat with Zed launched from the Dock
   (macOS).
2. **Test from gutter**: ▶ on a JUnit method runs exactly that method via
   `--test_filter`. The second run doesn't re-analyze.
3. **BJLS in Zed**: jdtls with the BJLS bundles (pinned jdtls) imports the
   project view; no red errors in the service.
4. **Cross-project Ctrl+click**: from the service into a platform class opens
   `platform/.../X.java` (a `file://` URI, editable); find-references from
   the platform class lists usages in the service.
5. **Out-of-view dependency**: Ctrl+click shows attached source (not
   decompiled) once `_source_jars` is built.
6. **Second worktree**: create a git worktree from Zed. The project view is
   copied by the hook, and a build there is served from the shared cache
   (only analysis repeats).
7. **Scale**: jdtls memory and import time for the slice, and for 5× the
   slice.

## 6. Remaining open questions

1. Are BUILD files **Maven-style** (one `java_library` globbing
   `src/main/java/**`) or **fine-grained** (one target per Java package)?
   This picks the BJLS provisioning strategy.
2. Other annotation processors besides Lombok (Dagger, MapStruct,
   AutoValue, Immutables…)? These are refreshed by Bazel, not live.
3. Do teams already have **`.bazelproject` files** from IntelliJ?
4. How do you run **JUnit 5** on Bazel 3: a custom macro/runner (which one), or
   `ConsoleLauncher` as `main_class`? Please share one JUnit 5 test target's
   BUILD definition.
5. Exact Bazel version (3.x), Java language level, and is `rules_jvm_external`
   used (with `fetch_sources`)?
6. Would upgrading Bazel be on the table later? Many things get simpler from
   Bazel 6, but the design doesn't depend on it.
