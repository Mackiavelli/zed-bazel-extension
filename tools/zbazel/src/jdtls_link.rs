//! Tells the running jdtls about projects a sync added or removed, so no
//! language-server restart is needed.
//!
//! jdtls only imports projects on its own at startup. Zed's Java extension
//! runs jdtls behind `java-lsp-proxy`, which accepts LSP requests over HTTP
//! on 127.0.0.1 and writes its port to
//! `<java extension work dir>/proxy/<sha1 hex of the worktree root>`
//! (zed-extensions/java, `crates/proxy`). Through it we send
//! `java.project.changeImportedProjects` (imports the given `.project` files,
//! deletes the given projects; jdtls runs it as a background job).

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
    /// Nothing to tell jdtls.
    NothingToDo,
    /// jdtls is importing / removing the projects.
    Sent,
    /// No running jdtls (proxy) found for this worktree.
    NoJdtls,
    Failed(String),
}

/// Asks the running jdtls of `root` to import `added` and drop `removed`
/// project directories. Retries while jdtls is still starting.
pub fn apply(dirs: &[PathBuf], root: &Path, added: &[PathBuf], removed: &[PathBuf]) -> Outcome {
    if added.is_empty() && removed.is_empty() {
        return Outcome::NothingToDo;
    }
    let Some(file) = port_file(dirs, root) else {
        return Outcome::NoJdtls;
    };
    let project_files: Vec<PathBuf> = added.iter().map(|d| d.join(".project")).collect();
    let request = change_request(&project_files, removed);
    let mut last_error = String::new();
    for attempt in 0..6 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_secs(5));
        }
        let port = match std::fs::read_to_string(&file)
            .ok()
            .and_then(|p| p.trim().parse::<u16>().ok())
        {
            Some(p) => p,
            None => return Outcome::NoJdtls, // proxy exited meanwhile
        };
        match post(port, &request) {
            Ok(reply) => match reply.get("error") {
                None => return Outcome::Sent,
                Some(e) => {
                    last_error = e
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or("error")
                        .to_string()
                }
            },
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

    #[test]
    fn sends_change_to_the_proxy_of_this_worktree() {
        let dir = std::env::temp_dir().join(format!("zbazel-proxy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let root = Path::new("/work/monorepo");
        assert_eq!(
            apply(std::slice::from_ref(&dir), root, &[root.join("p")], &[]),
            Outcome::NoJdtls
        );

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let name = hex(&sha1(b"/work/monorepo"));
        std::fs::write(dir.join(name), port.to_string()).unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = vec![0; 8192];
            let n = s.read(&mut buf).unwrap();
            let reply = r#"{"jsonrpc":"2.0","id":"x","result":null}"#;
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{reply}",
                reply.len()
            )
            .unwrap();
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        let outcome = apply(
            &[PathBuf::from("/nonexistent"), dir.clone()],
            Path::new("/work/monorepo/"),
            &[root.join("services/new")],
            &[root.join("services/old")],
        );
        assert_eq!(outcome, Outcome::Sent);
        let request = server.join().unwrap();
        assert!(request.starts_with("POST / HTTP/1.1"));
        let body: Value = serde_json::from_str(request.split_once("\r\n\r\n").unwrap().1).unwrap();
        assert_eq!(
            body["params"]["command"],
            "java.project.changeImportedProjects"
        );
        assert_eq!(
            body["params"]["arguments"],
            json!([
                ["file:///work/monorepo/services/new/.project"],
                [],
                ["file:///work/monorepo/services/old"]
            ])
        );
        assert_eq!(apply(&[dir], root, &[], &[]), Outcome::NothingToDo);
    }
}
