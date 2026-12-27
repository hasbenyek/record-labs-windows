//! Encrypted internet WebSocket relay (`AES-256-GCM` + GZIP + room AAD) for Connect devices
//! on separate networks.
//!
//! Ported from `ConnectRelay.kt`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub const DEFAULT_RELAY_URL: &str = "wss://record-labs-connect-relay.onrender.com/connect";
pub const MAX_FRAME_CHARS: usize = 80_000;
pub const LEFT_GRACE_MS: u64 = 10_000;
pub const OUTBOX_MAX: usize = 128;
pub const OUTBOX_MAX_AGE_MS: u64 = 10_000;
pub const MAX_DECOMPRESSED_BYTES: usize = 4 * 1024 * 1024;
pub const KEEP_ALIVE_MS: u64 = 15_000;
pub const SILENT_SOCKET_MS: u64 = 40_000;
pub const INITIAL_RETRY_MS: u64 = 1_000;
pub const MAX_RETRY_MS: u64 = 15_000;
pub const REFUSED_RETRY_MS: u64 = 5 * 60_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelayPhase {
    Off,
    Connecting,
    Connected,
    Unreachable,
}

fn sha256_bytes(text: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0_u8; 32];
    out.copy_from_slice(&digest);
    out
}

fn to_hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Extracts the shared account secret (`sync:<DATASYNC_ID>`) from Connect account keys.
pub fn account_secret(account_keys: &[String]) -> Option<String> {
    for raw in account_keys {
        let trimmed = rl_jvm::trim(raw);
        if let Some(after_prefix) = trimmed.strip_prefix("sync:") {
            let before_pipe = after_prefix.split("||").next().unwrap_or("");
            let candidate = rl_jvm::trim(before_pipe);
            if candidate.len() >= 6 {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

/// Derives the opaque room ID (`hex(SHA-256("record-labs-connect/room/v1:" + secret))`).
pub fn room_id(secret: &str) -> String {
    to_hex_lower(&sha256_bytes(&format!(
        "record-labs-connect/room/v1:{secret}"
    )))
}

/// Derives the 256-bit AES-GCM key (`SHA-256("record-labs-connect/key/v1:" + secret)`).
pub fn key_bytes(secret: &str) -> [u8; 32] {
    sha256_bytes(&format!("record-labs-connect/key/v1:{secret}"))
}

fn gzip_compress(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut encoder = GzEncoder::new(
        Vec::with_capacity(bytes.len() / 3 + 64),
        Compression::default(),
    );
    encoder
        .write_all(bytes)
        .map_err(|e| format!("gzip write failed: {e}"))?;
    encoder
        .finish()
        .map_err(|e| format!("gzip finish failed: {e}"))
}

fn gzip_decompress_bounded(bytes: &[u8]) -> Result<Vec<u8>, String> {
    let mut decoder = GzDecoder::new(bytes);
    let mut out = Vec::with_capacity(bytes.len() * 4);
    let mut chunk = [0_u8; 16 * 1024];
    loop {
        let n = decoder
            .read(&mut chunk)
            .map_err(|e| format!("gunzip read failed: {e}"))?;
        if n == 0 {
            break;
        }
        if out.len() + n > MAX_DECOMPRESSED_BYTES {
            return Err("decompressed relay message exceeds 4 MiB limit".into());
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(out)
}

/// Encrypts `text` (gzip-compressed) with an explicit 12-byte `nonce` and room-id AAD, returning Base64.
pub fn seal_with_nonce(secret: &str, text: &str, nonce: [u8; 12]) -> Result<String, String> {
    let key_raw = key_bytes(secret);
    let unbound = UnboundKey::new(&AES_256_GCM, &key_raw)
        .map_err(|_| "invalid AES-256-GCM key".to_string())?;
    let aead_key = LessSafeKey::new(unbound);
    let aad_str = room_id(secret);

    let mut buffer = gzip_compress(text.as_bytes())?;
    aead_key
        .seal_in_place_append_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad_str.as_bytes()),
            &mut buffer,
        )
        .map_err(|_| "AES-GCM seal failed".to_string())?;

    let mut combined = Vec::with_capacity(12 + buffer.len());
    combined.extend_from_slice(&nonce);
    combined.extend_from_slice(&buffer);
    Ok(STANDARD.encode(&combined))
}

/// Encrypts `text` using a fresh OS CSPRNG 12-byte nonce.
pub fn seal(secret: &str, text: &str) -> Result<String, String> {
    let rng = SystemRandom::new();
    let mut nonce = [0_u8; 12];
    rng.fill(&mut nonce)
        .map_err(|_| "CSPRNG fill failed".to_string())?;
    seal_with_nonce(secret, text, nonce)
}

/// Decrypts and optionally gunzips a `ConnectRelay` message blob.
pub fn open(secret: &str, data_b64: &str) -> Result<String, String> {
    let blob = STANDARD
        .decode(data_b64.as_bytes())
        .map_err(|e| format!("base64 decode failed: {e}"))?;
    if blob.len() <= 12 + 16 {
        return Err("relay ciphertext too short".into());
    }
    let (nonce_bytes, cipher_and_tag) = blob.split_at(12);
    let mut nonce = [0_u8; 12];
    nonce.copy_from_slice(nonce_bytes);

    let key_raw = key_bytes(secret);
    let unbound = UnboundKey::new(&AES_256_GCM, &key_raw)
        .map_err(|_| "invalid AES-256-GCM key".to_string())?;
    let aead_key = LessSafeKey::new(unbound);
    let aad_str = room_id(secret);

    let mut in_out = cipher_and_tag.to_vec();
    let plain = aead_key
        .open_in_place(
            Nonce::assume_unique_for_key(nonce),
            Aad::from(aad_str.as_bytes()),
            &mut in_out,
        )
        .map_err(|_| "AES-GCM authentication failed".to_string())?;

    let decoded_bytes = if plain.len() > 2 && plain[0] == 0x1f && plain[1] == 0x8b {
        gzip_decompress_bounded(plain)?
    } else {
        plain.to_vec()
    };
    String::from_utf8(decoded_bytes).map_err(|e| format!("invalid UTF-8 plaintext: {e}"))
}

pub fn build_hello_frame(room: &str, device_id: &str) -> String {
    json!({
        "t": "hello",
        "v": 1,
        "room": room,
        "device": device_id,
    })
    .to_string()
}

pub fn build_send_frame(data: &str, to: Option<&str>) -> String {
    let mut obj = serde_json::Map::new();
    obj.insert("t".into(), Value::String("send".into()));
    obj.insert("data".into(), Value::String(data.into()));
    if let Some(target) = to {
        obj.insert("to".into(), Value::String(target.into()));
    }
    Value::Object(obj).to_string()
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

#[derive(Clone)]
struct PendingOutbound {
    raw: String,
    to: Option<String>,
    at_ms: u64,
}

struct RelayState {
    phase: RelayPhase,
    last_problem: Option<String>,
    peers: HashSet<String>,
    present_at: HashMap<String, u64>,
    outbox: VecDeque<PendingOutbound>,
}

impl Default for RelayState {
    fn default() -> Self {
        Self {
            phase: RelayPhase::Off,
            last_problem: None,
            peers: HashSet::new(),
            present_at: HashMap::new(),
            outbox: VecDeque::new(),
        }
    }
}

pub type RelayMessageCallback = Arc<dyn Fn(String, String) + Send + Sync>;
pub type RelayChangedCallback = Arc<dyn Fn() + Send + Sync>;

/// Live WebSocket relay client supporting reconnect backoff and bounded outbox queueing.
pub struct ConnectRelayClient {
    relay_url: String,
    state: Arc<Mutex<RelayState>>,
    running: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    reconnect_epoch: Arc<AtomicU64>,
    outgoing: Mutex<Option<std::sync::mpsc::Sender<String>>>,
    secret: Mutex<Option<String>>,
    active_key: Mutex<Option<(String, String)>>,
    last_forced_reconnect_ms: AtomicU64,
}

impl ConnectRelayClient {
    pub fn new(relay_url: Option<String>) -> Self {
        Self {
            relay_url: relay_url.unwrap_or_else(|| DEFAULT_RELAY_URL.to_string()),
            state: Arc::new(Mutex::new(RelayState::default())),
            running: Arc::new(AtomicBool::new(false)),
            generation: Arc::new(AtomicU64::new(0)),
            reconnect_epoch: Arc::new(AtomicU64::new(0)),
            outgoing: Mutex::new(None),
            secret: Mutex::new(None),
            active_key: Mutex::new(None),
            last_forced_reconnect_ms: AtomicU64::new(0),
        }
    }

    pub fn phase(&self) -> RelayPhase {
        self.state.lock().map_or(RelayPhase::Off, |g| g.phase)
    }

    pub fn connected(&self) -> bool {
        self.phase() == RelayPhase::Connected
    }

    pub fn last_problem(&self) -> Option<String> {
        self.state.lock().ok().and_then(|g| g.last_problem.clone())
    }

    pub fn peers(&self) -> Vec<String> {
        self.state
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.peers.iter().cloned().collect())
    }

    pub fn present(&self, device_id: &str, grace_ms: u64) -> bool {
        let Ok(guard) = self.state.lock() else {
            return false;
        };
        if guard.peers.contains(device_id) {
            return true;
        }
        guard
            .present_at
            .get(device_id)
            .is_some_and(|at| now_ms().saturating_sub(*at) < grace_ms)
    }

    pub fn start(&self, secret: String, device_id: String, on_message: RelayMessageCallback) {
        self.start_with_changed(secret, device_id, on_message, Arc::new(|| {}));
    }

    pub fn start_with_changed(
        &self,
        secret: String,
        device_id: String,
        on_message: RelayMessageCallback,
        on_changed: RelayChangedCallback,
    ) {
        let room = room_id(&secret);
        let already_running = self.running.load(Ordering::SeqCst)
            && self.phase() != RelayPhase::Off
            && self
                .active_key
                .lock()
                .ok()
                .and_then(|g| g.clone())
                .is_some_and(|(r, d)| r == room && d == device_id);
        if already_running {
            return;
        }
        self.stop();
        if rl_jvm::is_blank(&self.relay_url) {
            return;
        }
        if let Ok(mut sec) = self.secret.lock() {
            *sec = Some(secret.clone());
        }
        if let Ok(mut key) = self.active_key.lock() {
            *key = Some((room, device_id.clone()));
        }
        let my_gen = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        self.running.store(true, Ordering::SeqCst);
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        if let Ok(mut out_tx) = self.outgoing.lock() {
            *out_tx = Some(tx);
        }

        let relay_url = self.relay_url.clone();
        let state = Arc::clone(&self.state);
        let running = Arc::clone(&self.running);
        let generation = Arc::clone(&self.generation);
        let reconnect_epoch = Arc::clone(&self.reconnect_epoch);
        let _ = thread::Builder::new()
            .name("record-labs-connect-relay".into())
            .spawn(move || {
                run_relay_loop(
                    &relay_url,
                    &secret,
                    &device_id,
                    my_gen,
                    state,
                    running,
                    generation,
                    reconnect_epoch,
                    rx,
                    on_message,
                    on_changed,
                );
            });
    }

    pub fn network_changed(&self) {
        if !self.running.load(Ordering::SeqCst) {
            return;
        }
        let now = now_ms();
        let prev = self.last_forced_reconnect_ms.load(Ordering::SeqCst);
        if now.saturating_sub(prev) < 3_000 {
            return;
        }
        self.last_forced_reconnect_ms.store(now, Ordering::SeqCst);
        self.reconnect_epoch.fetch_add(1, Ordering::SeqCst);
    }

    pub fn stop(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.running.store(false, Ordering::SeqCst);
        if let Ok(mut tx) = self.outgoing.lock() {
            *tx = None;
        }
        if let Ok(mut key) = self.active_key.lock() {
            *key = None;
        }
        if let Ok(mut st) = self.state.lock() {
            st.phase = RelayPhase::Off;
            st.peers.clear();
            st.present_at.clear();
            st.outbox.clear();
        }
    }

    pub fn send(
        &self,
        raw: &str,
        to: Option<&str>,
        important: bool,
        fallback: Option<&str>,
    ) -> bool {
        let secret = match self.secret.lock() {
            Ok(g) => g.clone(),
            Err(_) => None,
        };
        let Some(secret) = secret else {
            return false;
        };

        let mut st = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return false,
        };
        let tx = match self.outgoing.lock() {
            Ok(g) => g.clone(),
            Err(_) => None,
        };

        let push_outbox = |state: &mut RelayState| {
            let now = now_ms();
            state
                .outbox
                .retain(|item| now.saturating_sub(item.at_ms) <= OUTBOX_MAX_AGE_MS);
            state.outbox.push_back(PendingOutbound {
                raw: raw.to_string(),
                to: to.map(ToString::to_string),
                at_ms: now,
            });
            while state.outbox.len() > OUTBOX_MAX {
                state.outbox.pop_front();
            }
        };

        if tx.is_none() || st.phase != RelayPhase::Connected || st.peers.is_empty() {
            if important {
                push_outbox(&mut st);
            }
            return important;
        }
        if let Some(target) = to
            && !st.peers.contains(target)
        {
            let is_present = st.peers.contains(target)
                || st
                    .present_at
                    .get(target)
                    .is_some_and(|at| now_ms().saturating_sub(*at) < LEFT_GRACE_MS);
            if important && is_present {
                push_outbox(&mut st);
            }
            return false;
        }

        let make_frame = |text: &str| -> Option<String> {
            let sealed = seal(&secret, text).ok()?;
            Some(build_send_frame(&sealed, to))
        };
        let frame = make_frame(raw)
            .filter(|f| f.len() <= MAX_FRAME_CHARS || fallback.is_none())
            .or_else(|| fallback.and_then(make_frame));
        let Some(frame) = frame else {
            return false;
        };
        if frame.len() > MAX_FRAME_CHARS * 4 {
            return false;
        }
        let sent = tx.is_some_and(|sender| sender.send(frame).is_ok());
        if !sent && important {
            push_outbox(&mut st);
        }
        sent
    }
}

fn configure_ws_read_timeout(
    stream: &tungstenite::stream::MaybeTlsStream<std::net::TcpStream>,
    timeout: Duration,
) {
    let tcp = match stream {
        tungstenite::stream::MaybeTlsStream::Plain(s) => Some(s),
        tungstenite::stream::MaybeTlsStream::Rustls(s) => Some(s.get_ref()),
        _ => None,
    };
    if let Some(sock) = tcp {
        let _ = sock.set_read_timeout(Some(timeout));
    }
}

fn build_relay_request(relay_url: &str) -> Result<tungstenite::handshake::client::Request, String> {
    use tungstenite::client::IntoClientRequest;
    let mut req = relay_url
        .into_client_request()
        .map_err(|e| format!("invalid relay url: {e}"))?;
    let os = match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "mac",
        "android" => "android",
        "ios" => "ios",
        _ => "windows",
    };
    let ua = format!("RecordLabs/1.0 ({os})");
    if let Ok(val) = ua.parse() {
        req.headers_mut().insert("User-Agent", val);
    }
    Ok(req)
}

#[allow(clippy::too_many_arguments)]
fn run_relay_loop(
    relay_url: &str,
    secret: &str,
    device_id: &str,
    my_gen: u64,
    state: Arc<Mutex<RelayState>>,
    running: Arc<AtomicBool>,
    generation: Arc<AtomicU64>,
    reconnect_epoch: Arc<AtomicU64>,
    rx: std::sync::mpsc::Receiver<String>,
    on_message: RelayMessageCallback,
    on_changed: RelayChangedCallback,
) {
    let room = room_id(secret);
    let mut retry_ms = INITIAL_RETRY_MS;
    let mut seen_reconnect_epoch = reconnect_epoch.load(Ordering::SeqCst);

    'conn: while running.load(Ordering::SeqCst) && generation.load(Ordering::SeqCst) == my_gen {
        if let Ok(mut st) = state.lock() {
            st.phase = RelayPhase::Connecting;
        }
        on_changed();

        let Ok(request) = build_relay_request(relay_url) else {
            if let Ok(mut st) = state.lock() {
                st.phase = RelayPhase::Unreachable;
                st.last_problem = Some("invalid relay address".into());
            }
            on_changed();
            break;
        };

        match tungstenite::connect(request) {
            Ok((mut ws, _)) => {
                configure_ws_read_timeout(ws.get_ref(), Duration::from_millis(150));
                let hello = build_hello_frame(&room, device_id);
                if ws.send(tungstenite::Message::Text(hello.into())).is_err() {
                    thread::sleep(Duration::from_millis(retry_ms));
                    retry_ms = (retry_ms * 2).min(MAX_RETRY_MS);
                    continue 'conn;
                }
                let mut last_ping = now_ms();
                let mut last_rx = now_ms();
                let mut refused = false;
                'ws: while running.load(Ordering::SeqCst)
                    && generation.load(Ordering::SeqCst) == my_gen
                {
                    let cur_epoch = reconnect_epoch.load(Ordering::SeqCst);
                    if cur_epoch != seen_reconnect_epoch {
                        seen_reconnect_epoch = cur_epoch;
                        retry_ms = INITIAL_RETRY_MS;
                        break 'ws;
                    }
                    while let Ok(frame) = rx.try_recv() {
                        if ws.send(tungstenite::Message::Text(frame.into())).is_err() {
                            break 'ws;
                        }
                    }
                    let now = now_ms();
                    if now.saturating_sub(last_ping) >= KEEP_ALIVE_MS {
                        last_ping = now;
                        if ws
                            .send(tungstenite::Message::Text("{\"t\":\"ping\"}".into()))
                            .is_err()
                        {
                            break 'ws;
                        }
                        if let Ok(mut st) = state.lock() {
                            let RelayState {
                                peers, present_at, ..
                            } = &mut *st;
                            present_at.retain(|id, at| {
                                peers.contains(id) || now.saturating_sub(*at) <= 10 * 60_000
                            });
                        }
                    }
                    if now.saturating_sub(last_rx) > SILENT_SOCKET_MS {
                        break 'ws;
                    }
                    match ws.read() {
                        Ok(tungstenite::Message::Text(text)) => {
                            last_rx = now_ms();
                            if let Ok(val) = serde_json::from_str::<Value>(text.as_str()) {
                                match val.get("t").and_then(Value::as_str) {
                                    Some("welcome") => {
                                        let flush_frames: Vec<String> =
                                            if let Ok(mut st) = state.lock() {
                                                st.peers.clear();
                                                if let Some(arr) =
                                                    val.get("peers").and_then(Value::as_array)
                                                {
                                                    for item in arr {
                                                        if let Some(id) = item.as_str() {
                                                            st.peers.insert(id.to_string());
                                                            st.present_at
                                                                .insert(id.to_string(), last_rx);
                                                        }
                                                    }
                                                }
                                                st.phase = RelayPhase::Connected;
                                                st.last_problem = None;
                                                drain_outbox_frames(&mut st, secret, last_rx)
                                            } else {
                                                Vec::new()
                                            };
                                        for frame in flush_frames {
                                            if ws
                                                .send(tungstenite::Message::Text(frame.into()))
                                                .is_err()
                                            {
                                                break 'ws;
                                            }
                                        }
                                        retry_ms = INITIAL_RETRY_MS;
                                        on_changed();
                                    }
                                    Some("joined") => {
                                        if let Some(id) = val.get("device").and_then(Value::as_str)
                                        {
                                            let flush_frames: Vec<String> =
                                                if let Ok(mut st) = state.lock() {
                                                    st.peers.insert(id.to_string());
                                                    st.present_at.insert(id.to_string(), last_rx);
                                                    drain_outbox_frames(&mut st, secret, last_rx)
                                                } else {
                                                    Vec::new()
                                                };
                                            for frame in flush_frames {
                                                if ws
                                                    .send(tungstenite::Message::Text(frame.into()))
                                                    .is_err()
                                                {
                                                    break 'ws;
                                                }
                                            }
                                            on_changed();
                                        }
                                    }
                                    Some("left") => {
                                        if let Some(id) = val.get("device").and_then(Value::as_str)
                                            && let Ok(mut st) = state.lock()
                                        {
                                            st.peers.remove(id);
                                            st.present_at.insert(id.to_string(), last_rx);
                                        }
                                        on_changed();
                                    }
                                    Some("msg") => {
                                        if let (Some(from), Some(data)) = (
                                            val.get("from").and_then(Value::as_str),
                                            val.get("data").and_then(Value::as_str),
                                        ) && let Ok(plain) = open(secret, data)
                                        {
                                            on_message(plain, from.to_string());
                                        }
                                    }
                                    Some("error") => {
                                        let code =
                                            val.get("code").and_then(Value::as_str).unwrap_or("");
                                        if matches!(code, "room_full" | "version" | "full") {
                                            retry_ms = REFUSED_RETRY_MS;
                                            refused = true;
                                        }
                                        if let Ok(mut st) = state.lock() {
                                            st.last_problem = val
                                                .get("message")
                                                .and_then(Value::as_str)
                                                .or(Some(code))
                                                .map(ToString::to_string);
                                        }
                                        on_changed();
                                    }
                                    _ => {}
                                }
                            }
                        }
                        Ok(tungstenite::Message::Close(_)) => break 'ws,
                        Ok(_) => last_rx = now_ms(),
                        Err(tungstenite::Error::Io(ref io_err))
                            if matches!(
                                io_err.kind(),
                                ErrorKind::WouldBlock | ErrorKind::TimedOut
                            ) => {}
                        Err(_) => break 'ws,
                    }
                }
                if !running.load(Ordering::SeqCst) || generation.load(Ordering::SeqCst) != my_gen {
                    let _ = ws.close(None);
                }
                if refused {
                    // Preserve refused delay across backoff step below
                    retry_ms = REFUSED_RETRY_MS;
                }
            }
            Err(e) => {
                if let Ok(mut st) = state.lock() {
                    st.phase = RelayPhase::Unreachable;
                    st.last_problem = Some(e.to_string());
                }
                on_changed();
            }
        }

        if let Ok(mut st) = state.lock() {
            let now = now_ms();
            let old_peers: Vec<String> = st.peers.drain().collect();
            for p in old_peers {
                st.present_at.insert(p, now);
            }
            if st.phase == RelayPhase::Connected {
                st.phase = RelayPhase::Unreachable;
            }
        }
        on_changed();

        if running.load(Ordering::SeqCst) && generation.load(Ordering::SeqCst) == my_gen {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| u64::from(d.subsec_nanos()));
            // +/- 20% deterministic jitter matching KMP ConnectRelay backoff
            let pct = 80 + (nanos % 41);
            let jittered = (retry_ms.saturating_mul(pct)) / 100;
            let mut slept = 0_u64;
            while slept < jittered
                && running.load(Ordering::SeqCst)
                && generation.load(Ordering::SeqCst) == my_gen
            {
                let cur_epoch = reconnect_epoch.load(Ordering::SeqCst);
                if cur_epoch != seen_reconnect_epoch {
                    seen_reconnect_epoch = cur_epoch;
                    retry_ms = INITIAL_RETRY_MS;
                    break;
                }
                let step = (jittered - slept).min(150);
                thread::sleep(Duration::from_millis(step));
                slept += step;
            }
            if retry_ms < REFUSED_RETRY_MS {
                retry_ms = (retry_ms * 2).min(MAX_RETRY_MS);
            }
        }
    }
}

fn drain_outbox_frames(st: &mut RelayState, secret: &str, now: u64) -> Vec<String> {
    let mut frames = Vec::new();
    while let Some(item) = st.outbox.pop_front() {
        if now.saturating_sub(item.at_ms) > OUTBOX_MAX_AGE_MS {
            continue;
        }
        if let Some(ref target) = item.to
            && !st.peers.contains(target)
        {
            continue;
        }
        if let Ok(sealed) = seal(secret, &item.raw) {
            frames.push(build_send_frame(&sealed, item.to.as_deref()));
        }
    }
    frames
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_secret_and_room_id_match_format() {
        let keys = vec!["gaia:12345".into(), "  sync:abc12345||999 ".into()];
        let sec = account_secret(&keys).expect("secret");
        assert_eq!(sec, "abc12345");
        let rid = room_id(&sec);
        assert_eq!(rid.len(), 64);
        assert!(rid.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    }

    #[test]
    fn aes_gcm_seal_and_open_roundtrip_and_rejects_tamper() {
        let secret = "datasync_test_secret";
        let payload = r#"{"v":3,"type":"state","trackId":"abc"}"#;
        let nonce = [7_u8; 12];
        let sealed = seal_with_nonce(secret, payload, nonce).expect("seal");
        assert_eq!(open(secret, &sealed).expect("open"), payload);

        // Wrong secret (fails AAD / key verification)
        assert!(open("different_secret", &sealed).is_err());

        // Flip a ciphertext byte -> AEAD tag fails
        let mut raw = STANDARD.decode(sealed.as_bytes()).expect("b64");
        let last = raw.len() - 1;
        raw[last] ^= 0x01;
        let tampered = STANDARD.encode(&raw);
        assert!(open(secret, &tampered).is_err());
    }

    #[test]
    fn open_handles_uncompressed_aes_gcm_payload_too() {
        let secret = "plain_json_secret";
        let nonce = [3_u8; 12];
        let unbound = UnboundKey::new(&AES_256_GCM, &key_bytes(secret)).expect("key");
        let aead_key = LessSafeKey::new(unbound);
        let aad_str = room_id(secret);
        let mut buf = b"{\"ok\":true}".to_vec();
        aead_key
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad_str.as_bytes()),
                &mut buf,
            )
            .expect("seal");
        let mut combined = nonce.to_vec();
        combined.extend_from_slice(&buf);
        let b64 = STANDARD.encode(&combined);
        assert_eq!(open(secret, &b64).expect("open plain"), "{\"ok\":true}");
    }
}
