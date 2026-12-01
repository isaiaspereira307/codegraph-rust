// ABOUTME: The `codegraph visualize --serve` viewer: a localhost-only HTTP server for the generated page.
// ABOUTME: Answers GET for the page, its sidecar and D3 only, and checks the Host header against DNS rebinding.

use super::{D3_LOCAL_FILENAME, sidecar_name};
use std::path::{Path, PathBuf};

/// Port of the `--serve` viewer: the CRG's `http.server` on localhost.
pub(super) const SERVE_PORT: u16 = 8765;
/// Longest request head (request line plus headers) the viewer reads.
const MAX_REQUEST_HEAD: u64 = 16 * 1024;

/// Serves the page `page` (a file name inside `dir`), its sidecar and D3 on
/// `127.0.0.1:<port>` until the process is stopped.
pub fn serve(dir: &Path, page: &str, port: u16) -> anyhow::Result<()> {
    let listener = std::net::TcpListener::bind(("127.0.0.1", port))
        .map_err(|e| anyhow::anyhow!("cannot bind 127.0.0.1:{port}: {e}"))?;
    println!("Serving at http://localhost:{port}/{page}");
    println!("Press Ctrl+C to stop.");
    serve_page_on(listener, dir, page)
}

/// The `serve` loop on an already bound listener (tests bind port 0). Answers GET requests
/// for the files `codegraph visualize` generates in `dir` ([`served_files`]); anything else
/// is a 404 (or 405). The `Host` header must name localhost or 127.0.0.1, optionally with the
/// bound port (400 when missing, 403 otherwise), so a DNS-rebinding page cannot read it.
#[doc(hidden)]
pub fn serve_on(listener: std::net::TcpListener, dir: &Path) -> anyhow::Result<()> {
    serve_page_on(listener, dir, DEFAULT_PAGE)
}

/// [`serve_on`] for a page named `page` (`codegraph visualize --output`).
#[doc(hidden)]
pub fn serve_page_on(
    listener: std::net::TcpListener,
    dir: &Path,
    page: &str,
) -> anyhow::Result<()> {
    let port = listener.local_addr()?.port();
    let dir = std::sync::Arc::new(dir.to_path_buf());
    let served = std::sync::Arc::new(served_files(page));
    for stream in listener.incoming() {
        let Ok(stream) = stream else { continue };
        let dir = std::sync::Arc::clone(&dir);
        let served = std::sync::Arc::clone(&served);
        // One thread per connection: a browser's idle pre-connect must not stall the page.
        std::thread::spawn(move || {
            let _ = handle_connection(stream, &dir, &served, port);
        });
    }
    Ok(())
}

/// The page name the CLI writes unless `--output` names another.
const DEFAULT_PAGE: &str = "graph.html";

/// The only names `--serve` answers: the page, its sidecar and D3. The graph database, its
/// WAL and the write lock live in the same directory by default and must never be served.
fn served_files(page: &str) -> Vec<String> {
    vec![
        page.to_string(),
        sidecar_name(Path::new(page)),
        D3_LOCAL_FILENAME.to_string(),
    ]
}

/// True when a `Host` header value names this server: localhost or 127.0.0.1, with no port
/// or the bound one.
fn allowed_host(host: &str, port: u16) -> bool {
    let host = host.trim();
    let (name, host_port) = match host.rsplit_once(':') {
        Some((name, p)) => (name, Some(p)),
        None => (host, None),
    };
    let name_ok = name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1";
    name_ok && host_port.is_none_or(|p| p.parse::<u16>().ok() == Some(port))
}

fn handle_connection(
    mut stream: std::net::TcpStream,
    dir: &Path,
    served: &[String],
    port: u16,
) -> std::io::Result<()> {
    use std::io::{BufRead, BufReader, Read, Write};
    stream.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    let mut reader = BufReader::new((&stream).take(MAX_REQUEST_HEAD));
    let mut request_line = String::new();
    reader.read_line(&mut request_line)?;
    let mut host: Option<String> = None;
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim_end().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.trim().eq_ignore_ascii_case("host")
        {
            host = Some(value.trim().to_string());
        }
    }
    let mut parts = request_line.split_whitespace();
    let (method, target) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let text = "text/plain; charset=utf-8";
    let (status, content_type, body) = if host.is_none() {
        ("400 Bad Request", text, b"Missing Host header".to_vec())
    } else if !host.as_deref().is_some_and(|h| allowed_host(h, port)) {
        ("403 Forbidden", text, b"Forbidden".to_vec())
    } else if method != "GET" {
        (
            "405 Method Not Allowed",
            "text/plain; charset=utf-8",
            b"Method Not Allowed".to_vec(),
        )
    } else {
        match served_file(dir, served, target) {
            Some((path, content_type)) => match std::fs::read(&path) {
                Ok(body) => ("200 OK", content_type, body),
                Err(_) => not_found(),
            },
            None => not_found(),
        }
    };
    let allow = if status.starts_with("405") {
        "Allow: GET\r\n"
    } else {
        ""
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{allow}\
         X-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

fn not_found() -> (&'static str, &'static str, Vec<u8>) {
    (
        "404 Not Found",
        "text/plain; charset=utf-8",
        b"Not Found".to_vec(),
    )
}

/// The file a request target names, if it is one of `served` (after percent-decoding) and a
/// regular file directly inside `dir`.
fn served_file(dir: &Path, served: &[String], target: &str) -> Option<(PathBuf, &'static str)> {
    let path = target.split(['?', '#']).next()?;
    let name = percent_decode(path.strip_prefix('/')?)?;
    if !served.iter().any(|s| *s == name) {
        return None;
    }
    let file = dir.join(&name);
    if !std::fs::symlink_metadata(&file).ok()?.is_file() {
        return None;
    }
    let content_type = match Path::new(&name).extension().and_then(|e| e.to_str()) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("json") => "application/json",
        _ => "application/octet-stream",
    };
    Some((file, content_type))
}

/// `%XX` decoding; `None` on a malformed escape or a non-UTF-8 result.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}
