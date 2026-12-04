//! Tells the running jdtls about projects a sync added or removed, so no
//! language-server restart is needed.
//!
//! jdtls only imports projects on its own at startup. Zed's Java extension
//! runs jdtls behind `java-lsp-proxy`, which accepts LSP requests over HTTP
//! on 127.0.0.1 and writes its port to
//! `<java extension work dir>/proxy/<sha1 hex of the worktree root>`
//! (zed-extensions/java, `crates/proxy`). Through it we ask for
//! `java.project.getAll` and send `java.project.changeImportedProjects` for
//! the difference (imports the given `.project` files, deletes the given
//! projects; jdtls runs it as a background job).

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{json, Value};

/// Directories where the proxy may have written its port file: an explicit
/// one (from the Zed extension or `$ZBAZEL_JDTLS_PROXY_DIR`), then Zed's
/// default extension work directories.
pub fn proxy_dirs(explicit: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = explicit.map(Path::to_path_buf).into_iter().collect();
    if let Some(d) = std::env::var_os("ZBAZEL_JDTLS_PROXY_DIR") {
        dirs.push(PathBuf::from(d));
    }
    let work = Path::new("zed/extensions/work/java/proxy");
    if let Some(d) = std::env::var_os("XDG_DATA_HOME") {
        dirs.push(PathBuf::from(d).join(work));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        dirs.push(home.join(".local/share").join(work));
        dirs.push(home.join(".var/app/dev.zed.Zed/data").join(work)); // Flatpak
        dirs.push(home.join("Library/Application Support/Zed/extensions/work/java/proxy"));
    }
    dirs
}

/// The proxy's port file for the worktree `root`, if a proxy is running.
pub fn port_file(dirs: &[PathBuf], root: &Path) -> Option<PathBuf> {
    let name = hex(&sha1(
        root.to_string_lossy().trim_end_matches('/').as_bytes(),
    ));
    dirs.iter().map(|d| d.join(&name)).find(|f| f.is_file())
}

/// `file://` URI for an absolute path.
pub fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for b in path.to_string_lossy().bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// The `workspace/executeCommand` request for the change.
pub fn change_request(added_project_files: &[PathBuf], removed_dirs: &[PathBuf]) -> Value {
    let uris = |paths: &[PathBuf]| paths.iter().map(|p| file_uri(p)).collect::<Vec<_>>();
    json!({
        "method": "workspace/executeCommand",
        "params": {
            "command": "java.project.changeImportedProjects",
            // jdtls passes the first list on as the files to import.
            "arguments": [uris(added_project_files), [], uris(removed_dirs)]
        }
    })
}

fn post(port: u16, body: &Value) -> Result<Value, String> {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
        .map_err(|e| format!("jdtls proxy on port {port}: {e}"))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .map_err(|e| e.to_string())?;
    let body = body.to_string();
    write!(
        stream,
        "POST / HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\n\
         Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .map_err(|e| e.to_string())?;
    let mut response = String::new();
    stream
        .read_to_string(&mut response)
        .map_err(|e| format!("jdtls proxy: {e}"))?;
    let json = response
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .ok_or("jdtls proxy: malformed response")?;
    serde_json::from_str(json).map_err(|e| format!("jdtls proxy: {e}"))
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// jdtls already has exactly the projects it should.
    UpToDate,
    /// jdtls is importing / removing projects.
    Sent {
        imported: usize,
        removed: usize,
    },
    /// No running jdtls (proxy) found for this worktree.
    NoJdtls,
    Failed(String),
}

/// The result of a forwarded request, or its error message.
fn result_of(reply: Value) -> Result<Value, String> {
    match reply.get("error") {
        None => Ok(reply.get("result").cloned().unwrap_or(Value::Null)),
        Some(e) => Err(e
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("error")
            .to_string()),
    }
}

/// Path of a `file:` URI as jdtls writes them (`file:/a/b/` or `file:///a/b`).
fn uri_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file:")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&rest[i + 1..i + 3], 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let path = String::from_utf8(out).ok()?;
    Some(PathBuf::from(format!("/{}", path.trim_start_matches('/'))))
}

fn normalize(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn reconcile_once(port: u16, projects: &[PathBuf], removed: &[PathBuf]) -> Result<Outcome, String> {
    let all = result_of(post(
        port,
        &json!({
            "method": "workspace/executeCommand",
            "params": {"command": "java.project.getAll", "arguments": []}
        }),
    )?)?;
    let loaded: std::collections::BTreeSet<PathBuf> = all
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(uri_path)
        .map(|p| normalize(&p))
        .collect();
    let to_import: Vec<PathBuf> = projects
        .iter()
        .filter(|d| !loaded.contains(&normalize(d)))
        .map(|d| d.join(".project"))
        .collect();
    let to_remove: Vec<PathBuf> = removed
        .iter()
        .filter(|d| loaded.contains(&normalize(d)))
        .cloned()
        .collect();
    if to_import.is_empty() && to_remove.is_empty() {
        return Ok(Outcome::UpToDate);
    }
    result_of(post(port, &change_request(&to_import, &to_remove))?)?;
    Ok(Outcome::Sent {
        imported: to_import.len(),
        removed: to_remove.len(),
    })
}

/// Makes the running jdtls of `root` load exactly zbazel's projects: imports
/// those of `projects` it doesn't have (new ones, and ones its startup scan
/// missed: it only looks 5 directories deep) and drops those of `removed` it
/// still has. Retries while jdtls is still starting.
pub fn reconcile(
    dirs: &[PathBuf],
    root: &Path,
    projects: &[PathBuf],
    removed: &[PathBuf],
) -> Outcome {
    if projects.is_empty() && removed.is_empty() {
        return Outcome::UpToDate;
    }
    let Some(file) = port_file(dirs, root) else {
        return Outcome::NoJdtls;
    };
    let mut last_error = String::new();
    for attempt in 0..6 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(5));
        }
        let Some(port) = std::fs::read_to_string(&file)
            .ok()
            .and_then(|p| p.trim().parse::<u16>().ok())
        else {
            return Outcome::NoJdtls; // proxy exited meanwhile
        };
        match reconcile_once(port, projects, removed) {
            Ok(outcome) => return outcome,
            Err(e) => last_error = e,
        }
    }
    Outcome::Failed(last_error)
}

// --- SHA-1 (the proxy names its port file after the SHA-1 of the root) ---

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0u8; 20];
    for (i, x) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&x.to_be_bytes());
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn sha1_known_vectors() {
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        let long = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(hex(&sha1(long)), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
    }

    #[test]
    fn uris_are_percent_encoded() {
        assert_eq!(
            file_uri(Path::new("/a b/c#d/.project")),
            "file:///a%20b/c%23d/.project"
        );
    }

    /// Reads one HTTP request (headers and the whole body).
    fn read_request(s: &mut TcpStream) -> String {
        let mut data = Vec::new();
        let mut buf = [0; 4096];
        loop {
            let n = s.read(&mut buf).unwrap();
            data.extend_from_slice(&buf[..n]);
            let text = String::from_utf8_lossy(&data).into_owned();
            if let Some((head, body)) = text.split_once("\r\n\r\n") {
                let length: usize = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .and_then(|v| v.trim().parse().ok())
                    .unwrap_or(0);
                if body.len() >= length || n == 0 {
                    return text;
                }
            }
            if n == 0 {
                return text;
            }
        }
    }

    /// A fake proxy: answers `java.project.getAll` with `loaded`, records
    /// every request body.
    fn fake_proxy(dir: &Path, root: &str, loaded: Vec<String>) -> std::sync::mpsc::Receiver<Value> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::fs::write(dir.join(hex(&sha1(root.as_bytes()))), port.to_string()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut s = stream.unwrap();
                let request = read_request(&mut s);
                assert!(request.starts_with("POST / HTTP/1.1"), "{request}");
                let body: Value =
                    serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
                let result = if body["params"]["command"] == "java.project.getAll" {
                    json!(loaded)
                } else {
                    Value::Null
                };
                let reply = json!({"jsonrpc": "2.0", "id": "x", "result": result}).to_string();
                write!(
                    s,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
                    reply.len()
                )
                .unwrap();
                let _ = tx.send(body);
            }
        });
        rx
    }

    fn proxy_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("zbazel-proxy-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn imports_what_jdtls_lacks_and_drops_what_is_gone() {
        let dir = proxy_dir("diff");
        let root = Path::new("/work/monorepo");
        let projects = [root.join("platform"), root.join("services/deep/a/b/c/new")];
        assert_eq!(
            reconcile(std::slice::from_ref(&dir), root, &projects, &[]),
            Outcome::NoJdtls
        );

        let requests = fake_proxy(
            &dir,
            "/work/monorepo",
            vec![
                "file:/work/monorepo/platform/".into(),
                "file:/work/monorepo/services/old/".into(),
                "file:/home/user/.cache/jdtls/jdt.ls-java-project/".into(),
            ],
        );
        let outcome = reconcile(
            &[PathBuf::from("/nonexistent"), dir.clone()],
            Path::new("/work/monorepo/"),
            &projects,
            &[
                root.join("services/old"),
                root.join("services/never-loaded"),
            ],
        );
        assert_eq!(
            outcome,
            Outcome::Sent {
                imported: 1,
                removed: 1
            }
        );
        assert_eq!(
            requests.recv().unwrap()["params"]["command"],
            "java.project.getAll"
        );
        let change = requests.recv().unwrap();
        assert_eq!(
            change["params"]["command"],
            "java.project.changeImportedProjects"
        );
        assert_eq!(
            change["params"]["arguments"],
            json!([
                ["file:///work/monorepo/services/deep/a/b/c/new/.project"],
                [],
                ["file:///work/monorepo/services/old"]
            ])
        );
    }

    #[test]
    fn nothing_is_sent_when_jdtls_is_up_to_date() {
        let dir = proxy_dir("same");
        let requests = fake_proxy(&dir, "/w", vec!["file:///w/a%20b/".into()]);
        let outcome = reconcile(&[dir], Path::new("/w"), &[PathBuf::from("/w/a b")], &[]);
        assert_eq!(outcome, Outcome::UpToDate);
        assert_eq!(
            requests.recv().unwrap()["params"]["command"],
            "java.project.getAll"
        );
        assert!(requests.try_recv().is_err());
    }
}
