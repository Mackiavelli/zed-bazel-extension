# Roadmap: what a production extension still needs

What is still missing for a production-ready extension. Already built and
tested in CI, so not listed:

- Bazel build/test/run from the editor (▶ buttons, tasks, subproject list).
- Java support through `zbazel java sync` (own aspect, Eclipse projects, stock
  jdtls).
- Auto sync with restart-free project import.
- Sync robustness: broken BUILD files keep their projects, deep packages are
  imported, generated files are excluded from git.

Design background: [ANALYSIS.md](ANALYSIS.md),
[BUILD_AND_JAVA.md](BUILD_AND_JAVA.md).

**Legend**

- **Importance:** **P0** blocks real use by the team · **P1** expected of a
  production extension · **P2** nice to have
- **Complexity:** **S** ≤ 1 day · **M** 2–5 days · **L** 1–3 weeks
- **Tags** (where the work happens):
  - `zbazel`: Rust CLI and language server
  - `ext`: the Zed extension (WebAssembly)
  - `aspect`: the Bazel aspect in Starlark
  - `jdtls`: Java language server integration
  - `lsp`: BUILD-file language features
  - `ci`: CI and releases
  - `docs`: documentation
  - `upstream`: changes needed in Zed or the Java extension

Mark items done by moving them to the "Done" section at the end, with the
commit or pull request that delivered them.

## 1. Distribution and installation

| # | Feature | Imp. | Cx. | Tags |
|---|---|---|---|---|
| 1.3 | Publish to Zed's extension registry: changelog, pull request to `zed-industries/extensions` (LICENSE and versioning are done) | P1 | S | `ci` `docs` |
| 1.4 | Version handshake between extension and `zbazel`, with a clear message on mismatch | P1 | S | `ext` `zbazel` |
| 1.5 | macOS support verified: Zed data paths, Bazel and bazelisk on the `PATH` Zed sees from the Dock, a macOS CI job | P1 | M | `zbazel` `ci` |
| 1.6 | `zbazel doctor`: checks Bazel version, Java extension and proxy, project view, `.bazelrc` flags, Lombok; prints fixes | P1 | S–M | `zbazel` |

## 2. Validation on the real monorepo

| # | Feature | Imp. | Cx. | Tags |
|---|---|---|---|---|
| 2.1 | Manual check in real Zed: language server starts for Java, file events arrive, progress shows, proxy path is right, ▶ tasks work | P0 | S | `ext` `docs` |
| 2.2 | Scale check: sync time for a real view, jdtls memory and import time, reading thousands of aspect JSON files. Likely fixes: cache the dependency walk, read files in parallel | P0 | M | `zbazel` `aspect` |
| 2.3 | Several worktrees and windows at once: separate jdtls data, shared Bazel cache, no project-name clashes (not verified yet) | P1 | S | `jdtls` `zbazel` |

## 3. Java classpath correctness

| # | Feature | Imp. | Cx. | Tags |
|---|---|---|---|---|
| 3.1 | Generated sources: other annotation processors' output and in-view generated code (`java_proto_library`, genrules) added as source folders or jars | P1 (P0 if used) | M | `aspect` `zbazel` |
| 3.2 | Test-only dependencies marked as test (JUnit etc.), so main code can't import them | P1 | S | `zbazel` |
| 3.3 | Map Bazel's Java runtime to a JDK in jdtls (`java.configuration.runtimes`), instead of jdtls's default JDK | P1 | M | `aspect` `jdtls` `ext` |
| 3.4 | Compiler options from the toolchain and `javacopts` (`--enable-preview`, `-parameters`, `--add-exports`) into project settings | P2 | S–M | `aspect` `zbazel` |
| 3.5 | Exclude nested packages and non-source folders from each project, so jdtls doesn't index the same files twice or scan huge folders | P1 | M | `zbazel` `jdtls` |
| 3.6 | Strict dependencies in the editor: flag imports Bazel would reject (only direct deps allowed) | P2 | M | `zbazel` `jdtls` |
| 3.7 | Kotlin/Scala targets inside Java targets: classpath works now; their own editing isn't covered | P2 | M | `aspect` |
| 3.8 | Resources folders (`src/main/resources`) and the runtime classpath, needed for debugging | P1 | S–M | `zbazel` |

## 4. Navigation into libraries

| # | Feature | Imp. | Cx. | Tags |
|---|---|---|---|---|
| 4.1 | Ctrl+click into monorepo libraries **outside** the view opens the real workspace file, not the source jar (deferred by decision) | P1 | M | `zbazel` `jdtls` |
| 4.2 | Maven third-party sources: verify source jars are fetched and attached for all of `@maven` | P1 | S | `aspect` |

## 5. Sync and run behaviour at scale

| # | Feature | Imp. | Cx. | Tags |
|---|---|---|---|---|
| 5.2 | Incremental sync: only re-analyze packages affected by the changed BUILD file, for very large views | P2 | L | `zbazel` `aspect` |
| 5.3 | Sync when a new source folder appears without a BUILD change (e.g. a first test under `src/test/java` matched by a glob) | P2 | S | `zbazel` |
| 5.4 | Remote cache with "download minimal outputs" (if adopted): make sure the sync still downloads the jars jdtls needs | P2 | S | `zbazel` |

## 6. Build and test feedback

| # | Feature | Imp. | Cx. | Tags |
|---|---|---|---|---|
| 6.1 | Bazel build errors as editor diagnostics (javac, strict deps, Error Prone), from Bazel's build events | P1 | M | `zbazel` `lsp` |
| 6.2 | Failed tests as diagnostics on the failing line, plus a summary, from `test.xml` | P1 | M | `zbazel` `lsp` |
| 6.3 | Debugging Java tests and binaries: run Bazel with the Java debug flag and attach Zed's Java debugger (debug scenarios or a debug locator) | P1 | L | `ext` `zbazel` `upstream` |
| 6.4 | Run configurations with arguments and environment variables (Zed has no input prompts; generated task templates instead) | P2 | S | `zbazel` |
| 6.5 | Coverage display | P2 | L | `zbazel` `ext` |
| 6.6 | Test results tree and target tree: no extension UI in Zed today; terminal UI or generated views instead (see ANALYSIS.md) | P2 | L | `upstream` `zbazel` |

## 7. BUILD and Starlark editing (the BUILD-file language server)

| # | Feature | Imp. | Cx. | Tags |
|---|---|---|---|---|
| 7.1 | Go to definition on labels (`//pkg:target`, `:name`, files) and on `load()` symbols | P1 | M | `lsp` |
| 7.2 | Hover on a label: rule kind and main attributes | P2 | S–M | `lsp` |
| 7.3 | Completion of labels and rule attributes | P2 | M–L | `lsp` |
| 7.4 | Built-in buildifier formatting and lint diagnostics (today a manual settings snippet, see README) | P1 | S | `lsp` `ext` |
| 7.5 | Find references: which targets depend on this one | P2 | M | `lsp` |
| 7.6 | Syntax highlighting for `.bazelrc` and `.bazelproject` files | P2 | S | `ext` |

## 8. Robustness, operations, security

| # | Feature | Imp. | Cx. | Tags |
|---|---|---|---|---|
| 8.1 | Upstream: an extension API to send requests to other language servers, or a Bazel hook in the Java extension, to drop the dependency on the proxy's internal port (CI currently guards it) | P1 | M | `upstream` |
| 8.2 | Task "open sync log", log size limits, a verbose logging setting | P1 | S | `zbazel` `ext` |
| 8.3 | Settings schema and validation, with errors shown in Zed | P2 | S | `ext` |
| 8.4 | Security review of the localhost HTTP calls and file writes, and a `.git/info/exclude` opt-out | P1 | S | `zbazel` |
| 8.5 | Recover from Bazel server restarts and bad `.bazelrc` configs, with a clear message | P2 | S | `zbazel` |
| 8.6 | Windows support | P2 | L | `zbazel` `ext` `ci` |

## 9. Other monorepo languages

| # | Feature | Imp. | Cx. | Tags |
|---|---|---|---|---|
| 9.1 | Go: gopls with rules_go's package driver | P2 | M | `ext` `zbazel` |
| 9.2 | C/C++: `compile_commands.json` from an aspect, for clangd | P2 | M | `aspect` `zbazel` |
| 9.3 | Python and TypeScript import paths from Bazel | P2 | M–L | `aspect` `ext` |

## 10. Documentation and support

| # | Feature | Imp. | Cx. | Tags |
|---|---|---|---|---|
| 10.1 | User guide: installation, team rollout, recommended `.bazelrc`, troubleshooting, FAQ | P0 | S | `docs` |
| 10.2 | Short demo of the main workflows for the team | P2 | S | `docs` |

## Suggested order

1. The P0s: 2.1, 2.2 and 10.1; then registry publication (1.3).
2. Then 6.1/6.2 (errors as diagnostics), 3.1–3.3 and 4.1.
3. Then debugging (6.3) and BUILD-file navigation (7.1).

## Done

(Move items here when they land, with the commit or pull request.)

| # | Feature | Delivered |
|---|---|---|
| 1.1 | Prebuilt `zbazel` binaries per release (Linux x86_64/arm64 static, macOS arm64/x86_64), with SHA-256 checksums | v0.1.0, `.github/workflows/release.yml` |
| 1.2 | Extension downloads the matching `zbazel` on first use (setting or `PATH` as fallback/override) and links it into `~/.local/bin` for tasks | v0.1.0 |
| 5.1 | The background sync gives way to user commands: its Bazel processes carry `--tool_tag=zbazel-sync` and their PID is in `.eclipse/zbazel/sync.pid`; `zbazel build\|test\|run` sends SIGINT, the sync (exit 8) writes nothing and resumes after 3 s, queued behind the user's command | after v0.1.0 |
| 5.5 | Fast ▶: the sync writes a file → target map (`.eclipse/zbazel/targets.json`, with each package's BUILD mtime); build/test/run use it instead of `bazel query`, falling back when a BUILD file changed or the file isn't covered | after v0.1.0 |
| 1.7 | No manual commands: `.zed/tasks.json` generated and refreshed by the language server (tasks call zbazel by absolute path), project view chosen (automatic view growing with opened files when no single team view exists) and Java synced automatically | after v0.1.0 |
| 1.3 (part) | GPL-3.0-only LICENSE (accepted by the registry), versions checked against the release tag | v0.1.0 |
