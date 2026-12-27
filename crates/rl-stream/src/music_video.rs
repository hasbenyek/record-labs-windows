//! Fragmented-MP4 music video stream parser, 24 MiB LRU fragment cache, and loopback
//! per-fragment HTTP range server.
//!
//! Ported from `MusicVideoStream.kt` and `MusicVideoStreamServer.kt`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use ureq::Agent;
use uuid::Uuid;

const CACHE_BUDGET_BYTES: usize = 16 * 1024 * 1024;
const MAX_CACHED_STREAMS: usize = 12;
const STREAM_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicVideoFragment {
    pub start_ms: i64,
    pub offset: i64,
}

#[derive(Debug, Clone)]
pub struct MusicVideoStream {
    pub video_id: String,
    pub remote_url: String,
    pub user_agent: String,
    pub content_length: i64,
    pub init: Vec<u8>,
    pub fragments: Vec<MusicVideoFragment>,
    pub duration_ms: i64,
    pub picture_width: i32,
    pub picture_height: i32,
    pub picture_quality: i32,
}

fn read_u16_be(bytes: &[u8], off: usize) -> Option<u16> {
    let slice: [u8; 2] = bytes.get(off..off + 2)?.try_into().ok()?;
    Some(u16::from_be_bytes(slice))
}

fn read_u32_be(bytes: &[u8], off: usize) -> Option<u32> {
    let slice: [u8; 4] = bytes.get(off..off + 4)?.try_into().ok()?;
    Some(u32::from_be_bytes(slice))
}

fn read_u64_be(bytes: &[u8], off: usize) -> Option<u64> {
    let slice: [u8; 8] = bytes.get(off..off + 8)?.try_into().ok()?;
    Some(u64::from_be_bytes(slice))
}

/// Strips any `edts` (`elst`) edit-list boxes from `moov -> trak` while updating `trak` and
/// `moov` 32-bit big-endian sizes.
///
/// YouTube's fragmented `avc1` streams embed a non-fragmented `edts` edit list inside `trak`,
/// which causes Windows Media Foundation's `MP4MediaSource` to immediately report `ENDOFSTREAM`
/// (0 frames) on fragmented loopback playback. Returns `init` unchanged if no `edts` is present
/// or if any box header uses 64-bit sizes / is malformed.
pub fn strip_moov_edts(init: &[u8]) -> Vec<u8> {
    fn strip_trak_edts(trak: &[u8]) -> Option<Vec<u8>> {
        let mut pos = 8_usize;
        let mut out = Vec::with_capacity(trak.len());
        out.extend_from_slice(&[0_u8; 8]);
        let mut stripped = false;
        while pos < trak.len() {
            let sz = read_u32_be(trak, pos)? as usize;
            if sz < 8 || pos.checked_add(sz)? > trak.len() {
                return None;
            }
            let bt = trak.get(pos + 4..pos + 8)?;
            if bt == b"edts" {
                stripped = true;
            } else {
                out.extend_from_slice(&trak[pos..pos + sz]);
            }
            pos += sz;
        }
        if !stripped {
            return None;
        }
        let new_sz = u32::try_from(out.len()).ok()?;
        out[0..4].copy_from_slice(&new_sz.to_be_bytes());
        out[4..8].copy_from_slice(b"trak");
        Some(out)
    }

    let mut pos = 0_usize;
    let mut out = Vec::with_capacity(init.len());
    let mut changed = false;
    while pos < init.len() {
        let Some(sz_u32) = read_u32_be(init, pos) else {
            return init.to_vec();
        };
        let sz = sz_u32 as usize;
        if sz < 8 || pos.checked_add(sz).is_none_or(|e| e > init.len()) {
            return init.to_vec();
        }
        let bt = &init[pos + 4..pos + 8];
        if bt == b"moov" {
            let moov = &init[pos..pos + sz];
            let mut cpos = 8_usize;
            let mut new_moov = Vec::with_capacity(moov.len());
            new_moov.extend_from_slice(&[0_u8; 8]);
            let mut moov_changed = false;
            while cpos < moov.len() {
                let Some(csz_u32) = read_u32_be(moov, cpos) else {
                    return init.to_vec();
                };
                let csz = csz_u32 as usize;
                if csz < 8 || cpos.checked_add(csz).is_none_or(|e| e > moov.len()) {
                    return init.to_vec();
                }
                let child = &moov[cpos..cpos + csz];
                if &child[4..8] == b"trak"
                    && let Some(clean_trak) = strip_trak_edts(child)
                {
                    new_moov.extend_from_slice(&clean_trak);
                    moov_changed = true;
                } else {
                    new_moov.extend_from_slice(child);
                }
                cpos += csz;
            }
            if moov_changed {
                let Ok(new_sz) = u32::try_from(new_moov.len()) else {
                    return init.to_vec();
                };
                new_moov[0..4].copy_from_slice(&new_sz.to_be_bytes());
                new_moov[4..8].copy_from_slice(b"moov");
                out.extend_from_slice(&new_moov);
                changed = true;
            } else {
                out.extend_from_slice(moov);
            }
        } else {
            out.extend_from_slice(&init[pos..pos + sz]);
        }
        pos += sz;
    }
    if changed { out } else { init.to_vec() }
}

impl MusicVideoStream {
    /// Builds a `MusicVideoStream` from the initial bytes (`ftyp` + `moov` + `sidx`).
    pub fn parse(
        video_id: &str,
        remote_url: &str,
        user_agent: &str,
        content_length: i64,
        head: &[u8],
    ) -> Option<Self> {
        let mut position = 0_usize;
        let mut moov_end: Option<usize> = None;
        let mut sidx_start: Option<usize> = None;
        let mut sidx_size = 0_usize;

        while position + 8 <= head.len() {
            let mut size = u64::from(read_u32_be(head, position)?);
            let box_type = head.get(position + 4..position + 8)?;
            let mut header_size = 8_u64;
            if size == 1 && position + 16 <= head.len() {
                size = read_u64_be(head, position + 8)?;
                header_size = 16;
            }
            if size < header_size {
                break;
            }
            let size_usize = usize::try_from(size).ok()?;
            if box_type == b"moov" {
                moov_end = position.checked_add(size_usize);
            } else if box_type == b"sidx" {
                sidx_start = Some(position);
                sidx_size = size_usize;
                break;
            }
            position = position.checked_add(size_usize)?;
        }

        let moov_end = moov_end?;
        let sidx_start = sidx_start?;
        if moov_end == 0 || sidx_start < moov_end || sidx_start + sidx_size > head.len() {
            return None;
        }
        let sidx = &head[sidx_start..sidx_start + sidx_size];
        let version = *sidx.get(8)?;
        let timescale = i64::from(read_u32_be(sidx, 16)?);
        if timescale <= 0 {
            return None;
        }

        let (earliest, first_offset, mut cursor) = if version == 0 {
            (
                i64::from(read_u32_be(sidx, 20)?),
                i64::from(read_u32_be(sidx, 24)?),
                28_usize,
            )
        } else {
            (
                i64::try_from(read_u64_be(sidx, 20)?).ok()?,
                i64::try_from(read_u64_be(sidx, 28)?).ok()?,
                36_usize,
            )
        };

        let reference_count = usize::from(read_u16_be(sidx, cursor + 2)?);
        cursor += 4;
        if reference_count == 0 {
            return None;
        }

        let mut offset =
            i64::try_from(sidx_start).ok()? + i64::try_from(sidx_size).ok()? + first_offset;
        let mut time = earliest;
        let mut fragments = Vec::with_capacity(reference_count);

        for _ in 0..reference_count {
            let size_word = read_u32_be(sidx, cursor)?;
            let duration = i64::from(read_u32_be(sidx, cursor + 4)?);
            cursor += 12;
            // Reference-type bit points at another sidx (not used by YouTube DASH MP4).
            if (size_word & 0x8000_0000) != 0 {
                return None;
            }
            fragments.push(MusicVideoFragment {
                start_ms: time.saturating_mul(1000) / timescale,
                offset,
            });
            offset += i64::from(size_word & 0x7FFF_FFFF);
            time += duration;
        }

        if fragments.last()?.offset >= content_length {
            return None;
        }

        Some(Self {
            video_id: video_id.to_string(),
            remote_url: remote_url.to_string(),
            user_agent: user_agent.to_string(),
            content_length,
            init: strip_moov_edts(&head[..moov_end]),
            fragments,
            duration_ms: time.saturating_mul(1000) / timescale,
            picture_width: 0,
            picture_height: 0,
            picture_quality: 0,
        })
    }

    /// Last fragment starting at or before `position_ms`.
    pub fn fragment_index_for(&self, position_ms: i64) -> usize {
        if self.fragments.is_empty() {
            return 0;
        }
        let mut low = 0_usize;
        let mut high = self.fragments.len() - 1;
        let mut found = 0_usize;
        while low <= high {
            let mid = low + (high - low) / 2;
            if self.fragments[mid].start_ms <= position_ms {
                found = mid;
                low = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                high = mid - 1;
            }
        }
        found
    }

    /// First fragment index whose `start_ms >= time_ms` (matching KMP `nextBoundaryIndex`),
    /// clamped to the last fragment when `time_ms` is past the final segment start.
    pub fn next_fragment_index_after(&self, time_ms: i64) -> usize {
        if self.fragments.is_empty() {
            return 0;
        }
        let idx = self.fragments.partition_point(|f| f.start_ms < time_ms);
        idx.min(self.fragments.len() - 1)
    }

    /// Total duration of the video stream in milliseconds.
    pub fn total_duration_ms(&self) -> i64 {
        self.duration_ms.max(0)
    }

    /// Remote byte offset where fragment `index` ends (exclusive).
    pub fn fragment_end(&self, index: usize) -> i64 {
        if index + 1 < self.fragments.len() {
            self.fragments[index + 1].offset
        } else {
            self.content_length
        }
    }

    /// Fragment index holding remote byte `offset`.
    pub fn fragment_index_at_offset(&self, offset: i64) -> usize {
        if self.fragments.is_empty() {
            return 0;
        }
        let mut low = 0_usize;
        let mut high = self.fragments.len() - 1;
        let mut found = 0_usize;
        while low <= high {
            let mid = low + (high - low) / 2;
            if self.fragments[mid].offset <= offset {
                found = mid;
                low = mid + 1;
            } else if mid == 0 {
                break;
            } else {
                high = mid - 1;
            }
        }
        found
    }
}

#[derive(Default)]
struct FragmentCacheInner {
    map: HashMap<(String, usize), Arc<Vec<u8>>>,
    lru: VecDeque<(String, usize)>,
    inflight: HashSet<(String, usize)>,
    total_bytes: usize,
}

/// 96 MiB in-memory LRU cache of whole video fragments for instant seeking/replay.
#[derive(Default)]
pub struct MusicVideoFragmentCache {
    inner: Mutex<FragmentCacheInner>,
    notify: Condvar,
}

impl MusicVideoFragmentCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, remote_url: &str, index: usize) -> Option<Vec<u8>> {
        self.get_arc(remote_url, index).map(|arc| (*arc).clone())
    }

    pub fn get_arc(&self, remote_url: &str, index: usize) -> Option<Arc<Vec<u8>>> {
        let mut guard = self.inner.lock().ok()?;
        let key = (remote_url.to_string(), index);
        let data = Arc::clone(guard.map.get(&key)?);
        guard.lru.retain(|k| k != &key);
        guard.lru.push_back(key);
        Some(data)
    }

    pub fn mark_prefetch_if_needed(&self, remote_url: &str, index: usize) -> bool {
        let Ok(mut guard) = self.inner.lock() else {
            return false;
        };
        let key = (remote_url.to_string(), index);
        if guard.map.contains_key(&key) {
            return false;
        }
        guard.inflight.insert(key)
    }

    pub fn is_inflight(&self, remote_url: &str, index: usize) -> bool {
        self.inner
            .lock()
            .is_ok_and(|g| g.inflight.contains(&(remote_url.to_string(), index)))
    }

    pub fn wait_for_inflight(
        &self,
        remote_url: &str,
        index: usize,
        max_wait: Duration,
    ) -> Option<Arc<Vec<u8>>> {
        let deadline = Instant::now() + max_wait;
        let Ok(mut guard) = self.inner.lock() else {
            return None;
        };
        let key = (remote_url.to_string(), index);
        loop {
            if let Some(arc) = guard.map.get(&key) {
                let data = Arc::clone(arc);
                guard.lru.retain(|k| k != &key);
                guard.lru.push_back(key);
                return Some(data);
            }
            if !guard.inflight.contains(&key) {
                return None;
            }
            let rem = deadline.checked_duration_since(Instant::now())?;
            if rem.is_zero() {
                return None;
            }
            match self.notify.wait_timeout(guard, rem) {
                Ok((g, timeout)) => {
                    guard = g;
                    if timeout.timed_out() {
                        if let Some(arc) = guard.map.get(&key) {
                            let data = Arc::clone(arc);
                            guard.lru.retain(|k| k != &key);
                            guard.lru.push_back(key);
                            return Some(data);
                        }
                        return None;
                    }
                }
                Err(_) => return None,
            }
        }
    }

    pub fn clear_prefetch(&self, remote_url: &str, index: usize) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.inflight.remove(&(remote_url.to_string(), index));
            self.notify.notify_all();
        }
    }

    pub fn put(&self, remote_url: &str, index: usize, data: Vec<u8>) {
        let Ok(mut guard) = self.inner.lock() else {
            return;
        };
        let key = (remote_url.to_string(), index);
        guard.inflight.remove(&key);
        if let Some(prev) = guard.map.remove(&key) {
            guard.total_bytes = guard.total_bytes.saturating_sub(prev.len());
            guard.lru.retain(|k| k != &key);
        }
        let arc_data = Arc::new(data);
        guard.total_bytes += arc_data.len();
        guard.map.insert(key.clone(), arc_data);
        guard.lru.push_back(key.clone());

        while guard.total_bytes > CACHE_BUDGET_BYTES {
            let Some(eldest) = guard.lru.pop_front() else {
                break;
            };
            if eldest == key {
                guard.lru.push_back(eldest);
                if guard.lru.len() <= 1 {
                    break;
                }
                continue;
            }
            if let Some(removed) = guard.map.remove(&eldest) {
                guard.total_bytes = guard.total_bytes.saturating_sub(removed.len());
            }
        }
        self.notify.notify_all();
    }
}

#[derive(Default)]
struct StreamStore {
    streams: HashMap<String, Arc<MusicVideoStream>>,
    order: VecDeque<String>,
}

impl StreamStore {
    fn register(&mut self, stream: Arc<MusicVideoStream>) -> String {
        for (tok, existing) in &self.streams {
            if existing.remote_url == stream.remote_url && existing.video_id == stream.video_id {
                let tok = tok.clone();
                self.order.retain(|t| t != &tok);
                self.order.push_back(tok.clone());
                return tok;
            }
        }
        let token = Uuid::new_v4().to_string();
        self.streams.insert(token.clone(), stream);
        self.order.push_back(token.clone());
        while self.streams.len() > MAX_CACHED_STREAMS {
            if let Some(old) = self.order.pop_front() {
                self.streams.remove(&old);
            }
        }
        token
    }

    fn get(&self, token: &str) -> Option<Arc<MusicVideoStream>> {
        self.streams.get(token).cloned()
    }
}

/// Loopback HTTP `/mv/{token}/{index}.mp4` range server serving `init + fragments[index..]`.
pub struct MusicVideoStreamServer {
    port: u16,
    store: Arc<Mutex<StreamStore>>,
    cache: Arc<MusicVideoFragmentCache>,
    agent: Agent,
    running: Arc<AtomicBool>,
}

impl MusicVideoStreamServer {
    pub fn start() -> io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let store = Arc::new(Mutex::new(StreamStore::default()));
        let cache = Arc::new(MusicVideoFragmentCache::new());
        let running = Arc::new(AtomicBool::new(true));

        let agent: Agent = Agent::config_builder()
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .timeout_connect(Some(Duration::from_secs(6)))
            .timeout_per_read(Some(Duration::from_secs(6)))
            .http_status_as_error(false)
            .build()
            .into();

        let store_c = Arc::clone(&store);
        let cache_c = Arc::clone(&cache);
        let running_c = Arc::clone(&running);
        let agent_server = agent.clone();

        thread::Builder::new()
            .name("record-labs-mv-server".into())
            .spawn(move || {
                while running_c.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((conn, _)) => {
                            let _ = conn.set_nonblocking(false);
                            let _ = conn.set_nodelay(true);
                            let _ = conn.set_read_timeout(Some(Duration::from_secs(10)));
                            let _ = conn.set_write_timeout(Some(Duration::from_secs(300)));
                            let st = Arc::clone(&store_c);
                            let ca = Arc::clone(&cache_c);
                            let ag = agent_server.clone();
                            thread::spawn(move || {
                                let _ = handle_mv_request(conn, &st, &ca, &ag);
                            });
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(3));
                        }
                        Err(_) => break,
                    }
                }
            })?;

        Ok(Self {
            port,
            store,
            cache,
            agent,
            running,
        })
    }

    pub fn prefetch_range(&self, stream: Arc<MusicVideoStream>, start_idx: usize, count: usize) {
        let end = start_idx.saturating_add(count).min(stream.fragments.len());
        for idx in start_idx..end {
            spawn_prefetch_next(
                Arc::clone(&stream),
                idx,
                Arc::clone(&self.cache),
                self.agent.clone(),
            );
        }
    }

    fn register_url(
        &self,
        stream: Arc<MusicVideoStream>,
        position_ms_or_index: usize,
        query: &str,
    ) -> String {
        let index = if stream.fragments.is_empty() {
            0
        } else {
            position_ms_or_index.min(stream.fragments.len() - 1)
        };
        let token = match self.store.lock() {
            Ok(mut guard) => guard.register(stream),
            Err(_) => Uuid::new_v4().to_string(),
        };
        format!(
            "http://127.0.0.1:{}/mv/{token}/{index}.mp4{query}",
            self.port
        )
    }

    pub fn url_for(&self, stream: Arc<MusicVideoStream>, position_ms_or_index: usize) -> String {
        self.register_url(stream, position_ms_or_index, "")
    }

    /// Loopback URL using progressive HTTP `Transfer-Encoding: chunked` streaming so native
    /// Windows Media Foundation and FFmpeg decode from byte 0 without Range-tail seeks.
    pub fn stream_url_for(
        &self,
        stream: Arc<MusicVideoStream>,
        position_ms_or_index: usize,
    ) -> String {
        self.register_url(stream, position_ms_or_index, "?stream=1")
    }

    pub fn register_stream(&self, stream: Arc<MusicVideoStream>) -> String {
        match self.store.lock() {
            Ok(mut guard) => guard.register(stream),
            Err(_) => Uuid::new_v4().to_string(),
        }
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn fragment_cache(&self) -> &Arc<MusicVideoFragmentCache> {
        &self.cache
    }
}

impl Drop for MusicVideoStreamServer {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
    }
}

fn write_body_slice(conn: &mut TcpStream, data: &[u8], chunked: bool) -> io::Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    if chunked {
        let hdr = format!("{:x}\r\n", data.len());
        conn.write_all(hdr.as_bytes())?;
        conn.write_all(data)?;
        conn.write_all(b"\r\n")
    } else {
        conn.write_all(data)
    }
}

fn handle_mv_request(
    mut stream_conn: TcpStream,
    store: &Arc<Mutex<StreamStore>>,
    cache: &Arc<MusicVideoFragmentCache>,
    agent: &Agent,
) -> io::Result<()> {
    let _ = stream_conn.set_nonblocking(false);
    let _ = stream_conn.set_nodelay(true);
    let _ = stream_conn.set_read_timeout(Some(Duration::from_secs(10)));
    // Do not set a short write timeout on progressive video connections: paused or
    // backpressured 24fps consumers may pause reading longer than 30s; dead sockets still
    // surface immediately as BrokenPipe/ConnectionReset.
    let _ = stream_conn.set_write_timeout(None);
    let mut reader = BufReader::new(stream_conn.try_clone()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line)? == 0 {
        return Ok(());
    }
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let raw_target = parts.next().unwrap_or("");
    let (path, query_opt) = match raw_target.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (raw_target, None),
    };
    let progressive_stream =
        query_opt.is_some_and(|q| q.split('&').any(|param| param == "stream=1"));

    let mut range_header: Option<String> = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':')
            && k.trim().eq_ignore_ascii_case("Range")
        {
            range_header = Some(v.trim().to_string());
        }
    }

    if method != "GET" && method != "HEAD" {
        return write_status(&mut stream_conn, 405, "Method Not Allowed", &[]);
    }

    let segs: Vec<&str> = path.trim_matches('/').split('/').collect();
    let token = segs.get(1).copied().unwrap_or("");
    let index = segs
        .get(2)
        .and_then(|s| s.split('.').next())
        .and_then(|s| s.parse::<usize>().ok());
    let mv_stream = store.lock().ok().and_then(|g| g.get(token));
    let (Some(mv), Some(frag_idx)) = (mv_stream, index) else {
        return write_status(&mut stream_conn, 404, "Not Found", &[]);
    };
    if frag_idx >= mv.fragments.len() {
        return write_status(&mut stream_conn, 404, "Not Found", &[]);
    }

    let init_size = mv.init.len() as i64;
    let fragment_offset = mv.fragments[frag_idx].offset;
    let total_length = init_size + (mv.content_length - fragment_offset);

    let spec = range_header
        .as_deref()
        .and_then(|r| r.strip_prefix("bytes="))
        .and_then(|r| r.split(',').next())
        .map(str::trim);
    let (start, end) = match spec {
        None => (0_i64, total_length - 1),
        Some(s) => {
            let Some((a, b)) = s.split_once('-') else {
                return write_status(
                    &mut stream_conn,
                    416,
                    "Range Not Satisfiable",
                    &[("Content-Range", format!("bytes */{total_length}"))],
                );
            };
            let Ok(start_val) = a.parse::<i64>() else {
                return write_status(
                    &mut stream_conn,
                    416,
                    "Range Not Satisfiable",
                    &[("Content-Range", format!("bytes */{total_length}"))],
                );
            };
            let end_val = if b.is_empty() {
                total_length - 1
            } else if let Ok(v) = b.parse::<i64>() {
                v.min(total_length - 1)
            } else {
                total_length - 1
            };
            (start_val, end_val)
        }
    };

    if start < 0 || start > end || start >= total_length {
        return write_status(
            &mut stream_conn,
            416,
            "Range Not Satisfiable",
            &[("Content-Range", format!("bytes */{total_length}"))],
        );
    }

    let length = end - start + 1;
    // Use HTTP/1.1 Transfer-Encoding: chunked only when streaming from byte 0 to EOF
    // (including browsers/decoders that send `Range: bytes=0-`). Non-zero byte resumes
    // (such as Windows Media Foundation reconnecting mid-video at `bytes=4227072-`) must
    // receive an HTTP 206 Partial Content slice starting at exact byte `start`.
    let use_chunked =
        method == "GET" && progressive_stream && start == 0 && end >= total_length - 1;
    let is_partial = !use_chunked && spec.is_some();
    let status = if is_partial {
        "206 Partial Content"
    } else {
        "200 OK"
    };

    if method == "HEAD" {
        let mut resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {length}\r\nConnection: close\r\n"
        );
        if is_partial {
            resp.push_str(&format!(
                "Content-Range: bytes {start}-{end}/{total_length}\r\n"
            ));
        }
        resp.push_str("\r\n");
        return stream_conn.write_all(resp.as_bytes());
    }

    let init_part = if start < init_size {
        (init_size - 1).min(end) - start + 1
    } else {
        0
    };
    let remote_start = fragment_offset + (start + init_part - init_size);
    let remote_end = fragment_offset + (end - init_size);

    // Verify upstream availability BEFORE committing response headers (for both byte-0
    // progressive `?stream=1` requests and non-zero `206` resumes) so 403/410 or CDN
    // expiry surfaces immediately as 502 instead of half-written responses or reconnect storms.
    let mut preopened_first: Option<ureq::http::Response<ureq::Body>> = None;
    let mut preopened_pos: i64 = -1;
    if init_part < length {
        let idx0 = mv.fragment_index_at_offset(remote_start);
        let need_upstream = cache.get_arc(&mv.remote_url, idx0).is_none()
            && (!cache.is_inflight(&mv.remote_url, idx0)
                || cache
                    .wait_for_inflight(&mv.remote_url, idx0, Duration::from_secs(4))
                    .is_none());
        if need_upstream {
            let chunk_end0 = (mv.fragment_end(idx0) - 1).min(remote_end);
            match open_upstream_range(&mv, remote_start, chunk_end0, agent) {
                UpstreamOpen::Ok(resp) => {
                    preopened_first = Some(resp);
                    preopened_pos = remote_start;
                }
                UpstreamOpen::PermanentError | UpstreamOpen::TransientError => {
                    return write_status(&mut stream_conn, 502, "Bad Gateway", &[]);
                }
            }
        }
    }

    let mut hdr = if use_chunked {
        "HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
            .to_string()
    } else {
        let mut h = format!(
            "HTTP/1.1 {status}\r\nContent-Type: video/mp4\r\nAccept-Ranges: bytes\r\nContent-Length: {length}\r\nConnection: close\r\n"
        );
        if is_partial {
            h.push_str(&format!(
                "Content-Range: bytes {start}-{end}/{total_length}\r\n"
            ));
        }
        h.push_str("\r\n");
        h
    };
    let _ = &mut hdr;
    stream_conn.write_all(hdr.as_bytes())?;

    if init_part > 0 {
        let s = start as usize;
        let e = s + init_part as usize;
        write_body_slice(&mut stream_conn, &mv.init[s..e], use_chunked)?;
    }

    if init_part < length {
        let mut pos = remote_start;
        let mut buf = [0_u8; STREAM_CHUNK_BYTES];

        while pos <= remote_end {
            let idx = mv.fragment_index_at_offset(pos);
            let frag_start = mv.fragments.get(idx).map_or(pos, |f| f.offset);
            let frag_end = mv.fragment_end(idx);
            let chunk_end = (frag_end - 1).min(remote_end);
            let take_total = chunk_end - pos + 1;
            if take_total <= 0 {
                break;
            }

            // Continuously keep the next 4 DASH fragments prefetching in RAM so CDN jitter
            // and FFmpeg stdout backpressure never stall the active decoder thread.
            for lookahead in 1..=4_usize {
                let next_idx = idx + lookahead;
                if next_idx < mv.fragments.len() {
                    spawn_prefetch_next(
                        Arc::clone(&mv),
                        next_idx,
                        Arc::clone(cache),
                        agent.clone(),
                    );
                }
            }

            let cached_arc = if let Some(hit) = cache.get_arc(&mv.remote_url, idx) {
                Some(hit)
            } else if cache.is_inflight(&mv.remote_url, idx) {
                cache.wait_for_inflight(&mv.remote_url, idx, Duration::from_secs(4))
            } else {
                None
            };

            if let Some(frag_arc) = cached_arc {
                let slice_start = usize::try_from(pos - frag_start).unwrap_or(usize::MAX);
                let slice_len = usize::try_from(take_total).unwrap_or(0);
                if frag_arc.len() >= slice_start.saturating_add(slice_len) {
                    write_body_slice(
                        &mut stream_conn,
                        &frag_arc[slice_start..slice_start + slice_len],
                        use_chunked,
                    )?;
                    pos += take_total;
                    continue;
                }
            }

            // Stream a single bounded fragment (1-3 MB instead of one giant unchunked Range)
            // so YouTube googlevideo CDN doesn't throttle mid-video while also populating cache.
            let aligned_start = pos == frag_start;
            let expected_frag_len = usize::try_from(frag_end - frag_start).unwrap_or(0);
            let mut tee_buf = if aligned_start {
                Vec::with_capacity(expected_frag_len.min(16 * 1024 * 1024))
            } else {
                Vec::new()
            };
            let mut frag_pos = pos;
            let mut upstream_perm_err = false;
            let mut upstream_resp = if pos == preopened_pos {
                preopened_first.take()
            } else {
                None
            };
            if upstream_resp.is_none() {
                match open_upstream_range(&mv, frag_pos, chunk_end, agent) {
                    UpstreamOpen::Ok(r) => upstream_resp = Some(r),
                    UpstreamOpen::PermanentError => upstream_perm_err = true,
                    UpstreamOpen::TransientError => {}
                }
            }
            let mut retries = 0_u8;

            while frag_pos <= chunk_end {
                let Some(resp) = upstream_resp.as_mut() else {
                    if !upstream_perm_err && retries < 3 {
                        retries += 1;
                        thread::sleep(Duration::from_millis(80));
                        match open_upstream_range(&mv, frag_pos, chunk_end, agent) {
                            UpstreamOpen::Ok(r) => upstream_resp = Some(r),
                            UpstreamOpen::PermanentError => upstream_perm_err = true,
                            UpstreamOpen::TransientError => {}
                        }
                        continue;
                    }
                    return Err(io::Error::other("CDN refused bounded fragment stream"));
                };
                let rem = usize::try_from(chunk_end - frag_pos + 1)
                    .unwrap_or(STREAM_CHUNK_BYTES)
                    .min(STREAM_CHUNK_BYTES);
                match resp.body_mut().as_reader().read(&mut buf[..rem]) {
                    Ok(0) => {
                        if frag_pos <= chunk_end && retries < 3 {
                            retries += 1;
                            thread::sleep(Duration::from_millis(80));
                            match open_upstream_range(&mv, frag_pos, chunk_end, agent) {
                                UpstreamOpen::Ok(r) => upstream_resp = Some(r),
                                UpstreamOpen::PermanentError => upstream_perm_err = true,
                                UpstreamOpen::TransientError => {}
                            }
                            continue;
                        }
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "upstream video fragment ended early",
                        ));
                    }
                    Ok(n) => {
                        retries = 0;
                        write_body_slice(&mut stream_conn, &buf[..n], use_chunked)?;
                        if aligned_start && tee_buf.len() + n <= expected_frag_len {
                            tee_buf.extend_from_slice(&buf[..n]);
                        }
                        frag_pos += n as i64;
                    }
                    Err(_) => {
                        if retries < 3 {
                            retries += 1;
                            thread::sleep(Duration::from_millis(80));
                            match open_upstream_range(&mv, frag_pos, chunk_end, agent) {
                                UpstreamOpen::Ok(r) => upstream_resp = Some(r),
                                UpstreamOpen::PermanentError => upstream_perm_err = true,
                                UpstreamOpen::TransientError => {}
                            }
                            continue;
                        }
                        return Err(io::Error::other("upstream video fragment read error"));
                    }
                }
            }

            if aligned_start && expected_frag_len > 0 && tee_buf.len() == expected_frag_len {
                cache.put(&mv.remote_url, idx, tee_buf);
            }
            pos = frag_pos;
        }
    }
    if use_chunked {
        stream_conn.write_all(b"0\r\n\r\n")?;
    }
    stream_conn.flush()
}

enum UpstreamOpen {
    Ok(ureq::http::Response<ureq::Body>),
    PermanentError,
    TransientError,
}

fn open_upstream_range(mv: &MusicVideoStream, from: i64, to: i64, agent: &Agent) -> UpstreamOpen {
    if from > to {
        return UpstreamOpen::PermanentError;
    }
    let range = format!("bytes={from}-{to}");
    let allow_200 = from == 0 && to + 1 == mv.content_length;
    for attempt in 0..3_u8 {
        if let Ok(resp) = agent
            .get(&mv.remote_url)
            .header("User-Agent", &mv.user_agent)
            .header("Accept-Encoding", "identity")
            .header("Range", &range)
            .call()
        {
            let status = resp.status().as_u16();
            if status == 206 || (status == 200 && allow_200) {
                return UpstreamOpen::Ok(resp);
            }
            if status == 403 || status == 410 {
                return UpstreamOpen::PermanentError;
            }
        }
        if attempt < 2 {
            thread::sleep(Duration::from_millis(80));
        }
    }
    UpstreamOpen::TransientError
}

fn fetch_fragment_internal(
    mv: &MusicVideoStream,
    idx: usize,
    cache: &MusicVideoFragmentCache,
    agent: &Agent,
) -> Option<Vec<u8>> {
    if let Some(cached) = cache.get(&mv.remote_url, idx) {
        return Some(cached);
    }
    let frag_start = mv.fragments.get(idx)?.offset;
    let frag_end_excl = mv.fragment_end(idx);
    let frag_end_incl = frag_end_excl - 1;
    if frag_end_incl < frag_start {
        return None;
    }
    let expected_len = usize::try_from(frag_end_excl - frag_start).ok()?;
    let range = format!("bytes={frag_start}-{frag_end_incl}");
    let allow_200 = frag_start == 0 && frag_end_excl == mv.content_length;

    for attempt in 0..3_u8 {
        if let Ok(mut resp) = agent
            .get(&mv.remote_url)
            .header("User-Agent", &mv.user_agent)
            .header("Accept-Encoding", "identity")
            .header("Range", &range)
            .call()
        {
            let status = resp.status().as_u16();
            if status == 206 || (status == 200 && allow_200) {
                let mut buf = Vec::with_capacity(expected_len.min(32 * 1024 * 1024));
                if resp.body_mut().as_reader().read_to_end(&mut buf).is_ok()
                    && buf.len() >= expected_len
                {
                    buf.truncate(expected_len);
                    cache.put(&mv.remote_url, idx, buf.clone());
                    return Some(buf);
                }
            } else if status == 403 || status == 410 {
                return None;
            }
        }
        if attempt < 2 {
            thread::sleep(Duration::from_millis(150));
        }
    }
    None
}

fn spawn_prefetch_next(
    mv: Arc<MusicVideoStream>,
    next_idx: usize,
    cache: Arc<MusicVideoFragmentCache>,
    agent: Agent,
) {
    if next_idx >= mv.fragments.len() || !cache.mark_prefetch_if_needed(&mv.remote_url, next_idx) {
        return;
    }
    let _ = thread::Builder::new()
        .name("rl-mv-prefetch".into())
        .spawn(move || {
            let _ = fetch_fragment_internal(&mv, next_idx, &cache, &agent);
            cache.clear_prefetch(&mv.remote_url, next_idx);
        });
}

fn write_status(
    conn: &mut TcpStream,
    code: u16,
    reason: &str,
    extra_headers: &[(&str, String)],
) -> io::Result<()> {
    let mut hdr = format!("HTTP/1.1 {code} {reason}\r\nContent-Length: 0\r\nConnection: close\r\n");
    for (k, v) in extra_headers {
        hdr.push_str(&format!("{k}: {v}\r\n"));
    }
    hdr.push_str("\r\n");
    conn.write_all(hdr.as_bytes())?;
    conn.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn box_u32(val: u32) -> [u8; 4] {
        val.to_be_bytes()
    }

    #[test]
    fn parses_fragmented_mp4_sidx_and_binary_searches() {
        let mut head = Vec::new();
        // ftyp (16 bytes)
        head.extend_from_slice(&box_u32(16));
        head.extend_from_slice(b"ftypmp42");
        head.extend_from_slice(&[0; 4]);
        // moov (16 bytes) -> moov_end = 32
        head.extend_from_slice(&box_u32(16));
        head.extend_from_slice(b"moov");
        head.extend_from_slice(&[1; 8]);
        // sidx v0 with 2 entries: 12 + 20 + 2*12 = 56 bytes total
        head.extend_from_slice(&box_u32(56));
        head.extend_from_slice(b"sidx");
        head.extend_from_slice(&[0, 0, 0, 0]); // version=0, flags=0
        head.extend_from_slice(&box_u32(1)); // reference_ID
        head.extend_from_slice(&box_u32(1000)); // timescale = 1000Hz
        head.extend_from_slice(&box_u32(0)); // earliest_presentation_time = 0
        head.extend_from_slice(&box_u32(0)); // first_offset = 0 -> media starts at 32+56=88
        head.extend_from_slice(&[0, 0]); // reserved
        head.extend_from_slice(&2_u16.to_be_bytes()); // reference_count = 2
        // entry 0: size 500, duration 2000ms
        head.extend_from_slice(&box_u32(500));
        head.extend_from_slice(&box_u32(2000));
        head.extend_from_slice(&box_u32(0));
        // entry 1: size 600, duration 3000ms
        head.extend_from_slice(&box_u32(600));
        head.extend_from_slice(&box_u32(3000));
        head.extend_from_slice(&box_u32(0));

        let mv = MusicVideoStream::parse("vid1", "https://cdn.example/v.mp4", "UA", 2000, &head)
            .expect("valid mv sidx");
        assert_eq!(mv.init.len(), 32);
        assert_eq!(mv.duration_ms, 5000);
        assert_eq!(
            mv.fragments,
            vec![
                MusicVideoFragment {
                    start_ms: 0,
                    offset: 88
                },
                MusicVideoFragment {
                    start_ms: 2000,
                    offset: 588
                },
            ]
        );
        assert_eq!(mv.fragment_index_for(0), 0);
        assert_eq!(mv.fragment_index_for(1999), 0);
        assert_eq!(mv.fragment_index_for(2000), 1);
        assert_eq!(mv.fragment_index_at_offset(500), 0);
        assert_eq!(mv.fragment_index_at_offset(588), 1);
        assert_eq!(mv.fragment_end(0), 588);
        assert_eq!(mv.fragment_end(1), 2000);
    }

    #[test]
    fn loopback_server_serves_multiple_fragments_and_populates_cache() {
        let init = b"INIT_BYTES".to_vec();
        let frag0 = b"FRAG_ZERO_DATA_12345".to_vec();
        let frag1 = b"FRAG_ONE_DATA_67890!".to_vec();
        let mut remote_blob = vec![0_u8; 100];
        remote_blob.extend_from_slice(&frag0);
        let frag0_off = 100_i64;
        let frag1_off = frag0_off + frag0.len() as i64;
        remote_blob.extend_from_slice(&frag1);
        let remote_blob = Arc::new(remote_blob);

        let upstream = TcpListener::bind("127.0.0.1:0").expect("INFALLIBLE: bind loopback");
        let upstream_port = upstream
            .local_addr()
            .expect("INFALLIBLE: local addr")
            .port();
        let stop_upstream = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_upstream);
        let blob_clone = Arc::clone(&remote_blob);
        upstream
            .set_nonblocking(true)
            .expect("INFALLIBLE: nonblocking");

        let upstream_handle = thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                match upstream.accept() {
                    Ok((mut conn, _)) => {
                        let blob = Arc::clone(&blob_clone);
                        let mut reader =
                            BufReader::new(conn.try_clone().expect("INFALLIBLE: clone"));
                        let mut req = String::new();
                        let _ = reader.read_line(&mut req);
                        let mut range = None;
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0
                                || line.trim().is_empty()
                            {
                                break;
                            }
                            if let Some((k, v)) = line.trim().split_once(':')
                                && k.trim().eq_ignore_ascii_case("Range")
                            {
                                range = v.trim().strip_prefix("bytes=").map(str::to_string);
                            }
                        }
                        if let Some((a, b)) = range.as_deref().and_then(|r| r.split_once('-'))
                            && let (Ok(s), Ok(e)) = (a.parse::<usize>(), b.parse::<usize>())
                            && e < blob.len()
                            && s <= e
                        {
                            let body = &blob[s..=e];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes {}-{}/{}\r\nConnection: close\r\n\r\n",
                                body.len(),
                                s,
                                e,
                                blob.len()
                            );
                            let _ = conn.write_all(hdr.as_bytes());
                            let _ = conn.write_all(body);
                            let _ = conn.flush();
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        let srv = MusicVideoStreamServer::start().expect("INFALLIBLE: mv server");
        let mv = Arc::new(MusicVideoStream {
            video_id: "mv_test".into(),
            remote_url: format!("http://127.0.0.1:{upstream_port}/video.mp4"),
            user_agent: "TestAgent/1.0".into(),
            content_length: remote_blob.len() as i64,
            init: init.clone(),
            fragments: vec![
                MusicVideoFragment {
                    start_ms: 0,
                    offset: frag0_off,
                },
                MusicVideoFragment {
                    start_ms: 2000,
                    offset: frag1_off,
                },
            ],
            duration_ms: 4000,
            picture_width: 1280,
            picture_height: 720,
            picture_quality: 720,
        });

        let url = srv.url_for(Arc::clone(&mv), 0);
        let resp = ureq::get(&url)
            .call()
            .expect("INFALLIBLE: fetch loopback mv");
        assert_eq!(resp.status().as_u16(), 200);
        let mut out = Vec::new();
        resp.into_body()
            .as_reader()
            .read_to_end(&mut out)
            .expect("INFALLIBLE: read loopback mv body");

        let mut expected = Vec::new();
        expected.extend_from_slice(&init);
        expected.extend_from_slice(&frag0);
        expected.extend_from_slice(&frag1);
        assert_eq!(out, expected);
        assert_eq!(srv.fragment_cache().get(&mv.remote_url, 0), Some(frag0));
        assert_eq!(srv.fragment_cache().get(&mv.remote_url, 1), Some(frag1));

        stop_upstream.store(true, Ordering::Relaxed);
        let _ = upstream_handle.join();
    }

    #[test]
    fn prefetch_range_warms_fragments_into_cache() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock upstream");
        let port = listener.local_addr().expect("local addr").port();
        listener.set_nonblocking(true).expect("set nonblocking");

        let frag0 = vec![0xAAu8; 2048];
        let frag1 = vec![0xBBu8; 2048];
        let frag2 = vec![0xCCu8; 2048];
        let body = [frag0.clone(), frag1.clone(), frag2.clone()].concat();
        let total = body.len() as u64;
        let stop_upstream = Arc::new(AtomicBool::new(false));
        let stop_flag = Arc::clone(&stop_upstream);

        let upstream_handle = std::thread::spawn(move || {
            while !stop_flag.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut buf = [0u8; 2048];
                        let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let range_line = req
                            .lines()
                            .find(|l| l.to_ascii_lowercase().starts_with("range: bytes="))
                            .unwrap_or("Range: bytes=0-2047");
                        let spec = range_line.split('=').nth(1).unwrap_or("0-2047").trim();
                        let mut parts = spec.split('-');
                        let start: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                        let end: usize = parts
                            .next()
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(body.len().saturating_sub(1))
                            .min(body.len().saturating_sub(1));
                        let slice = &body[start..=end];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            slice.len()
                        );
                        let _ = std::io::Write::write_all(&mut stream, hdr.as_bytes());
                        let _ = std::io::Write::write_all(&mut stream, slice);
                        let _ = std::io::Write::flush(&mut stream);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let srv = MusicVideoStreamServer::start().expect("INFALLIBLE: start mv server");
        let mv = Arc::new(MusicVideoStream {
            video_id: "track-prefetch".to_string(),
            remote_url: format!("http://127.0.0.1:{port}/video.mp4"),
            user_agent: "TestAgent/1.0".to_string(),
            content_length: total as i64,
            init: Vec::new(),
            fragments: vec![
                MusicVideoFragment {
                    start_ms: 0,
                    offset: 0,
                },
                MusicVideoFragment {
                    start_ms: 2000,
                    offset: 2048,
                },
                MusicVideoFragment {
                    start_ms: 4000,
                    offset: 4096,
                },
            ],
            duration_ms: 6000,
            picture_width: 1280,
            picture_height: 720,
            picture_quality: 720,
        });

        srv.prefetch_range(Arc::clone(&mv), 0, 3);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while std::time::Instant::now() < deadline {
            if srv.fragment_cache().get(&mv.remote_url, 0).is_some()
                && srv.fragment_cache().get(&mv.remote_url, 1).is_some()
                && srv.fragment_cache().get(&mv.remote_url, 2).is_some()
            {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(15));
        }

        assert_eq!(srv.fragment_cache().get(&mv.remote_url, 0), Some(frag0));
        assert_eq!(srv.fragment_cache().get(&mv.remote_url, 1), Some(frag1));
        assert_eq!(srv.fragment_cache().get(&mv.remote_url, 2), Some(frag2));

        stop_upstream.store(true, Ordering::Relaxed);
        let _ = upstream_handle.join();
    }

    #[test]
    fn wait_for_inflight_wakes_immediately_when_fragment_is_put() {
        let cache = Arc::new(MusicVideoFragmentCache::new());
        let url = "https://example.com/video.mp4";
        assert!(cache.mark_prefetch_if_needed(url, 7));

        let cache_w = Arc::clone(&cache);
        let waiter = std::thread::spawn(move || {
            cache_w.wait_for_inflight(url, 7, std::time::Duration::from_secs(2))
        });
        std::thread::sleep(std::time::Duration::from_millis(25));
        cache.put(url, 7, vec![1, 2, 3, 4]);

        let res = waiter.join().expect("waiter thread joins");
        assert_eq!(
            res.as_deref().map(Vec::as_slice),
            Some(&[1_u8, 2, 3, 4][..])
        );
        assert!(!cache.is_inflight(url, 7));
    }

    #[test]
    fn loopback_server_progressive_chunked_stream_serves_init_and_fragments_without_range_seeks() {
        use std::io::{Read, Write};
        use std::net::TcpStream;

        let init = b"INIT_MOOV_BYTES_1234".to_vec();
        let frag0 = vec![0xAA_u8; 512];
        let frag1 = vec![0xBB_u8; 768];
        let body_len = frag0.len() + frag1.len();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock upstream");
        let port = listener.local_addr().unwrap().port();
        let mut upstream = Vec::with_capacity(body_len);
        upstream.extend_from_slice(&frag0);
        upstream.extend_from_slice(&frag1);
        let upstream = Arc::new(upstream);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let up_c = Arc::clone(&upstream);
        let _ = listener.set_nonblocking(true);
        let h_up = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        let mut req_buf = [0_u8; 1024];
                        let n = conn.read(&mut req_buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&req_buf[..n]);
                        let range_line = req
                            .lines()
                            .find(|l| l.to_ascii_lowercase().starts_with("range: bytes="))
                            .unwrap_or("Range: bytes=0-");
                        let spec = range_line.split('=').nth(1).unwrap_or("0-").trim();
                        let (a, b) = spec.split_once('-').unwrap_or(("0", ""));
                        let s = a
                            .parse::<usize>()
                            .unwrap_or(0)
                            .min(up_c.len().saturating_sub(1));
                        let e = b
                            .parse::<usize>()
                            .ok()
                            .map_or(up_c.len() - 1, |v| v.min(up_c.len() - 1));
                        let slice = &up_c[s..=e];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Range: bytes {s}-{e}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            up_c.len(),
                            slice.len()
                        );
                        let _ = conn.write_all(hdr.as_bytes());
                        let _ = conn.write_all(slice);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let srv = MusicVideoStreamServer::start().expect("INFALLIBLE: start mv server");
        let mv = Arc::new(MusicVideoStream {
            video_id: "track-stream".to_string(),
            remote_url: format!("http://127.0.0.1:{port}/video.mp4"),
            user_agent: "TestAgent/1.0".to_string(),
            content_length: body_len as i64,
            init: init.clone(),
            fragments: vec![
                MusicVideoFragment {
                    start_ms: 0,
                    offset: 0,
                },
                MusicVideoFragment {
                    start_ms: 2000,
                    offset: frag0.len() as i64,
                },
            ],
            duration_ms: 4000,
            picture_width: 1280,
            picture_height: 720,
            picture_quality: 720,
        });

        let stream_url = srv.stream_url_for(mv, 1);
        assert!(stream_url.ends_with("?stream=1"));
        let host_path = stream_url.strip_prefix("http://").unwrap();
        let (addr, req_path) = host_path.split_once('/').unwrap();
        let mut client = TcpStream::connect(addr).expect("connect to loopback mv server");
        let raw_req = format!(
            "GET /{req_path} HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=0-\r\nConnection: close\r\n\r\n"
        );
        client.write_all(raw_req.as_bytes()).unwrap();
        let mut raw_resp = Vec::new();
        client.read_to_end(&mut raw_resp).unwrap();
        stop.store(true, Ordering::Relaxed);
        let _ = h_up.join();

        let split_at = raw_resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP headers present");
        let hdr_str = String::from_utf8_lossy(&raw_resp[..split_at]);
        assert!(hdr_str.contains("Transfer-Encoding: chunked"));
        assert!(!hdr_str.contains("Accept-Ranges:"));

        // Decode HTTP chunked body
        let mut pos = split_at + 4;
        let mut decoded = Vec::new();
        while pos < raw_resp.len() {
            let line_end = raw_resp[pos..]
                .windows(2)
                .position(|w| w == b"\r\n")
                .map(|o| pos + o)
                .unwrap();
            let sz_hex = std::str::from_utf8(&raw_resp[pos..line_end])
                .unwrap()
                .trim();
            let chunk_len = usize::from_str_radix(sz_hex, 16).unwrap();
            pos = line_end + 2;
            if chunk_len == 0 {
                break;
            }
            decoded.extend_from_slice(&raw_resp[pos..pos + chunk_len]);
            pos += chunk_len + 2;
        }
        let mut expected = init;
        expected.extend_from_slice(&frag1);
        assert_eq!(decoded, expected);
    }

    #[test]
    fn strip_moov_edts_removes_trak_edts_and_updates_parent_box_sizes() {
        fn mk_box(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
            let mut b = Vec::with_capacity(8 + payload.len());
            b.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
            b.extend_from_slice(tag);
            b.extend_from_slice(payload);
            b
        }

        let ftyp = mk_box(b"ftyp", b"dash\0\0\0\0iso6avc1mp41");
        let tkhd = mk_box(b"tkhd", &[0_u8; 24]);
        let edts = mk_box(b"edts", &[0_u8; 28]);
        let mdia = mk_box(b"mdia", &[1_u8; 32]);
        let mut trak_payload = Vec::new();
        trak_payload.extend_from_slice(&tkhd);
        trak_payload.extend_from_slice(&edts);
        trak_payload.extend_from_slice(&mdia);
        let trak = mk_box(b"trak", &trak_payload);
        let mvhd = mk_box(b"mvhd", &[2_u8; 20]);
        let mut moov_payload = Vec::new();
        moov_payload.extend_from_slice(&mvhd);
        moov_payload.extend_from_slice(&trak);
        let moov = mk_box(b"moov", &moov_payload);

        let mut init = Vec::new();
        init.extend_from_slice(&ftyp);
        init.extend_from_slice(&moov);

        let stripped = strip_moov_edts(&init);
        assert_eq!(stripped.len(), init.len() - edts.len());
        assert!(!stripped.windows(4).any(|w| w == b"edts"));
        let new_moov_len = read_u32_be(&stripped, ftyp.len()).unwrap() as usize;
        assert_eq!(ftyp.len() + new_moov_len, stripped.len());
        // Already clean init returns identical bytes
        assert_eq!(strip_moov_edts(&stripped), stripped);
    }

    #[test]
    fn progressive_stream_honors_nonzero_range_resume_with_206_partial_content() {
        use std::io::{Read, Write};
        use std::net::TcpStream;

        let init = b"INIT_HEADER_16B!".to_vec();
        let frag0: Vec<u8> = (0..512).map(|i| (i & 0xFF) as u8).collect();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock upstream");
        let port = listener.local_addr().unwrap().port();
        let up_frag = Arc::new(frag0.clone());
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let up_c = Arc::clone(&up_frag);
        let _ = listener.set_nonblocking(true);
        let h_up = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        let mut req_buf = [0_u8; 1024];
                        let n = conn.read(&mut req_buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&req_buf[..n]);
                        let range_line = req
                            .lines()
                            .find(|l| l.to_ascii_lowercase().starts_with("range: bytes="))
                            .unwrap_or("Range: bytes=0-");
                        let spec = range_line.split('=').nth(1).unwrap_or("0-").trim();
                        let (a, b) = spec.split_once('-').unwrap_or(("0", ""));
                        let s = a
                            .parse::<usize>()
                            .unwrap_or(0)
                            .min(up_c.len().saturating_sub(1));
                        let e = b
                            .parse::<usize>()
                            .ok()
                            .map_or(up_c.len() - 1, |v| v.min(up_c.len() - 1));
                        let slice = &up_c[s..=e];
                        let hdr = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Range: bytes {s}-{e}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            up_c.len(),
                            slice.len()
                        );
                        let _ = conn.write_all(hdr.as_bytes());
                        let _ = conn.write_all(slice);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let srv = MusicVideoStreamServer::start().expect("INFALLIBLE: start mv server");
        let mv = Arc::new(MusicVideoStream {
            video_id: "track-resume".to_string(),
            remote_url: format!("http://127.0.0.1:{port}/video.mp4"),
            user_agent: "TestAgent/1.0".to_string(),
            content_length: frag0.len() as i64,
            init: init.clone(),
            fragments: vec![MusicVideoFragment {
                start_ms: 0,
                offset: 0,
            }],
            duration_ms: 4000,
            picture_width: 1280,
            picture_height: 720,
            picture_quality: 720,
        });

        let stream_url = srv.stream_url_for(mv, 0);
        let host_path = stream_url.strip_prefix("http://").unwrap();
        let (addr, req_path) = host_path.split_once('/').unwrap();

        // Request starting at non-zero byte offset inside fragment payload (e.g. byte 272 -> offset 256 of frag0)
        let resume_byte = init.len() + 256;
        let mut client = TcpStream::connect(addr).expect("connect to loopback mv server");
        let raw_req = format!(
            "GET /{req_path} HTTP/1.1\r\nHost: {addr}\r\nRange: bytes={resume_byte}-\r\nConnection: close\r\n\r\n"
        );
        client.write_all(raw_req.as_bytes()).unwrap();
        let mut raw_resp = Vec::new();
        client.read_to_end(&mut raw_resp).unwrap();
        stop.store(true, Ordering::Relaxed);
        let _ = h_up.join();

        let split_at = raw_resp
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("HTTP headers present");
        let hdr_str = String::from_utf8_lossy(&raw_resp[..split_at]);
        assert!(hdr_str.starts_with("HTTP/1.1 206 Partial Content"));
        assert!(!hdr_str.contains("Transfer-Encoding: chunked"));
        let total = init.len() + frag0.len();
        assert!(hdr_str.contains(&format!(
            "Content-Range: bytes {resume_byte}-{}/{total}",
            total - 1
        )));
        assert_eq!(&raw_resp[split_at + 4..], &frag0[256..]);
    }

    #[test]
    fn progressive_stream_returns_502_fast_when_upstream_returns_403() {
        use std::io::{Read, Write};
        use std::net::TcpStream;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let init = b"INIT_HEADER_16B!".to_vec();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind mock 403 upstream");
        let port = listener.local_addr().unwrap().port();
        let req_count = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_c = Arc::clone(&stop);
        let req_c = Arc::clone(&req_count);
        let _ = listener.set_nonblocking(true);
        let h_up = std::thread::spawn(move || {
            while !stop_c.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut conn, _)) => {
                        req_c.fetch_add(1, Ordering::SeqCst);
                        let mut req_buf = [0_u8; 1024];
                        let _ = conn.read(&mut req_buf);
                        let resp = "HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                        let _ = conn.write_all(resp.as_bytes());
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        let srv = MusicVideoStreamServer::start().expect("INFALLIBLE: start mv server");
        let mv = Arc::new(MusicVideoStream {
            video_id: "track-403".to_string(),
            remote_url: format!("http://127.0.0.1:{port}/video.mp4"),
            user_agent: "TestAgent/1.0".to_string(),
            content_length: 1024,
            init,
            fragments: vec![MusicVideoFragment {
                start_ms: 0,
                offset: 0,
            }],
            duration_ms: 4000,
            picture_width: 1280,
            picture_height: 720,
            picture_quality: 720,
        });

        let stream_url = srv.stream_url_for(mv, 0);
        let host_path = stream_url.strip_prefix("http://").unwrap();
        let (addr, req_path) = host_path.split_once('/').unwrap();
        let t0 = Instant::now();
        let mut client = TcpStream::connect(addr).expect("connect to loopback mv server");
        let raw_req = format!(
            "GET /{req_path} HTTP/1.1\r\nHost: {addr}\r\nRange: bytes=0-\r\nConnection: close\r\n\r\n"
        );
        client.write_all(raw_req.as_bytes()).unwrap();
        let mut raw_resp = Vec::new();
        client.read_to_end(&mut raw_resp).unwrap();
        let elapsed = t0.elapsed();
        stop.store(true, Ordering::Relaxed);
        let _ = h_up.join();

        let resp_str = String::from_utf8_lossy(&raw_resp);
        assert!(
            resp_str.starts_with("HTTP/1.1 502 Bad Gateway"),
            "expected immediate 502 on upstream 403, got: {resp_str}"
        );
        assert!(
            elapsed < Duration::from_secs(1),
            "403 fast-fail took too long: {elapsed:?}"
        );
        assert_eq!(
            req_count.load(Ordering::SeqCst),
            1,
            "permanent 403 must not trigger retry storm"
        );
    }
}
