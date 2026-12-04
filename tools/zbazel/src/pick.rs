//! Interactive choice of a build scope inside the task's terminal.
//!
//! Zed tasks can't prompt for input, but a task runs in a real terminal, so
//! the picker runs there: `fzf` when installed, otherwise a small built-in
//! "type to filter, then pick a number" menu.

use std::io::{BufRead, IsTerminal, Write};
use std::process::{Command, Stdio};

use crate::scope::Candidate;

const MAX_LISTED: usize = 40;

pub fn choose(candidates: &[Candidate], prompt: &str) -> Result<Option<usize>, String> {
    let forced = std::env::var("ZBAZEL_PICKER").unwrap_or_default();
    let interactive = std::io::stdin().is_terminal();
    if forced != "builtin" && interactive && crate::which("fzf").is_some() {
        return with_fzf(candidates, prompt);
    }
    if forced != "builtin" && !interactive {
        return Err("choosing a scope needs an interactive terminal (or pass --scope)".to_string());
    }
    let stdin = std::io::stdin();
    let mut stderr = std::io::stderr();
    builtin(candidates, prompt, &mut stdin.lock(), &mut stderr)
}

fn with_fzf(candidates: &[Candidate], prompt: &str) -> Result<Option<usize>, String> {
    let mut child = Command::new("fzf")
        .args([
            "--prompt",
            &format!("{prompt} > "),
            "--height",
            "60%",
            "--reverse",
            "--no-multi",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start fzf: {e}"))?;
    {
        let mut input = child.stdin.take().expect("piped stdin");
        for c in candidates {
            // fzf closing early (Esc) is not an error.
            if writeln!(input, "{}", c.display).is_err() {
                break;
            }
        }
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    let chosen = String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_string();
    Ok(candidates.iter().position(|c| c.display == chosen))
}

fn matches_filter(candidate: &Candidate, filter: &str) -> bool {
    let haystack = candidate.display.to_lowercase();
    filter
        .split_whitespace()
        .all(|term| haystack.contains(&term.to_lowercase()))
}

/// Built-in picker: type words to filter (all must match), then a number.
pub fn builtin(
    candidates: &[Candidate],
    prompt: &str,
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<Option<usize>, String> {
    let io = |e: std::io::Error| e.to_string();
    let mut filter = String::new();
    loop {
        let shown: Vec<usize> = (0..candidates.len())
            .filter(|&i| matches_filter(&candidates[i], &filter))
            .collect();
        if shown.is_empty() {
            writeln!(out, "No scope matches '{filter}'.").map_err(io)?;
        } else {
            for (n, &i) in shown.iter().take(MAX_LISTED).enumerate() {
                writeln!(out, "{:>3}) {}", n + 1, candidates[i].display).map_err(io)?;
            }
            if shown.len() > MAX_LISTED {
                writeln!(
                    out,
                    "     … {} more, type words to narrow down",
                    shown.len() - MAX_LISTED
                )
                .map_err(io)?;
            }
        }
        write!(out, "{prompt}: number, words to filter, empty to quit > ").map_err(io)?;
        out.flush().map_err(io)?;

        let mut line = String::new();
        if input.read_line(&mut line).map_err(io)? == 0 {
            return Ok(None);
        }
        let answer = line.trim();
        if answer.is_empty() || answer == "q" {
            return Ok(None);
        }
        if let Ok(n) = answer.parse::<usize>() {
            if n >= 1 && n <= shown.len().min(MAX_LISTED) {
                return Ok(Some(shown[n - 1]));
            }
            writeln!(out, "No entry {n}.").map_err(io)?;
            continue;
        }
        filter = answer.to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cands(values: &[&str]) -> Vec<Candidate> {
        values
            .iter()
            .map(|v| Candidate {
                display: v.to_string(),
                value: v.to_string(),
            })
            .collect()
    }

    fn run(values: &[&str], typed: &str) -> (Option<usize>, String) {
        let mut input = std::io::Cursor::new(typed.as_bytes().to_vec());
        let mut out = Vec::new();
        let r = builtin(&cands(values), "bazel build", &mut input, &mut out).unwrap();
        (r, String::from_utf8(out).unwrap())
    }

    #[test]
    fn filter_then_number() {
        let (r, out) = run(
            &[
                "//...",
                "//services/...",
                "//services/orders/...",
                "//platform/...",
            ],
            "orders\n1\n",
        );
        assert_eq!(r, Some(2));
        assert!(out.contains("  1) //services/orders/..."), "{out}");
    }

    #[test]
    fn multiple_terms_all_must_match() {
        let (r, _) = run(
            &[
                "//services/orders/api/...",
                "//services/billing/api/...",
                "//platform/api/...",
            ],
            "serv API bill\n1\n",
        );
        assert_eq!(r, Some(1));
    }

    #[test]
    fn number_without_filter() {
        assert_eq!(run(&["//...", "//a/..."], "2\n").0, Some(1));
    }

    #[test]
    fn empty_line_or_eof_quits() {
        assert_eq!(run(&["//..."], "\n").0, None);
        assert_eq!(run(&["//..."], "").0, None);
    }

    #[test]
    fn out_of_range_number_asks_again() {
        let (r, out) = run(&["//...", "//a/..."], "9\n1\n");
        assert_eq!(r, Some(0));
        assert!(out.contains("No entry 9."));
    }

    #[test]
    fn long_lists_are_truncated() {
        let many: Vec<String> = (0..100).map(|i| format!("//p{i}/...")).collect();
        let refs: Vec<&str> = many.iter().map(String::as_str).collect();
        let (_, out) = run(&refs, "\n");
        assert!(out.contains("… 60 more"), "{out}");
    }
}
