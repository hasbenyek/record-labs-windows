//! Pure Rust container sniffing, HTTP Range streaming with 4 MiB LRU cache,
//! `symphonia 0.6` + `symphonia-opus` audio decoding, seeking, and 8 kHz PCM extraction.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use rl_cache::container::{AudioContainer, detect_audio_container};
use rl_cache::range::{DEFAULT_USER_AGENT, extract_clen};
use symphonia::core::audio::GenericAudioBufferRef;
use symphonia::core::codecs::audio::{AudioDecoder as SymphoniaAudioDecoder, AudioDecoderOptions};
use symphonia::core::codecs::registry::CodecRegistry;
use symphonia::core::common::Tier;
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::probe::Hint;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType};
use symphonia::core::io::{MediaSource, MediaSourceStream};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::units::{Time, TimeBase};
use symphonia_opus::OpusDecoder;

const HTTP_CHUNK_BYTES: usize = 128 * 1024;
const HTTP_CACHE_MAX_CHUNKS: usize = 64;
const READAHEAD_CHUNKS: u64 = 4;
const INITIAL_CHUNK_CACHE_CAP: usize = 16;

/// Origin for audio playback or offline decoding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AudioSource {
    File(PathBuf),
    Url {
        url: String,
        headers: HashMap<String, String>,
    },
    Memory(Vec<u8>),
}

/// Decoded interleaved stereo `f32` audio block at `sample_rate`.
#[derive(Debug, Clone)]
pub struct DecodedChunk {
    pub sample_rate: u32,
    pub position_ms: i64,
    pub stereo_f32: Vec<f32>,
}

type InitialChunkEntry = (String, Option<u64>, Vec<u8>);

fn initial_chunk_cache() -> &'static Mutex<VecDeque<InitialChunkEntry>> {
    static CACHE: OnceLock<Mutex<VecDeque<InitialChunkEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(INITIAL_CHUNK_CACHE_CAP)))
}

fn take_cached_initial_chunk(url: &str) -> Option<(Option<u64>, Vec<u8>)> {
    let guard = initial_chunk_cache().lock().ok()?;
    guard
        .iter()
        .find(|(u, _, _)| u == url)
        .map(|(_, total, bytes)| (*total, bytes.clone()))
}

fn store_cached_initial_chunk(url: &str, total_len: Option<u64>, data: &[u8]) {
    if data.is_empty() {
        return;
    }
    if let Ok(mut guard) = initial_chunk_cache().lock() {
        if guard.iter().any(|(u, _, _)| u == url) {
            return;
        }
        if guard.len() >= INITIAL_CHUNK_CACHE_CAP {
            guard.pop_front();
        }
        guard.push_back((url.to_string(), total_len, data.to_vec()));
    }
}

fn build_range_agent() -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_global(Some(Duration::from_secs(20)))
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

fn fetch_range_with_agent(
    agent: &ureq::Agent,
    url: &str,
    headers: &HashMap<String, String>,
    chunk_size: usize,
    start: u64,
    end_inclusive: u64,
) -> Result<(Vec<u8>, Option<u64>), String> {
    let mut req = agent
        .get(url)
        .header("Range", &format!("bytes={start}-{end_inclusive}"));
    let mut has_ua = false;
    for (k, v) in headers {
        if k.eq_ignore_ascii_case("user-agent") {
            has_ua = true;
        }
        req = req.header(k, v);
    }
    if !has_ua {
        req = req.header("User-Agent", DEFAULT_USER_AGENT);
    }

    let resp = req
        .call()
        .map_err(|e| format!("http range request failed: {e}"))?;
    let status = resp.status().as_u16();
    if status >= 400 && status != 416 {
        return Err(format!(
            "http status {status} for range {start}-{end_inclusive}"
        ));
    }
    let mut discovered_total = None;
    if let Some(cr) = resp
        .headers()
        .get("content-range")
        .and_then(|v| v.to_str().ok())
        && let Some(total) = parse_content_range_total(cr)
    {
        discovered_total = Some(total);
    } else if status == 200
        && start == 0
        && let Some(cl) = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
    {
        discovered_total = Some(cl);
    }

    if status == 416 {
        return Ok((Vec::new(), discovered_total));
    }

    let mut data = Vec::new();
    resp.into_body()
        .into_reader()
        .take((chunk_size as u64).saturating_add(1024))
        .read_to_end(&mut data)
        .map_err(|e| format!("http read error: {e}"))?;

    if status == 200 && start > 0 {
        let start_idx = usize::try_from(start).unwrap_or(usize::MAX);
        if start_idx >= data.len() {
            return Ok((Vec::new(), discovered_total));
        }
        let end_idx = usize::try_from(end_inclusive.saturating_add(1))
            .unwrap_or(data.len())
            .min(data.len());
        return Ok((data[start_idx..end_idx].to_vec(), discovered_total));
    }
    Ok((data, discovered_total))
}

/// Pre-fetches chunk `0` (`128 KiB`) of an upcoming audio stream URL into the bounded cache
/// so skipping or gapless transitions open chunk `0` immediately without blocking on HTTP.
pub fn prefetch_http_initial_chunk(url: &str, headers: &HashMap<String, String>) {
    if take_cached_initial_chunk(url).is_some() {
        return;
    }
    let agent = build_range_agent();
    let total_hint = extract_clen(url)
        .filter(|&v| v > 0)
        .and_then(|v| u64::try_from(v).ok());
    let end = (HTTP_CHUNK_BYTES as u64)
        .saturating_sub(1)
        .min(total_hint.map_or(u64::MAX, |t| t.saturating_sub(1)));
    if let Ok((data, discovered_total)) =
        fetch_range_with_agent(&agent, url, headers, HTTP_CHUNK_BYTES, 0, end)
    {
        let total = discovered_total
            .or(total_hint)
            .or((data.len() < HTTP_CHUNK_BYTES).then_some(data.len() as u64));
        store_cached_initial_chunk(url, total, &data);
    }
}

struct RangeCacheState {
    total_len: Option<u64>,
    cache: HashMap<u64, Vec<u8>>,
    lru: VecDeque<u64>,
    in_flight: HashSet<u64>,
    last_requested_chunk: u64,
}

impl RangeCacheState {
    fn touch_lru(&mut self, idx: u64) {
        if let Some(pos) = self.lru.iter().position(|&k| k == idx) {
            self.lru.remove(pos);
        }
        self.lru.push_back(idx);
    }

    fn insert_chunk(&mut self, idx: u64, data: Vec<u8>, max_chunks: usize) {
        if self.cache.len() >= max_chunks
            && !self.cache.contains_key(&idx)
            && let Some(evict) = self.lru.pop_front()
        {
            self.cache.remove(&evict);
        }
        self.cache.insert(idx, data);
        self.touch_lru(idx);
    }
}

/// Seekable `MediaSource` backed by HTTP `Range` requests with an 8 MiB chunk LRU cache
/// and dedicated background read-ahead so playback never stalls on mid-song range boundaries.
pub struct HttpRangeMediaSource {
    agent: ureq::Agent,
    url: String,
    headers: HashMap<String, String>,
    total_len: Option<u64>,
    pos: u64,
    chunk_size: usize,
    max_chunks: usize,
    shared: Arc<(Mutex<RangeCacheState>, Condvar)>,
    stop_flag: Arc<AtomicBool>,
    _worker: Option<JoinHandle<()>>,
}

impl HttpRangeMediaSource {
    /// Opens `url`, consumes cached chunk `0` if prefetched (or fetches it), and starts
    /// background read-ahead for chunks `1..=4`.
    pub fn open(url: &str, headers: &HashMap<String, String>) -> Result<Self, String> {
        let agent = build_range_agent();
        let clen_hint = extract_clen(url)
            .filter(|&v| v > 0)
            .and_then(|v| u64::try_from(v).ok());

        let (chunk0, total_len) =
            if let Some((cached_total, bytes)) = take_cached_initial_chunk(url) {
                (bytes, cached_total.or(clen_hint))
            } else {
                let end = (HTTP_CHUNK_BYTES as u64)
                    .saturating_sub(1)
                    .min(clen_hint.map_or(u64::MAX, |t| t.saturating_sub(1)));
                let (data, discovered_total) =
                    fetch_range_with_agent(&agent, url, headers, HTTP_CHUNK_BYTES, 0, end)?;
                let total = discovered_total
                    .or(clen_hint)
                    .or((data.len() < HTTP_CHUNK_BYTES).then_some(data.len() as u64));
                store_cached_initial_chunk(url, total, &data);
                (data, total)
            };

        let mut init_state = RangeCacheState {
            total_len,
            cache: HashMap::new(),
            lru: VecDeque::new(),
            in_flight: HashSet::new(),
            last_requested_chunk: 0,
        };
        init_state.insert_chunk(0, chunk0, HTTP_CACHE_MAX_CHUNKS);

        let shared = Arc::new((Mutex::new(init_state), Condvar::new()));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker = Self::spawn_readahead(
            agent.clone(),
            url.to_string(),
            headers.clone(),
            Arc::clone(&shared),
            Arc::clone(&stop_flag),
            HTTP_CHUNK_BYTES,
            HTTP_CACHE_MAX_CHUNKS,
        );
        shared.1.notify_all();

        Ok(Self {
            agent,
            url: url.to_string(),
            headers: headers.clone(),
            total_len,
            pos: 0,
            chunk_size: HTTP_CHUNK_BYTES,
            max_chunks: HTTP_CACHE_MAX_CHUNKS,
            shared,
            stop_flag,
            _worker: worker,
        })
    }

    fn spawn_readahead(
        agent: ureq::Agent,
        url: String,
        headers: HashMap<String, String>,
        shared: Arc<(Mutex<RangeCacheState>, Condvar)>,
        stop_flag: Arc<AtomicBool>,
        chunk_size: usize,
        max_chunks: usize,
    ) -> Option<JoinHandle<()>> {
        thread::Builder::new()
            .name("rl-http-readahead".into())
            .spawn(move || {
                let (lock, cvar) = &*shared;
                let mut consecutive_errors = 0_u32;
                while !stop_flag.load(Ordering::Acquire) {
                    let next_job = {
                        let Ok(mut guard) = lock.lock() else {
                            return;
                        };
                        loop {
                            if stop_flag.load(Ordering::Acquire) {
                                return;
                            }
                            let anchor = guard.last_requested_chunk;
                            let mut found = None;
                            for offset in 1..=READAHEAD_CHUNKS {
                                let cand = anchor.saturating_add(offset);
                                if let Some(total) = guard.total_len
                                    && cand.saturating_mul(chunk_size as u64) >= total
                                {
                                    break;
                                }
                                if !guard.cache.contains_key(&cand)
                                    && !guard.in_flight.contains(&cand)
                                {
                                    found = Some((cand, guard.total_len));
                                    break;
                                }
                            }
                            if let Some((cand, total)) = found {
                                guard.in_flight.insert(cand);
                                break (cand, total);
                            }
                            let Ok(next_guard) = cvar.wait(guard) else {
                                return;
                            };
                            guard = next_guard;
                        }
                    };

                    let (chunk_idx, total_opt) = next_job;
                    let start = chunk_idx.saturating_mul(chunk_size as u64);
                    let mut end = start.saturating_add(chunk_size as u64).saturating_sub(1);
                    if let Some(total) = total_opt {
                        end = end.min(total.saturating_sub(1));
                    }

                    let fetched =
                        fetch_range_with_agent(&agent, &url, &headers, chunk_size, start, end);
                    if let Ok(mut guard) = lock.lock() {
                        guard.in_flight.remove(&chunk_idx);
                        match fetched {
                            Ok((data, discovered_total)) => {
                                consecutive_errors = 0;
                                if let Some(t) = discovered_total {
                                    guard.total_len = Some(t);
                                } else if data.len() < chunk_size && guard.total_len.is_none() {
                                    guard.total_len = Some(start.saturating_add(data.len() as u64));
                                }
                                guard.insert_chunk(chunk_idx, data, max_chunks);
                            }
                            Err(_) => {
                                consecutive_errors = consecutive_errors.saturating_add(1);
                            }
                        }
                        cvar.notify_all();
                    }
                    if consecutive_errors >= 3 {
                        return;
                    }
                    if consecutive_errors > 0 {
                        thread::sleep(Duration::from_millis(200));
                    }
                }
            })
            .ok()
    }

    fn read_from_chunk(
        &mut self,
        chunk_idx: u64,
        offset_in_chunk: usize,
        buf: &mut [u8],
    ) -> Result<usize, String> {
        let (lock, cvar) = &*self.shared;
        let mut guard = lock
            .lock()
            .map_err(|_| "range cache mutex poisoned".to_string())?;
        guard.last_requested_chunk = chunk_idx;
        cvar.notify_all();

        while guard.in_flight.contains(&chunk_idx) && !self.stop_flag.load(Ordering::Acquire) {
            guard = cvar
                .wait(guard)
                .map_err(|_| "range cache condvar wait failed".to_string())?;
        }

        if let Some(chunk) = guard.cache.get(&chunk_idx).cloned() {
            guard.touch_lru(chunk_idx);
            self.total_len = guard.total_len;
            if offset_in_chunk >= chunk.len() {
                return Ok(0);
            }
            let available = &chunk[offset_in_chunk..];
            let to_copy = available.len().min(buf.len());
            buf[..to_copy].copy_from_slice(&available[..to_copy]);
            return Ok(to_copy);
        }

        let start = chunk_idx.saturating_mul(self.chunk_size as u64);
        if let Some(total) = guard.total_len
            && start >= total
        {
            guard.insert_chunk(chunk_idx, Vec::new(), self.max_chunks);
            self.total_len = guard.total_len;
            return Ok(0);
        }

        let mut end = start
            .saturating_add(self.chunk_size as u64)
            .saturating_sub(1);
        if let Some(total) = guard.total_len {
            end = end.min(total.saturating_sub(1));
        }
        guard.in_flight.insert(chunk_idx);
        drop(guard);

        let fetched = fetch_range_with_agent(
            &self.agent,
            &self.url,
            &self.headers,
            self.chunk_size,
            start,
            end,
        );

        let mut guard = lock
            .lock()
            .map_err(|_| "range cache mutex poisoned".to_string())?;
        guard.in_flight.remove(&chunk_idx);
        let result = match fetched {
            Ok((data, discovered_total)) => {
                if let Some(t) = discovered_total {
                    guard.total_len = Some(t);
                } else if data.len() < self.chunk_size && guard.total_len.is_none() {
                    guard.total_len = Some(start.saturating_add(data.len() as u64));
                }
                let to_copy = if offset_in_chunk >= data.len() {
                    0
                } else {
                    let available = &data[offset_in_chunk..];
                    let n = available.len().min(buf.len());
                    buf[..n].copy_from_slice(&available[..n]);
                    n
                };
                guard.insert_chunk(chunk_idx, data, self.max_chunks);
                self.total_len = guard.total_len;
                Ok(to_copy)
            }
            Err(e) => Err(e),
        };
        cvar.notify_all();
        result
    }
}

impl Drop for HttpRangeMediaSource {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        self.shared.1.notify_all();
    }
}

impl Read for HttpRangeMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if let Some(total) = self.total_len
            && self.pos >= total
        {
            return Ok(0);
        }
        let chunk_idx = self.pos / (self.chunk_size as u64);
        let offset_in_chunk = (self.pos % (self.chunk_size as u64)) as usize;
        let to_copy = self
            .read_from_chunk(chunk_idx, offset_in_chunk, buf)
            .map_err(io::Error::other)?;
        self.pos = self.pos.saturating_add(to_copy as u64);
        Ok(to_copy)
    }
}

impl Seek for HttpRangeMediaSource {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        if let Ok(guard) = self.shared.0.lock()
            && guard.total_len.is_some()
        {
            self.total_len = guard.total_len;
        }
        let base: i128 = match style {
            SeekFrom::Start(offset) => i128::from(offset),
            SeekFrom::Current(delta) => i128::from(self.pos) + i128::from(delta),
            SeekFrom::End(delta) => {
                let total = self.total_len.ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::Unsupported,
                        "cannot seek from end when HTTP content length is unknown",
                    )
                })?;
                i128::from(total) + i128::from(delta)
            }
        };
        if base < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative seek position",
            ));
        }
        let next = u64::try_from(base).unwrap_or(u64::MAX);
        self.pos = next;
        Ok(self.pos)
    }
}

impl MediaSource for HttpRangeMediaSource {
    fn is_seekable(&self) -> bool {
        self.shared
            .0
            .lock()
            .ok()
            .and_then(|g| g.total_len)
            .or(self.total_len)
            .is_some()
    }

    fn byte_len(&self) -> Option<u64> {
        self.shared
            .0
            .lock()
            .ok()
            .and_then(|g| g.total_len)
            .or(self.total_len)
    }
}

fn parse_content_range_total(header: &str) -> Option<u64> {
    let slash = header.rfind('/')?;
    let total_str = header[slash + 1..].trim();
    if total_str == "*" {
        return None;
    }
    total_str.parse::<u64>().ok()
}

fn build_hint(head: &[u8], fallback_ext: Option<&str>) -> Hint {
    let mut hint = Hint::new();
    let container = detect_audio_container(head);
    let ext = match container {
        AudioContainer::Webm => Some("webm"),
        AudioContainer::Mp4 => Some("m4a"),
        AudioContainer::Ogg => Some("ogg"),
        AudioContainer::Flac => Some("flac"),
        AudioContainer::Mp3 => Some("mp3"),
        AudioContainer::Wav => Some("wav"),
        AudioContainer::Unknown => fallback_ext,
    };
    if let Some(ext) = ext {
        hint.with_extension(ext);
    }
    hint
}

fn build_codec_registry() -> CodecRegistry {
    let mut codecs = CodecRegistry::new();
    symphonia::default::register_enabled_codecs(&mut codecs);
    codecs.register_audio_decoder_at_tier::<OpusDecoder>(Tier::Fallback);
    codecs
}

/// Pure Rust streaming audio demuxer and decoder (`symphonia 0.6` + `symphonia-opus`).
pub struct AudioDecoder {
    format: Box<dyn FormatReader>,
    decoder: Box<dyn SymphoniaAudioDecoder>,
    track_id: u32,
    time_base: Option<TimeBase>,
    sample_rate: u32,
    channels: usize,
    duration_ms: i64,
    position_ms: i64,
    accumulated_ms: f64,
    interleaved_scratch: Vec<f32>,
}

impl AudioDecoder {
    /// Opens an [`AudioSource`], sniffs magic container bytes via `rl-cache`, probes format,
    /// and instantiates the matching audio decoder (including RFC 6716 Opus).
    pub fn open(source: &AudioSource) -> Result<Self, String> {
        let mut head = [0_u8; 64];

        match source {
            AudioSource::File(path) => {
                let fallback_ext = Path::new(path)
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(str::to_ascii_lowercase);
                let mut file = File::open(path)
                    .map_err(|e| format!("failed to open {}: {e}", path.display()))?;
                let n = file
                    .read(&mut head)
                    .map_err(|e| format!("failed to read header {}: {e}", path.display()))?;
                file.seek(SeekFrom::Start(0))
                    .map_err(|e| format!("failed to rewind {}: {e}", path.display()))?;
                let hint = build_hint(&head[..n], fallback_ext.as_deref());
                let mut dec = Self::from_media_source(Box::new(file), hint)?;
                if dec.duration_ms <= 0 {
                    dec.duration_ms = probe_file_duration_ms(path).unwrap_or(0);
                }
                Ok(dec)
            }
            AudioSource::Memory(bytes) => {
                let n = bytes.len().min(head.len());
                head[..n].copy_from_slice(&bytes[..n]);
                let hint = build_hint(&head[..n], None);
                let mut dec = Self::from_media_source(Box::new(Cursor::new(bytes.clone())), hint)?;
                if dec.duration_ms <= 0 {
                    dec.duration_ms = probe_container_duration_ms(bytes).unwrap_or(0);
                }
                Ok(dec)
            }
            AudioSource::Url { url, headers } => {
                let fallback_ext = url
                    .split('?')
                    .next()
                    .and_then(|base| base.rsplit('.').next())
                    .filter(|ext| ext.len() <= 6)
                    .map(str::to_ascii_lowercase);
                let mut http = HttpRangeMediaSource::open(url, headers)?;
                let n = http
                    .read(&mut head)
                    .map_err(|e| format!("failed reading HTTP header bytes: {e}"))?;
                http.seek(SeekFrom::Start(0))
                    .map_err(|e| format!("failed rewinding HTTP source: {e}"))?;
                let hint = build_hint(&head[..n], fallback_ext.as_deref());
                let mut dec = Self::from_media_source(Box::new(http), hint)?;
                if dec.duration_ms <= 0 {
                    dec.duration_ms = extract_url_duration_ms(url);
                }
                Ok(dec)
            }
        }
    }

    fn from_media_source(source: Box<dyn MediaSource>, hint: Hint) -> Result<Self, String> {
        let codecs = build_codec_registry();
        let mss = MediaSourceStream::new(source, Default::default());
        let format = symphonia::default::get_probe()
            .probe(
                &hint,
                mss,
                FormatOptions::default(),
                MetadataOptions::default(),
            )
            .map_err(|e| format!("symphonia probe failed: {e}"))?;

        let track = format
            .default_track(TrackType::Audio)
            .ok_or_else(|| "container has no audio track".to_string())?;
        let track_id = track.id;
        let time_base = track.time_base;
        let codec_params = track
            .codec_params
            .as_ref()
            .and_then(|p| p.audio())
            .ok_or_else(|| "selected track has no audio codec parameters".to_string())?
            .clone();

        let sample_rate = codec_params.sample_rate.unwrap_or(48_000).max(8_000);
        let channels = codec_params
            .channels
            .as_ref()
            .map(|c| c.count())
            .filter(|&c| c > 0)
            .unwrap_or(2);
        let duration_ms = match (time_base, track.duration) {
            (Some(tb), Some(dur)) => {
                i64::try_from(tb.calc_duration_saturating(dur).as_millis()).unwrap_or(i64::MAX)
            }
            _ => match track.num_frames {
                Some(frames) if sample_rate > 0 => {
                    i64::try_from((frames.saturating_mul(1_000)) / u64::from(sample_rate))
                        .unwrap_or(0)
                }
                _ => 0,
            },
        };

        let decoder = codecs
            .make_audio_decoder(&codec_params, &AudioDecoderOptions::default())
            .map_err(|e| format!("failed to instantiate audio decoder: {e}"))?;

        Ok(Self {
            format,
            decoder,
            track_id,
            time_base,
            sample_rate,
            channels,
            duration_ms,
            position_ms: 0,
            accumulated_ms: 0.0,
            interleaved_scratch: Vec::new(),
        })
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn channels(&self) -> usize {
        self.channels
    }

    pub fn duration_ms(&self) -> i64 {
        self.duration_ms
    }

    pub fn position_ms(&self) -> i64 {
        self.position_ms
    }

    /// Decodes the next audio packet into interleaved stereo `f32` samples.
    /// Returns `Ok(None)` at clean end-of-stream.
    pub fn next_stereo_f32(&mut self) -> Result<Option<DecodedChunk>, String> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(Some(pkt)) => pkt,
                Ok(None) => return Ok(None),
                Err(SymphoniaError::IoError(err)) if err.kind() == io::ErrorKind::UnexpectedEof => {
                    return Ok(None);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(err) => return Err(format!("demux error: {err}")),
            };

            if packet.track_id != self.track_id {
                continue;
            }

            let decoded = match self.decoder.decode(&packet) {
                Ok(buf) => buf,
                Err(SymphoniaError::DecodeError(_)) => continue,
                Err(SymphoniaError::ResetRequired) => {
                    self.decoder.reset();
                    continue;
                }
                Err(err) => return Err(format!("decode error: {err}")),
            };

            let spec = decoded.spec();
            let rate = spec.rate().max(8_000);
            let ch_count = spec.channels().count().max(1);
            let frames = decoded.frames();
            self.sample_rate = rate;
            self.channels = ch_count;

            if frames == 0 {
                continue;
            }

            let stereo = to_stereo_f32(&decoded, ch_count, frames, &mut self.interleaved_scratch);
            let chunk_ms_f64 = (frames as f64) * 1_000.0 / f64::from(rate);
            self.accumulated_ms += chunk_ms_f64;
            let chunk_ms = chunk_ms_f64.round() as i64;
            if let Some(tb) = self.time_base
                && let Some(t) = tb.calc_time(packet.pts)
                && let Ok(pkt_ms) = i64::try_from(t.as_millis())
                && pkt_ms > 0
            {
                self.position_ms = pkt_ms.saturating_add(chunk_ms).max(0);
                self.accumulated_ms = self.position_ms as f64;
            } else {
                self.position_ms = (self.accumulated_ms.round() as i64).max(0);
            }

            return Ok(Some(DecodedChunk {
                sample_rate: rate,
                position_ms: self.position_ms,
                stereo_f32: stereo,
            }));
        }
    }

    /// Seeks to `target_ms` using Symphonia's accurate container seek and resets decoder state.
    pub fn seek_ms(&mut self, target_ms: i64) -> Result<i64, String> {
        let clamped_ms = if self.duration_ms > 0 {
            target_ms.clamp(0, self.duration_ms)
        } else {
            target_ms.max(0)
        };
        let target_u64 = u64::try_from(clamped_ms).unwrap_or(0);
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::from_millis_u64(target_u64),
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|e| format!("seek to {clamped_ms} ms failed: {e}"))?;
        self.decoder.reset();
        self.position_ms = match self.time_base {
            Some(tb) => tb
                .calc_time(seeked.actual_ts)
                .and_then(|t| i64::try_from(t.as_millis()).ok())
                .unwrap_or(clamped_ms),
            None => clamped_ms,
        };
        self.accumulated_ms = self.position_ms as f64;
        Ok(self.position_ms)
    }
}

fn extract_url_duration_ms(url: &str) -> i64 {
    url.split('?')
        .nth(1)
        .into_iter()
        .flat_map(|q| q.split('&'))
        .find_map(|pair| pair.strip_prefix("dur="))
        .and_then(|val| val.parse::<f64>().ok())
        .filter(|secs| secs.is_finite() && *secs > 0.0)
        .map(|secs| (secs * 1_000.0).round() as i64)
        .unwrap_or(0)
}

fn to_stereo_f32(
    buf: &GenericAudioBufferRef<'_>,
    channels: usize,
    frames: usize,
    scratch: &mut Vec<f32>,
) -> Vec<f32> {
    scratch.clear();
    buf.copy_to_vec_interleaved::<f32>(scratch);
    let mut stereo = Vec::with_capacity(frames * 2);
    if channels == 1 {
        for &sample in scratch.iter().take(frames) {
            stereo.push(sample);
            stereo.push(sample);
        }
    } else if channels == 2 {
        let count = (frames * 2).min(scratch.len());
        stereo.extend_from_slice(&scratch[..count]);
    } else {
        for frame in 0..frames {
            let base = frame * channels;
            let left = scratch.get(base).copied().unwrap_or(0.0);
            let right = scratch.get(base + 1).copied().unwrap_or(left);
            stereo.push(left);
            stereo.push(right);
        }
    }
    stereo
}

/// Decodes up to `max_seconds` of an [`AudioSource`] into `8_000` Hz mono `i16` PCM
/// for `rl-recognize` / counterpart video alignment without external binaries.
///
/// Streams directly chunk-by-chunk into the `8_000` Hz output buffer without buffering the full
/// 44.1/48 kHz track in RAM (~12x lower temporary peak allocation on long tracks).
pub fn decode_audio_to_8khz_mono(
    source: &AudioSource,
    max_seconds: usize,
) -> Result<Vec<i16>, String> {
    let mut decoder = AudioDecoder::open(source)?;
    let max_samples = max_seconds.max(1).saturating_mul(8_000);
    let mut pcm = Vec::with_capacity(max_samples.min(180 * 8_000));
    let mut global_idx: u64 = 0;
    let mut next_pos: f64 = 0.0;
    let mut prev_tail: Option<f32> = None;

    let to_i16 =
        |sample: f32| -> i16 { (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16 };

    while let Some(chunk) = decoder.next_stereo_f32()? {
        let frames = chunk.stereo_f32.len() / 2;
        if frames == 0 {
            continue;
        }
        let step = f64::from(chunk.sample_rate.max(8_000)) / 8_000.0;
        let mono_at = |local: usize| -> f32 {
            (chunk.stereo_f32[local * 2] + chunk.stereo_f32[local * 2 + 1]) * 0.5
        };
        let chunk_end = global_idx + frames as u64;

        while pcm.len() < max_samples {
            let idx = next_pos as u64;
            if idx + 1 >= chunk_end {
                break;
            }
            let frac = (next_pos - idx as f64) as f32;
            let s0 = if idx < global_idx {
                prev_tail.unwrap_or_else(|| mono_at(0))
            } else {
                mono_at((idx - global_idx) as usize)
            };
            let s1 = mono_at((idx + 1 - global_idx) as usize);
            pcm.push(to_i16(s0 + (s1 - s0) * frac));
            next_pos += step;
        }

        prev_tail = Some(mono_at(frames - 1));
        global_idx = chunk_end;
        if pcm.len() >= max_samples {
            break;
        }
    }

    if pcm.len() < max_samples
        && let Some(tail) = prev_tail
        && (next_pos as u64) + 1 == global_idx
    {
        pcm.push(to_i16(tail));
    }

    Ok(pcm)
}

/// Synthesizes a valid stereo 16-bit PCM RIFF/WAVE buffer for tests and diagnostics.
pub fn synthesize_test_wav(
    freq_hz: f32,
    sample_rate: u32,
    duration_ms: u32,
    amplitude: f32,
) -> Vec<u8> {
    let rate = sample_rate.max(8_000);
    let frames = ((u64::from(rate) * u64::from(duration_ms)) / 1_000) as usize;
    let data_bytes = (frames * 2 * 2) as u32;
    let riff_size = 36_u32.saturating_add(data_bytes);

    let mut out = Vec::with_capacity(44 + data_bytes as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes());
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM
    out.extend_from_slice(&2_u16.to_le_bytes()); // Stereo
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 4).to_le_bytes());
    out.extend_from_slice(&4_u16.to_le_bytes());
    out.extend_from_slice(&16_u16.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    let amp = amplitude.clamp(0.0, 1.0) * f32::from(i16::MAX);
    for i in 0..frames {
        let phase = 2.0 * std::f32::consts::PI * freq_hz * (i as f32) / (rate as f32);
        let sample = (phase.sin() * amp).round() as i16;
        let bytes = sample.to_le_bytes();
        out.extend_from_slice(&bytes);
        out.extend_from_slice(&bytes);
    }
    out
}

/// Probes container headers (WebM/Matroska EBML Info Duration, MP4/M4A `mvhd`)
/// for an accurate duration in milliseconds when Symphonia metadata lacks it.
pub fn probe_file_duration_ms(path: &Path) -> Option<i64> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let head_len = len.min(32 * 1024) as usize;
    let mut head = vec![0_u8; head_len];
    file.read_exact(&mut head).ok()?;
    if let Some(ms) = probe_container_duration_ms(&head) {
        return Some(ms);
    }
    if len > 32 * 1024 {
        let tail_len = len.min(128 * 1024) as usize;
        file.seek(SeekFrom::End(-(tail_len as i64))).ok()?;
        let mut tail = vec![0_u8; tail_len];
        file.read_exact(&mut tail).ok()?;
        if let Some(ms) = probe_container_duration_ms(&tail) {
            return Some(ms);
        }
    }
    None
}

pub(crate) fn probe_container_duration_ms(bytes: &[u8]) -> Option<i64> {
    if bytes.len() >= 4 && bytes[0..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        if let Some(ms) = probe_ebml_duration_ms(bytes) {
            return Some(ms);
        }
    }
    probe_mp4_mvhd_duration_ms(bytes)
}

fn read_ebml_id(bytes: &[u8], pos: usize) -> Option<(u32, usize)> {
    let b0 = *bytes.get(pos)?;
    if b0 == 0 {
        return None;
    }
    let len = b0.leading_zeros() as usize + 1;
    if len > 4 || pos + len > bytes.len() {
        return None;
    }
    let mut id = 0_u32;
    for &b in &bytes[pos..pos + len] {
        id = (id << 8) | u32::from(b);
    }
    Some((id, len))
}

fn read_ebml_size(bytes: &[u8], pos: usize) -> Option<(Option<u64>, usize)> {
    let b0 = *bytes.get(pos)?;
    if b0 == 0 {
        return None;
    }
    let len = b0.leading_zeros() as usize + 1;
    if len > 8 || pos + len > bytes.len() {
        return None;
    }
    let mask = if len >= 8 { 0 } else { 0xFF_u8 >> len };
    let mut val = u64::from(b0 & mask);
    let mut all_ones = (b0 & mask) == mask;
    for &b in &bytes[pos + 1..pos + len] {
        val = (val << 8) | u64::from(b);
        if b != 0xFF {
            all_ones = false;
        }
    }
    Some((if all_ones { None } else { Some(val) }, len))
}

fn probe_ebml_duration_ms(bytes: &[u8]) -> Option<i64> {
    let mut pos = 0_usize;
    while pos < bytes.len() {
        let (id, id_len) = read_ebml_id(bytes, pos)?;
        let (size_opt, sz_len) = read_ebml_size(bytes, pos + id_len)?;
        let data_start = pos + id_len + sz_len;
        let data_end = match size_opt {
            Some(sz) => {
                data_start.saturating_add(sz.min((bytes.len() - data_start) as u64) as usize)
            }
            None => bytes.len(),
        };
        if id == 0x1853_8067 {
            let mut seg_pos = data_start;
            while seg_pos < data_end {
                let (cid, cid_len) = match read_ebml_id(bytes, seg_pos) {
                    Some(v) => v,
                    None => break,
                };
                let (csz_opt, csz_len) = match read_ebml_size(bytes, seg_pos + cid_len) {
                    Some(v) => v,
                    None => break,
                };
                let c_start = seg_pos + cid_len + csz_len;
                let c_end = match csz_opt {
                    Some(sz) => {
                        c_start.saturating_add(sz.min((data_end - c_start) as u64) as usize)
                    }
                    None => data_end,
                };
                if cid == 0x1549_A966 {
                    let mut ts_scale: u64 = 1_000_000;
                    let mut dur_ticks: Option<f64> = None;
                    let mut info_pos = c_start;
                    while info_pos < c_end {
                        let (iid, iid_len) = match read_ebml_id(bytes, info_pos) {
                            Some(v) => v,
                            None => break,
                        };
                        let (isz_opt, isz_len) = match read_ebml_size(bytes, info_pos + iid_len) {
                            Some(v) => v,
                            None => break,
                        };
                        let isz = match isz_opt {
                            Some(v) => v as usize,
                            None => break,
                        };
                        let i_start = info_pos + iid_len + isz_len;
                        let i_end = i_start.saturating_add(isz).min(c_end);
                        let payload = &bytes[i_start..i_end];
                        if iid == 0x2AD7B1 && !payload.is_empty() && payload.len() <= 8 {
                            let mut v = 0_u64;
                            for &b in payload {
                                v = (v << 8) | u64::from(b);
                            }
                            if v > 0 {
                                ts_scale = v;
                            }
                        } else if iid == 0x4489 {
                            if payload.len() == 4 {
                                let d = f32::from_be_bytes(payload.try_into().ok()?) as f64;
                                if d > 0.0 && d.is_finite() {
                                    dur_ticks = Some(d);
                                }
                            } else if payload.len() == 8 {
                                let d = f64::from_be_bytes(payload.try_into().ok()?);
                                if d > 0.0 && d.is_finite() {
                                    dur_ticks = Some(d);
                                }
                            }
                        }
                        if i_end <= info_pos {
                            break;
                        }
                        info_pos = i_end;
                    }
                    if let Some(d) = dur_ticks {
                        let ms = ((d * (ts_scale as f64)) / 1_000_000.0).round();
                        if ms >= 1.0 && ms < (i64::MAX as f64) {
                            return Some(ms as i64);
                        }
                    }
                }
                if c_end <= seg_pos {
                    break;
                }
                seg_pos = c_end;
            }
        }
        if data_end <= pos {
            break;
        }
        pos = data_end;
    }
    None
}

fn parse_mvhd_payload(payload: &[u8]) -> Option<i64> {
    let version = *payload.first()?;
    let (timescale, duration) = if version == 0 && payload.len() >= 20 {
        let ts = u32::from_be_bytes(payload[12..16].try_into().ok()?);
        let dur = u32::from_be_bytes(payload[16..20].try_into().ok()?);
        if dur == u32::MAX {
            return None;
        }
        (ts, u64::from(dur))
    } else if version == 1 && payload.len() >= 32 {
        let ts = u32::from_be_bytes(payload[20..24].try_into().ok()?);
        let dur = u64::from_be_bytes(payload[24..32].try_into().ok()?);
        if dur == u64::MAX {
            return None;
        }
        (ts, dur)
    } else {
        return None;
    };
    if timescale == 0 || duration == 0 {
        return None;
    }
    let ms = (u128::from(duration) * 1_000) / u128::from(timescale);
    i64::try_from(ms).ok().filter(|&v| v > 0)
}

fn probe_mp4_mvhd_duration_ms(bytes: &[u8]) -> Option<i64> {
    fn walk_boxes(slice: &[u8]) -> Option<i64> {
        let mut pos = 0_usize;
        while pos + 8 <= slice.len() {
            let sz32 = u32::from_be_bytes(slice[pos..pos + 4].try_into().ok()?);
            let fourcc = &slice[pos + 4..pos + 8];
            let (box_len, hdr_len) = if sz32 == 1 {
                if pos + 16 > slice.len() {
                    break;
                }
                let sz64 = u64::from_be_bytes(slice[pos + 8..pos + 16].try_into().ok()?);
                (usize::try_from(sz64).ok()?, 16_usize)
            } else if sz32 == 0 {
                (slice.len() - pos, 8_usize)
            } else {
                (sz32 as usize, 8_usize)
            };
            if box_len < hdr_len || pos + box_len > slice.len() {
                break;
            }
            let payload = &slice[pos + hdr_len..pos + box_len];
            if fourcc == b"mvhd" {
                if let Some(ms) = parse_mvhd_payload(payload) {
                    return Some(ms);
                }
            } else if fourcc == b"moov"
                && let Some(ms) = walk_boxes(payload)
            {
                return Some(ms);
            }
            pos += box_len;
        }
        None
    }

    if let Some(ms) = walk_boxes(bytes) {
        return Some(ms);
    }
    // Tail-slice fallback: locate an intact `mvhd` atom even if enclosing `moov` started before slice.
    for i in 4..bytes.len().saturating_sub(28) {
        if &bytes[i..i + 4] == b"mvhd" {
            let sz = u32::from_be_bytes(bytes[i - 4..i].try_into().ok()?);
            if (100..=256).contains(&sz)
                && i + 4 + 4 <= bytes.len()
                && bytes[i + 5..i + 8] == [0, 0, 0]
            {
                let end = (i - 4 + sz as usize).min(bytes.len());
                if let Some(ms) = parse_mvhd_payload(&bytes[i + 4..end]) {
                    return Some(ms);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_and_seeks_in_memory_wav_accurately() {
        let wav = synthesize_test_wav(440.0, 48_000, 1_000, 0.5);
        let mut decoder = AudioDecoder::open(&AudioSource::Memory(wav)).unwrap();
        assert_eq!(decoder.sample_rate(), 48_000);
        assert_eq!(decoder.channels(), 2);
        assert!((decoder.duration_ms() - 1_000).abs() <= 5);

        let first = decoder.next_stereo_f32().unwrap().unwrap();
        assert!(!first.stereo_f32.is_empty());

        let seeked = decoder.seek_ms(500).unwrap();
        assert!((seeked - 500).abs() <= 50);

        let after_seek = decoder.next_stereo_f32().unwrap().unwrap();
        assert!(!after_seek.stereo_f32.is_empty());
    }

    #[test]
    fn extracts_8khz_mono_pcm_for_alignment_and_recognition() {
        let wav = synthesize_test_wav(523.25, 44_100, 1_500, 0.6);
        let pcm = decode_audio_to_8khz_mono(&AudioSource::Memory(wav), 2).unwrap();
        assert!(pcm.len() >= 11_500 && pcm.len() <= 12_200);
        let peak = pcm.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        assert!(peak > 15_000);
    }

    #[test]
    fn probes_webm_ebml_and_mp4_mvhd_durations() {
        // Minimal WebM: EBML header + Segment(unknown size) + Info(TimestampScale=1_000_000, Duration=185234.0 ms)
        let mut webm = vec![0x1A, 0x45, 0xDF, 0xA3, 0x84, 0x42, 0x86, 0x81, 0x01];
        // Segment ID + unknown size 0x01FFFFFFFFFFFFFF
        webm.extend_from_slice(&[
            0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
        ]);
        // Info ID (0x1549A966) + size (16 = 0x90)
        webm.extend_from_slice(&[0x15, 0x49, 0xA9, 0x66, 0x96]);
        // TimestampScale (0x2AD7B1), size=3 (0x83), value=1_000_000 (0x0F4240)
        webm.extend_from_slice(&[0x2A, 0xD7, 0xB1, 0x83, 0x0F, 0x42, 0x40]);
        // Duration (0x4489), size=8 (0x88), f64=185234.0
        webm.extend_from_slice(&[0x44, 0x89, 0x88]);
        webm.extend_from_slice(&185_234.0_f64.to_be_bytes());
        assert_eq!(probe_container_duration_ms(&webm), Some(185_234));

        // Minimal MP4: ftyp + moov(mvhd v0: timescale=1000, duration=214500)
        let mut mvhd = vec![0_u8; 108];
        mvhd[0..4].copy_from_slice(&108_u32.to_be_bytes());
        mvhd[4..8].copy_from_slice(b"mvhd");
        mvhd[20..24].copy_from_slice(&1_000_u32.to_be_bytes()); // timescale at payload+12
        mvhd[24..28].copy_from_slice(&214_500_u32.to_be_bytes()); // duration at payload+16
        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&((8 + mvhd.len()) as u32).to_be_bytes());
        mp4.extend_from_slice(b"moov");
        mp4.extend_from_slice(&mvhd);
        assert_eq!(probe_container_duration_ms(&mp4), Some(214_500));
    }
}
