//! Lightweight LAN HTTP/1.1 media proxy for serving local audio files and header-restricted
//! streaming URLs to Google Cast and DLNA receivers with full `Range` / `HEAD` / CORS support.

use std::collections::HashMap;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use super::CastMediaSource;

const BASE_PORT: u16 = 45_924;
const MAX_PORT: u16 = 45_930;

struct ProxyEntry {
    source: CastMediaSource,
    content_type: String,
    hit_count: Arc<AtomicU64>,
}

pub struct CastMediaProxy {
    port: u16,
    stop: Arc<AtomicBool>,
    entries: Arc<Mutex<HashMap<String, ProxyEntry>>>,
    seq: AtomicU64,
    thread: Option<JoinHandle<()>>,
}

impl CastMediaProxy {
    pub fn start() -> Result<Self, String> {
        let mut bound = None;
        for port in BASE_PORT..=MAX_PORT {
            if let Ok(listener) = TcpListener::bind(("0.0.0.0", port)) {
                bound = Some((port, listener));
                break;
            }
        }
        let (port, listener) = match bound {
            Some(pair) => pair,
            None => {
                let l = TcpListener::bind(("0.0.0.0", 0))
                    .map_err(|e| format!("Cast proxy bind failed: {e}"))?;
                let p = l
                    .local_addr()
                    .map_err(|e| format!("Cast proxy addr failed: {e}"))?
                    .port();
                (p, l)
            }
        };
        let _ = listener.set_nonblocking(true);

        let stop = Arc::new(AtomicBool::new(false));
        let entries: Arc<Mutex<HashMap<String, ProxyEntry>>> = Arc::new(Mutex::new(HashMap::new()));
        let stop_bg = Arc::clone(&stop);
        let entries_bg = Arc::clone(&entries);

        let handle = thread::Builder::new()
            .name("rl-cast-proxy".to_string())
            .spawn(move || accept_loop(listener, stop_bg, entries_bg))
            .map_err(|e| format!("Cast proxy thread spawn failed: {e}"))?;

        Ok(Self {
            port,
            stop,
            entries,
            seq: AtomicU64::new(1),
            thread: Some(handle),
        })
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// Registers a media source and returns `(url_for_device, hit_count)`.
    pub fn register(
        &self,
        target_ip: Ipv4Addr,
        source: CastMediaSource,
        content_type: &str,
    ) -> (String, Arc<AtomicU64>) {
        let id = self.seq.fetch_add(1, Ordering::Relaxed);
        let ext = ext_for_mime(content_type);
        let token = format!("t{id}.{ext}");
        let hit_count = Arc::new(AtomicU64::new(0));
        if let Ok(mut map) = self.entries.lock() {
            // Keep only a few recent tokens so memory stays tiny.
            if map.len() > 8 {
                map.clear();
            }
            map.insert(
                token.clone(),
                ProxyEntry {
                    source,
                    content_type: content_type.to_string(),
                    hit_count: Arc::clone(&hit_count),
                },
            );
        }
        let lan_ip = local_ip_for_target(target_ip).unwrap_or(Ipv4Addr::LOCALHOST);
        let url = format!("http://{lan_ip}:{}/media/{token}", self.port);
        (url, hit_count)
    }
}

impl Drop for CastMediaProxy {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(h) = self.thread.take() {
            let _ = h.join();
        }
    }
}

pub fn local_ip_for_target(target: Ipv4Addr) -> Option<Ipv4Addr> {
    if target.is_loopback() {
        return Some(Ipv4Addr::LOCALHOST);
    }
    let sock = UdpSocket::bind(("0.0.0.0", 0)).ok()?;
    sock.connect(SocketAddr::from((target, 80))).ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if !ip.is_unspecified() => Some(ip),
        _ => None,
    }
}

fn ext_for_mime(mime: &str) -> &'static str {
    let lower = mime.to_ascii_lowercase();
    if lower.contains("webm") {
        "webm"
    } else if lower.contains("mpeg") || lower.contains("mp3") {
        "mp3"
    } else if lower.contains("flac") {
        "flac"
    } else if lower.contains("ogg") || lower.contains("opus") {
        "ogg"
    } else if lower.contains("wav") {
        "wav"
    } else {
        "m4a"
    }
}

fn accept_loop(
    listener: TcpListener,
    stop: Arc<AtomicBool>,
    entries: Arc<Mutex<HashMap<String, ProxyEntry>>>,
) {
    while !stop.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                let entries_req = Arc::clone(&entries);
                let _ = thread::Builder::new()
                    .name("rl-cast-req".to_string())
                    .spawn(move || handle_client(stream, entries_req));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(30));
            }
            Err(_) => {
                thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

fn parse_byte_range(header: &str, total: Option<u64>) -> Option<(u64, Option<u64>)> {
    let spec = header.trim().strip_prefix("bytes=")?;
    let (start_s, end_s) = spec.split_once('-')?;
    if start_s.is_empty() {
        let suffix: u64 = end_s.parse().ok()?;
        let t = total?;
        let start = t.saturating_sub(suffix);
        return Some((start, Some(t.saturating_sub(1))));
    }
    let start: u64 = start_s.parse().ok()?;
    let end = if end_s.is_empty() {
        None
    } else {
        Some(end_s.parse::<u64>().ok()?)
    };
    Some((start, end))
}

fn handle_client(mut stream: TcpStream, entries: Arc<Mutex<HashMap<String, ProxyEntry>>>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));

    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0].to_ascii_uppercase();
    let path = parts[1].split('?').next().unwrap_or(parts[1]);

    let mut range_hdr: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.trim().eq_ignore_ascii_case("range") {
                range_hdr = Some(v.trim().to_string());
            }
        }
    }

    if method == "OPTIONS" {
        let _ = stream.write_all(
            b"HTTP/1.1 204 No Content\r\n\
              Access-Control-Allow-Origin: *\r\n\
              Access-Control-Allow-Headers: Range, Content-Type\r\n\
              Access-Control-Allow-Methods: GET, HEAD, OPTIONS\r\n\
              Content-Length: 0\r\n\r\n",
        );
        return;
    }

    let Some(token) = path.strip_prefix("/media/") else {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        return;
    };

    let (source, content_type) = {
        let Ok(map) = entries.lock() else {
            return;
        };
        let Some(entry) = map.get(token) else {
            let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
            return;
        };
        entry.hit_count.fetch_add(1, Ordering::Relaxed);
        (entry.source.clone(), entry.content_type.clone())
    };

    let is_head = method == "HEAD";
    match source {
        CastMediaSource::File(ref file_path) => {
            serve_file(
                &mut stream,
                file_path,
                &content_type,
                range_hdr.as_deref(),
                is_head,
            );
        }
        CastMediaSource::Url {
            ref url,
            ref headers,
        } => {
            serve_remote_url(
                &mut stream,
                url,
                headers,
                &content_type,
                range_hdr.as_deref(),
                is_head,
            );
        }
    }
}

fn serve_file(
    stream: &mut TcpStream,
    file_path: &std::path::Path,
    content_type: &str,
    range_hdr: Option<&str>,
    is_head: bool,
) {
    let Ok(mut file) = File::open(file_path) else {
        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
        return;
    };
    let Ok(meta) = file.metadata() else {
        return;
    };
    let total = meta.len();

    let (status_line, start, len, content_range) = if let Some(hdr) =
        range_hdr.and_then(|h| parse_byte_range(h, Some(total)))
    {
        let (s, e_opt) = hdr;
        if s >= total {
            let msg = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\n\r\n"
            );
            let _ = stream.write_all(msg.as_bytes());
            return;
        }
        let e = e_opt
            .unwrap_or(total.saturating_sub(1))
            .min(total.saturating_sub(1));
        (
            "HTTP/1.1 206 Partial Content",
            s,
            e.saturating_sub(s) + 1,
            Some(format!("Content-Range: bytes {s}-{e}/{total}\r\n")),
        )
    } else {
        ("HTTP/1.1 200 OK", 0, total, None)
    };

    let cr = content_range.unwrap_or_default();
    let head = format!(
        "{status_line}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {len}\r\n\
         Accept-Ranges: bytes\r\n\
         {cr}\
         Access-Control-Allow-Origin: *\r\n\
         Connection: close\r\n\r\n"
    );
    if stream.write_all(head.as_bytes()).is_err() || is_head {
        return;
    }
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return;
    }
    let mut remaining = len;
    let mut buf = [0u8; 32 * 1024];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        match file.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => {
                if stream.write_all(&buf[..n]).is_err() {
                    break;
                }
                remaining = remaining.saturating_sub(n as u64);
            }
            Err(_) => break,
        }
    }
}

fn serve_remote_url(
    stream: &mut TcpStream,
    url: &str,
    headers: &HashMap<String, String>,
    default_mime: &str,
    range_hdr: Option<&str>,
    is_head: bool,
) {
    let config = ureq::config::Config::builder()
        .timeout_connect(Some(Duration::from_secs(6)))
        .timeout_recv_response(Some(Duration::from_secs(8)))
        .http_status_as_error(false)
        .build();
    let agent = ureq::Agent::new_with_config(config);

    let mut req = if is_head {
        agent.head(url)
    } else {
        agent.get(url)
    };
    for (k, v) in headers {
        req = req.header(k, v);
    }
    if let Some(r) = range_hdr {
        req = req.header("Range", r);
    }

    let Ok(resp) = req.call() else {
        let _ = stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
        return;
    };

    let code = resp.status().as_u16();
    let status_line = match code {
        206 => "HTTP/1.1 206 Partial Content",
        200 => "HTTP/1.1 200 OK",
        416 => "HTTP/1.1 416 Range Not Satisfiable",
        404 => "HTTP/1.1 404 Not Found",
        _ if code >= 400 => {
            let _ = stream.write_all(
                format!("HTTP/1.1 {code} Upstream Error\r\nContent-Length: 0\r\n\r\n").as_bytes(),
            );
            return;
        }
        _ => "HTTP/1.1 200 OK",
    };

    let ctype = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or(default_mime)
        .to_string();
    let clen = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .map(|s| format!("Content-Length: {s}\r\n"))
        .unwrap_or_default();
    let cr = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .map(|s| format!("Content-Range: {s}\r\n"))
        .unwrap_or_default();

    let head = format!(
        "{status_line}\r\n\
         Content-Type: {ctype}\r\n\
         {clen}\
         Accept-Ranges: bytes\r\n\
         {cr}\
         Access-Control-Allow-Origin: *\r\n\
         Connection: close\r\n\r\n"
    );
    if stream.write_all(head.as_bytes()).is_err() || is_head {
        return;
    }

    let mut body_reader = resp.into_body().into_reader();
    let mut buf = [0u8; 32 * 1024];
    loop {
        match body_reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if stream.write_all(&buf[..n]).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn http_raw(port: u16, req: &str) -> (String, Vec<u8>) {
        let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
        s.write_all(req.as_bytes()).unwrap();
        let mut all = Vec::new();
        s.read_to_end(&mut all).unwrap();
        let sep = all.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let head = String::from_utf8_lossy(&all[..sep]).into_owned();
        let body = all[sep + 4..].to_vec();
        (head, body)
    }

    #[test]
    fn proxy_serves_head_get_and_byte_range() {
        let tmp =
            std::env::temp_dir().join(format!("rl-cast-proxy-test-{}.m4a", std::process::id()));
        let payload = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";
        std::fs::write(&tmp, payload).unwrap();

        let proxy = CastMediaProxy::start().unwrap();
        let (url, hits) = proxy.register(
            Ipv4Addr::LOCALHOST,
            CastMediaSource::File(tmp.clone()),
            "audio/mp4",
        );
        let path = url.split_once("/media/").unwrap().1;

        let (head_hdr, head_body) = http_raw(
            proxy.port(),
            &format!("HEAD /media/{path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        );
        assert!(head_hdr.starts_with("HTTP/1.1 200 OK"));
        assert!(head_hdr.contains("Access-Control-Allow-Origin: *"));
        assert!(head_hdr.contains("Content-Length: 36"));
        assert!(head_body.is_empty());

        let (get_hdr, get_body) = http_raw(
            proxy.port(),
            &format!("GET /media/{path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
        );
        assert!(get_hdr.starts_with("HTTP/1.1 200 OK"));
        assert_eq!(get_body, payload);

        let (rng_hdr, rng_body) = http_raw(
            proxy.port(),
            &format!("GET /media/{path} HTTP/1.1\r\nHost: 127.0.0.1\r\nRange: bytes=0-15\r\n\r\n"),
        );
        assert!(rng_hdr.starts_with("HTTP/1.1 206 Partial Content"));
        assert!(rng_hdr.contains("Content-Range: bytes 0-15/36"));
        assert_eq!(rng_body, &payload[..16]);
        assert_eq!(hits.load(Ordering::Relaxed), 3);

        let _ = std::fs::remove_file(&tmp);
    }
}
