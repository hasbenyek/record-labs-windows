//! Loopback HTTP byte-range proxy for YouTube's CDN and parallel range probes,
//! ported from `WindowsAudioProxy.kt` and `DesktopAudioProxyServer.kt`.

use std::collections::VecDeque;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use ureq::Agent;
use uuid::Uuid;

use crate::range::{
    CDN_CHUNK_SIZE, DEFAULT_USER_AGENT, can_start_stream_probe_points, can_stream_probe_points,
    extract_clen, parse_content_range_total, parse_range_header, query_param,
};

const MAX_SOURCES: usize = 64;

#[derive(Debug, Clone)]
pub struct AudioSource {
    pub url: String,
    pub user_agent: String,
    pub content_length: Option<i64>,
    pub content_type: String,
    pub extension: String,
}

#[derive(Default)]
struct SourceStore {
    order: VecDeque<String>,
    entries: std::collections::HashMap<String, AudioSource>,
}

impl SourceStore {
    fn insert(&mut self, token: String, source: AudioSource) {
        self.order.retain(|t| t != &token);
        self.order.push_back(token.clone());
        self.entries.insert(token, source);
        while self.entries.len() > MAX_SOURCES
            && let Some(oldest) = self.order.pop_front()
        {
            self.entries.remove(&oldest);
        }
    }

    fn get(&self, token: &str) -> Option<&AudioSource> {
        self.entries.get(token)
    }
}

pub struct AudioProxyServer {
    port: u16,
    sources: Arc<Mutex<SourceStore>>,
    running: Arc<AtomicBool>,
}

impl AudioProxyServer {
    pub fn start() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let sources = Arc::new(Mutex::new(SourceStore::default()));
        let running = Arc::new(AtomicBool::new(true));

        let sources_clone = Arc::clone(&sources);
        let running_clone = Arc::clone(&running);
        let agent: Agent = Agent::config_builder()
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_body(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .build()
            .into();

        thread::Builder::new()
            .name("record-labs-audio-proxy".into())
            .spawn(move || {
                while running_clone.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let _ = stream.set_nodelay(true);
                            let s = Arc::clone(&sources_clone);
                            let a = agent.clone();
                            thread::spawn(move || {
                                let _ = handle_client(stream, &s, &a);
                            });
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(15));
                        }
                        Err(_) => break,
                    }
                }
            })?;

        Ok(Self {
            port,
            sources,
            running,
        })
    }

    pub fn register(&self, remote_url: &str, user_agent: &str) -> String {
        let token = Uuid::new_v4().to_string();
        let content_length = extract_clen(remote_url);
        let content_type = query_param(remote_url, "mime")
            .filter(|m| m.starts_with("audio/"))
            .unwrap_or_else(|| "audio/mp4".to_string());
        let extension = if content_type.to_lowercase().contains("webm") {
            "webm".to_string()
        } else {
            "m4a".to_string()
        };
        if let Ok(mut guard) = self.sources.lock() {
            guard.insert(
                token.clone(),
                AudioSource {
                    url: remote_url.to_string(),
                    user_agent: user_agent.to_string(),
                    content_length,
                    content_type,
                    extension: extension.clone(),
                },
            );
        }
        format!("http://127.0.0.1:{}/audio/{token}.{extension}", self.port)
    }

    pub fn get_remote_url(&self, local_url: &str) -> String {
        if !local_url.contains("/audio/") {
            return local_url.to_string();
        }
        let token = local_url
            .rsplit('/')
            .next()
            .unwrap_or("")
            .split('.')
            .next()
            .unwrap_or("");
        self.sources
            .lock()
            .ok()
            .and_then(|g| g.get(token).map(|s| s.url.clone()))
            .unwrap_or_else(|| local_url.to_string())
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

impl Drop for AudioProxyServer {
    fn drop(&mut self) {
        self.stop();
    }
}

fn handle_client(
    mut stream: TcpStream,
    sources: &Mutex<SourceStore>,
    agent: &Agent,
) -> io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let path = parts.next().unwrap_or("/");
    if method != "GET" && method != "HEAD" {
        stream.write_all(b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\n\r\n")?;
        return Ok(());
    }

    let mut requested_range: Option<String> = None;
    let mut line = String::new();
    loop {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':')
            && k.trim().eq_ignore_ascii_case("range")
        {
            requested_range = Some(v.trim().to_string());
        }
    }

    let clean_path = path.split('?').next().unwrap_or(path);
    let token = clean_path
        .rsplit('/')
        .next()
        .unwrap_or("")
        .split('.')
        .next()
        .unwrap_or("");
    let source = sources.lock().ok().and_then(|g| g.get(token).cloned());
    let Some(source) = source else {
        stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n")?;
        return Ok(());
    };

    let (req_start_opt, req_end_opt) = parse_range_header(requested_range.as_deref());
    let requested_start = req_start_opt.unwrap_or(0);
    let first_chunk_end = if method == "HEAD" {
        requested_start + 1
    } else if let Some(end) = req_end_opt {
        end
    } else if let Some(clen) = source.content_length {
        clen - 1
    } else {
        requested_start + CDN_CHUNK_SIZE - 1
    };
    let upstream_range = format!("bytes={requested_start}-{first_chunk_end}");
    let Ok(mut upstream) = agent
        .get(&source.url)
        .header("User-Agent", &source.user_agent)
        .header("Accept", "*/*")
        .header("Accept-Encoding", "identity")
        .header("Range", &upstream_range)
        .call()
    else {
        stream.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")?;
        return Ok(());
    };

    let up_status = upstream.status().as_u16();
    if !(200..300).contains(&up_status) {
        let header = format!("HTTP/1.1 {up_status} Upstream Error\r\nContent-Length: 0\r\n\r\n");
        stream.write_all(header.as_bytes())?;
        return Ok(());
    }

    let content_range = upstream
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        .map(ToOwned::to_owned);
    let total_length = content_range.as_deref().and_then(parse_content_range_total);
    let response_length = upstream
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<i64>().ok())
        .filter(|&n| n >= 0);

    let downstream_end = req_end_opt
        .map(|end| total_length.map_or(end, |t| end.min(t - 1)))
        .or_else(|| total_length.map(|t| t - 1));
    let expected_length = downstream_end
        .map(|end| end - requested_start + 1)
        .or(response_length);
    let downstream_status = if requested_range.is_none() {
        200
    } else {
        up_status
    };
    let content_type = upstream
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or(&source.content_type);

    let mut head = format!(
        "HTTP/1.1 {downstream_status} OK\r\nContent-Type: {content_type}\r\nAccept-Ranges: bytes\r\nCache-Control: private, max-age=300\r\nConnection: close\r\n"
    );
    if requested_range.is_some()
        && let (Some(d_end), Some(tot)) = (downstream_end, total_length)
    {
        head.push_str(&format!(
            "Content-Range: bytes {requested_start}-{d_end}/{tot}\r\n"
        ));
    }
    if let Some(len) = expected_length {
        head.push_str(&format!("Content-Length: {len}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;

    if method == "HEAD" {
        return Ok(());
    }

    let mut body_reader = upstream.body_mut().as_reader();
    let mut remaining = expected_length.map_or(u64::MAX, |v| v.max(0) as u64);
    let mut buf = [0_u8; 64 * 1024];
    while remaining > 0 {
        let to_read = buf.len().min(remaining as usize);
        let n = body_reader.read(&mut buf[..to_read])?;
        if n == 0 {
            break;
        }
        stream.write_all(&buf[..n])?;
        remaining -= n as u64;
    }
    stream.flush()?;
    Ok(())
}

pub fn can_stream(remote_url: &str, user_agent: Option<&str>) -> bool {
    let points = can_stream_probe_points(remote_url);
    let ua = user_agent.unwrap_or(DEFAULT_USER_AGENT);
    points.into_iter().all(|p| probe_range(remote_url, ua, p))
}

pub fn can_start_stream(remote_url: &str, user_agent: Option<&str>) -> bool {
    let points = can_start_stream_probe_points(remote_url);
    let ua = user_agent.unwrap_or(DEFAULT_USER_AGENT);
    if points.len() <= 1 {
        return points.into_iter().all(|p| probe_range(remote_url, ua, p));
    }
    let handles: Vec<_> = points
        .into_iter()
        .map(|p| {
            let url = remote_url.to_string();
            let ua_s = ua.to_string();
            thread::spawn(move || probe_range(&url, &ua_s, p))
        })
        .collect();
    handles.into_iter().all(|h| h.join().unwrap_or(false))
}

fn probe_range(remote_url: &str, user_agent: &str, start: i64) -> bool {
    let config = Agent::config_builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_recv_body(Some(Duration::from_secs(6)))
        .timeout_global(Some(Duration::from_secs(7)))
        .http_status_as_error(false)
        .build();
    let agent: Agent = config.into();
    let range = format!("bytes={start}-{start}");
    let Ok(mut resp) = agent
        .get(remote_url)
        .header("User-Agent", user_agent)
        .header("Accept-Encoding", "identity")
        .header("Range", &range)
        .call()
    else {
        return false;
    };
    let status = resp.status().as_u16();
    if status != 200 && status != 206 {
        return false;
    }
    let mut byte = [0_u8; 1];
    resp.body_mut()
        .as_reader()
        .read(&mut byte)
        .is_ok_and(|n| n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_registers_and_resolves_remote_url() {
        let proxy = AudioProxyServer::start().expect("proxy");
        let remote = "https://example.googlevideo.com/videoplayback?clen=500000&mime=audio%2Fwebm";
        let local = proxy.register(remote, DEFAULT_USER_AGENT);
        assert!(local.ends_with(".webm"));
        assert_eq!(proxy.get_remote_url(&local), remote);
        proxy.stop();
    }
}
