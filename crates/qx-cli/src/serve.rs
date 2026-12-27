use qx_core::compiler::CompileSummary;
use serde_json::json;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::thread;
use std::time::Duration;

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_KEEPALIVE_REQUESTS: usize = 256;
const READ_TIMEOUT: Duration = Duration::from_secs(5);
const DEV_CSP: &str = "default-src * data: blob: filesystem: about: ws: wss: 'unsafe-inline' 'unsafe-eval'; script-src * data: blob: 'unsafe-inline' 'unsafe-eval'; connect-src * data: blob: 'unsafe-inline'; img-src * data: blob: 'unsafe-inline'; frame-src * data: blob: ; style-src * data: blob: 'unsafe-inline'; font-src * data: blob: 'unsafe-inline';";

#[derive(Debug, Clone)]
pub struct ServeAppInfo {
    pub is_browser: bool,
    pub name: String,
    pub app_type: String,
    pub title: String,
    pub app_class: String,
    pub description: String,
    pub output_path: String,
    pub is_default: bool,
}

#[derive(Debug, Clone)]
pub struct ServeState {
    pub output_dir: PathBuf,
    pub target_type: String,
    pub target_mount: String,
    pub show_startpage: bool,
    pub apps: Vec<ServeAppInfo>,
}

impl ServeState {
    pub fn from_summary(
        project_dir: &Path,
        summary: &CompileSummary,
        show_startpage_override: Option<bool>,
    ) -> Self {
        let output_dir =
            fs::canonicalize(&summary.output_dir).unwrap_or_else(|_| summary.output_dir.clone());
        let canon_project =
            fs::canonicalize(project_dir).unwrap_or_else(|_| project_dir.to_path_buf());
        let rel = output_dir
            .strip_prefix(&canon_project)
            .ok()
            .map(|p| {
                let mut s = p.to_string_lossy().replace('\\', "/");
                while s.starts_with('/') {
                    s.remove(0);
                }
                while s.ends_with('/') {
                    s.pop();
                }
                s
            })
            .unwrap_or_default();
        let target_mount = if rel.is_empty() {
            format!("/compiled/{}", summary.target)
        } else {
            format!("/{rel}")
        };

        let apps: Vec<ServeAppInfo> = summary
            .apps
            .iter()
            .map(|a| ServeAppInfo {
                is_browser: a.app_type == "browser",
                name: a.name.clone(),
                app_type: a.app_type.clone(),
                title: a.title.clone(),
                app_class: a.app_class.clone(),
                description: a.description.clone().unwrap_or_default(),
                output_path: a.output_path.trim_matches('/').to_string(),
                is_default: a.is_default,
            })
            .collect();

        let browser_apps: Vec<&ServeAppInfo> = apps.iter().filter(|a| a.is_browser).collect();
        let has_default_browser_app =
            browser_apps.len() == 1 || browser_apps.iter().any(|a| a.is_default);
        let show_startpage = show_startpage_override.unwrap_or(!has_default_browser_app);

        Self {
            output_dir,
            target_type: summary.target.clone(),
            target_mount,
            show_startpage,
            apps,
        }
    }

    pub fn apps_json(&self) -> String {
        let apps_arr: Vec<serde_json::Value> = self
            .apps
            .iter()
            .map(|a| {
                json!({
                    "isBrowser": a.is_browser,
                    "name": a.name,
                    "type": a.app_type,
                    "title": a.title,
                    "appClass": a.app_class,
                    "description": a.description,
                    "outputPath": format!("{}/{}", self.target_mount.trim_start_matches('/'), a.output_path),
                })
            })
            .collect();
        let payload = json!([{
            "target": {
                "type": self.target_type,
                "outputDir": self.target_mount,
            },
            "apps": apps_arr,
        }]);
        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "[]".to_string())
    }

    pub fn startpage_html(&self) -> String {
        let mut items = String::new();
        for app in &self.apps {
            let href = format!(
                "{}/{}/",
                self.target_mount.trim_end_matches('/'),
                app.output_path.trim_matches('/')
            );
            let title = html_escape(&app.title);
            let app_class = html_escape(&app.app_class);
            let desc_html = if app.description.is_empty() {
                String::new()
            } else {
                format!("<p class=\"desc\">{}</p>", html_escape(&app.description))
            };
            let badge = if app.is_default {
                " <span class=\"badge\">default</span>"
            } else {
                ""
            };
            if app.is_browser {
                items.push_str(&format!(
                    "<li><a href=\"{href}\"><strong>{title}</strong></a>{badge}<div class=\"meta\">{app_class} ({})</div>{desc_html}</li>\n",
                    html_escape(&app.app_type)
                ));
            } else {
                items.push_str(&format!(
                    "<li><strong>{title}</strong><div class=\"meta\">{app_class} ({})</div>{desc_html}</li>\n",
                    html_escape(&app.app_type)
                ));
            }
        }
        let target_escaped = html_escape(&self.target_type);
        let mount_escaped = html_escape(&self.target_mount);
        format!(
            r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>qx-rs serve</title>
  <style>
    body {{ font-family: system-ui, -apple-system, sans-serif; max-width: 760px; margin: 2.5rem auto; padding: 0 1.25rem; color: #1f2937; background: #f9fafb; }}
    h1 {{ font-size: 1.5rem; margin-bottom: 0.25rem; }}
    .sub {{ color: #6b7280; font-size: 0.9rem; margin-bottom: 1.5rem; }}
    ul {{ list-style: none; padding: 0; margin: 0; display: grid; gap: 0.75rem; }}
    li {{ background: #fff; border: 1px solid #e5e7eb; border-radius: 8px; padding: 1rem 1.25rem; }}
    a {{ color: #2563eb; text-decoration: none; }}
    a:hover {{ text-decoration: underline; }}
    .meta {{ color: #6b7280; font-size: 0.85rem; margin-top: 0.25rem; font-family: monospace; }}
    .desc {{ margin: 0.5rem 0 0; font-size: 0.92rem; }}
    .badge {{ font-size: 0.72rem; background: #dbeafe; color: #1d4ed8; padding: 0.1rem 0.45rem; border-radius: 999px; vertical-align: middle; margin-left: 0.35rem; }}
    footer {{ margin-top: 1.5rem; font-size: 0.85rem; color: #6b7280; }}
  </style>
</head>
<body>
  <h1>qx-rs dev server</h1>
  <div class="sub">Target: <code>{target_escaped}</code> &middot; Output: <code>{mount_escaped}</code></div>
  <ul>
{items}  </ul>
  <footer>API metadata: <a href="/serve.api/apps.json">/serve.api/apps.json</a></footer>
</body>
</html>
"#
        )
    }
}

pub struct ServeHandle {
    pub addr: SocketAddr,
    pub state: Arc<RwLock<ServeState>>,
    shutdown: Arc<AtomicBool>,
}

impl ServeHandle {
    #[allow(dead_code)]
    pub fn stop(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        let connect_addr = match self.addr {
            SocketAddr::V4(a) if a.ip().is_unspecified() => {
                SocketAddr::from(([127, 0, 0, 1], a.port()))
            }
            SocketAddr::V6(a) if a.ip().is_unspecified() => {
                SocketAddr::from(([0, 0, 0, 0, 0, 0, 0, 1], a.port()))
            }
            other => other,
        };
        let _ = TcpStream::connect_timeout(&connect_addr, Duration::from_millis(200));
    }
}

pub fn start_server(
    host: &str,
    port: u16,
    initial_state: ServeState,
) -> Result<ServeHandle, std::io::Error> {
    let listener = TcpListener::bind((host, port))?;
    let addr = listener.local_addr()?;
    let state = Arc::new(RwLock::new(initial_state));
    let shutdown = Arc::new(AtomicBool::new(false));

    let state_bg = Arc::clone(&state);
    let shutdown_bg = Arc::clone(&shutdown);
    thread::Builder::new()
        .name("qx-rs-serve-accept".to_string())
        .spawn(move || {
            for incoming in listener.incoming() {
                if shutdown_bg.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(stream) = incoming else {
                    continue;
                };
                if shutdown_bg.load(Ordering::SeqCst) {
                    break;
                }
                let state_conn = Arc::clone(&state_bg);
                let _ = thread::Builder::new()
                    .name("qx-rs-serve-conn".to_string())
                    .spawn(move || handle_connection(stream, state_conn));
            }
        })?;

    Ok(ServeHandle {
        addr,
        state,
        shutdown,
    })
}

fn handle_connection(stream: TcpStream, state: Arc<RwLock<ServeState>>) {
    let _ = stream.set_read_timeout(Some(READ_TIMEOUT));
    let _ = stream.set_nodelay(true);
    let Ok(write_stream) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut writer = write_stream;

    for _ in 0..MAX_KEEPALIVE_REQUESTS {
        let Some(req) = read_request(&mut reader, &mut writer) else {
            break;
        };
        let keep_alive = req.keep_alive;
        let snapshot = match state.read() {
            Ok(g) => g.clone(),
            Err(_) => {
                let _ = write_response(
                    &mut writer,
                    500,
                    "Internal Server Error",
                    "text/plain; charset=utf-8",
                    b"Internal Server Error",
                    false,
                    req.method == "HEAD",
                    None,
                );
                break;
            }
        };
        let ok = dispatch_request(&mut writer, &req, &snapshot, keep_alive);
        if !ok || !keep_alive {
            break;
        }
    }
}

struct ParsedRequest {
    method: String,
    target: String,
    keep_alive: bool,
}

fn read_request<R: BufRead, W: Write>(reader: &mut R, writer: &mut W) -> Option<ParsedRequest> {
    let mut request_line = String::new();
    let n = reader.read_line(&mut request_line).ok()?;
    if n == 0 {
        return None;
    }
    if request_line.len() > MAX_HEADER_BYTES {
        let _ = write_response(
            writer,
            400,
            "Bad Request",
            "text/plain; charset=utf-8",
            b"Request line too long",
            false,
            false,
            None,
        );
        return None;
    }
    let trimmed = request_line.trim_end_matches(['\r', '\n']);
    let mut parts = trimmed.split_whitespace();
    let (Some(method), Some(target), Some(version)) =
        (parts.next(), parts.next(), parts.next())
    else {
        let _ = write_response(
            writer,
            400,
            "Bad Request",
            "text/plain; charset=utf-8",
            b"Malformed HTTP request",
            false,
            false,
            None,
        );
        return None;
    };
    if parts.next().is_some() || !version.starts_with("HTTP/") {
        let _ = write_response(
            writer,
            400,
            "Bad Request",
            "text/plain; charset=utf-8",
            b"Malformed HTTP request",
            false,
            false,
            None,
        );
        return None;
    }

    let mut total_bytes = n;
    let mut keep_alive = version == "HTTP/1.1";
    let mut content_length: usize = 0;

    loop {
        let mut line = String::new();
        let hn = reader.read_line(&mut line).ok()?;
        if hn == 0 {
            return None;
        }
        total_bytes += hn;
        if total_bytes > MAX_HEADER_BYTES {
            let _ = write_response(
                writer,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                b"Headers too large",
                false,
                false,
                None,
            );
            return None;
        }
        let h = line.trim_end_matches(['\r', '\n']);
        if h.is_empty() {
            break;
        }
        if let Some((name, val)) = h.split_once(':') {
            let lname = name.trim().to_ascii_lowercase();
            let lval = val.trim().to_ascii_lowercase();
            if lname == "connection" {
                if lval.contains("close") {
                    keep_alive = false;
                } else if lval.contains("keep-alive") {
                    keep_alive = true;
                }
            } else if lname == "content-length" {
                content_length = lval.parse::<usize>().unwrap_or(0);
            }
        }
    }

    if content_length > 0 && content_length <= 64 * 1024 {
        let mut discard = vec![0u8; content_length];
        if reader.read_exact(&mut discard).is_err() {
            return None;
        }
    } else if content_length > 64 * 1024 {
        keep_alive = false;
    }

    Some(ParsedRequest {
        method: method.to_string(),
        target: target.to_string(),
        keep_alive,
    })
}

fn dispatch_request<W: Write>(
    writer: &mut W,
    req: &ParsedRequest,
    state: &ServeState,
    keep_alive: bool,
) -> bool {
    let head_only = req.method == "HEAD";
    match req.method.as_str() {
        "OPTIONS" => {
            return write_response(writer, 204, "No Content", "", &[], keep_alive, true, None);
        }
        "GET" | "HEAD" => {}
        _ => {
            return write_response(
                writer,
                405,
                "Method Not Allowed",
                "text/plain; charset=utf-8",
                b"Method Not Allowed",
                keep_alive,
                head_only,
                None,
            );
        }
    }

    let raw_path = strip_query_and_fragment(&req.target);
    let ends_with_slash = raw_path.ends_with('/');
    let rel = match sanitize_rel_path(&req.target) {
        Ok(r) => r,
        Err(()) => {
            return write_response(
                writer,
                400,
                "Bad Request",
                "text/plain; charset=utf-8",
                b"Bad Request",
                keep_alive,
                head_only,
                None,
            );
        }
    };
    let decoded_path = if rel.is_empty() {
        "/".to_string()
    } else {
        format!("/{rel}")
    };

    if decoded_path == "/serve.api/apps.json" {
        let body = state.apps_json();
        return write_response(
            writer,
            200,
            "OK",
            "application/json; charset=utf-8",
            body.as_bytes(),
            keep_alive,
            head_only,
            None,
        );
    }

    if state.show_startpage && (decoded_path == "/" || decoded_path == "/index.html") {
        let html = state.startpage_html();
        return write_response(
            writer,
            200,
            "OK",
            "text/html; charset=utf-8",
            html.as_bytes(),
            keep_alive,
            head_only,
            None,
        );
    }

    let mount = state.target_mount.trim_end_matches('/');
    if !mount.is_empty() && decoded_path == mount && !ends_with_slash {
        let loc = format!("{mount}/");
        return write_response(
            writer,
            301,
            "Moved Permanently",
            "text/plain; charset=utf-8",
            b"Moved Permanently",
            keep_alive,
            head_only,
            Some(&loc),
        );
    }

    let file_rel = if !mount.is_empty() && decoded_path == mount {
        ""
    } else if !mount.is_empty()
        && let Some(stripped) = decoded_path.strip_prefix(&format!("{mount}/"))
    {
        stripped
    } else {
        rel.as_str()
    };

    let candidate = if file_rel.is_empty() {
        state.output_dir.clone()
    } else {
        state.output_dir.join(file_rel)
    };

    let target_file = if candidate.is_dir() {
        if !ends_with_slash && decoded_path != "/" {
            let loc = format!("{decoded_path}/");
            return write_response(
                writer,
                301,
                "Moved Permanently",
                "text/plain; charset=utf-8",
                b"Moved Permanently",
                keep_alive,
                head_only,
                Some(&loc),
            );
        }
        candidate.join("index.html")
    } else {
        candidate
    };

    let Ok(canonical) = fs::canonicalize(&target_file) else {
        return write_response(
            writer,
            404,
            "Not Found",
            "text/plain; charset=utf-8",
            b"Not Found",
            keep_alive,
            head_only,
            None,
        );
    };

    if !canonical.starts_with(&state.output_dir) {
        return write_response(
            writer,
            403,
            "Forbidden",
            "text/plain; charset=utf-8",
            b"Forbidden",
            keep_alive,
            head_only,
            None,
        );
    }

    if !canonical.is_file() {
        return write_response(
            writer,
            404,
            "Not Found",
            "text/plain; charset=utf-8",
            b"Not Found",
            keep_alive,
            head_only,
            None,
        );
    }

    match fs::read(&canonical) {
        Ok(bytes) => {
            let mime = mime_type_for_path(&canonical);
            write_response(
                writer,
                200,
                "OK",
                mime,
                &bytes,
                keep_alive,
                head_only,
                None,
            )
        }
        Err(_) => write_response(
            writer,
            500,
            "Internal Server Error",
            "text/plain; charset=utf-8",
            b"Failed to read file",
            keep_alive,
            head_only,
            None,
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn write_response<W: Write>(
    writer: &mut W,
    status: u16,
    reason: &str,
    content_type: &str,
    body: &[u8],
    keep_alive: bool,
    head_only: bool,
    location: Option<&str>,
) -> bool {
    let conn = if keep_alive { "keep-alive" } else { "close" };
    let mut header = format!("HTTP/1.1 {status} {reason}\r\n");
    if !content_type.is_empty() {
        header.push_str(&format!("Content-Type: {content_type}\r\n"));
    }
    if status != 204 {
        header.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    if let Some(loc) = location {
        header.push_str(&format!("Location: {loc}\r\n"));
    }
    header.push_str(&format!("Connection: {conn}\r\n"));
    header.push_str("Cache-Control: no-cache\r\n");
    header.push_str("Access-Control-Allow-Origin: *\r\n");
    header.push_str("Access-Control-Allow-Headers: Origin, X-Requested-With, Content-Type, Accept\r\n");
    header.push_str("Access-Control-Allow-Methods: GET, POST, PATCH, DELETE, OPTIONS\r\n");
    header.push_str(&format!("Content-Security-Policy: {DEV_CSP}\r\n"));
    header.push_str("\r\n");

    if writer.write_all(header.as_bytes()).is_err() {
        return false;
    }
    if !head_only && status != 204 && !body.is_empty() && writer.write_all(body).is_err() {
        return false;
    }
    writer.flush().is_ok()
}

fn strip_query_and_fragment(raw_target: &str) -> &str {
    let no_frag = raw_target.split('#').next().unwrap_or(raw_target);
    no_frag.split('?').next().unwrap_or(no_frag)
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(10 + b - b'a'),
        b'A'..=b'F' => Some(10 + b - b'A'),
        _ => None,
    }
}

fn percent_decode(input: &str) -> Result<String, ()> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(());
            }
            let hi = hex_val(bytes[i + 1]).ok_or(())?;
            let lo = hex_val(bytes[i + 2]).ok_or(())?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| ())
}

pub fn sanitize_rel_path(raw_target: &str) -> Result<String, ()> {
    let path_only = strip_query_and_fragment(raw_target);
    let decoded = percent_decode(path_only)?;
    if decoded.contains('\0') || decoded.contains('\\') {
        return Err(());
    }
    let mut parts = Vec::new();
    for seg in decoded.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(());
        }
        parts.push(seg);
    }
    Ok(parts.join("/"))
}

pub fn mime_type_for_path(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs" | "cjs") => "application/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("ico") => "image/x-icon",
        Some("webp") => "image/webp",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("eot") => "application/vnd.ms-fontobject",
        Some("otf") => "font/otf",
        Some("wasm") => "application/wasm",
        Some("xml") => "application/xml; charset=utf-8",
        Some("txt" | "md" | "po") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn http_raw(addr: SocketAddr, method: &str, target: &str) -> String {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let req = format!("{method} {target} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        let mut resp = String::new();
        stream.read_to_string(&mut resp).unwrap();
        resp
    }

    fn make_temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("qx_rs_serve_test_{name}_{nanos}"));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_state(dir: &Path, show_startpage: bool) -> ServeState {
        ServeState {
            output_dir: fs::canonicalize(dir).unwrap(),
            target_type: "source".to_string(),
            target_mount: "/compiled/source".to_string(),
            show_startpage,
            apps: vec![ServeAppInfo {
                is_browser: true,
                name: "app".to_string(),
                app_type: "browser".to_string(),
                title: "Test App".to_string(),
                app_class: "test.Application".to_string(),
                description: "Demo description".to_string(),
                output_path: "app".to_string(),
                is_default: true,
            }],
        }
    }

    #[test]
    fn sanitizes_paths_and_rejects_traversal() {
        assert_eq!(sanitize_rel_path("/"), Ok("".to_string()));
        assert_eq!(
            sanitize_rel_path("/app/index.js?v=123#top"),
            Ok("app/index.js".to_string())
        );
        assert_eq!(
            sanitize_rel_path("/my%20dir/file.js"),
            Ok("my dir/file.js".to_string())
        );
        assert_eq!(sanitize_rel_path("/../etc/passwd"), Err(()));
        assert_eq!(sanitize_rel_path("/..%2Fetc/passwd"), Err(()));
        assert_eq!(sanitize_rel_path("/%2e%2e/secret"), Err(()));
        assert_eq!(sanitize_rel_path("/foo\\bar"), Err(()));
        assert_eq!(sanitize_rel_path("/foo%00bar"), Err(()));
        assert_eq!(sanitize_rel_path("/bad%ZZescape"), Err(()));
    }

    #[test]
    fn maps_mime_types() {
        assert_eq!(
            mime_type_for_path(Path::new("a.js")),
            "application/javascript; charset=utf-8"
        );
        assert_eq!(
            mime_type_for_path(Path::new("a.HTML")),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            mime_type_for_path(Path::new("a.css")),
            "text/css; charset=utf-8"
        );
        assert_eq!(mime_type_for_path(Path::new("a.wasm")), "application/wasm");
        assert_eq!(mime_type_for_path(Path::new("a.svg")), "image/svg+xml");
        assert_eq!(
            mime_type_for_path(Path::new("a.js.map")),
            "application/json; charset=utf-8"
        );
        assert_eq!(
            mime_type_for_path(Path::new("a.unknownext")),
            "application/octet-stream"
        );
    }

    #[test]
    fn serves_static_files_redirects_api_and_headers() {
        let dir = make_temp_dir("static");
        fs::write(dir.join("index.html"), "<html>root</html>").unwrap();
        fs::create_dir_all(dir.join("app")).unwrap();
        fs::write(dir.join("app/index.html"), "<html>app</html>").unwrap();

        let handle = start_server("127.0.0.1", 0, sample_state(&dir, false)).unwrap();

        let root = http_raw(handle.addr, "GET", "/");
        assert!(root.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(root.contains("Access-Control-Allow-Origin: *\r\n"));
        assert!(root.contains("Content-Security-Policy: "));
        assert!(root.ends_with("<html>root</html>"));

        let redir = http_raw(handle.addr, "GET", "/app");
        assert!(redir.starts_with("HTTP/1.1 301 Moved Permanently\r\n"));
        assert!(redir.contains("Location: /app/\r\n"));

        let dbl_slash = http_raw(handle.addr, "GET", "//app");
        assert!(dbl_slash.starts_with("HTTP/1.1 301 Moved Permanently\r\n"));
        assert!(dbl_slash.contains("Location: /app/\r\n"));

        let apps = http_raw(handle.addr, "GET", "/serve.api/apps.json");
        assert!(apps.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(apps.contains("application/json; charset=utf-8"));
        let body = apps.split("\r\n\r\n").nth(1).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(body).unwrap();
        assert_eq!(parsed[0]["target"]["outputDir"], "/compiled/source");
        assert_eq!(parsed[0]["apps"][0]["appClass"], "test.Application");

        let trav = http_raw(handle.addr, "GET", "/..%2Fetc/passwd");
        assert!(trav.starts_with("HTTP/1.1 400 Bad Request\r\n"));

        let missing = http_raw(handle.addr, "GET", "/missing.js");
        assert!(missing.starts_with("HTTP/1.1 404 Not Found\r\n"));

        let opts = http_raw(handle.addr, "OPTIONS", "/");
        assert!(opts.starts_with("HTTP/1.1 204 No Content\r\n"));
        assert!(opts.contains("Access-Control-Allow-Origin: *\r\n"));

        handle.stop();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn serves_startpage_and_mounted_app() {
        let dir = make_temp_dir("startpage");
        fs::create_dir_all(dir.join("app")).unwrap();
        fs::write(dir.join("app/index.html"), "<html>mounted app</html>").unwrap();

        let handle = start_server("127.0.0.1", 0, sample_state(&dir, true)).unwrap();

        let page = http_raw(handle.addr, "GET", "/");
        assert!(page.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(page.contains("Test App"));
        assert!(page.contains("/compiled/source/app/"));

        let mounted = http_raw(handle.addr, "GET", "/compiled/source/app/");
        assert!(mounted.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(mounted.ends_with("<html>mounted app</html>"));

        let mount_redir = http_raw(handle.addr, "GET", "/compiled/source");
        assert!(mount_redir.starts_with("HTTP/1.1 301 Moved Permanently\r\n"));
        assert!(mount_redir.contains("Location: /compiled/source/\r\n"));

        handle.stop();
        let _ = fs::remove_dir_all(&dir);
    }
}
