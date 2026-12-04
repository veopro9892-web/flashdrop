use crate::netinfo::detect_local_ipv4s;
use crate::qr::encode_qr;
use crate::state::{bytes_to_hex, json_escape, sanitize_filename, AppState};
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

const DASHBOARD_HTML: &str = include_str!("dashboard.html");
const MAX_HEADER_BYTES: usize = 32 * 1024;
const UPLOAD_BUF_SIZE: usize = 512 * 1024;
static NEXT_HTTP_ID: AtomicU64 = AtomicU64::new(1);

pub fn start_http_server(state: Arc<AppState>) -> io::Result<()> {
    let bind_addr = format!("0.0.0.0:{}", state.http_port);
    let listener = TcpListener::bind(&bind_addr)?;

    thread::spawn(move || {
        for incoming in listener.incoming() {
            match incoming {
                Ok(stream) => {
                    let s = Arc::clone(&state);
                    thread::spawn(move || {
                        let _ = handle_http_connection(stream, s);
                    });
                }
                Err(err) => {
                    eprintln!("[HTTP] Accept error: {err}");
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    });

    Ok(())
}

fn handle_http_connection(stream: TcpStream, state: Arc<AppState>) -> io::Result<()> {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    let peer = stream.peer_addr().ok();
    handle_http_io(stream, state, peer)
}

pub fn handle_http_io<S: Read + Write>(
    mut stream: S,
    state: Arc<AppState>,
    peer: Option<SocketAddr>,
) -> io::Result<()> {

    let Some((method, path, headers, body_prefix)) = read_http_head(&mut stream)? else {
        return Ok(());
    };

    let clean_path = path.split('?').next().unwrap_or(&path);

    match (method.as_str(), clean_path) {
        ("GET", "/") | ("GET", "/index.html") => {
            send_response(
                &mut stream,
                "200 OK",
                "text/html; charset=utf-8",
                DASHBOARD_HTML.as_bytes(),
            )
        }
        ("GET", "/manifest.webmanifest") => {
            let manifest = format!(
                "{{\"name\":\"FlashDrop ({})\",\"short_name\":\"FlashDrop\",\"start_url\":\"/\",\"display\":\"standalone\",\"background_color\":\"#090d16\",\"theme_color\":\"#090d16\"}}",
                json_escape(&state.pc_name)
            );
            send_response(
                &mut stream,
                "200 OK",
                "application/manifest+json; charset=utf-8",
                manifest.as_bytes(),
            )
        }
        ("GET", "/api/status") => handle_status(&mut stream, &state, peer),
        ("PUT", "/api/upload") | ("POST", "/api/upload") => {
            handle_upload(&mut stream, &state, &headers, &body_prefix)
        }
        ("PUT", "/api/outgoing/stage") | ("POST", "/api/outgoing/stage") => {
            handle_stage_outgoing(&mut stream, &state, peer, &headers, &body_prefix)
        }
        ("POST", "/api/outgoing/register-path") => {
            handle_register_outgoing_path(&mut stream, &state, peer, &headers, &body_prefix)
        }
        ("GET", p) if p.starts_with("/api/outgoing/") => {
            let id_hex = p.trim_start_matches("/api/outgoing/");
            handle_download_outgoing(&mut stream, &state, id_hex)
        }
        ("DELETE", p) if p.starts_with("/api/outgoing/") => {
            let id_hex = p.trim_start_matches("/api/outgoing/");
            handle_delete_outgoing(&mut stream, &state, peer, id_hex)
        }
        ("POST", "/api/open-folder") => handle_open_folder(&mut stream, &state, peer),
        ("POST", "/api/set-folder") => {
            handle_set_folder(&mut stream, &state, peer, &headers, &body_prefix)
        }
        ("OPTIONS", _) => send_response(&mut stream, "204 No Content", "text/plain", b""),
        _ => send_response(&mut stream, "404 Not Found", "text/plain", b"Not Found"),
    }
}

fn handle_status<S: Write>(
    stream: &mut S,
    state: &AppState,
    peer: Option<SocketAddr>,
) -> io::Result<()> {
    let is_local = peer.map(|p| p.ip().is_loopback()).unwrap_or(false);
    let ips = detect_local_ipv4s();
    let primary_ip = ips[0];
    let qr_url = format!(
        "http://{}:{}/?tcp={}",
        primary_ip, state.http_port, state.tcp_port
    );
    let qr_svg = encode_qr(&qr_url).map(|q| q.to_svg(196)).unwrap_or_default();

    let endpoints_json: Vec<String> = ips
        .iter()
        .map(|ip| {
            format!(
                "\"http://{}:{}/ (TCP :{})\"",
                ip, state.http_port, state.tcp_port
            )
        })
        .collect();

    let active_json: Vec<String> = {
        let active = state.active_transfers.lock().unwrap();
        active
            .values()
            .map(|t| {
                format!(
                    "{{\"id\":\"{}\",\"file_name\":\"{}\",\"total_bytes\":{},\"received_bytes\":{}}}",
                    json_escape(&t.id_hex),
                    json_escape(&t.file_name),
                    t.total_bytes,
                    t.received_bytes
                )
            })
            .collect()
    };

    let recent_json: Vec<String> = {
        let recent = state.recent_files.lock().unwrap();
        recent
            .iter()
            .map(|r| {
                format!(
                    "{{\"file_name\":\"{}\",\"size_bytes\":{},\"duration_ms\":{},\"speed_mbps\":{:.2}}}",
                    json_escape(&r.file_name),
                    r.size_bytes,
                    r.duration_ms,
                    r.speed_mbps
                )
            })
            .collect()
    };

    let outgoing_json: Vec<String> = state
        .pending_outgoing_items()
        .into_iter()
        .map(|o| {
            format!(
                "{{\"id\":\"{}\",\"file_name\":\"{}\",\"size_bytes\":{}}}",
                json_escape(&o.id_hex),
                json_escape(&o.file_name),
                o.size_bytes
            )
        })
        .collect();

    let recent_sent_json: Vec<String> = {
        let sent = state.recent_sent.lock().unwrap();
        sent.iter()
            .map(|r| {
                format!(
                    "{{\"file_name\":\"{}\",\"size_bytes\":{}}}",
                    json_escape(&r.file_name),
                    r.size_bytes
                )
            })
            .collect()
    };

    let save_dir_str = if is_local {
        state.current_save_dir().to_string_lossy().to_string()
    } else {
        String::new()
    };

    let payload = format!(
        "{{\"pc_name\":\"{}\",\"http_port\":{},\"tcp_port\":{},\"is_local_viewer\":{},\"save_dir\":\"{}\",\"live_speed_bps\":{},\"peak_speed_bps\":{},\"total_files\":{},\"total_bytes\":{},\"qr_svg\":\"{}\",\"endpoints\":[{}],\"active\":[{}],\"recent\":[{}],\"outgoing\":[{}],\"recent_sent\":[{}]}}",
        json_escape(&state.pc_name),
        state.http_port,
        state.tcp_port,
        is_local,
        json_escape(&save_dir_str),
        state.current_speed_bps(),
        state.peak_bytes_per_sec.load(Ordering::Relaxed),
        state.total_files_received.load(Ordering::Relaxed),
        state.total_bytes_received.load(Ordering::Relaxed),
        json_escape(&qr_svg),
        endpoints_json.join(","),
        active_json.join(","),
        recent_json.join(","),
        outgoing_json.join(","),
        recent_sent_json.join(","),
    );

    send_response(
        stream,
        "200 OK",
        "application/json; charset=utf-8",
        payload.as_bytes(),
    )
}

fn handle_upload<S: Read + Write>(
    stream: &mut S,
    state: &AppState,
    headers: &HashMap<String, String>,
    body_prefix: &[u8],
) -> io::Result<()> {
    let Some(content_len) = headers
        .get("content-length")
        .and_then(|v| v.trim().parse::<u64>().ok())
    else {
        return send_response(
            stream,
            "411 Length Required",
            "application/json",
            b"{\"error\":\"Content-Length header required\"}",
        );
    };

    let raw_name = headers
        .get("x-file-name")
        .map(|s| percent_decode(s.trim()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "upload.bin".to_string());

    let safe_name = sanitize_filename(&raw_name);
    let transfer_id = next_http_transfer_id();
    let started_at = Instant::now();
    state.start_active_transfer(transfer_id, safe_name.clone(), content_len);

    let temp_dir = state.current_save_dir();
    fs::create_dir_all(&temp_dir)?;
    let temp_path = temp_dir.join(format!(
        ".flashdrop_part_{}_{}",
        bytes_to_hex(&transfer_id),
        safe_name
    ));

    let write_res = (|| -> io::Result<()> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&temp_path)?;
        let mut writer = BufWriter::with_capacity(UPLOAD_BUF_SIZE, file);

        let prefix_take = (body_prefix.len() as u64).min(content_len) as usize;
        if prefix_take > 0 {
            writer.write_all(&body_prefix[..prefix_take])?;
            state.record_bytes(Some(transfer_id), prefix_take as u64);
        }

        let mut remaining = content_len - prefix_take as u64;
        let mut buf = vec![0u8; UPLOAD_BUF_SIZE];
        while remaining > 0 {
            let to_read = (remaining as usize).min(buf.len());
            let n = stream.read(&mut buf[..to_read])?;
            if n == 0 {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "Upload stream ended prematurely",
                ));
            }
            writer.write_all(&buf[..n])?;
            remaining -= n as u64;
            state.record_bytes(Some(transfer_id), n as u64);
        }

        writer.flush()?;
        let inner = writer.into_inner().map_err(|e| e.into_error())?;
        drop(inner);
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&temp_path);
        state.cancel_active_transfer(&transfer_id);
        return Err(err);
    }

    let final_path = state.finalize_temp_file(&temp_path, &safe_name)?;
    state.complete_transfer(&transfer_id, &final_path, content_len, started_at);

    let saved_name = final_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&safe_name);
    let body = format!("{{\"ok\":true,\"saved_name\":\"{}\"}}", json_escape(saved_name));
    send_response(stream, "200 OK", "application/json", body.as_bytes())
}

fn handle_stage_outgoing<S: Read + Write>(
    stream: &mut S,
    state: &AppState,
    peer: Option<SocketAddr>,
    headers: &HashMap<String, String>,
    body_prefix: &[u8],
) -> io::Result<()> {
    if !peer.map(|p| p.ip().is_loopback()).unwrap_or(false) {
        return send_response(stream, "403 Forbidden", "text/plain", b"Localhost only");
    }
    let Some(content_len) = headers
        .get("content-length")
        .and_then(|v| v.trim().parse::<u64>().ok())
    else {
        return send_response(
            stream,
            "411 Length Required",
            "application/json",
            b"{\"error\":\"Content-Length header required\"}",
        );
    };

    let raw_name = headers
        .get("x-file-name")
        .map(|s| percent_decode(s.trim()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "file.bin".to_string());
    let safe_name = sanitize_filename(&raw_name);
    let seq_id = next_http_transfer_id();
    let stage_path = state.outbox_dir.join(format!(
        ".flashdrop_out_{}_{}",
        bytes_to_hex(&seq_id),
        safe_name
    ));
    fs::create_dir_all(&state.outbox_dir)?;

    let write_res = (|| -> io::Result<()> {
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(&stage_path)?;
        let mut writer = BufWriter::with_capacity(UPLOAD_BUF_SIZE, file);

        let prefix_take = (body_prefix.len() as u64).min(content_len) as usize;
        if prefix_take > 0 {
            writer.write_all(&body_prefix[..prefix_take])?;
        }
        let mut remaining = content_len - prefix_take as u64;
        let mut buf = vec![0u8; UPLOAD_BUF_SIZE];
        while remaining > 0 {
            let to_read = (remaining as usize).min(buf.len());
            let n = stream.read(&mut buf[..to_read])?;
            if n == 0 {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "Staging stream interrupted",
                ));
            }
            writer.write_all(&buf[..n])?;
            remaining -= n as u64;
        }
        writer.flush()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&stage_path);
        return Err(err);
    }

    let item = state.add_outgoing_item(&safe_name, stage_path, content_len, true);
    let body = format!(
        "{{\"ok\":true,\"id\":\"{}\",\"file_name\":\"{}\"}}",
        json_escape(&item.id_hex),
        json_escape(&item.file_name)
    );
    send_response(stream, "200 OK", "application/json", body.as_bytes())
}

fn handle_register_outgoing_path<S: Read + Write>(
    stream: &mut S,
    state: &AppState,
    peer: Option<SocketAddr>,
    headers: &HashMap<String, String>,
    body_prefix: &[u8],
) -> io::Result<()> {
    if !peer.map(|p| p.ip().is_loopback()).unwrap_or(false) {
        return send_response(stream, "403 Forbidden", "text/plain", b"Localhost only");
    }
    let len = headers
        .get("content-length")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(4096);
    let mut body = Vec::with_capacity(len);
    let take = body_prefix.len().min(len);
    body.extend_from_slice(&body_prefix[..take]);
    if body.len() < len {
        let mut rest = vec![0u8; len - body.len()];
        stream.read_exact(&mut rest)?;
        body.extend_from_slice(&rest);
    }
    let path_str = String::from_utf8_lossy(&body).trim().to_string();
    let path = PathBuf::from(&path_str);
    let meta = match fs::metadata(&path) {
        Ok(m) if m.is_file() => m,
        _ => {
            return send_response(
                stream,
                "400 Bad Request",
                "application/json",
                b"{\"error\":\"File not found\"}",
            )
        }
    };
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file")
        .to_string();
    let item = state.add_outgoing_item(&name, path, meta.len(), false);
    let resp = format!(
        "{{\"ok\":true,\"id\":\"{}\",\"file_name\":\"{}\"}}",
        json_escape(&item.id_hex),
        json_escape(&item.file_name)
    );
    send_response(stream, "200 OK", "application/json", resp.as_bytes())
}

fn handle_download_outgoing<S: Write>(
    stream: &mut S,
    state: &AppState,
    id_hex: &str,
) -> io::Result<()> {
    let Some(item) = state.get_outgoing_by_hex(id_hex) else {
        return send_response(stream, "404 Not Found", "text/plain", b"Not found");
    };
    let mut file = match File::open(&item.file_path) {
        Ok(f) => f,
        Err(_) => return send_response(stream, "404 Not Found", "text/plain", b"Missing file"),
    };
    let len = file.metadata()?.len();
    let safe_hdr_name = item.file_name.replace('"', "_");
    let head = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\nContent-Disposition: attachment; filename=\"{safe_hdr_name}\"\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes())?;

    let mut buf = vec![0u8; UPLOAD_BUF_SIZE];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        stream.write_all(&buf[..n])?;
        state.record_bytes(None, n as u64);
    }
    stream.flush()
}

fn handle_delete_outgoing<S: Write>(
    stream: &mut S,
    state: &AppState,
    peer: Option<SocketAddr>,
    id_hex: &str,
) -> io::Result<()> {
    if !peer.map(|p| p.ip().is_loopback()).unwrap_or(false) {
        return send_response(stream, "403 Forbidden", "text/plain", b"Localhost only");
    }
    if state.remove_outgoing_by_hex(id_hex) {
        send_response(stream, "200 OK", "application/json", b"{\"ok\":true}")
    } else {
        send_response(stream, "404 Not Found", "application/json", b"{\"ok\":false}")
    }
}

fn handle_open_folder<S: Write>(
    stream: &mut S,
    state: &AppState,
    peer: Option<SocketAddr>,
) -> io::Result<()> {
    if !peer.map(|p| p.ip().is_loopback()).unwrap_or(false) {
        return send_response(stream, "403 Forbidden", "text/plain", b"Localhost only");
    }
    let dir = state.current_save_dir();
    #[cfg(windows)]
    {
        let _ = Command::new("explorer.exe").arg(&dir).spawn();
    }
    send_response(stream, "200 OK", "application/json", b"{\"ok\":true}")
}

fn handle_set_folder<S: Read + Write>(
    stream: &mut S,
    state: &AppState,
    peer: Option<SocketAddr>,
    headers: &HashMap<String, String>,
    body_prefix: &[u8],
) -> io::Result<()> {
    if !peer.map(|p| p.ip().is_loopback()).unwrap_or(false) {
        return send_response(stream, "403 Forbidden", "text/plain", b"Localhost only");
    }
    let len = headers
        .get("content-length")
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0)
        .min(4096);

    let mut body = Vec::with_capacity(len);
    let take = body_prefix.len().min(len);
    body.extend_from_slice(&body_prefix[..take]);
    if body.len() < len {
        let mut rest = vec![0u8; len - body.len()];
        stream.read_exact(&mut rest)?;
        body.extend_from_slice(&rest);
    }

    let path_str = String::from_utf8_lossy(&body).trim().to_string();
    if path_str.is_empty() {
        return send_response(stream, "400 Bad Request", "text/plain", b"Empty path");
    }
    match state.set_save_dir(PathBuf::from(&path_str)) {
        Ok(()) => send_response(stream, "200 OK", "application/json", b"{\"ok\":true}"),
        Err(err) => send_response(
            stream,
            "400 Bad Request",
            "text/plain",
            format!("Invalid folder: {err}").as_bytes(),
        ),
    }
}

fn read_http_head<S: Read>(
    stream: &mut S,
) -> io::Result<Option<(String, String, HashMap<String, String>, Vec<u8>)>> {
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 4096];
    let mut header_end = None;

    while header_end.is_none() {
        let n = match stream.read(&mut chunk) {
            Ok(0) => {
                if raw.is_empty() {
                    return Ok(None);
                }
                return Err(io::Error::new(ErrorKind::UnexpectedEof, "Incomplete HTTP head"));
            }
            Ok(n) => n,
            Err(err) => return Err(err),
        };
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_double_crlf(&raw) {
            header_end = Some(pos);
            break;
        }
        if raw.len() > MAX_HEADER_BYTES {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "HTTP headers too large",
            ));
        }
    }

    let end = header_end.unwrap();
    let head_bytes = &raw[..end];
    let body_prefix = raw[end + 4..].to_vec();
    let head_str = String::from_utf8_lossy(head_bytes);

    let mut lines = head_str.split("\r\n");
    let request_line = lines.next().unwrap_or("");
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_ascii_uppercase();
    let path = parts.next().unwrap_or("/").to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    Ok(Some((method, path, headers, body_prefix)))
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn send_response<S: Write>(
    stream: &mut S,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes())?;
    if !body.is_empty() {
        stream.write_all(body)?;
    }
    stream.flush()
}

fn next_http_transfer_id() -> [u8; 16] {
    let seq = NEXT_HTTP_ID.fetch_add(1, Ordering::Relaxed);
    let mut id = [0u8; 16];
    id[0..8].copy_from_slice(b"HTTPSTRM");
    id[8..16].copy_from_slice(&seq.to_be_bytes());
    id
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}
