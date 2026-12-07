//! zbazel: a small Bazel front end used by Zed tasks.
//!
//! It turns editor context (a file, a Java class/method, a target name in a
//! BUILD file) into a Bazel command line, then replaces itself with Bazel so
//! output streams straight into Zed's terminal and Ctrl-C reaches Bazel.
//! Bazel is invoked exactly as from a shell in the workspace root, so it uses
//! the same server, output base and caches as the command line.

mod cli_link;
mod filter;
mod init;
mod java;
mod java_sync;
mod jdtls_link;
mod lsp;
mod pick;
mod scope;
mod state;
mod sync_yield;
mod target_cache;
mod workspace;

use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};

use filter::{FilterStyle, JavaTestSelector};

const USAGE: &str = "\
zbazel: Bazel helper for Zed tasks

USAGE:
  zbazel build|test|run [OPTIONS] [-- <extra bazel flags>]
  zbazel pick build|test [-- <extra bazel flags>]   choose a subproject interactively
  zbazel java init [--view <FILE.bazelproject>] [--force] [--quiet]
                         project view for Java support (.eclipse/.bazelproject)
  zbazel java sync [-- <extra bazel flags>]
                         build the view with the zbazel aspect and write Eclipse
                         projects (.project/.classpath) that jdtls imports
  zbazel lsp             language server for BUILD files (started by Zed)
  zbazel targets --file <PATH> [--tests]
  zbazel init [--dir <PATH>] [--force | --refresh] [--max-subprojects <N>]
                         (default 2000; 0 = no subproject tasks)

OPTIONS:
  --file <PATH>          File the command is about (source file or BUILD file)
  --target <LABEL>       Explicit target: //pkg:name, @repo//pkg:name, or :name
                         (relative to the package of --file)
  --whole-package        Use //pkg:all for the package of --file
  --recursive            Use //pkg/... (package of --file and everything below)
  --scope <S>            //... | //dir/... | any target pattern |
                         view:<path/to/file.bazelproject>
  --last                 Reuse the scope chosen last (zbazel pick or a subproject task)
  --remember             Remember --scope as the last chosen scope
  --java-package <P>     Java package of the test/main class
  --outer-class <O>      Enclosing class for nested test classes
  --class <C>            Test or main class (simple name)
  --method <M>           Test method
  --filter-style <S>     regex (default) or plain; env ZBAZEL_FILTER_STYLE
  --dry-run              Print the Bazel command instead of running it

ENVIRONMENT:
  ZBAZEL_BAZEL           Bazel binary (default: bazel, then bazelisk on PATH)
  ZBAZEL_PICKER=builtin  Don't use fzf for `zbazel pick`
";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verb {
    Build,
    Test,
    Run,
}

impl Verb {
    fn as_str(self) -> &'static str {
        match self {
            Verb::Build => "build",
            Verb::Test => "test",
            Verb::Run => "run",
        }
    }
}

#[derive(Debug, Default)]
struct Options {
    file: Option<PathBuf>,
    target: Option<String>,
    whole_package: bool,
    recursive: bool,
    scope: Option<String>,
    last: bool,
    remember: bool,
    refresh: bool,
    max_subprojects: Option<usize>,
    view: Option<String>,
    quiet: bool,
    selector: JavaTestSelector,
    filter_style: Option<FilterStyle>,
    dry_run: bool,
    tests_only: bool,
    force: bool,
    dir: Option<PathBuf>,
    extra: Vec<String>,
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(args) {
        Ok(code) => code,
        Err(message) => {
            eprintln!("zbazel: {message}");
            ExitCode::from(2)
        }
    }
}

fn run(args: Vec<String>) -> Result<ExitCode, String> {
    let Some((command, rest)) = args.split_first() else {
        eprint!("{USAGE}");
        return Ok(ExitCode::from(2));
    };
    // `pick` takes a verb before its options.
    if command == "pick" {
        return pick_and_execute(rest);
    }
    if command == "lsp" {
        return lsp::serve();
    }
    if command == "java" {
        let (sub, rest) = rest
            .split_first()
            .ok_or("usage: zbazel java init [--view <file>] [--force]")?;
        let opts = parse_options(rest)?;
        if sub == "sync" {
            return java_sync::run(opts.dir.as_deref(), &opts.extra);
        }
        if sub != "init" {
            return Err(format!("zbazel java: unknown command '{sub}'"));
        }
        return java::run(
            opts.dir.as_deref(),
            opts.view.as_deref(),
            opts.force,
            opts.quiet,
        );
    }
    let opts = parse_options(rest)?;
    match command.as_str() {
        "build" => execute(Verb::Build, &opts),
        "test" => execute(Verb::Test, &opts),
        "run" => execute(Verb::Run, &opts),
        "targets" => print_targets(&opts),
        "init" => init::run(
            opts.dir.as_deref(),
            opts.force,
            opts.refresh,
            opts.max_subprojects.unwrap_or(init::MAX_SUBPROJECT_TASKS),
        ),
        "-h" | "--help" | "help" => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        "-V" | "--version" | "version" => {
            println!("zbazel {}", env!("CARGO_PKG_VERSION"));
            Ok(ExitCode::SUCCESS)
        }
        other => Err(format!("unknown command '{other}'\n\n{USAGE}")),
    }
}

/// Empty values are treated as absent, because Zed substitutes optional task
/// variables (`${ZED_CUSTOM_x:}`) with an empty string.
fn non_empty(value: String) -> Option<String> {
    let trimmed = value.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn parse_options(args: &[String]) -> Result<Options, String> {
    let mut opts = Options::default();
    let mut iter = args.iter().cloned();
    while let Some(raw) = iter.next() {
        // Accept both `--opt value` and `--opt=value`. Zed's tasks must use the
        // `=` form for optional variables: Zed drops arguments that substitute
        // to an empty string, which would shift the following arguments.
        let (arg, inline) = match raw.split_once('=') {
            Some((key, v)) if key.starts_with("--") => (key.to_string(), Some(v.to_string())),
            _ => (raw.clone(), None),
        };
        let mut value = |name: &str| match inline.clone() {
            Some(v) => Ok(v),
            None => match iter.next() {
                Some(v) if v.starts_with("--") => {
                    Err(format!("{name} needs a value, got option '{v}'"))
                }
                Some(v) => Ok(v),
                None => Err(format!("{name} needs a value")),
            },
        };
        match arg.as_str() {
            "--" if inline.is_none() => {
                opts.extra.extend(iter.by_ref());
                break;
            }
            "--file" => opts.file = non_empty(value("--file")?).map(PathBuf::from),
            "--target" => opts.target = non_empty(value("--target")?),
            "--whole-package" => opts.whole_package = true,
            "--recursive" => opts.recursive = true,
            "--scope" => opts.scope = non_empty(value("--scope")?),
            "--last" => opts.last = true,
            "--remember" => opts.remember = true,
            "--refresh" => opts.refresh = true,
            "--view" => opts.view = non_empty(value("--view")?),
            "--quiet" => opts.quiet = true,
            "--max-subprojects" => {
                let v = value("--max-subprojects")?;
                opts.max_subprojects = Some(
                    v.parse()
                        .map_err(|_| format!("--max-subprojects needs a number, got '{v}'"))?,
                )
            }
            "--java-package" => opts.selector.package = non_empty(value("--java-package")?),
            "--outer-class" => opts.selector.outer_class = non_empty(value("--outer-class")?),
            "--class" => opts.selector.class = non_empty(value("--class")?),
            "--method" => opts.selector.method = non_empty(value("--method")?),
            "--filter-style" => {
                opts.filter_style = Some(FilterStyle::parse(&value("--filter-style")?)?)
            }
            "--dry-run" => opts.dry_run = true,
            "--tests" => opts.tests_only = true,
            "--force" => opts.force = true,
            "--dir" => opts.dir = non_empty(value("--dir")?).map(PathBuf::from),
            "-h" | "--help" => return Err(USAGE.to_string()),
            other => return Err(format!("unknown option '{other}'")),
        }
    }
    Ok(opts)
}

/// Where a command runs: workspace root, package of the file, file label.
struct Context {
    root: PathBuf,
    package_dir: Option<PathBuf>,
    file: Option<PathBuf>,
}

impl Context {
    fn new(opts: &Options) -> Result<Self, String> {
        let file = opts.file.as_deref().map(workspace::absolute);
        let start = match &file {
            Some(f) => f.clone(),
            None => std::env::current_dir().map_err(|e| e.to_string())?,
        };
        let root = workspace::find_workspace_root(&start).ok_or_else(|| {
            format!(
                "no Bazel workspace (MODULE.bazel / WORKSPACE) found above {}",
                start.display()
            )
        })?;
        let package_dir = file
            .as_deref()
            .and_then(|f| workspace::find_package_dir(&root, f));
        Ok(Self {
            root,
            package_dir,
            file,
        })
    }

    fn package_label(&self) -> Result<String, String> {
        let dir = self
            .package_dir
            .as_deref()
            .ok_or_else(|| self.no_package())?;
        Ok(workspace::package_label(&self.root, dir).expect("package is inside the workspace"))
    }

    fn file_label(&self) -> Result<String, String> {
        let dir = self
            .package_dir
            .as_deref()
            .ok_or_else(|| self.no_package())?;
        let file = self.file.as_deref().ok_or("--file is required")?;
        Ok(workspace::file_label(&self.root, dir, file).expect("file is inside its package"))
    }

    fn no_package(&self) -> String {
        match &self.file {
            Some(f) => format!("no BUILD file found above {}", f.display()),
            None => "--file is required".to_string(),
        }
    }

    fn file_is_build_file(&self) -> bool {
        self.file.as_deref().is_some_and(workspace::is_build_file)
    }
}

/// The Bazel binary; looked up on PATH once per process.
pub(crate) fn bazel_binary() -> &'static str {
    static BAZEL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    BAZEL.get_or_init(|| {
        if let Ok(b) = std::env::var("ZBAZEL_BAZEL") {
            if !b.trim().is_empty() {
                return b;
            }
        }
        ["bazel", "bazelisk"]
            .into_iter()
            .find(|c| which(c).is_some())
            .unwrap_or("bazel")
            .to_string()
    })
}

pub(crate) fn which(binary: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(binary))
        .find(|candidate| candidate.is_file())
}

/// Runs `bazel query --output=label <expr>` in the workspace root. Progress
/// and errors go to the terminal; labels are returned.
fn query(ctx: &Context, expr: &str) -> Result<Vec<String>, String> {
    let output = Command::new(bazel_binary())
        .current_dir(&ctx.root)
        .args(["query", "--output=label", expr])
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|e| format!("could not start Bazel: {e}"))?;
    if !output.status.success() {
        return Err(format!("bazel query failed: {expr}"));
    }
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect())
}

fn quote(label: &str) -> String {
    format!("\"{label}\"")
}

/// Targets that have the file directly in their sources (same package).
fn owning_targets(ctx: &Context, tests_only: bool) -> Result<Vec<String>, String> {
    let file = quote(&ctx.file_label()?);
    let direct = if tests_only {
        format!("tests(same_pkg_direct_rdeps({file}))")
    } else {
        format!("kind(rule, same_pkg_direct_rdeps({file}))")
    };
    let mut targets = query(ctx, &direct)?;
    if targets.is_empty() && tests_only {
        // e.g. a test helper compiled into a library that the tests depend on
        let pkg = ctx.package_label()?;
        targets = query(ctx, &format!("tests(rdeps({pkg}:*, {file}))"))?;
    }
    Ok(targets)
}

fn binary_targets(ctx: &Context, selector: &JavaTestSelector) -> Result<Vec<String>, String> {
    let pkg = ctx.package_label()?;
    if let Some(main_class) = selector.binary_class_name() {
        let expr = format!(
            "kind(\".*_binary rule\", attr(main_class, \"^{}$\", {pkg}:*))",
            filter::regex_escape(&main_class)
        );
        let found = query(ctx, &expr)?;
        if !found.is_empty() {
            return Ok(found);
        }
    }
    let file = quote(&ctx.file_label()?);
    query(
        ctx,
        &format!("kind(\".*_binary rule\", rdeps({pkg}:*, {file}))"),
    )
}

/// The ▶ target from the sync's file → target map, without `bazel query`.
fn cached_targets(verb: Verb, ctx: &Context, opts: &Options) -> Option<Vec<String>> {
    let file = ctx.file.as_deref()?;
    let package_dir = ctx.package_dir.as_deref()?;
    let rel = |p: &std::path::Path| {
        p.strip_prefix(&ctx.root)
            .ok()
            .map(|r| r.to_string_lossy().into_owned())
    };
    let want = match verb {
        Verb::Build => target_cache::Want::Build,
        Verb::Test => target_cache::Want::Test,
        Verb::Run => target_cache::Want::Run,
    };
    let main_class = opts.selector.binary_class_name();
    let found = target_cache::lookup(
        &ctx.root,
        &rel(package_dir)?,
        &rel(file)?,
        want,
        main_class.as_deref(),
    )?;
    // Same rule as the query path: `run` needs exactly one binary.
    (verb != Verb::Run || found.len() == 1).then_some(found)
}

fn resolve_targets(verb: Verb, ctx: &Context, opts: &Options) -> Result<Vec<String>, String> {
    let scope = match (&opts.scope, opts.last) {
        (Some(s), _) => Some(s.clone()),
        (None, true) => Some(
            state::last_scope(&ctx.root)
                .ok_or("no scope chosen yet in this workspace; run `zbazel pick build` first")?,
        ),
        (None, false) => None,
    };
    if let Some(scope) = scope {
        if verb == Verb::Run {
            return Err("`run` needs a single target, not a scope".to_string());
        }
        if opts.remember {
            state::save_last_scope(&ctx.root, &scope);
        }
        return scope::resolve(&ctx.root, &scope);
    }
    if opts.recursive {
        let pkg = ctx.package_label()?;
        return Ok(vec![if pkg == "//" {
            "//...".to_string()
        } else {
            format!("{pkg}/...")
        }]);
    }
    if let Some(target) = &opts.target {
        if target.starts_with("//") || target.starts_with('@') {
            return Ok(vec![target.clone()]);
        }
        if let Some(name) = target.strip_prefix(':') {
            return Ok(vec![format!("{}:{name}", ctx.package_label()?)]);
        }
        return Err(format!(
            "--target must be //pkg:name, @repo//pkg:name or :name, got '{target}'"
        ));
    }
    if opts.whole_package || ctx.file_is_build_file() {
        return Ok(vec![format!("{}:all", ctx.package_label()?)]);
    }
    if let Some(targets) = cached_targets(verb, ctx, opts) {
        eprintln!("zbazel: target from the last sync: {}", targets.join(" "));
        return Ok(targets);
    }
    let targets = match verb {
        Verb::Test => owning_targets(ctx, true)?,
        Verb::Build => owning_targets(ctx, false)?,
        Verb::Run => binary_targets(ctx, &opts.selector)?,
    };
    if targets.is_empty() {
        let what = match verb {
            Verb::Test => "test target",
            Verb::Build => "target",
            Verb::Run => "binary target",
        };
        return Err(format!("no {what} found for {}", ctx.file_label()?));
    }
    if verb == Verb::Run && targets.len() > 1 {
        return Err(format!(
            "several binaries match; pick one with --target:\n  {}",
            targets.join("\n  ")
        ));
    }
    Ok(targets)
}

fn filter_style(opts: &Options) -> Result<FilterStyle, String> {
    if let Some(style) = opts.filter_style {
        return Ok(style);
    }
    match std::env::var("ZBAZEL_FILTER_STYLE") {
        Ok(s) if !s.trim().is_empty() => FilterStyle::parse(s.trim()),
        _ => Ok(FilterStyle::Regex),
    }
}

fn bazel_args(verb: Verb, targets: &[String], opts: &Options) -> Result<Vec<String>, String> {
    let mut args = vec![verb.as_str().to_string()];
    if verb == Verb::Test {
        if let Some(f) = opts.selector.test_filter(filter_style(opts)?) {
            args.push(format!("--test_filter={f}"));
        }
    }
    args.extend(opts.extra.iter().cloned());
    args.push("--".to_string());
    args.extend(targets.iter().cloned());
    Ok(args)
}

fn shell_quote(arg: &str) -> String {
    if !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./:=@+,%".contains(c))
    {
        arg.to_string()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

fn execute(verb: Verb, opts: &Options) -> Result<ExitCode, String> {
    let ctx = Context::new(opts)?;
    // Don't wait for a background Java sync: interrupt it (it resumes after).
    if !opts.dry_run && sync_yield::yield_sync(&ctx.root, std::time::Duration::from_secs(10)) {
        eprintln!("zbazel: paused the Java sync for this command; it resumes afterwards.");
    }
    let targets = resolve_targets(verb, &ctx, opts)?;
    let args = bazel_args(verb, &targets, opts)?;
    let bazel = bazel_binary();
    let display = std::iter::once(bazel)
        .chain(args.iter().map(String::as_str))
        .map(shell_quote)
        .collect::<Vec<_>>()
        .join(" ");
    if opts.dry_run {
        println!(
            "cd {} && {display}",
            shell_quote(&ctx.root.to_string_lossy())
        );
        return Ok(ExitCode::SUCCESS);
    }
    eprintln!("\x1b[1m$ {display}\x1b[0m");
    let mut command = Command::new(bazel);
    command.current_dir(&ctx.root).args(&args);
    exec(command)
}

#[cfg(unix)]
fn exec(mut command: Command) -> Result<ExitCode, String> {
    use std::os::unix::process::CommandExt;
    let error = command.exec();
    Err(format!("could not start Bazel: {error}"))
}

#[cfg(not(unix))]
fn exec(mut command: Command) -> Result<ExitCode, String> {
    let status = command
        .status()
        .map_err(|e| format!("could not start Bazel: {e}"))?;
    Ok(ExitCode::from(status.code().unwrap_or(1) as u8))
}

/// `zbazel pick build|test`: choose a scope in the terminal, remember it,
/// then build/test it.
fn pick_and_execute(args: &[String]) -> Result<ExitCode, String> {
    let (verb_arg, rest) = args
        .split_first()
        .ok_or("usage: zbazel pick build|test [-- <extra bazel flags>]")?;
    let verb = match verb_arg.as_str() {
        "build" => Verb::Build,
        "test" => Verb::Test,
        other => {
            return Err(format!(
                "zbazel pick: expected build or test, got '{other}'"
            ))
        }
    };
    let mut opts = parse_options(rest)?;
    let ctx = Context::new(&opts)?;
    eprintln!("Looking for subprojects in {} …", ctx.root.display());
    let candidates = scope::candidates(&ctx.root);
    let prompt = format!("bazel {}", verb.as_str());
    let Some(index) = pick::choose(&candidates, &prompt)? else {
        eprintln!("Nothing chosen.");
        return Ok(ExitCode::SUCCESS);
    };
    let chosen = &candidates[index].value;
    state::save_last_scope(&ctx.root, chosen);
    opts.scope = Some(chosen.clone());
    execute(verb, &opts)
}

fn print_targets(opts: &Options) -> Result<ExitCode, String> {
    let ctx = Context::new(opts)?;
    for target in owning_targets(&ctx, opts.tests_only)? {
        println!("{target}");
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opts(args: &[&str]) -> Options {
        parse_options(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn empty_values_are_absent() {
        let o = opts(&[
            "--java-package",
            "",
            "--outer-class",
            " ",
            "--class",
            "FooTest",
        ]);
        assert_eq!(o.selector.package, None);
        assert_eq!(o.selector.outer_class, None);
        assert_eq!(o.selector.class.as_deref(), Some("FooTest"));
    }

    #[test]
    fn equals_form_with_empty_values() {
        let o = opts(&[
            "--java-package=com.acme",
            "--outer-class=",
            "--class=FooTest",
            "--method=m",
        ]);
        assert_eq!(o.selector.package.as_deref(), Some("com.acme"));
        assert_eq!(o.selector.outer_class, None);
        assert_eq!(o.selector.class.as_deref(), Some("FooTest"));
        assert_eq!(o.selector.method.as_deref(), Some("m"));
    }

    #[test]
    fn missing_value_is_not_swallowed() {
        let args: Vec<String> = ["--outer-class", "--class", "T"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let err = parse_options(&args).unwrap_err();
        assert!(err.contains("--outer-class needs a value"), "{err}");
    }

    #[test]
    fn extra_flags_go_before_targets() {
        let o = opts(&[
            "--class",
            "T",
            "--method",
            "m",
            "--filter-style",
            "plain",
            "--",
            "--config=ci",
        ]);
        let args = bazel_args(Verb::Test, &["//a:b".into()], &o).unwrap();
        assert_eq!(
            args,
            ["test", "--test_filter=T#m", "--config=ci", "--", "//a:b"]
        );
    }

    #[test]
    fn no_filter_for_build() {
        let o = opts(&["--class", "T"]);
        let args = bazel_args(Verb::Build, &["//a:b".into()], &o).unwrap();
        assert_eq!(args, ["build", "--", "//a:b"]);
    }

    #[test]
    fn quoting() {
        assert_eq!(shell_quote("//a:b"), "//a:b");
        assert_eq!(
            shell_quote(r"--test_filter=^a\.B#c\b"),
            r"'--test_filter=^a\.B#c\b'"
        );
    }
}
