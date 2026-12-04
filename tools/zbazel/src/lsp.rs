//! `zbazel lsp`: the language server Zed starts for BUILD/.bzl files.
//!
//! For now it only completes the LSP handshake and stays idle. Its presence
//! lets the Zed extension register a language server, which is how Zed asks
//! the extension for settings to pass to other servers (jdtls). BUILD file
//! features (label navigation, diagnostics from builds) will be added here.

use std::io::{BufRead, BufReader, Write};
use std::process::ExitCode;

use serde_json::{json, Value};

pub fn serve() -> Result<ExitCode, String> {
    let stdin = std::io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let stdout = std::io::stdout();
    let mut output = stdout.lock();
    run(&mut input, &mut output)
}

/// Reads one `Content-Length`-framed message; `None` at end of input.
fn read_message(input: &mut dyn BufRead) -> Result<Option<Value>, String> {
    let mut length: Option<usize> = None;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return Ok(None);
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(v) = line.strip_prefix("Content-Length:") {
            length = Some(
                v.trim()
                    .parse()
                    .map_err(|_| format!("bad header: {line}"))?,
            );
        }
    }
    let length = length.ok_or("missing Content-Length")?;
    let mut body = vec![0; length];
    input.read_exact(&mut body).map_err(|e| e.to_string())?;
    serde_json::from_slice(&body)
        .map(Some)
        .map_err(|e| e.to_string())
}

fn write_message(output: &mut dyn Write, message: &Value) -> Result<(), String> {
    let body = message.to_string();
    write!(output, "Content-Length: {}\r\n\r\n{body}", body.len()).map_err(|e| e.to_string())?;
    output.flush().map_err(|e| e.to_string())
}

pub fn run(input: &mut dyn BufRead, output: &mut dyn Write) -> Result<ExitCode, String> {
    let mut shutdown_requested = false;
    while let Some(message) = read_message(input)? {
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        let id = message.get("id").cloned();
        match (method, id) {
            ("initialize", Some(id)) => write_message(
                output,
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "capabilities": {},
                        "serverInfo": { "name": "zbazel", "version": env!("CARGO_PKG_VERSION") }
                    }
                }),
            )?,
            ("shutdown", Some(id)) => {
                shutdown_requested = true;
                write_message(output, &json!({"jsonrpc": "2.0", "id": id, "result": null}))?
            }
            ("exit", _) => {
                return Ok(if shutdown_requested {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::from(1)
                })
            }
            // Requests we don't implement get a proper error; notifications are ignored.
            (_, Some(id)) if !method.is_empty() => write_message(
                output,
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("method not found: {method}") }
                }),
            )?,
            _ => {}
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(v: Value) -> String {
        let body = v.to_string();
        format!("Content-Length: {}\r\n\r\n{body}", body.len())
    }

    fn responses(raw: &[u8]) -> Vec<Value> {
        let mut input = std::io::Cursor::new(raw.to_vec());
        let mut out = Vec::new();
        while let Some(v) = read_message(&mut input).unwrap() {
            out.push(v);
        }
        out
    }

    #[test]
    fn handshake_and_shutdown() {
        let session = [
            frame(
                json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"capabilities":{}}}),
            ),
            frame(json!({"jsonrpc":"2.0","method":"initialized","params":{}})),
            frame(json!({"jsonrpc":"2.0","method":"textDocument/didOpen","params":{}})),
            frame(json!({"jsonrpc":"2.0","id":2,"method":"textDocument/hover","params":{}})),
            frame(json!({"jsonrpc":"2.0","id":3,"method":"shutdown"})),
            frame(json!({"jsonrpc":"2.0","method":"exit"})),
        ]
        .concat();
        let mut input = std::io::Cursor::new(session.into_bytes());
        let mut output = Vec::new();
        let code = run(&mut input, &mut output).unwrap();
        assert_eq!(code, ExitCode::SUCCESS);

        let replies = responses(&output);
        assert_eq!(replies.len(), 3, "{replies:?}");
        assert_eq!(replies[0]["id"], 1);
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "zbazel");
        assert_eq!(replies[1]["id"], 2);
        assert_eq!(replies[1]["error"]["code"], -32601);
        assert_eq!(replies[2]["id"], 3);
        assert!(replies[2]["result"].is_null());
    }

    #[test]
    fn exit_without_shutdown_is_an_error_code() {
        let mut input =
            std::io::Cursor::new(frame(json!({"jsonrpc":"2.0","method":"exit"})).into_bytes());
        let mut output = Vec::new();
        assert_eq!(run(&mut input, &mut output).unwrap(), ExitCode::from(1));
    }
}
