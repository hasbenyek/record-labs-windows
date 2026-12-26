//! Record Labs Connect LAN + Relay v3 protocol: account fingerprinting, deterministic device
//! sorting, playback state parsing, conflict-free ownership resolution, UDP multicast/broadcast +
//! persistent TCP links + `/24` subnet scan + encrypted relay fallback, and runtime engine.
//!
//! Ported from `WindowsRecordLabsConnect.kt`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, ErrorKind, Write};
use std::net::{
    IpAddr, Ipv4Addr, Shutdown, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket,
};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use if_addrs::IfAddr;
use rl_core::models::Track;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use socket2::{Domain, Protocol, Socket, Type};

use crate::relay::{ConnectRelayClient, RelayPhase, account_secret};

pub const MULTICAST_GROUP: &str = "239.255.42.99";
pub const UDP_PORT: u16 = 45_922;
pub const TCP_PORT: u16 = 45_923;
pub const PROTOCOL_VERSION: i32 = 3;
pub const RELAY_PORT: i32 = -1;
pub const MAX_UDP_PAYLOAD: usize = 1_200;
pub const LAN_FRESH_MS: i64 = 5_000;
pub const RELAY_PEER_GRACE_MS: i64 = 30_000;
pub const RELAY_QUEUE_EVERY_MS: i64 = 10_000;
pub const RELAY_TRANSFER_RETRY_MS: i64 = 2_000;
pub const OWNER_GRACE_MS: i64 = 15_000;
pub const PEER_GRACE_MS: i64 = 8_000;
pub const SILENT_OWNER_MS: i64 = 4_000;
pub const DUPLICATE_WINDOW_MS: i64 = 20_000;
pub const TAKEOVER_WAIT_MS: i64 = 8_000;
pub const TAKEOVER_LOAD_WAIT_MS: i64 = 20_000;
pub const TAKEOVER_RELOAD_AFTER_MS: i64 = 7_000;
pub const TRANSFER_TIMEOUT_MS: i64 = 12_000;
pub const HANDOFF_ANNOUNCE_MS: i64 = 10_000;
pub const PICK_RETRY_MS: i64 = 1_000;
pub const PICK_RETRIES: i32 = 3;
pub const PICK_GIVE_UP_MS: i64 = 4_500;
pub const PICK_FAST_MS: i64 = 1_200;
pub const LINK_FRESH_MS: i64 = 6_000;
pub const LINK_DEAD_MS: i64 = 25_000;
pub const LINK_WRITE_STALL_MS: i64 = 3_000;
pub const TCP_RETRY_MS: i64 = 10_000;
pub const SCAN_IDLE_FIRST_MS: i64 = 30_000;
pub const SCAN_IDLE_MAX_MS: i64 = 600_000;

const NON_LAN_PREFIXES: &[&str] = &[
    "rmnet", "ccmni", "clat", "v4-", "pdp", "ppp", "tun", "dummy", "ipsec", "radio", "seth",
    "vboxnet", "vmnet", "docker", "br-", "virbr", "zt",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectDevice {
    pub id: String,
    pub name: String,
    pub platform: String,
    pub last_seen_ms: i64,
    pub is_playback_device: bool,
    #[serde(default)]
    pub over_internet: bool,
    #[serde(default)]
    pub standalone: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ConnectDiscoveryStatus {
    pub running: bool,
    pub listener_ready: bool,
    pub account_identity_count: usize,
    pub ipv4_interface_count: usize,
    pub sent_packets: u64,
    pub received_packets: u64,
    pub rejected_account_packets: u64,
    pub last_error: Option<String>,
    pub relay: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectPlaybackState {
    pub owner_id: String,
    pub track: Option<Track>,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub is_playing: bool,
    pub sent_at_ms: i64,
    #[serde(default)]
    pub queue: Vec<Track>,
    #[serde(default)]
    pub queue_index: i32,
    #[serde(default)]
    pub is_ready: bool,
    #[serde(default)]
    pub volume_milli: Option<u16>,
    #[serde(default)]
    pub muted: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerWinsInput {
    pub sender: String,
    pub incoming_term: i64,
    pub claimant_playing: Option<bool>,
    pub handoff: bool,
    pub current_remote: Option<String>,
    pub pending_transfer_target: Option<String>,
    pub owner_term: i64,
    pub remote_last_seen_ms: i64,
    pub local_playing: bool,
    pub local_owner_active: bool,
    pub local_id: String,
    pub now_ms: i64,
}

#[derive(Debug, Clone)]
pub enum ConnectEvent {
    DevicesAndStatusChanged {
        devices: Vec<ConnectDevice>,
        remote_owner_id: Option<String>,
        status: ConnectDiscoveryStatus,
    },
    RemoteState(ConnectPlaybackState),
    Command {
        command: String,
        position_ms: Option<i64>,
        track: Option<Track>,
    },
    LocalOwnership {
        handed_track_id: Option<String>,
        handed_position_ms: Option<i64>,
    },
    TakeoverPrepare(ConnectPlaybackState),
    TransferStalled(String),
    RecapSync {
        sender: String,
        payload_json: String,
    },
    ProfileSync {
        sender: String,
        payload_json: String,
    },
    VolumeSync {
        sender: String,
        volume: f32,
        muted: bool,
    },
}

pub type BluetoothSender = Arc<dyn Fn(&str) + Send + Sync>;
pub type ConnectPlaybackProvider = Arc<dyn Fn() -> Option<ConnectPlaybackState> + Send + Sync>;
pub type ConnectEventCallback = Arc<dyn Fn(ConnectEvent) + Send + Sync>;

/// Computes `hex(SHA-256("record-labs-connect-v2:" + trim(account_key).lowercase()))`.
pub fn account_fingerprint(account_key: &str) -> String {
    let normalized = rl_jvm::trim(account_key).to_lowercase();
    let payload = format!("record-labs-connect-v2:{normalized}");
    let mut hasher = Sha256::new();
    hasher.update(payload.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Stable deterministic sorting of Connect devices: name (trimmed lower), then platform (lower), then id.
pub fn stable_device_order(mut devices: Vec<ConnectDevice>) -> Vec<ConnectDevice> {
    devices.sort_by(|a, b| {
        let name_a = rl_jvm::trim(&a.name).to_lowercase();
        let name_b = rl_jvm::trim(&b.name).to_lowercase();
        name_a
            .cmp(&name_b)
            .then_with(|| a.platform.to_lowercase().cmp(&b.platform.to_lowercase()))
            .then_with(|| a.id.cmp(&b.id))
    });
    devices
}

fn json_str(obj: &Value, key: &str) -> Option<String> {
    match obj.get(key)? {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn json_i64(obj: &Value, key: &str) -> Option<i64> {
    json_str(obj, key).and_then(|s| s.parse::<i64>().ok())
}

fn json_i32(obj: &Value, key: &str) -> Option<i32> {
    json_str(obj, key).and_then(|s| s.parse::<i32>().ok())
}

fn json_bool(obj: &Value, key: &str) -> Option<bool> {
    match json_str(obj, key)?.as_str() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

fn json_f32(obj: &Value, key: &str) -> Option<f32> {
    match obj.get(key)? {
        Value::Number(n) => n.as_f64().map(|v| v as f32).filter(|v| v.is_finite()),
        Value::String(s) => s.trim().parse::<f32>().ok().filter(|v| v.is_finite()),
        _ => None,
    }
}

fn parse_track_fields(obj: &Value) -> Option<Track> {
    let id = json_str(obj, "trackId").unwrap_or_default();
    if rl_jvm::is_blank(&id) {
        return None;
    }
    Some(Track {
        id,
        title: json_str(obj, "title").unwrap_or_default(),
        artist: json_str(obj, "artist").unwrap_or_default(),
        album: json_str(obj, "album").unwrap_or_default(),
        streams: String::new(),
        artwork_url: json_str(obj, "artwork").filter(|s| !rl_jvm::is_blank(s)),
        duration_ms: json_i64(obj, "durationMs").unwrap_or(0),
        explicit: false,
        music_video_type: json_str(obj, "videoType").filter(|s| !rl_jvm::is_blank(s)),
        is_official: json_bool(obj, "official").unwrap_or(false),
        local_path: None,
    })
}

fn insert_track_fields(
    obj: &mut serde_json::Map<String, Value>,
    track: &Track,
    dur_override: Option<i64>,
) {
    obj.insert("trackId".into(), Value::String(track.id.clone()));
    obj.insert("title".into(), Value::String(track.title.clone()));
    obj.insert("artist".into(), Value::String(track.artist.clone()));
    obj.insert("album".into(), Value::String(track.album.clone()));
    obj.insert(
        "artwork".into(),
        Value::String(track.artwork_url.clone().unwrap_or_default()),
    );
    if let Some(ref vt) = track.music_video_type
        && !rl_jvm::is_blank(vt)
    {
        obj.insert("videoType".into(), Value::String(vt.clone()));
    }
    if track.is_official {
        obj.insert("official".into(), Value::Bool(true));
    }
    obj.insert(
        "durationMs".into(),
        Value::Number(dur_override.unwrap_or(track.duration_ms).into()),
    );
}

/// Parses an incoming `"state"` or `"prepare_takeover"` JSON object into `ConnectPlaybackState`.
pub fn parse_playback_state(value: &Value, sender: &str, now_ms: i64) -> ConnectPlaybackState {
    let track = parse_track_fields(value);
    let queue: Vec<Track> = value
        .get("queue")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(parse_track_fields).collect())
        .unwrap_or_default();

    let volume_milli =
        json_f32(value, "volume").map(|v| (v.clamp(0.0, 1.0) * 1000.0).round() as u16);
    let muted = json_bool(value, "muted");

    ConnectPlaybackState {
        owner_id: sender.to_string(),
        track,
        position_ms: json_i64(value, "positionMs").unwrap_or(0),
        duration_ms: json_i64(value, "durationMs").unwrap_or(0),
        is_playing: json_bool(value, "playing").unwrap_or(false),
        sent_at_ms: json_i64(value, "sentAt").unwrap_or(now_ms),
        queue,
        queue_index: json_i32(value, "queueIndex").unwrap_or(0),
        is_ready: false,
        volume_milli,
        muted,
    }
}

/// Evaluates whether an incoming `sender` claim/state takes playback ownership, matching `WindowsRecordLabsConnect.ownerWins`.
pub fn owner_wins(input: &OwnerWinsInput) -> bool {
    if input.current_remote.as_deref() == Some(input.sender.as_str()) {
        return true;
    }
    if input.pending_transfer_target.as_deref() == Some(input.sender.as_str()) {
        return input.incoming_term >= input.owner_term;
    }
    if input.handoff && input.incoming_term > input.owner_term {
        return true;
    }
    if input.current_remote.is_some() {
        let claim_is_real = input.claimant_playing == Some(true)
            || (input.claimant_playing.is_none() && input.incoming_term > input.owner_term);
        if input.now_ms - input.remote_last_seen_ms > SILENT_OWNER_MS && claim_is_real {
            return true;
        }
    }
    if input.current_remote.is_none() && input.local_playing {
        return false;
    }
    if input.current_remote.is_none() && !input.local_owner_active {
        return true;
    }
    let current_owner = input
        .current_remote
        .as_deref()
        .unwrap_or(input.local_id.as_str());
    input.incoming_term > input.owner_term
        || (input.incoming_term == input.owner_term && input.sender.as_str() > current_owner)
}

/// Computes the duplicate packet key matching Kotlin `"${raw.length}:${raw.hashCode()}:${raw.takeLast(48)}"`.
pub fn packet_dedup_key(raw: &str) -> String {
    let units: Vec<u16> = raw.encode_utf16().collect();
    let tail_start = units.len().saturating_sub(48);
    let tail = String::from_utf16_lossy(&units[tail_start..]);
    let hash = rl_jvm::java_string_hash_code(raw);
    format!("{}:{}:{}", units.len(), hash, tail)
}

/// Builds a Connect JSON v3 heartbeat/state or hello payload string.
#[allow(clippy::too_many_arguments)]
pub fn build_state_payload(
    account_fingerprints: &[String],
    device_id: &str,
    name: &str,
    platform: &str,
    os: &str,
    hears: &[String],
    owner_term: i64,
    handoff: bool,
    state: Option<&ConnectPlaybackState>,
    include_queue: bool,
    sent_at_ms: i64,
) -> String {
    let mut sorted_accounts = account_fingerprints.to_vec();
    sorted_accounts.sort();
    let local_owns = state.and_then(|s| s.track.as_ref()).is_some();

    let mut obj = serde_json::Map::new();
    obj.insert("v".into(), Value::Number(PROTOCOL_VERSION.into()));
    obj.insert(
        "type".into(),
        Value::String(if local_owns { "state" } else { "hello" }.into()),
    );
    obj.insert(
        "account".into(),
        Value::String(account_fingerprints.first().cloned().unwrap_or_default()),
    );
    obj.insert(
        "accounts".into(),
        Value::Array(sorted_accounts.into_iter().map(Value::String).collect()),
    );
    obj.insert("device".into(), Value::String(device_id.into()));
    obj.insert("sentAt".into(), Value::Number(sent_at_ms.into()));
    obj.insert(
        "hears".into(),
        Value::Array(hears.iter().cloned().map(Value::String).collect()),
    );
    obj.insert("name".into(), Value::String(name.into()));
    obj.insert("platform".into(), Value::String(platform.into()));
    obj.insert("os".into(), Value::String(os.into()));

    if let Some(st) = state
        && let Some(ref track) = st.track
    {
        obj.insert("owner".into(), Value::String(device_id.into()));
        obj.insert("ownerTerm".into(), Value::Number(owner_term.into()));
        if handoff {
            obj.insert("handoff".into(), Value::Bool(true));
        }
        insert_track_fields(&mut obj, track, None);
        obj.insert("positionMs".into(), Value::Number(st.position_ms.into()));
        obj.insert("durationMs".into(), Value::Number(st.duration_ms.into()));
        obj.insert("playing".into(), Value::Bool(st.is_playing));
        if let Some(milli) = st.volume_milli {
            let clamped = f64::from(milli.min(1000)) / 1000.0;
            if let Some(num) = serde_json::Number::from_f64(clamped) {
                obj.insert("volume".into(), Value::Number(num));
            }
        }
        if let Some(muted) = st.muted {
            obj.insert("muted".into(), Value::Bool(muted));
        }
        if include_queue {
            obj.insert("queueIndex".into(), Value::Number(st.queue_index.into()));
            let q_vals: Vec<Value> = st
                .queue
                .iter()
                .take(100)
                .map(|item| {
                    let mut item_obj = serde_json::Map::new();
                    let dur = if item.id == track.id {
                        st.duration_ms
                    } else {
                        item.duration_ms
                    };
                    insert_track_fields(&mut item_obj, item, Some(dur));
                    Value::Object(item_obj)
                })
                .collect();
            obj.insert("queue".into(), Value::Array(q_vals));
        }
    }

    Value::Object(obj).to_string()
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn default_os_name() -> &'static str {
    match std::env::consts::OS {
        "linux" => "linux",
        "macos" => "mac",
        "android" => "android",
        "ios" => "ios",
        _ => "windows",
    }
}

#[derive(Debug, Clone)]
struct Ipv4NetInfo {
    name: String,
    ip: Ipv4Addr,
    broadcast: Option<Ipv4Addr>,
}

fn ipv4_networks() -> Vec<Ipv4NetInfo> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for iface in ifaces {
        if iface.is_loopback() {
            continue;
        }
        let low = iface.name.to_lowercase();
        if NON_LAN_PREFIXES.iter().any(|p| low.starts_with(p)) {
            continue;
        }
        if let IfAddr::V4(v4) = iface.addr {
            out.push(Ipv4NetInfo {
                name: iface.name,
                ip: v4.ip,
                broadcast: v4.broadcast,
            });
        }
    }
    out
}

fn network_signature(nets: &[Ipv4NetInfo]) -> String {
    let mut items: Vec<String> = nets
        .iter()
        .map(|n| format!("{}/{}", n.name, n.ip))
        .collect();
    items.sort();
    items.join(",")
}

fn is_own_address(addr: IpAddr, nets: &[Ipv4NetInfo]) -> bool {
    if addr.is_loopback() || addr.is_unspecified() {
        return true;
    }
    match addr {
        IpAddr::V4(v4) => nets.iter().any(|n| n.ip == v4),
        IpAddr::V6(_) => false,
    }
}

#[derive(Clone)]
struct HandedPosition {
    track_id: String,
    position_ms: i64,
    is_playing: bool,
    received_at: i64,
}

enum EngineMsg {
    Packet {
        raw: String,
        source_ip: Option<IpAddr>,
        source_port: i32,
        via_link_id: Option<u64>,
    },
    InboundTcp(TcpStream),
    Tick,
    NotifyPlayerReady,
    TakePlaybackOwnership {
        requested_term: Option<i64>,
        handoff: bool,
    },
    ClaimLocalPlay,
    SelectPlaybackDevice {
        device_id: String,
        reply: mpsc::Sender<bool>,
    },
    SendCommand {
        command: String,
        position_ms: Option<i64>,
        reply: mpsc::Sender<bool>,
    },
    SendPlayTrack {
        track: Track,
        reply: mpsc::Sender<bool>,
    },
    SendQueueNext {
        track: Track,
        reply: mpsc::Sender<bool>,
    },
    SendPlayQueueIndex {
        index: usize,
        reply: mpsc::Sender<bool>,
    },
    SendQueueMove {
        track_id: String,
        to_index: usize,
        reply: mpsc::Sender<bool>,
    },
    SendTrackReady {
        owner_id: String,
        track_id: String,
    },
    SendRecapSync {
        target: Option<String>,
        payload_json: String,
    },
    SendProfileSync {
        target: Option<String>,
        payload_json: String,
    },
    SendVolume {
        volume: f32,
        muted: bool,
    },
    ConnectTcpPeer(SocketAddr),
    TriggerRefresh,
    RelayChanged,
    SetStandaloneMode(bool),
    Stop,
}

struct TcpLink {
    id: u64,
    peer_id: Mutex<Option<String>>,
    remote_ip: Option<IpAddr>,
    last_rx_at: AtomicI64,
    write_started_at: AtomicI64,
    closed: AtomicBool,
    tx: Mutex<Option<mpsc::Sender<String>>>,
    stream: TcpStream,
}

impl TcpLink {
    fn spawn(
        id: u64,
        stream: TcpStream,
        known_peer: Option<String>,
        local_id: String,
        engine_tx: mpsc::Sender<EngineMsg>,
        running: Arc<AtomicBool>,
    ) -> Arc<Self> {
        let remote_ip = stream.peer_addr().ok().map(|a| a.ip());
        let (wtx, wrx) = mpsc::channel::<String>();
        let link = Arc::new(Self {
            id,
            peer_id: Mutex::new(known_peer),
            remote_ip,
            last_rx_at: AtomicI64::new(now_ms()),
            write_started_at: AtomicI64::new(0),
            closed: AtomicBool::new(false),
            tx: Mutex::new(Some(wtx)),
            stream,
        });

        let r_link = Arc::clone(&link);
        let r_running = Arc::clone(&running);
        let r_engine = engine_tx.clone();
        let _ = thread::Builder::new()
            .name("record-labs-connect-link-rx".into())
            .spawn(move || {
                if let Ok(read_sock) = r_link.stream.try_clone() {
                    let _ = read_sock.set_read_timeout(Some(Duration::from_millis(500)));
                    let mut reader = BufReader::new(read_sock);
                    let mut line = String::new();
                    while r_running.load(Ordering::SeqCst) && !r_link.closed.load(Ordering::SeqCst)
                    {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) => break,
                            Ok(_) => {
                                let trimmed = line.trim();
                                if trimmed.is_empty() {
                                    continue;
                                }
                                let candidate_id = serde_json::from_str::<Value>(trimmed)
                                    .ok()
                                    .and_then(|v| json_str(&v, "device"));
                                if candidate_id.as_deref() == Some(local_id.as_str()) {
                                    break;
                                }
                                let matches_known = r_link
                                    .peer_id
                                    .lock()
                                    .ok()
                                    .and_then(|g| g.clone())
                                    .is_none_or(|p| {
                                        candidate_id
                                            .as_deref()
                                            .is_none_or(|c| c.is_empty() || c == p)
                                    });
                                if matches_known {
                                    r_link.last_rx_at.store(now_ms(), Ordering::SeqCst);
                                }
                                if r_engine
                                    .send(EngineMsg::Packet {
                                        raw: trimmed.to_string(),
                                        source_ip: r_link.remote_ip,
                                        source_port: TCP_PORT as i32,
                                        via_link_id: Some(r_link.id),
                                    })
                                    .is_err()
                                {
                                    break;
                                }
                            }
                            Err(ref e)
                                if matches!(
                                    e.kind(),
                                    ErrorKind::WouldBlock | ErrorKind::TimedOut
                                ) =>
                            {
                                continue;
                            }
                            Err(_) => break,
                        }
                    }
                }
                r_link.close();
            });

        let w_link = Arc::clone(&link);
        let w_running = running;
        let _ = thread::Builder::new()
            .name("record-labs-connect-link-tx".into())
            .spawn(move || {
                if let Ok(mut write_sock) = w_link.stream.try_clone() {
                    while let Ok(payload) = wrx.recv() {
                        if !w_running.load(Ordering::SeqCst) || w_link.closed.load(Ordering::SeqCst)
                        {
                            break;
                        }
                        w_link.write_started_at.store(now_ms(), Ordering::SeqCst);
                        let res = write_sock
                            .write_all(payload.as_bytes())
                            .and_then(|()| write_sock.write_all(b"\n"))
                            .and_then(|()| write_sock.flush());
                        w_link.write_started_at.store(0, Ordering::SeqCst);
                        if res.is_err() {
                            break;
                        }
                    }
                }
                w_link.close();
            });

        link
    }

    fn peer(&self) -> Option<String> {
        self.peer_id.lock().ok().and_then(|g| g.clone())
    }

    fn set_peer(&self, id: String) {
        if let Ok(mut g) = self.peer_id.lock() {
            *g = Some(id);
        }
    }

    fn send(&self, payload: String) -> bool {
        if self.closed.load(Ordering::SeqCst) {
            return false;
        }
        let Ok(guard) = self.tx.lock() else {
            return false;
        };
        guard.as_ref().is_some_and(|tx| tx.send(payload).is_ok())
    }

    fn close(&self) {
        if self.closed.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Ok(mut g) = self.tx.lock() {
            *g = None;
        }
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

fn bind_udp_listener(udp_port: u16, nets: &[Ipv4NetInfo]) -> Result<UdpSocket, String> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))
        .map_err(|e| format!("UDP socket creation failed: {e}"))?;
    sock.set_reuse_address(true)
        .map_err(|e| format!("UDP reuseAddress failed: {e}"))?;
    #[cfg(unix)]
    {
        let _ = sock.set_reuse_port(true);
    }
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, udp_port));
    sock.bind(&addr.into())
        .map_err(|e| format!("UDP bind :{udp_port} failed: {e}"))?;
    let std_sock: UdpSocket = sock.into();
    let _ = std_sock.set_multicast_ttl_v4(1);
    let _ = std_sock.set_multicast_loop_v4(true);
    let _ = std_sock.set_read_timeout(Some(Duration::from_millis(250)));
    if let Ok(group) = MULTICAST_GROUP.parse::<Ipv4Addr>() {
        for net in nets {
            let _ = std_sock.join_multicast_v4(&group, &net.ip);
        }
        let _ = std_sock.join_multicast_v4(&group, &Ipv4Addr::UNSPECIFIED);
    }
    Ok(std_sock)
}

fn create_outbound_udp() -> Option<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).ok()?;
    let _ = sock.set_reuse_address(true);
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0));
    sock.bind(&addr.into()).ok()?;
    let std_sock: UdpSocket = sock.into();
    let _ = std_sock.set_multicast_ttl_v4(1);
    let _ = std_sock.set_multicast_loop_v4(true);
    let _ = std_sock.set_broadcast(true);
    let _ = std_sock.set_read_timeout(Some(Duration::from_millis(250)));
    Some(std_sock)
}

fn bind_tcp_listener(tcp_port: u16) -> Result<(TcpListener, u16), String> {
    let try_bind = |port: u16| -> Result<TcpListener, std::io::Error> {
        let sock = Socket::new(Domain::IPV4, Type::STREAM, Some(Protocol::TCP))?;
        #[cfg(unix)]
        {
            let _ = sock.set_reuse_address(true);
        }
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, port));
        sock.bind(&addr.into())?;
        sock.listen(32)?;
        Ok(sock.into())
    };
    if tcp_port == 0 {
        let l = try_bind(0).map_err(|e| format!("TCP bind failed: {e}"))?;
        let p = l.local_addr().map_or(0, |a| a.port());
        return Ok((l, p));
    }
    for attempt in 0..2 {
        match try_bind(tcp_port) {
            Ok(listener) => return Ok((listener, tcp_port)),
            Err(err) => {
                if attempt == 0 && err.kind() == ErrorKind::AddrInUse {
                    // Quick restart wait, else fall back to ephemeral port for KMP coexistence.
                    thread::sleep(Duration::from_millis(120));
                    continue;
                }
                if let Ok(fallback) = try_bind(0) {
                    let p = fallback.local_addr().map_or(0, |a| a.port());
                    return Ok((fallback, p));
                }
                return Err(format!("Connect TCP listener failed: {err}"));
            }
        }
    }
    Err("Connect TCP listener failed".into())
}

struct EngineCore {
    local_id: String,
    device_name: String,
    local_platform: String,
    local_os: String,
    udp_port: u16,
    tcp_port: u16,
    enable_subnet_scan: bool,
    bound_tcp_port: u16,
    running: Arc<AtomicBool>,
    account_fingerprints: HashSet<String>,
    relay: Arc<ConnectRelayClient>,
    relay_secret_missing: bool,
    relay_only: bool,
    standalone_mode: bool,
    playback_provider: ConnectPlaybackProvider,
    event_cb: ConnectEventCallback,
    bluetooth_sender: Arc<Mutex<Option<BluetoothSender>>>,
    devices_shared: Arc<Mutex<HashMap<String, ConnectDevice>>>,
    status_shared: Arc<Mutex<ConnectDiscoveryStatus>>,
    remote_owner_shared: Arc<Mutex<Option<String>>>,

    seen: HashMap<String, ConnectDevice>,
    peer_endpoints: HashMap<String, SocketAddrV4>,
    peer_observed_endpoints: HashMap<String, SocketAddrV4>,
    recent_packets: VecDeque<(String, i64)>,
    recent_packet_keys: HashSet<String>,
    lan_heard_at: HashMap<String, i64>,
    hears_report_at: HashMap<String, i64>,
    hears_us_at: HashMap<String, i64>,

    next_link_id: u64,
    tcp_links: HashMap<u64, Arc<TcpLink>>,
    tcp_connecting: Arc<Mutex<HashSet<String>>>,
    tcp_last_attempt: HashMap<String, i64>,
    last_loopback_probe_at: i64,

    owner_term: i64,
    highest_seen_term: i64,
    local_owner_active: bool,
    remote_owner_id: Option<String>,
    pending_takeover_term: Option<i64>,
    pending_takeover_since: i64,
    pending_takeover_from: Option<String>,
    pending_takeover_track_id: Option<String>,
    pending_takeover_reload: Option<ConnectPlaybackState>,
    pending_takeover_reload_at: i64,
    last_owner_track_id: Option<String>,
    pending_transfer_target: Option<String>,
    pending_transfer_since: i64,
    transfer_stall_reported: bool,
    last_offered_term: i64,
    pending_transfer_request: Option<(String, String)>,
    pending_transfer_sent_at: i64,
    picked_here_from: Option<String>,
    picked_here_since: i64,
    picked_here_attempts: i32,
    handoff_until: i64,
    handed_position: Option<HandedPosition>,

    last_relay_queue_at: i64,
    last_relay_queue_sig: i64,
    sent_packets: u64,
    received_packets: u64,
    rejected_account_packets: u64,
    next_volume_seq: u64,
    listener_ready: bool,
    last_error: Option<String>,

    nets: Vec<Ipv4NetInfo>,
    last_network_sig: String,
    outbound_udp: Option<UdpSocket>,
    outbound_udp_gen: Arc<AtomicU64>,
    udp_listener: Option<Arc<UdpSocket>>,
    idle_scan_count: u32,
    next_idle_scan_at: i64,
    scan_probes_left: Arc<AtomicUsize>,
    last_emitted_sig: String,
    engine_tx: mpsc::Sender<EngineMsg>,
}

impl EngineCore {
    fn sorted_accounts(&self) -> Vec<String> {
        let mut out: Vec<String> = self.account_fingerprints.iter().cloned().collect();
        out.sort();
        out
    }

    fn recent_hears(&self, now: i64) -> Vec<String> {
        self.lan_heard_at
            .iter()
            .filter_map(|(k, v)| {
                if now - *v <= LAN_FRESH_MS {
                    Some(k.clone())
                } else {
                    None
                }
            })
            .collect()
    }

    fn base_envelope(&self, msg_type: &str, now: i64) -> serde_json::Map<String, Value> {
        let accounts = self.sorted_accounts();
        let mut obj = serde_json::Map::new();
        obj.insert("v".into(), Value::Number(PROTOCOL_VERSION.into()));
        obj.insert("type".into(), Value::String(msg_type.into()));
        obj.insert(
            "account".into(),
            Value::String(accounts.first().cloned().unwrap_or_default()),
        );
        obj.insert(
            "accounts".into(),
            Value::Array(accounts.into_iter().map(Value::String).collect()),
        );
        obj.insert("device".into(), Value::String(self.local_id.clone()));
        obj.insert("sentAt".into(), Value::Number(now.into()));
        obj.insert(
            "hears".into(),
            Value::Array(
                self.recent_hears(now)
                    .into_iter()
                    .map(Value::String)
                    .collect(),
            ),
        );
        obj
    }

    fn hello_payload(&self) -> String {
        let mut obj = self.base_envelope("hello", now_ms());
        obj.insert("name".into(), Value::String(self.device_name.clone()));
        obj.insert(
            "platform".into(),
            Value::String(self.local_platform.clone()),
        );
        obj.insert("os".into(), Value::String(self.local_os.clone()));
        if self.standalone_mode {
            obj.insert("standalone".into(), Value::Bool(true));
        }
        Value::Object(obj).to_string()
    }

    fn relay_status(&self) -> String {
        match self.relay.phase() {
            RelayPhase::Off => {
                if self.relay_secret_missing {
                    "off (account id not known yet)".into()
                } else {
                    "off".into()
                }
            }
            RelayPhase::Connecting => "connecting".into(),
            RelayPhase::Connected => format!("connected ({})", self.relay.peers().len()),
            RelayPhase::Unreachable => format!(
                "unreachable: {}",
                self.relay
                    .last_problem()
                    .unwrap_or_default()
                    .chars()
                    .take(60)
                    .collect::<String>()
            ),
        }
    }

    fn build_status(&self) -> ConnectDiscoveryStatus {
        ConnectDiscoveryStatus {
            running: self.running.load(Ordering::SeqCst),
            listener_ready: self.listener_ready,
            account_identity_count: self.account_fingerprints.len(),
            ipv4_interface_count: self.nets.len(),
            sent_packets: self.sent_packets,
            received_packets: self.received_packets,
            rejected_account_packets: self.rejected_account_packets,
            last_error: self.last_error.clone(),
            relay: self.relay_status(),
        }
    }

    fn publish_shared_state(&mut self, force_event: bool) {
        if let Ok(mut d) = self.devices_shared.lock() {
            *d = self.seen.clone();
        }
        let status = self.build_status();
        if let Ok(mut s) = self.status_shared.lock() {
            *s = status.clone();
        }
        if let Ok(mut ro) = self.remote_owner_shared.lock() {
            *ro = self.remote_owner_id.clone();
        }
        let devices = stable_device_order(self.seen.values().cloned().collect());
        let sig = serde_json::json!({
            "devices": &devices,
            "remote": &self.remote_owner_id,
            "status": &status,
        })
        .to_string();
        if force_event || sig != self.last_emitted_sig {
            self.last_emitted_sig = sig;
            (self.event_cb)(ConnectEvent::DevicesAndStatusChanged {
                devices,
                remote_owner_id: self.remote_owner_id.clone(),
                status,
            });
        }
    }

    fn spawn_outbound_rx(&mut self) {
        self.outbound_udp_gen.fetch_add(1, Ordering::SeqCst);
        let Some(ref sock) = self.outbound_udp else {
            return;
        };
        let Ok(cloned) = sock.try_clone() else {
            return;
        };
        let gen_id = self.outbound_udp_gen.load(Ordering::SeqCst);
        let gen_ref = Arc::clone(&self.outbound_udp_gen);
        let running = Arc::clone(&self.running);
        let tx = self.engine_tx.clone();
        let _ = thread::Builder::new()
            .name("record-labs-connect-udp-ret".into())
            .spawn(move || {
                let mut buf = [0_u8; 65_535];
                while running.load(Ordering::SeqCst) && gen_ref.load(Ordering::SeqCst) == gen_id {
                    match cloned.recv_from(&mut buf) {
                        Ok((len, src)) => {
                            if let Ok(text) = std::str::from_utf8(&buf[..len]) {
                                let _ = tx.send(EngineMsg::Packet {
                                    raw: text.to_string(),
                                    source_ip: Some(src.ip()),
                                    source_port: src.port() as i32,
                                    via_link_id: None,
                                });
                            }
                        }
                        Err(ref e)
                            if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                        {
                            continue;
                        }
                        Err(_) => {
                            if running.load(Ordering::SeqCst) {
                                thread::sleep(Duration::from_millis(80));
                            }
                        }
                    }
                }
            });
    }

    fn refresh_networks(&mut self) {
        self.nets = ipv4_networks();
        if let Some(ref listener) = self.udp_listener
            && let Ok(group) = MULTICAST_GROUP.parse::<Ipv4Addr>()
        {
            for net in &self.nets {
                let _ = listener.leave_multicast_v4(&group, &net.ip);
                let _ = listener.join_multicast_v4(&group, &net.ip);
            }
        }
        self.outbound_udp = create_outbound_udp();
        self.spawn_outbound_rx();
    }

    fn send_udp_bytes(&mut self, bytes: &[u8]) {
        if self.outbound_udp.is_none() {
            self.outbound_udp = create_outbound_udp();
            self.spawn_outbound_rx();
        }
        let Some(ref sock) = self.outbound_udp else {
            return;
        };
        let mut sent = 0_u64;
        if sock
            .send_to(bytes, SocketAddrV4::new(Ipv4Addr::BROADCAST, self.udp_port))
            .is_ok()
        {
            sent += 1;
        }
        if let Ok(group) = MULTICAST_GROUP.parse::<Ipv4Addr>() {
            if self.nets.is_empty() {
                if sock
                    .send_to(bytes, SocketAddrV4::new(group, self.udp_port))
                    .is_ok()
                {
                    sent += 1;
                }
            } else {
                for net in &self.nets {
                    if sock
                        .send_to(bytes, SocketAddrV4::new(group, self.udp_port))
                        .is_ok()
                    {
                        sent += 1;
                    }
                    if let Some(bcast) = net.broadcast
                        && sock
                            .send_to(bytes, SocketAddrV4::new(bcast, self.udp_port))
                            .is_ok()
                    {
                        sent += 1;
                    }
                }
            }
        }
        // Explicitly send to loopback when listening on default port or fallback port so
        // same-machine Rust <-> KMP discovery always receives datagrams regardless of NIC state.
        let loopback = Ipv4Addr::LOCALHOST;
        if sock
            .send_to(bytes, SocketAddrV4::new(loopback, self.udp_port))
            .is_ok()
        {
            sent += 1;
        }
        let mut targets: Vec<SocketAddrV4> = self
            .peer_endpoints
            .values()
            .chain(self.peer_observed_endpoints.values())
            .copied()
            .collect();
        targets.sort();
        targets.dedup();
        for ep in targets {
            if sock.send_to(bytes, ep).is_ok() {
                sent += 1;
            }
        }
        self.sent_packets += sent;
    }

    fn hears_this_device(&self, peer: &str, now: i64) -> bool {
        let Some(&reported) = self.hears_report_at.get(peer) else {
            return true;
        };
        if now - reported > LAN_FRESH_MS * 3 {
            return true;
        }
        now - self.hears_us_at.get(peer).copied().unwrap_or(0) <= LAN_FRESH_MS * 2
    }

    fn relay_if_needed(&self, payload: &str, important: bool, fallback: &str) {
        let now = now_ms();
        let short = (fallback != payload).then_some(fallback);
        let relay_peers = self.relay.peers();
        let should_relay = self.relay.connected()
            && ((important && !relay_peers.is_empty())
                || relay_peers.iter().any(|p| {
                    now - self.lan_heard_at.get(p).copied().unwrap_or(0) > LAN_FRESH_MS
                        || !self.hears_this_device(p, now)
                }));
        if should_relay {
            self.relay.send(payload, None, important, short);
            return;
        }
        if important && self.seen.values().any(|d| d.over_internet) {
            self.relay.send(payload, None, true, short);
        }
    }

    fn send_all(&mut self, payload: &str, udp_payload: &str, relay_payload: &str, heartbeat: bool) {
        if !self.running.load(Ordering::SeqCst) {
            return;
        }
        if self.relay_only {
            let short = (udp_payload != relay_payload).then_some(udp_payload);
            self.relay.send(relay_payload, None, !heartbeat, short);
            return;
        }
        let links: Vec<(u64, Arc<TcpLink>)> = self
            .tcp_links
            .iter()
            .map(|(id, l)| (*id, Arc::clone(l)))
            .collect();
        for (id, link) in links {
            if !link.send(payload.to_string()) {
                link.close();
                self.tcp_links.remove(&id);
            }
        }
        self.relay_if_needed(relay_payload, !heartbeat, udp_payload);
        if let Ok(guard) = self.bluetooth_sender.lock()
            && let Some(ref bt) = *guard
        {
            bt(udp_payload);
        }
        self.send_udp_bytes(udp_payload.as_bytes());
    }

    fn send_to(&mut self, target: &str, payload: &str, udp_payload: &str) {
        if !self.running.load(Ordering::SeqCst) {
            return;
        }
        if self.relay_only {
            self.send_all(payload, udp_payload, payload, false);
            return;
        }
        let now = now_ms();
        let best = self
            .tcp_links
            .values()
            .filter(|l| {
                !l.closed.load(Ordering::SeqCst)
                    && l.peer().as_deref() == Some(target)
                    && now - l.last_rx_at.load(Ordering::SeqCst) <= LINK_FRESH_MS
            })
            .max_by_key(|l| l.last_rx_at.load(Ordering::SeqCst))
            .cloned();
        if let Some(link) = best
            && link.send(payload.to_string())
        {
            return;
        }
        self.send_all(payload, udp_payload, payload, false);
    }

    fn send_ownership_claim(&mut self, handoff: bool) {
        let mut obj = self.base_envelope("ownership", now_ms());
        obj.insert("owner".into(), Value::String(self.local_id.clone()));
        obj.insert("ownerTerm".into(), Value::Number(self.owner_term.into()));
        if handoff {
            obj.insert("handoff".into(), Value::Bool(true));
        }
        let text = Value::Object(obj).to_string();
        self.send_all(&text, &text, &text, false);
    }

    fn request_transfer_from(&mut self, current_owner: &str, target_output: &str) {
        let mut obj = self.base_envelope("command", now_ms());
        obj.insert("target".into(), Value::String(current_owner.into()));
        obj.insert("command".into(), Value::String("transfer_playback".into()));
        obj.insert("outputDevice".into(), Value::String(target_output.into()));
        let text = Value::Object(obj).to_string();
        self.send_to(current_owner, &text, &text);
    }

    fn take_playback_ownership(&mut self, requested_term: Option<i64>, handoff: bool) {
        if self.standalone_mode {
            return;
        }
        self.owner_term = requested_term
            .unwrap_or(0)
            .max(self.owner_term + 1)
            .max(self.highest_seen_term + 1);
        self.picked_here_from = None;
        if handoff {
            self.handoff_until = now_ms() + HANDOFF_ANNOUNCE_MS;
        }
        self.remote_owner_id = None;
        self.local_owner_active = true;
        self.pending_takeover_term = None;
        self.pending_transfer_target = None;
        self.send_ownership_claim(handoff);
        self.announce_now();
    }

    fn take_requested_ownership(&mut self, requested_term: Option<i64>) {
        self.pending_takeover_term = None;
        self.pending_takeover_track_id = None;
        self.take_playback_ownership(requested_term, true);
        let now = now_ms();
        let handed = self
            .handed_position
            .take()
            .filter(|h| now - h.received_at < 30_000);
        let estimate = handed.as_ref().map(|h| {
            if h.is_playing {
                h.position_ms + (now - h.received_at)
            } else {
                h.position_ms
            }
        });
        (self.event_cb)(ConnectEvent::LocalOwnership {
            handed_track_id: handed.map(|h| h.track_id),
            handed_position_ms: estimate,
        });
    }

    fn complete_pending_takeover(&mut self, force: bool) {
        let Some(term) = self.pending_takeover_term else {
            return;
        };
        if let Some(ref from) = self.pending_takeover_from
            && let Some(ref current) = self.remote_owner_id
            && current != from
        {
            self.pending_takeover_term = None;
            return;
        }
        let local = (self.playback_provider)();
        let on_expected = self.pending_takeover_track_id.as_ref().is_none_or(|exp| {
            local
                .as_ref()
                .and_then(|s| s.track.as_ref())
                .is_some_and(|t| &t.id == exp)
        });
        let is_ready = local.as_ref().is_some_and(|s| s.is_ready);
        if !force && (!is_ready || !on_expected) {
            return;
        }
        self.pending_takeover_term = None;
        self.pending_takeover_track_id = None;
        self.take_requested_ownership(Some(term));
    }

    fn request_takeover(
        &mut self,
        requested_term: Option<i64>,
        from: &str,
        expected_track_id: Option<String>,
    ) {
        if let Some(ref cur) = self.remote_owner_id.clone()
            && cur != from
        {
            self.request_transfer_from(cur, &self.local_id.clone());
            return;
        }
        let ready = (self.playback_provider)().is_some_and(|s| s.is_ready);
        if expected_track_id.is_none() && ready {
            self.take_requested_ownership(requested_term);
        } else {
            self.pending_takeover_term = Some(requested_term.unwrap_or(self.owner_term + 1));
            self.pending_takeover_since = now_ms();
            self.pending_takeover_from = Some(from.to_string());
            self.pending_takeover_track_id = expected_track_id;
        }
    }

    fn hand_over_to(&mut self, device_id: &str) -> bool {
        let requested_term = self.owner_term.max(self.last_offered_term) + 1;
        self.last_offered_term = requested_term;
        self.pending_transfer_target = Some(device_id.to_string());
        self.pending_transfer_since = now_ms();
        self.transfer_stall_reported = false;

        let state = (self.playback_provider)();
        let now = now_ms();
        let make_cmd = |include_queue: bool| -> String {
            let mut obj = self.base_envelope("command", now);
            obj.insert("target".into(), Value::String(device_id.into()));
            obj.insert("command".into(), Value::String("prepare_takeover".into()));
            obj.insert(
                "requestedOwnerTerm".into(),
                Value::Number(requested_term.into()),
            );
            if let Some(ref st) = state
                && let Some(ref trk) = st.track
            {
                insert_track_fields(&mut obj, trk, None);
                obj.insert("positionMs".into(), Value::Number(st.position_ms.into()));
                obj.insert("durationMs".into(), Value::Number(st.duration_ms.into()));
                obj.insert("playing".into(), Value::Bool(st.is_playing));
                if include_queue {
                    obj.insert("queueIndex".into(), Value::Number(st.queue_index.into()));
                    let q_vals: Vec<Value> = st
                        .queue
                        .iter()
                        .take(100)
                        .map(|item| {
                            let mut item_obj = serde_json::Map::new();
                            let dur = if item.id == trk.id {
                                st.duration_ms
                            } else {
                                item.duration_ms
                            };
                            insert_track_fields(&mut item_obj, item, Some(dur));
                            Value::Object(item_obj)
                        })
                        .collect();
                    obj.insert("queue".into(), Value::Array(q_vals));
                }
            }
            Value::Object(obj).to_string()
        };
        let full = make_cmd(true);
        let short = if full.len() > MAX_UDP_PAYLOAD {
            make_cmd(false)
        } else {
            full.clone()
        };
        self.send_to(device_id, &full, &short);
        self.pending_transfer_request = Some((full, short));
        self.pending_transfer_sent_at = now_ms();
        true
    }

    fn retry_picked_here(&mut self, from: String) {
        if (self.remote_owner_id.is_none() && self.local_owner_active)
            || self
                .remote_owner_id
                .as_deref()
                .is_some_and(|o| o != from.as_str())
        {
            self.picked_here_from = None;
            return;
        }
        if self.pending_takeover_term.is_some() {
            return;
        }
        let waited = now_ms() - self.picked_here_since;
        let local = (self.playback_provider)();
        if waited >= PICK_FAST_MS
            && let Some(ref st) = local
            && st.is_ready
            && let Some(ref trk) = st.track
            && self.last_owner_track_id.as_deref() == Some(trk.id.as_str())
        {
            self.picked_here_from = None;
            self.take_requested_ownership(None);
            return;
        }
        if self.picked_here_attempts < PICK_RETRIES {
            if waited >= i64::from(self.picked_here_attempts) * PICK_RETRY_MS {
                self.picked_here_attempts += 1;
                let local_id = self.local_id.clone();
                self.request_transfer_from(&from, &local_id);
            }
            return;
        }
        if waited >= PICK_GIVE_UP_MS {
            self.picked_here_from = None;
            self.take_requested_ownership(None);
        }
    }

    fn select_playback_device(&mut self, device_id: &str) -> bool {
        if self.standalone_mode {
            return false;
        }
        self.picked_here_from = None;
        if device_id == self.local_id {
            let current_owner = self.remote_owner_id.clone().or_else(|| {
                self.seen
                    .values()
                    .filter(|d| d.id != self.local_id && d.is_playback_device)
                    .max_by_key(|d| d.last_seen_ms)
                    .map(|d| d.id.clone())
            });
            if let Some(owner) = current_owner {
                self.picked_here_from = Some(owner.clone());
                self.picked_here_since = now_ms();
                self.picked_here_attempts = 1;
                let local_id = self.local_id.clone();
                self.request_transfer_from(&owner, &local_id);
                return true;
            }
            self.take_playback_ownership(None, true);
            return true;
        }
        if !self.seen.contains_key(device_id) {
            return false;
        }
        if let Some(cur) = self.remote_owner_id.clone() {
            if cur != device_id {
                self.request_transfer_from(&cur, device_id);
            }
            return true;
        }
        self.hand_over_to(device_id)
    }

    fn first_copy(&mut self, raw: &str) -> bool {
        let now = now_ms();
        let key = packet_dedup_key(raw);
        while let Some((front_k, front_ts)) = self.recent_packets.front() {
            if now - *front_ts > DUPLICATE_WINDOW_MS || self.recent_packets.len() > 1_024 {
                let k = front_k.clone();
                self.recent_packets.pop_front();
                self.recent_packet_keys.remove(&k);
            } else {
                break;
            }
        }
        if self.recent_packet_keys.contains(&key) {
            return false;
        }
        self.recent_packet_keys.insert(key.clone());
        self.recent_packets.push_back((key, now));
        true
    }

    fn clear_remote_ownership(&mut self, owner: &str) {
        if self.remote_owner_id.as_deref() != Some(owner) {
            return;
        }
        self.remote_owner_id = None;
        self.local_owner_active = false;
        (self.event_cb)(ConnectEvent::RemoteState(ConnectPlaybackState {
            owner_id: owner.to_string(),
            track: None,
            position_ms: 0,
            duration_ms: 0,
            is_playing: false,
            sent_at_ms: now_ms(),
            queue: Vec::new(),
            queue_index: 0,
            is_ready: false,
            volume_milli: None,
            muted: None,
        }));
    }

    fn ensure_tcp_link(&mut self, peer_id: &str, ip: IpAddr, port: u16) {
        if !self.running.load(Ordering::SeqCst) {
            return;
        }
        let already = self
            .tcp_links
            .values()
            .any(|l| !l.closed.load(Ordering::SeqCst) && l.peer().as_deref() == Some(peer_id));
        if already {
            return;
        }
        if is_own_address(ip, &self.nets) && !ip.is_loopback() {
            return;
        }
        // Only allow loopback dials to another TCP port (e.g. Rust <-> KMP coexistence).
        if ip.is_loopback() && port == self.bound_tcp_port {
            return;
        }
        let now = now_ms();
        if now - self.tcp_last_attempt.get(peer_id).copied().unwrap_or(0) < TCP_RETRY_MS {
            return;
        }
        {
            let Ok(mut conn) = self.tcp_connecting.lock() else {
                return;
            };
            if !conn.insert(peer_id.to_string()) {
                return;
            }
        }
        self.tcp_last_attempt.insert(peer_id.to_string(), now);
        self.dial_tcp(SocketAddr::new(ip, port), Some(peer_id.to_string()));
    }

    fn dial_tcp(&self, addr: SocketAddr, known_peer: Option<String>) {
        let running = Arc::clone(&self.running);
        let engine_tx = self.engine_tx.clone();
        let tcp_connecting = Arc::clone(&self.tcp_connecting);
        let hello = self.hello_payload();
        let _ = thread::Builder::new()
            .name("record-labs-connect-dial".into())
            .spawn(move || {
                if running.load(Ordering::SeqCst)
                    && let Ok(mut sock) = TcpStream::connect_timeout(&addr, Duration::from_secs(2))
                {
                    let _ = sock.write_all(hello.as_bytes());
                    let _ = sock.write_all(b"\n");
                    let _ = sock.flush();
                    let _ = engine_tx.send(EngineMsg::InboundTcp(sock));
                }
                if let Some(ref peer) = known_peer
                    && let Ok(mut g) = tcp_connecting.lock()
                {
                    g.remove(peer);
                }
            });
    }

    fn do_subnet_scan(&mut self) {
        if !self.enable_subnet_scan || !self.running.load(Ordering::SeqCst) || self.relay_only {
            return;
        }
        if self.scan_probes_left.load(Ordering::SeqCst) > 0 {
            return;
        }
        let linked_peers: HashSet<String> =
            self.tcp_links.values().filter_map(|l| l.peer()).collect();
        let lan_devs: Vec<&ConnectDevice> =
            self.seen.values().filter(|d| !d.over_internet).collect();
        let lan_unlinked = lan_devs.iter().any(|d| !linked_peers.contains(&d.id));
        let lan_heard = !lan_devs.is_empty();
        let now = now_ms();
        if !lan_unlinked {
            if lan_heard {
                self.idle_scan_count = 0;
                self.next_idle_scan_at = 0;
                return;
            }
            if now < self.next_idle_scan_at {
                return;
            }
            self.idle_scan_count = self.idle_scan_count.saturating_add(1);
            let shift = (self.idle_scan_count.saturating_sub(1)).min(5);
            let delay = (SCAN_IDLE_FIRST_MS << shift).min(SCAN_IDLE_MAX_MS);
            self.next_idle_scan_at = now + delay - 1_000;
        }

        let linked_hosts: HashSet<IpAddr> = self
            .tcp_links
            .values()
            .filter_map(|l| l.remote_ip)
            .collect();
        let self_ips: HashSet<Ipv4Addr> = self.nets.iter().map(|n| n.ip).collect();
        let mut targets: Vec<Ipv4Addr> = Vec::new();
        for net in &self.nets {
            let octets = net.ip.octets();
            if octets[3] == 1 {
                continue;
            }
            for host in 1..=254_u8 {
                let candidate = Ipv4Addr::new(octets[0], octets[1], octets[2], host);
                if !self_ips.contains(&candidate) && !linked_hosts.contains(&IpAddr::V4(candidate))
                {
                    targets.push(candidate);
                }
            }
        }
        targets.sort();
        targets.dedup();
        if targets.is_empty() {
            return;
        }
        let hello = self.hello_payload();
        let tcp_port = self.tcp_port;
        let running = Arc::clone(&self.running);
        let probes_left = Arc::clone(&self.scan_probes_left);
        let engine_tx = self.engine_tx.clone();
        probes_left.store(targets.len(), Ordering::SeqCst);

        // Bounded batches of 16 workers matching KMP scanExecutor
        let _ = thread::Builder::new()
            .name("record-labs-connect-scan".into())
            .spawn(move || {
                for chunk in targets.chunks(16) {
                    if !running.load(Ordering::SeqCst) {
                        probes_left.store(0, Ordering::SeqCst);
                        return;
                    }
                    let mut handles = Vec::with_capacity(chunk.len());
                    for &ip in chunk {
                        let r = Arc::clone(&running);
                        let p = Arc::clone(&probes_left);
                        let tx = engine_tx.clone();
                        let h = hello.clone();
                        handles.push(thread::spawn(move || {
                            if r.load(Ordering::SeqCst) {
                                let addr = SocketAddr::V4(SocketAddrV4::new(ip, tcp_port));
                                if let Ok(mut sock) =
                                    TcpStream::connect_timeout(&addr, Duration::from_millis(400))
                                {
                                    let _ = sock.write_all(h.as_bytes());
                                    let _ = sock.write_all(b"\n");
                                    let _ = sock.flush();
                                    let _ = tx.send(EngineMsg::InboundTcp(sock));
                                }
                            }
                            p.fetch_sub(1, Ordering::SeqCst);
                        }));
                    }
                    for h in handles {
                        let _ = h.join();
                    }
                }
            });
    }

    fn announce_now(&mut self) {
        if !self.running.load(Ordering::SeqCst) {
            return;
        }
        let nets = ipv4_networks();
        let sig = network_signature(&nets);
        if sig != self.last_network_sig {
            self.last_network_sig = sig;
            self.refresh_networks();
            self.relay.network_changed();
            self.idle_scan_count = 0;
            self.next_idle_scan_at = 0;
            self.do_subnet_scan();
        }
        if let Some(from) = self.picked_here_from.clone() {
            self.retry_picked_here(from);
        }
        if self.pending_takeover_term.is_some() {
            let now = now_ms();
            if let Some(ref handed) = self.pending_takeover_reload.clone()
                && now >= self.pending_takeover_reload_at
            {
                self.pending_takeover_reload = None;
                let ready = (self.playback_provider)().is_some_and(|s| s.is_ready);
                if !ready {
                    (self.event_cb)(ConnectEvent::TakeoverPrepare(handed.clone()));
                }
            }
            let waited = now - self.pending_takeover_since;
            let limit = if self.pending_takeover_track_id.is_some() {
                TAKEOVER_LOAD_WAIT_MS
            } else {
                TAKEOVER_WAIT_MS
            };
            self.complete_pending_takeover(waited >= limit);
        }
        if let Some(target) = self.pending_transfer_target.clone() {
            let now = now_ms();
            if !self.transfer_stall_reported
                && now - self.pending_transfer_since >= TRANSFER_TIMEOUT_MS
            {
                self.transfer_stall_reported = true;
                let name = self
                    .seen
                    .get(&target)
                    .map_or_else(|| "the device".into(), |d| d.name.clone());
                (self.event_cb)(ConnectEvent::TransferStalled(name));
            }
            let over_internet = self.seen.get(&target).is_some_and(|d| d.over_internet);
            if let Some((full, short)) = self.pending_transfer_request.clone()
                && (over_internet || !self.hears_this_device(&target, now))
                && now - self.pending_transfer_since < TRANSFER_TIMEOUT_MS
                && now - self.pending_transfer_sent_at >= RELAY_TRANSFER_RETRY_MS
            {
                self.pending_transfer_sent_at = now;
                self.send_to(&target, &full, &short);
            }
        } else {
            self.pending_transfer_request = None;
        }

        // Drop dead or write-stalled TCP links
        let now = now_ms();
        let dead_ids: Vec<u64> = self
            .tcp_links
            .iter()
            .filter_map(|(id, l)| {
                let ws = l.write_started_at.load(Ordering::SeqCst);
                let stalled = ws > 0 && now - ws > LINK_WRITE_STALL_MS;
                let dead = now - l.last_rx_at.load(Ordering::SeqCst) > LINK_DEAD_MS;
                if l.closed.load(Ordering::SeqCst) || stalled || dead {
                    Some(*id)
                } else {
                    None
                }
            })
            .collect();
        for id in dead_ids {
            if let Some(link) = self.tcp_links.remove(&id) {
                link.close();
            }
        }

        // Coexistence with KMP on the same PC: if Rust fell back to an ephemeral port, ensure a
        // direct loopback TCP link to KMP's listener on self.tcp_port.
        if self.tcp_port != 0 && self.bound_tcp_port != self.tcp_port {
            let has_loopback = self.tcp_links.values().any(|l| {
                !l.closed.load(Ordering::SeqCst) && l.remote_ip.is_some_and(|ip| ip.is_loopback())
            });
            if !has_loopback && now - self.last_loopback_probe_at >= TCP_RETRY_MS {
                self.last_loopback_probe_at = now;
                self.dial_tcp(
                    SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.tcp_port)),
                    None,
                );
            }
        }

        let state = (self.playback_provider)();
        if !self.standalone_mode
            && state.as_ref().is_some_and(|s| s.is_playing)
            && self.remote_owner_id.is_none()
            && !self.local_owner_active
        {
            self.owner_term += 1;
            self.local_owner_active = true;
        }
        let local_owns = !self.standalone_mode
            && state.as_ref().is_some_and(|s| s.track.is_some())
            && self.remote_owner_id.is_none()
            && self.local_owner_active;
        let fps = self.sorted_accounts();
        let hears = self.recent_hears(now);
        let handoff = !self.standalone_mode && now < self.handoff_until;
        let payload_state = if local_owns { state.as_ref() } else { None };
        let mut full = build_state_payload(
            &fps,
            &self.local_id,
            &self.device_name,
            &self.local_platform,
            &self.local_os,
            &hears,
            self.owner_term,
            handoff,
            payload_state,
            true,
            now,
        );
        if self.standalone_mode
            && let Ok(mut v) = serde_json::from_str::<Value>(&full)
            && let Some(obj) = v.as_object_mut()
        {
            obj.insert("standalone".into(), Value::Bool(true));
            full = Value::Object(obj.clone()).to_string();
        }
        let short = if full.len() > MAX_UDP_PAYLOAD {
            let mut s = build_state_payload(
                &fps,
                &self.local_id,
                &self.device_name,
                &self.local_platform,
                &self.local_os,
                &hears,
                self.owner_term,
                handoff,
                payload_state,
                false,
                now,
            );
            if self.standalone_mode
                && let Ok(mut v) = serde_json::from_str::<Value>(&s)
                && let Some(obj) = v.as_object_mut()
            {
                obj.insert("standalone".into(), Value::Bool(true));
                s = Value::Object(obj.clone()).to_string();
            }
            s
        } else {
            full.clone()
        };
        let queue_sig = if local_owns && let Some(ref st) = state {
            let mut h = st.queue_index as i64;
            for item in &st.queue {
                h = h
                    .wrapping_mul(31)
                    .wrapping_add(i64::from(rl_jvm::java_string_hash_code(&item.id)));
            }
            h
        } else {
            0
        };
        let relay_full = queue_sig != self.last_relay_queue_sig
            || now - self.last_relay_queue_at >= RELAY_QUEUE_EVERY_MS;
        if relay_full {
            self.last_relay_queue_sig = queue_sig;
            self.last_relay_queue_at = now;
        }
        let relay_payload = if relay_full { &full } else { &short };
        self.send_all(&full, &short, relay_payload, true);

        // Expire vanished peers (keeping active TCP peers until their socket closes)
        let cutoff = now - PEER_GRACE_MS;
        let relay_cutoff = now - RELAY_PEER_GRACE_MS;
        let owner_cutoff = now - OWNER_GRACE_MS;
        let connected_peers: HashSet<String> = self
            .tcp_links
            .values()
            .filter(|l| !l.closed.load(Ordering::SeqCst))
            .filter_map(|l| l.peer())
            .collect();
        let current_owner = self.remote_owner_id.clone();
        self.seen.retain(|id, dev| {
            if connected_peers.contains(id) {
                return true;
            }
            let via_relay = dev.over_internet && self.relay.present(id, 10_000);
            let limit = if via_relay {
                relay_cutoff.min(if current_owner.as_deref() == Some(id.as_str()) {
                    owner_cutoff
                } else {
                    cutoff
                })
            } else if current_owner.as_deref() == Some(id.as_str()) {
                owner_cutoff
            } else {
                cutoff
            };
            dev.last_seen_ms >= limit
        });
        let expired_owner = current_owner.filter(|o| !self.seen.contains_key(o));
        self.peer_endpoints.retain(|k, _| self.seen.contains_key(k));
        self.peer_observed_endpoints
            .retain(|k, _| self.seen.contains_key(k));
        if let Some(owner) = expired_owner {
            self.clear_remote_ownership(&owner);
        }
        self.publish_shared_state(false);
    }

    fn handle_packet(
        &mut self,
        raw: &str,
        source_ip: Option<IpAddr>,
        source_port: i32,
        via_link_id: Option<u64>,
    ) {
        let Ok(value) = serde_json::from_str::<Value>(raw) else {
            return;
        };
        if json_i32(&value, "v") != Some(PROTOCOL_VERSION) {
            return;
        }
        let sender = json_str(&value, "device").unwrap_or_default();
        if rl_jvm::is_blank(&sender) || sender == self.local_id {
            return;
        }
        self.received_packets += 1;

        let mut remote_fps = HashSet::new();
        if let Some(a) = json_str(&value, "account").filter(|s| !rl_jvm::is_blank(s)) {
            remote_fps.insert(a);
        }
        if let Some(arr) = value.get("accounts").and_then(Value::as_array) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    remote_fps.insert(s.to_string());
                }
            }
        }
        if !remote_fps
            .iter()
            .any(|fp| self.account_fingerprints.contains(fp))
        {
            self.rejected_account_packets += 1;
            self.publish_shared_state(false);
            return;
        }

        if let Some(link_id) = via_link_id
            && let Some(link) = self.tcp_links.get(&link_id)
            && link.peer().is_none()
        {
            link.set_peer(sender.clone());
        }

        let msg_type = json_str(&value, "type").unwrap_or_default();
        let now = now_ms();
        if let Some(term) = json_i64(&value, "ownerTerm")
            && term > self.highest_seen_term
        {
            self.highest_seen_term = term;
        }
        let owner = json_str(&value, "owner");
        if self.relay_only && source_port != RELAY_PORT {
            return;
        }
        if source_port != RELAY_PORT {
            self.lan_heard_at.insert(sender.clone(), now);
        }
        if let Some(arr) = value.get("hears").and_then(Value::as_array) {
            self.hears_report_at.insert(sender.clone(), now);
            if arr
                .iter()
                .any(|v| v.as_str() == Some(self.local_id.as_str()))
            {
                self.hears_us_at.insert(sender.clone(), now);
            }
        }
        let over_internet = source_port == RELAY_PORT
            && now - self.lan_heard_at.get(&sender).copied().unwrap_or(0) > LAN_FRESH_MS;
        let is_new_peer = !self.seen.contains_key(&sender);
        if let Some(IpAddr::V4(v4)) = source_ip {
            self.peer_endpoints
                .insert(sender.clone(), SocketAddrV4::new(v4, self.udp_port));
            if source_port > 0 && source_port != self.tcp_port as i32 {
                self.peer_observed_endpoints
                    .insert(sender.clone(), SocketAddrV4::new(v4, source_port as u16));
            }
        }
        let prev = self.seen.get(&sender);
        let name = json_str(&value, "name")
            .filter(|s| !rl_jvm::is_blank(s))
            .or_else(|| prev.map(|p| p.name.clone()))
            .unwrap_or_else(|| "Record Labs device".into());
        let platform = json_str(&value, "os")
            .or_else(|| json_str(&value, "platform"))
            .filter(|s| !rl_jvm::is_blank(s))
            .or_else(|| prev.map(|p| p.platform.clone()))
            .unwrap_or_default();
        let peer_standalone = if matches!(msg_type.as_str(), "hello" | "state") {
            json_bool(&value, "standalone") == Some(true)
        } else {
            prev.is_some_and(|p| p.standalone)
        };
        self.seen.insert(
            sender.clone(),
            ConnectDevice {
                id: sender.clone(),
                name,
                platform,
                last_seen_ms: now,
                is_playback_device: !peer_standalone && owner.as_deref() == Some(sender.as_str()),
                over_internet,
                standalone: peer_standalone,
            },
        );
        self.publish_shared_state(false);
        if is_new_peer {
            self.announce_now();
        }
        if let Some(ip) = source_ip
            && source_port != self.tcp_port as i32
            && self.tcp_port != 0
        {
            self.ensure_tcp_link(&sender, ip, self.tcp_port);
        }

        if !self.first_copy(raw) {
            return;
        }
        if msg_type == "command" {
            let cmd = json_str(&value, "command").unwrap_or_default();
            let sent_at = json_str(&value, "sentAt").unwrap_or_default();
            let command_key = format!("command:{sender}:{cmd}:{sent_at}");
            if !self.first_copy(&command_key) {
                return;
            }
        }

        match msg_type.as_str() {
            "hello" => {}
            "ownership" => {
                if self.standalone_mode || peer_standalone {
                    return;
                }
                if owner.as_deref() != Some(sender.as_str()) {
                    return;
                }
                let Some(incoming_term) = json_i64(&value, "ownerTerm") else {
                    return;
                };
                let handoff = json_bool(&value, "handoff") == Some(true);
                let local_playing = (self.playback_provider)().is_some_and(|s| s.is_playing);
                let wins = owner_wins(&OwnerWinsInput {
                    sender: sender.clone(),
                    incoming_term,
                    claimant_playing: None,
                    handoff,
                    current_remote: self.remote_owner_id.clone(),
                    pending_transfer_target: self.pending_transfer_target.clone(),
                    owner_term: self.owner_term,
                    remote_last_seen_ms: self
                        .remote_owner_id
                        .as_ref()
                        .and_then(|o| self.seen.get(o))
                        .map_or(0, |d| d.last_seen_ms),
                    local_playing,
                    local_owner_active: self.local_owner_active,
                    local_id: self.local_id.clone(),
                    now_ms: now,
                });
                if wins {
                    self.owner_term = incoming_term;
                    self.remote_owner_id = Some(sender.clone());
                    self.pending_transfer_target = None;
                    self.pending_takeover_term = None;
                    self.local_owner_active = false;
                    self.publish_shared_state(false);
                    (self.event_cb)(ConnectEvent::RemoteState(ConnectPlaybackState {
                        owner_id: sender,
                        track: None,
                        position_ms: 0,
                        duration_ms: 0,
                        is_playing: false,
                        sent_at_ms: now,
                        queue: Vec::new(),
                        queue_index: 0,
                        is_ready: false,
                        volume_milli: None,
                        muted: None,
                    }));
                }
            }
            "state" => {
                if self.standalone_mode || peer_standalone {
                    return;
                }
                if owner.as_deref() != Some(sender.as_str()) {
                    return;
                }
                let incoming_term = json_i64(&value, "ownerTerm").unwrap_or(0);
                let claimant_playing = json_bool(&value, "playing").unwrap_or(false);
                let handoff = json_bool(&value, "handoff") == Some(true);
                let local_playing = (self.playback_provider)().is_some_and(|s| s.is_playing);
                let follows = owner_wins(&OwnerWinsInput {
                    sender: sender.clone(),
                    incoming_term,
                    claimant_playing: Some(claimant_playing),
                    handoff,
                    current_remote: self.remote_owner_id.clone(),
                    pending_transfer_target: self.pending_transfer_target.clone(),
                    owner_term: self.owner_term,
                    remote_last_seen_ms: self
                        .remote_owner_id
                        .as_ref()
                        .and_then(|o| self.seen.get(o))
                        .map_or(0, |d| d.last_seen_ms),
                    local_playing,
                    local_owner_active: self.local_owner_active,
                    local_id: self.local_id.clone(),
                    now_ms: now,
                });
                if !follows {
                    if let Some(tid) = json_str(&value, "trackId").filter(|s| !rl_jvm::is_blank(s))
                    {
                        self.send_track_ready_msg(&sender, &tid);
                    }
                    return;
                }
                self.owner_term = incoming_term;
                self.remote_owner_id = Some(sender.clone());
                self.last_owner_track_id = json_str(&value, "trackId");
                self.pending_transfer_target = None;
                if self.pending_takeover_from.as_deref() != Some(sender.as_str()) {
                    self.pending_takeover_term = None;
                }
                self.local_owner_active = false;
                self.publish_shared_state(false);
                (self.event_cb)(ConnectEvent::RemoteState(parse_playback_state(
                    &value, &sender, now,
                )));
            }
            "command" => {
                if self.standalone_mode {
                    return;
                }
                if json_str(&value, "target").as_deref() != Some(self.local_id.as_str()) {
                    return;
                }
                let command = json_str(&value, "command").unwrap_or_default();
                match command.as_str() {
                    "transfer_playback" => {
                        let output = json_str(&value, "outputDevice").unwrap_or_default();
                        if !rl_jvm::is_blank(&output) && output != self.local_id {
                            if self.remote_owner_id.is_none() && self.seen.contains_key(&output) {
                                let _ = self.hand_over_to(&output);
                            }
                        } else if output == self.local_id {
                            self.request_takeover(
                                json_i64(&value, "requestedOwnerTerm"),
                                &sender,
                                None,
                            );
                        }
                    }
                    "take_ownership" => {
                        if let Some(ref cur) = self.remote_owner_id.clone()
                            && cur != &sender
                        {
                            let local_id = self.local_id.clone();
                            self.request_transfer_from(cur, &local_id);
                        } else {
                            self.take_requested_ownership(json_i64(&value, "requestedOwnerTerm"));
                        }
                    }
                    "prepare_takeover" => {
                        let handed = parse_playback_state(&value, &sender, now);
                        self.handed_position = handed.track.as_ref().map(|t| HandedPosition {
                            track_id: t.id.clone(),
                            position_ms: handed.position_ms,
                            is_playing: handed.is_playing,
                            received_at: now_ms(),
                        });
                        let local = (self.playback_provider)();
                        let same_song = handed.track.as_ref().is_some_and(|ht| {
                            local
                                .as_ref()
                                .and_then(|l| l.track.as_ref())
                                .is_some_and(|lt| lt.id == ht.id)
                        });
                        let local_ready = local.as_ref().is_some_and(|l| l.is_ready);
                        let load_here = handed.track.is_some() && (!same_song || !local_ready);
                        self.pending_takeover_reload = None;
                        if load_here && same_song {
                            self.pending_takeover_reload = Some(handed.clone());
                            self.pending_takeover_reload_at = now_ms() + TAKEOVER_RELOAD_AFTER_MS;
                        } else if load_here {
                            (self.event_cb)(ConnectEvent::TakeoverPrepare(handed.clone()));
                        }
                        self.request_takeover(
                            json_i64(&value, "requestedOwnerTerm"),
                            &sender,
                            if load_here {
                                handed.track.map(|t| t.id)
                            } else {
                                None
                            },
                        );
                    }
                    _ => {
                        let cmd_track = if matches!(
                            command.as_str(),
                            "play_track" | "queue_next" | "queue_move"
                        ) {
                            parse_track_fields(&value).map(|mut t| {
                                t.is_official = true;
                                t
                            })
                        } else {
                            None
                        };
                        (self.event_cb)(ConnectEvent::Command {
                            command,
                            position_ms: json_i64(&value, "positionMs"),
                            track: cmd_track,
                        });
                    }
                }
            }
            "recap_sync" | "profile_sync" => {
                let target = json_str(&value, "target");
                if let Some(ref t) = target
                    && !rl_jvm::is_blank(t)
                    && t != &self.local_id
                {
                    return;
                }
                if let Some(payload_json) = json_str(&value, "payload")
                    && !rl_jvm::is_blank(&payload_json)
                {
                    let ev = if msg_type == "profile_sync" {
                        ConnectEvent::ProfileSync {
                            sender,
                            payload_json,
                        }
                    } else {
                        ConnectEvent::RecapSync {
                            sender,
                            payload_json,
                        }
                    };
                    (self.event_cb)(ev);
                }
            }
            "volume_sync" => {
                if self.standalone_mode || peer_standalone {
                    return;
                }
                if let Some(vol) = json_f32(&value, "volume") {
                    let clamped = vol.clamp(0.0, 1.0);
                    let muted = json_bool(&value, "muted").unwrap_or(clamped <= 0.001);
                    (self.event_cb)(ConnectEvent::VolumeSync {
                        sender,
                        volume: clamped,
                        muted,
                    });
                }
            }
            _ => {}
        }
    }

    fn send_payload_sync_msg(&mut self, msg_type: &str, target: Option<&str>, payload_json: &str) {
        if !self.running.load(Ordering::SeqCst) || rl_jvm::is_blank(payload_json) {
            return;
        }
        let mut obj = self.base_envelope(msg_type, now_ms());
        if let Some(t) = target
            && !rl_jvm::is_blank(t)
        {
            obj.insert("target".into(), Value::String(t.to_string()));
        }
        obj.insert("payload".into(), Value::String(payload_json.to_string()));
        let raw = Value::Object(obj).to_string();

        if let Some(t) = target
            && !rl_jvm::is_blank(t)
        {
            let now = now_ms();
            let sent_tcp = !self.relay_only
                && self
                    .tcp_links
                    .values()
                    .filter(|l| {
                        !l.closed.load(Ordering::SeqCst)
                            && l.peer().as_deref() == Some(t)
                            && now - l.last_rx_at.load(Ordering::SeqCst) <= LINK_FRESH_MS
                    })
                    .max_by_key(|l| l.last_rx_at.load(Ordering::SeqCst))
                    .is_some_and(|l| l.send(raw.clone()));
            if sent_tcp {
                return;
            }
        }

        if !self.relay_only {
            let links: Vec<(u64, Arc<TcpLink>)> = self
                .tcp_links
                .iter()
                .map(|(id, l)| (*id, Arc::clone(l)))
                .collect();
            for (id, link) in links {
                if !link.send(raw.clone()) {
                    link.close();
                    self.tcp_links.remove(&id);
                }
            }
            if raw.len() <= MAX_UDP_PAYLOAD {
                self.send_udp_bytes(raw.as_bytes());
            }
        }
        if self.relay.connected() {
            self.relay.send(&raw, None, true, None);
        }
    }

    fn send_simple_command(&mut self, command: &str, position_ms: Option<i64>) -> bool {
        if self.standalone_mode {
            return false;
        }
        let Some(target) = self.remote_owner_id.clone() else {
            return false;
        };
        let mut obj = self.base_envelope("command", now_ms());
        obj.insert("target".into(), Value::String(target.clone()));
        obj.insert("command".into(), Value::String(command.into()));
        if let Some(pos) = position_ms {
            obj.insert("positionMs".into(), Value::Number(pos.into()));
        }
        let text = Value::Object(obj).to_string();
        self.send_to(&target, &text, &text);
        true
    }

    fn send_track_command(
        &mut self,
        command: &str,
        track: &Track,
        position_ms: Option<i64>,
    ) -> bool {
        if self.standalone_mode {
            return false;
        }
        let Some(target) = self.remote_owner_id.clone() else {
            return false;
        };
        let mut obj = self.base_envelope("command", now_ms());
        obj.insert("target".into(), Value::String(target.clone()));
        obj.insert("command".into(), Value::String(command.into()));
        insert_track_fields(&mut obj, track, None);
        if let Some(pos) = position_ms {
            obj.insert("positionMs".into(), Value::Number(pos.into()));
        }
        let text = Value::Object(obj).to_string();
        self.send_to(&target, &text, &text);
        true
    }

    fn send_track_ready_msg(&mut self, owner_id: &str, track_id: &str) {
        if rl_jvm::is_blank(owner_id) || rl_jvm::is_blank(track_id) {
            return;
        }
        let mut obj = self.base_envelope("command", now_ms());
        obj.insert("target".into(), Value::String(owner_id.into()));
        obj.insert("command".into(), Value::String("track_ready".into()));
        obj.insert("trackId".into(), Value::String(track_id.into()));
        let text = Value::Object(obj).to_string();
        self.send_to(owner_id, &text, &text);
    }

    fn send_volume_sync_msg(&mut self, volume: f32, muted: bool) {
        if !self.running.load(Ordering::SeqCst) || self.standalone_mode {
            return;
        }
        self.next_volume_seq = self.next_volume_seq.wrapping_add(1);
        let clamped = volume.clamp(0.0, 1.0);
        let rounded = (f64::from(clamped) * 1000.0).round() / 1000.0;
        let mut obj = self.base_envelope("volume_sync", now_ms());
        if let Some(num) = serde_json::Number::from_f64(rounded) {
            obj.insert("volume".into(), Value::Number(num));
        }
        obj.insert("muted".into(), Value::Bool(muted));
        obj.insert("seq".into(), Value::Number(self.next_volume_seq.into()));
        let raw = Value::Object(obj).to_string();
        self.send_all(&raw, &raw, &raw, false);
    }
}

/// Runtime Connect transport: LAN UDP multicast/broadcast (`45922`) + persistent TCP (`45923`)
/// + `/24` subnet scan + encrypted internet WebSocket `ConnectRelay`.
pub struct LanConnectEngine {
    local_id: String,
    local_os: String,
    udp_port: u16,
    tcp_port: u16,
    enable_subnet_scan: bool,
    running: Arc<AtomicBool>,
    account_fingerprints: Arc<Mutex<HashSet<String>>>,
    devices: Arc<Mutex<HashMap<String, ConnectDevice>>>,
    status: Arc<Mutex<ConnectDiscoveryStatus>>,
    remote_owner_id: Arc<Mutex<Option<String>>>,
    bluetooth_sender: Arc<Mutex<Option<BluetoothSender>>>,
    relay: Arc<ConnectRelayClient>,
    engine_tx: Mutex<Option<mpsc::Sender<EngineMsg>>>,
    standalone: Arc<AtomicBool>,
}

impl LanConnectEngine {
    pub fn new(local_id: impl Into<String>) -> Self {
        Self::with_ports(local_id, UDP_PORT, TCP_PORT, true, None)
    }

    pub fn with_ports(
        local_id: impl Into<String>,
        udp_port: u16,
        tcp_port: u16,
        enable_subnet_scan: bool,
        relay_url: Option<String>,
    ) -> Self {
        Self {
            local_id: local_id.into(),
            local_os: default_os_name().into(),
            udp_port,
            tcp_port,
            enable_subnet_scan,
            running: Arc::new(AtomicBool::new(false)),
            account_fingerprints: Arc::new(Mutex::new(HashSet::new())),
            devices: Arc::new(Mutex::new(HashMap::new())),
            status: Arc::new(Mutex::new(ConnectDiscoveryStatus::default())),
            remote_owner_id: Arc::new(Mutex::new(None)),
            bluetooth_sender: Arc::new(Mutex::new(None)),
            relay: Arc::new(ConnectRelayClient::new(relay_url)),
            engine_tx: Mutex::new(None),
            standalone: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn local_device_id(&self) -> &str {
        &self.local_id
    }

    pub fn devices(&self) -> Vec<ConnectDevice> {
        let list = self
            .devices
            .lock()
            .map_or_else(|_| Vec::new(), |g| g.values().cloned().collect());
        stable_device_order(list)
    }

    pub fn discovery_status(&self) -> ConnectDiscoveryStatus {
        self.status
            .lock()
            .map_or_else(|_| ConnectDiscoveryStatus::default(), |g| g.clone())
    }

    pub fn remote_owner_id(&self) -> Option<String> {
        self.remote_owner_id.lock().ok().and_then(|g| g.clone())
    }

    pub fn has_remote_playback_device(&self) -> bool {
        self.remote_owner_id().is_some()
    }

    /// Backwards-compatible headless start using empty playback state and no-op event handler.
    pub fn start(&self, account_keys: &[String]) {
        let default_name = if cfg!(target_os = "android") {
            "Record Labs Android"
        } else if cfg!(target_os = "ios") {
            "iPhone"
        } else {
            "Record Labs Desktop"
        };
        self.start_full(
            account_keys,
            default_name,
            Arc::new(|| None),
            Arc::new(|_| {}),
            false,
        );
    }

    pub fn start_full(
        &self,
        account_keys: &[String],
        device_name: &str,
        playback_provider: ConnectPlaybackProvider,
        event_cb: ConnectEventCallback,
        relay_only: bool,
    ) {
        let fps: HashSet<String> = account_keys
            .iter()
            .map(|k| rl_jvm::trim(k))
            .filter(|k| !k.is_empty())
            .map(account_fingerprint)
            .collect();
        if fps.is_empty() {
            self.stop();
            if let Ok(mut s) = self.status.lock() {
                *s = ConnectDiscoveryStatus {
                    last_error: Some("Google account identity is unavailable".into()),
                    ..Default::default()
                };
            }
            return;
        }
        let already_same = self.running.load(Ordering::SeqCst)
            && self
                .account_fingerprints
                .lock()
                .ok()
                .is_some_and(|g| *g == fps);
        if already_same {
            return;
        }
        self.stop();

        if let Ok(mut guard) = self.account_fingerprints.lock() {
            *guard = fps.clone();
        }
        self.running.store(true, Ordering::SeqCst);

        let nets = ipv4_networks();
        let net_sig = network_signature(&nets);
        let (udp_listener, listener_ready, udp_err) = match bind_udp_listener(self.udp_port, &nets)
        {
            Ok(sock) => (Some(Arc::new(sock)), true, None),
            Err(e) => (None, false, Some(e)),
        };
        let (tcp_listener, bound_tcp_port, tcp_err) = match bind_tcp_listener(self.tcp_port) {
            Ok((l, p)) => (Some(l), p, None),
            Err(e) => (None, 0, Some(e)),
        };
        let outbound_udp = create_outbound_udp();
        let initial_error = udp_err.or(tcp_err);

        let relay_sec = account_secret(account_keys);
        let relay_secret_missing = relay_sec.is_none();

        let (tx, rx) = mpsc::channel::<EngineMsg>();
        if let Ok(mut g) = self.engine_tx.lock() {
            *g = Some(tx.clone());
        }

        // Start Relay client
        if let Some(secret) = relay_sec {
            let msg_tx = tx.clone();
            let chg_tx = tx.clone();
            self.relay.start_with_changed(
                secret,
                self.local_id.clone(),
                Arc::new(move |raw, _from| {
                    let _ = msg_tx.send(EngineMsg::Packet {
                        raw,
                        source_ip: None,
                        source_port: RELAY_PORT,
                        via_link_id: None,
                    });
                }),
                Arc::new(move || {
                    let _ = chg_tx.send(EngineMsg::RelayChanged);
                }),
            );
        } else {
            self.relay.stop();
        }

        // UDP inbound receiver
        if let Some(ref listener) = udp_listener {
            let sock = Arc::clone(listener);
            let r = Arc::clone(&self.running);
            let utx = tx.clone();
            let _ = thread::Builder::new()
                .name("record-labs-connect-udp-rx".into())
                .spawn(move || {
                    let mut buf = [0_u8; 65_535];
                    while r.load(Ordering::SeqCst) {
                        match sock.recv_from(&mut buf) {
                            Ok((len, src)) => {
                                if let Ok(text) = std::str::from_utf8(&buf[..len]) {
                                    let _ = utx.send(EngineMsg::Packet {
                                        raw: text.to_string(),
                                        source_ip: Some(src.ip()),
                                        source_port: src.port() as i32,
                                        via_link_id: None,
                                    });
                                }
                            }
                            Err(ref e)
                                if matches!(
                                    e.kind(),
                                    ErrorKind::WouldBlock | ErrorKind::TimedOut
                                ) =>
                            {
                                continue;
                            }
                            Err(_) => {
                                if r.load(Ordering::SeqCst) {
                                    thread::sleep(Duration::from_millis(80));
                                }
                            }
                        }
                    }
                });
        }

        // TCP accept loop
        if let Some(listener) = tcp_listener {
            let r = Arc::clone(&self.running);
            let ttx = tx.clone();
            let _ = thread::Builder::new()
                .name("record-labs-connect-tcp".into())
                .spawn(move || {
                    let _ = listener.set_nonblocking(true);
                    while r.load(Ordering::SeqCst) {
                        match listener.accept() {
                            Ok((sock, _)) => {
                                if !r.load(Ordering::SeqCst) {
                                    let _ = sock.shutdown(Shutdown::Both);
                                    break;
                                }
                                let _ = sock.set_nonblocking(false);
                                let _ = ttx.send(EngineMsg::InboundTcp(sock));
                            }
                            Err(ref e) if e.kind() == ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(10));
                            }
                            Err(_) => thread::sleep(Duration::from_millis(120)),
                        }
                    }
                });
        }

        // Heartbeat ticker (1500ms) + delayed subnet scan trigger (6s)
        {
            let r = Arc::clone(&self.running);
            let htx = tx.clone();
            let _ = thread::Builder::new()
                .name("record-labs-connect-tick".into())
                .spawn(move || {
                    let _ = htx.send(EngineMsg::Tick);
                    let mut ticks = 0_u32;
                    while r.load(Ordering::SeqCst) {
                        for _ in 0..15 {
                            if !r.load(Ordering::SeqCst) {
                                return;
                            }
                            thread::sleep(Duration::from_millis(100));
                        }
                        if !r.load(Ordering::SeqCst) {
                            return;
                        }
                        ticks += 1;
                        let _ = htx.send(EngineMsg::Tick);
                        if ticks == 4 {
                            // 6s mark: initial scan parity with KMP
                            let _ = htx.send(EngineMsg::TriggerRefresh);
                        }
                    }
                });
        }

        let clean_name = if rl_jvm::is_blank(device_name) {
            if cfg!(target_os = "android") {
                "Record Labs Android".to_string()
            } else if cfg!(target_os = "ios") {
                "Record Labs iOS".to_string()
            } else {
                "Record Labs Desktop".to_string()
            }
        } else {
            device_name.to_string()
        };

        let mut core = EngineCore {
            local_id: self.local_id.clone(),
            device_name: clean_name,
            local_platform: self.local_os.clone(),
            local_os: self.local_os.clone(),
            udp_port: self.udp_port,
            tcp_port: self.tcp_port,
            enable_subnet_scan: self.enable_subnet_scan,
            bound_tcp_port,
            running: Arc::clone(&self.running),
            account_fingerprints: fps,
            relay: Arc::clone(&self.relay),
            relay_secret_missing,
            relay_only,
            standalone_mode: self.standalone.load(Ordering::Acquire),
            playback_provider,
            event_cb,
            bluetooth_sender: Arc::clone(&self.bluetooth_sender),
            devices_shared: Arc::clone(&self.devices),
            status_shared: Arc::clone(&self.status),
            remote_owner_shared: Arc::clone(&self.remote_owner_id),
            seen: HashMap::new(),
            peer_endpoints: HashMap::new(),
            peer_observed_endpoints: HashMap::new(),
            recent_packets: VecDeque::new(),
            recent_packet_keys: HashSet::new(),
            lan_heard_at: HashMap::new(),
            hears_report_at: HashMap::new(),
            hears_us_at: HashMap::new(),
            next_link_id: 1,
            tcp_links: HashMap::new(),
            tcp_connecting: Arc::new(Mutex::new(HashSet::new())),
            tcp_last_attempt: HashMap::new(),
            last_loopback_probe_at: 0,
            owner_term: 1,
            highest_seen_term: 0,
            local_owner_active: false,
            remote_owner_id: None,
            pending_takeover_term: None,
            pending_takeover_since: 0,
            pending_takeover_from: None,
            pending_takeover_track_id: None,
            pending_takeover_reload: None,
            pending_takeover_reload_at: 0,
            last_owner_track_id: None,
            pending_transfer_target: None,
            pending_transfer_since: 0,
            transfer_stall_reported: false,
            last_offered_term: 0,
            pending_transfer_request: None,
            pending_transfer_sent_at: 0,
            picked_here_from: None,
            picked_here_since: 0,
            picked_here_attempts: 0,
            handoff_until: 0,
            handed_position: None,
            last_relay_queue_at: 0,
            last_relay_queue_sig: 0,
            sent_packets: 0,
            received_packets: 0,
            rejected_account_packets: 0,
            next_volume_seq: 0,
            listener_ready,
            last_error: initial_error,
            nets,
            last_network_sig: net_sig,
            outbound_udp,
            outbound_udp_gen: Arc::new(AtomicU64::new(0)),
            udp_listener,
            idle_scan_count: 0,
            next_idle_scan_at: now_ms() + SCAN_IDLE_FIRST_MS,
            scan_probes_left: Arc::new(AtomicUsize::new(0)),
            last_emitted_sig: String::new(),
            engine_tx: tx,
        };

        let _ = thread::Builder::new()
            .name("record-labs-connect-engine".into())
            .spawn(move || {
                core.spawn_outbound_rx();
                core.publish_shared_state(true);
                while let Ok(msg) = rx.recv() {
                    match msg {
                        EngineMsg::Stop => break,
                        EngineMsg::Packet {
                            raw,
                            source_ip,
                            source_port,
                            via_link_id,
                        } => core.handle_packet(&raw, source_ip, source_port, via_link_id),
                        EngineMsg::InboundTcp(sock) => {
                            let id = core.next_link_id;
                            core.next_link_id += 1;
                            let link = TcpLink::spawn(
                                id,
                                sock,
                                None,
                                core.local_id.clone(),
                                core.engine_tx.clone(),
                                Arc::clone(&core.running),
                            );
                            core.tcp_links.insert(id, link);
                        }
                        EngineMsg::Tick => core.announce_now(),
                        EngineMsg::NotifyPlayerReady => {
                            if core.pending_takeover_term.is_some() {
                                core.complete_pending_takeover(false);
                            }
                        }
                        EngineMsg::TakePlaybackOwnership {
                            requested_term,
                            handoff,
                        } => core.take_playback_ownership(requested_term, handoff),
                        EngineMsg::ClaimLocalPlay => {
                            if core.remote_owner_id.is_none() {
                                core.take_playback_ownership(None, true);
                            }
                        }
                        EngineMsg::SelectPlaybackDevice { device_id, reply } => {
                            let _ = reply.send(core.select_playback_device(&device_id));
                        }
                        EngineMsg::SendCommand {
                            command,
                            position_ms,
                            reply,
                        } => {
                            let _ = reply.send(core.send_simple_command(&command, position_ms));
                        }
                        EngineMsg::SendPlayTrack { track, reply } => {
                            let _ = reply.send(core.send_track_command("play_track", &track, None));
                        }
                        EngineMsg::SendQueueNext { track, reply } => {
                            let _ = reply.send(core.send_track_command("queue_next", &track, None));
                        }
                        EngineMsg::SendPlayQueueIndex { index, reply } => {
                            let _ = reply.send(
                                core.send_simple_command("play_queue_index", Some(index as i64)),
                            );
                        }
                        EngineMsg::SendQueueMove {
                            track_id,
                            to_index,
                            reply,
                        } => {
                            let track = Track {
                                id: track_id,
                                ..Track::default()
                            };
                            let _ = reply.send(core.send_track_command(
                                "queue_move",
                                &track,
                                Some(to_index as i64),
                            ));
                        }
                        EngineMsg::SendTrackReady { owner_id, track_id } => {
                            core.send_track_ready_msg(&owner_id, &track_id);
                        }
                        EngineMsg::SendRecapSync {
                            target,
                            payload_json,
                        } => {
                            core.send_payload_sync_msg(
                                "recap_sync",
                                target.as_deref(),
                                &payload_json,
                            );
                        }
                        EngineMsg::SendProfileSync {
                            target,
                            payload_json,
                        } => {
                            core.send_payload_sync_msg(
                                "profile_sync",
                                target.as_deref(),
                                &payload_json,
                            );
                        }
                        EngineMsg::SendVolume { volume, muted } => {
                            core.send_volume_sync_msg(volume, muted);
                        }
                        EngineMsg::ConnectTcpPeer(addr) => {
                            core.dial_tcp(addr, None);
                        }
                        EngineMsg::TriggerRefresh => {
                            core.announce_now();
                            core.do_subnet_scan();
                            core.publish_shared_state(true);
                        }
                        EngineMsg::RelayChanged => {
                            core.last_relay_queue_at = 0;
                            if core.relay.connected() {
                                core.announce_now();
                            } else {
                                core.publish_shared_state(false);
                            }
                        }
                        EngineMsg::SetStandaloneMode(standalone) => {
                            core.standalone_mode = standalone;
                            if standalone {
                                core.remote_owner_id = None;
                                core.local_owner_active = false;
                                core.pending_takeover_term = None;
                                core.pending_takeover_track_id = None;
                                core.pending_takeover_reload = None;
                                core.pending_transfer_target = None;
                                core.pending_transfer_request = None;
                                core.picked_here_from = None;
                            }
                            core.publish_shared_state(true);
                            core.announce_now();
                        }
                    }
                    if !core.running.load(Ordering::SeqCst) {
                        break;
                    }
                }
                for (_, link) in core.tcp_links.drain() {
                    link.close();
                }
                core.outbound_udp_gen.fetch_add(1, Ordering::SeqCst);
            });
    }

    pub fn stop(&self) {
        self.running.store(false, Ordering::SeqCst);
        self.relay.stop();
        if let Ok(mut g) = self.engine_tx.lock()
            && let Some(tx) = g.take()
        {
            let _ = tx.send(EngineMsg::Stop);
        }
        if let Ok(mut d) = self.devices.lock() {
            d.clear();
        }
        if let Ok(mut r) = self.remote_owner_id.lock() {
            *r = None;
        }
        if let Ok(mut s) = self.status.lock() {
            s.running = false;
            s.listener_ready = false;
        }
    }

    fn send_engine(&self, msg: EngineMsg) {
        if let Ok(g) = self.engine_tx.lock()
            && let Some(ref tx) = *g
        {
            let _ = tx.send(msg);
        }
    }

    pub fn send_engine_standalone_mode(&self, standalone: bool) {
        self.standalone.store(standalone, Ordering::Release);
        if self.running.load(Ordering::SeqCst) {
            self.send_engine(EngineMsg::SetStandaloneMode(standalone));
        }
    }

    pub fn is_standalone_mode(&self) -> bool {
        self.standalone.load(Ordering::Acquire)
    }

    pub fn take_playback_ownership(&self, user_started: bool) {
        if !self.running.load(Ordering::SeqCst) || self.is_standalone_mode() {
            return;
        }
        self.send_engine(EngineMsg::TakePlaybackOwnership {
            requested_term: None,
            handoff: user_started,
        });
    }

    pub fn claim_for_local_play(&self) {
        if !self.running.load(Ordering::SeqCst)
            || self.is_standalone_mode()
            || self.remote_owner_id().is_some()
        {
            return;
        }
        self.send_engine(EngineMsg::ClaimLocalPlay);
    }

    pub fn notify_player_ready(&self) {
        self.send_engine(EngineMsg::NotifyPlayerReady);
    }

    /// Broadcasts (or targets a peer with) an encrypted-channel Recap event packet over TCP + Relay.
    pub fn send_recap_sync(&self, target: Option<&str>, payload_json: &str) -> bool {
        if !self.running.load(Ordering::SeqCst) || rl_jvm::is_blank(payload_json) {
            return false;
        }
        self.send_engine(EngineMsg::SendRecapSync {
            target: target.map(str::to_string),
            payload_json: payload_json.to_string(),
        });
        true
    }

    /// Broadcasts (or targets a peer with) an encrypted-channel profile/settings sync packet.
    pub fn send_profile_sync(&self, target: Option<&str>, payload_json: &str) -> bool {
        if !self.running.load(Ordering::SeqCst) || rl_jvm::is_blank(payload_json) {
            return false;
        }
        self.send_engine(EngineMsg::SendProfileSync {
            target: target.map(str::to_string),
            payload_json: payload_json.to_string(),
        });
        true
    }

    /// Broadcasts a volume/mute update across LAN TCP/UDP and Relay to linked devices.
    pub fn send_volume(&self, volume: f32, muted: bool) -> bool {
        if !self.running.load(Ordering::SeqCst) || self.is_standalone_mode() {
            return false;
        }
        self.send_engine(EngineMsg::SendVolume {
            volume: volume.clamp(0.0, 1.0),
            muted,
        });
        true
    }

    pub fn select_playback_device(&self, device_id: &str) -> bool {
        let (reply, rx) = mpsc::channel();
        self.send_engine(EngineMsg::SelectPlaybackDevice {
            device_id: device_id.to_string(),
            reply,
        });
        rx.recv_timeout(Duration::from_millis(800)).unwrap_or(false)
    }

    pub fn send_command(&self, command: &str, position_ms: Option<i64>) -> bool {
        let (reply, rx) = mpsc::channel();
        self.send_engine(EngineMsg::SendCommand {
            command: command.to_string(),
            position_ms,
            reply,
        });
        rx.recv_timeout(Duration::from_millis(800)).unwrap_or(false)
    }

    pub fn send_play_track(&self, track: Track) -> bool {
        let (reply, rx) = mpsc::channel();
        self.send_engine(EngineMsg::SendPlayTrack { track, reply });
        rx.recv_timeout(Duration::from_millis(800)).unwrap_or(false)
    }

    pub fn send_queue_next(&self, track: Track) -> bool {
        let (reply, rx) = mpsc::channel();
        self.send_engine(EngineMsg::SendQueueNext { track, reply });
        rx.recv_timeout(Duration::from_millis(800)).unwrap_or(false)
    }

    pub fn send_play_queue_index(&self, index: usize) -> bool {
        let (reply, rx) = mpsc::channel();
        self.send_engine(EngineMsg::SendPlayQueueIndex { index, reply });
        rx.recv_timeout(Duration::from_millis(800)).unwrap_or(false)
    }

    pub fn send_queue_move(&self, track_id: &str, to_index: usize) -> bool {
        let (reply, rx) = mpsc::channel();
        self.send_engine(EngineMsg::SendQueueMove {
            track_id: track_id.to_string(),
            to_index,
            reply,
        });
        rx.recv_timeout(Duration::from_millis(800)).unwrap_or(false)
    }

    pub fn send_track_ready(&self, owner_id: &str, track_id: &str) {
        self.send_engine(EngineMsg::SendTrackReady {
            owner_id: owner_id.to_string(),
            track_id: track_id.to_string(),
        });
    }

    pub fn trigger_refresh(&self) {
        self.send_engine(EngineMsg::TriggerRefresh);
    }

    pub fn connect_tcp_peer(&self, addr: SocketAddr) {
        self.send_engine(EngineMsg::ConnectTcpPeer(addr));
    }

    pub fn receive_bluetooth(&self, raw: &str) {
        self.send_engine(EngineMsg::Packet {
            raw: raw.to_string(),
            source_ip: None,
            source_port: self.udp_port as i32,
            via_link_id: None,
        });
    }

    pub fn set_bluetooth_sender(&self, sender: Option<BluetoothSender>) {
        if let Ok(mut g) = self.bluetooth_sender.lock() {
            *g = sender;
        }
    }

    pub fn send_tcp_line(&self, target_addr: &str, payload: &str) -> bool {
        let Ok(addr) = target_addr.parse::<SocketAddr>() else {
            return false;
        };
        let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(2)) else {
            return false;
        };
        stream
            .write_all(payload.as_bytes())
            .and_then(|()| stream.write_all(b"\n"))
            .and_then(|()| stream.flush())
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_normalizes_trim_and_lowercase() {
        assert_eq!(
            account_fingerprint("  User@Example.COM "),
            account_fingerprint("user@example.com")
        );
        assert_eq!(account_fingerprint("abc").len(), 64);
    }

    #[test]
    fn stable_order_sorts_by_trimmed_lower_name_platform_id() {
        let input = vec![
            ConnectDevice {
                id: "2".into(),
                name: "Beta".into(),
                platform: "windows".into(),
                last_seen_ms: 500,
                is_playback_device: false,
                over_internet: false,
                standalone: false,
            },
            ConnectDevice {
                id: "1".into(),
                name: " alpha ".into(),
                platform: "android".into(),
                last_seen_ms: 100,
                is_playback_device: true,
                over_internet: false,
                standalone: false,
            },
            ConnectDevice {
                id: "0".into(),
                name: "alpha".into(),
                platform: "android".into(),
                last_seen_ms: 200,
                is_playback_device: false,
                over_internet: false,
                standalone: false,
            },
        ];
        let ordered = stable_device_order(input);
        let ids: Vec<&str> = ordered.iter().map(|d| d.id.as_str()).collect();
        assert_eq!(ids, vec!["0", "1", "2"]);
    }

    #[test]
    fn owner_wins_covers_priority_rules() {
        let base = OwnerWinsInput {
            sender: "peerB".into(),
            incoming_term: 5,
            claimant_playing: Some(true),
            handoff: false,
            current_remote: None,
            pending_transfer_target: None,
            owner_term: 5,
            remote_last_seen_ms: 1000,
            local_playing: false,
            local_owner_active: true,
            local_id: "peerA".into(),
            now_ms: 2000,
        };
        // Same term tie-breaker: peerB > peerA -> true
        assert!(owner_wins(&base));
        // Local actively playing and no remote -> false
        assert!(!owner_wins(&OwnerWinsInput {
            local_playing: true,
            ..base.clone()
        }));
        // Handoff with strictly newer term -> true even if local playing
        assert!(owner_wins(&OwnerWinsInput {
            local_playing: true,
            handoff: true,
            incoming_term: 6,
            ..base.clone()
        }));
        // Current remote gone silent > 4000ms and claimant playing -> true
        assert!(owner_wins(&OwnerWinsInput {
            current_remote: Some("other".into()),
            now_ms: 6000,
            remote_last_seen_ms: 1000,
            ..base
        }));
    }

    #[test]
    fn loopback_two_engines_discover_mirror_command_and_handoff() {
        // Bind two OS-assigned UDP ports so test never collides with desktop instance
        let u1 = UdpSocket::bind("127.0.0.1:0").expect("u1");
        let port_udp = u1.local_addr().expect("u1 addr").port();
        drop(u1);
        let t1 = TcpListener::bind("127.0.0.1:0").expect("t1");
        let port_tcp_a = t1.local_addr().expect("t1 addr").port();
        let t2 = TcpListener::bind("127.0.0.1:0").expect("t2");
        let port_tcp_b = t2.local_addr().expect("t2 addr").port();
        drop(t1);
        drop(t2);

        let a_state = Arc::new(Mutex::new(ConnectPlaybackState {
            owner_id: "dev_a".into(),
            track: Some(Track {
                id: "trk_1".into(),
                title: "Track One".into(),
                artist: "Artist A".into(),
                duration_ms: 180_000,
                ..Track::default()
            }),
            position_ms: 12_000,
            duration_ms: 180_000,
            is_playing: true,
            sent_at_ms: 0,
            queue: vec![Track {
                id: "trk_1".into(),
                title: "Track One".into(),
                artist: "Artist A".into(),
                duration_ms: 180_000,
                ..Track::default()
            }],
            queue_index: 0,
            is_ready: true,
            volume_milli: Some(820),
            muted: Some(false),
        }));
        let b_state = Arc::new(Mutex::new(ConnectPlaybackState {
            owner_id: "dev_b".into(),
            track: None,
            position_ms: 0,
            duration_ms: 0,
            is_playing: false,
            sent_at_ms: 0,
            queue: Vec::new(),
            queue_index: 0,
            is_ready: true,
            volume_milli: None,
            muted: None,
        }));

        let (a_tx, a_rx) = mpsc::channel::<ConnectEvent>();
        let (b_tx, b_rx) = mpsc::channel::<ConnectEvent>();

        let eng_a =
            LanConnectEngine::with_ports("dev_a", port_udp, port_tcp_a, false, Some(String::new()));
        let eng_b =
            LanConnectEngine::with_ports("dev_b", port_udp, port_tcp_b, false, Some(String::new()));

        let a_state_p = Arc::clone(&a_state);
        eng_a.start_full(
            &["email:test@example.com".into()],
            "Desktop A",
            Arc::new(move || a_state_p.lock().ok().map(|g| g.clone())),
            Arc::new(move |ev| {
                let _ = a_tx.send(ev);
            }),
            false,
        );
        std::thread::sleep(Duration::from_millis(40));
        let b_state_p = Arc::clone(&b_state);
        eng_b.start_full(
            &["email:test@example.com".into()],
            "Desktop B (KMP)",
            Arc::new(move || b_state_p.lock().ok().map(|g| g.clone())),
            Arc::new(move |ev| {
                let _ = b_tx.send(ev);
            }),
            false,
        );

        // Ensure direct loopback link regardless of multicast availability in sandbox
        eng_b.connect_tcp_peer(SocketAddr::V4(SocketAddrV4::new(
            Ipv4Addr::LOCALHOST,
            port_tcp_a,
        )));
        std::thread::sleep(Duration::from_millis(60));
        eng_a.take_playback_ownership(true);

        // Wait up to 3s for B to see A as playback owner
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        let mut b_saw_state = false;
        while std::time::Instant::now() < deadline {
            if let Ok(ev) = b_rx.recv_timeout(Duration::from_millis(100))
                && let ConnectEvent::RemoteState(st) = ev
                && st.track.as_ref().is_some_and(|t| t.id == "trk_1")
            {
                b_saw_state = true;
                break;
            }
        }
        assert!(b_saw_state, "Engine B should mirror Engine A track state");
        assert!(eng_b.has_remote_playback_device());
        assert_eq!(eng_b.remote_owner_id().as_deref(), Some("dev_a"));

        // B sends play/pause + seek to A
        assert!(eng_b.send_command("seek", Some(45_000)));
        let mut a_got_seek = false;
        let deadline2 = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline2 {
            if let Ok(ConnectEvent::Command {
                command,
                position_ms,
                ..
            }) = a_rx.recv_timeout(Duration::from_millis(100))
                && command == "seek"
                && position_ms == Some(45_000)
            {
                a_got_seek = true;
                break;
            }
        }
        assert!(
            a_got_seek,
            "Engine A should receive seek command from Engine B"
        );

        assert!(eng_a.send_recap_sync(
            Some("dev_b"),
            r#"{"v":1,"events":[{"trackId":"trk_1","atMs":1780000000000,"playTimeMs":200000}]}"#
        ));
        let mut b_got_recap = false;
        let deadline3 = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline3 {
            if let Ok(ConnectEvent::RecapSync {
                sender,
                payload_json,
            }) = b_rx.recv_timeout(Duration::from_millis(100))
                && sender == "dev_a"
                && payload_json.contains("trk_1")
            {
                b_got_recap = true;
                break;
            }
        }
        assert!(
            b_got_recap,
            "Engine B should receive RecapSync payload from Engine A"
        );

        assert!(eng_a.send_profile_sync(
            Some("dev_b"),
            r#"{"updatedAtMs":1780000000000,"requestReply":false,"prefs":{"lyricsTextSize":"40"},"pinnedTracks":[]}"#
        ));
        let mut b_got_profile = false;
        let deadline4 = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline4 {
            if let Ok(ConnectEvent::ProfileSync {
                sender,
                payload_json,
            }) = b_rx.recv_timeout(Duration::from_millis(100))
                && sender == "dev_a"
                && payload_json.contains("lyricsTextSize")
            {
                b_got_profile = true;
                break;
            }
        }
        assert!(
            b_got_profile,
            "Engine B should receive ProfileSync payload from Engine A"
        );

        assert!(eng_b.send_volume(0.37, false));
        assert!(eng_b.send_volume(0.41, false));
        let mut seen_volumes = Vec::new();
        let deadline5 = std::time::Instant::now() + Duration::from_secs(2);
        while std::time::Instant::now() < deadline5 {
            if let Ok(ConnectEvent::VolumeSync {
                sender,
                volume,
                muted,
            }) = a_rx.recv_timeout(Duration::from_millis(100))
                && sender == "dev_b"
                && !muted
            {
                seen_volumes.push(volume);
                if seen_volumes.len() >= 2 {
                    break;
                }
            }
        }
        assert!(
            seen_volumes.iter().any(|&v| (v - 0.37).abs() < 0.01)
                && seen_volumes.iter().any(|&v| (v - 0.41).abs() < 0.01),
            "Engine A should receive both rapid VolumeSync payloads from Engine B, got {seen_volumes:?}"
        );

        eng_a.stop();
        eng_b.stop();
    }

    #[test]
    fn standalone_mode_isolates_playback_and_volume_while_keeping_recap_sync() {
        let u1 = UdpSocket::bind("127.0.0.1:0").expect("u1");
        let port_a_udp = u1.local_addr().expect("u1 addr").port();
        drop(u1);
        let u2 = UdpSocket::bind("127.0.0.1:0").expect("u2");
        let port_b_udp = u2.local_addr().expect("u2 addr").port();
        drop(u2);
        let t1 = TcpListener::bind("127.0.0.1:0").expect("t1");
        let port_a_tcp = t1.local_addr().expect("t1 addr").port();
        let t2 = TcpListener::bind("127.0.0.1:0").expect("t2");
        let port_b_tcp = t2.local_addr().expect("t2 addr").port();
        drop(t1);
        drop(t2);
        let eng_a = LanConnectEngine::with_ports("dev_a", port_a_udp, port_a_tcp, false, None);
        let eng_b = LanConnectEngine::with_ports("dev_b", port_b_udp, port_b_tcp, false, None);

        let a_state = Arc::new(Mutex::new(ConnectPlaybackState {
            owner_id: "dev_a".into(),
            track: Some(Track {
                id: "trk_a".into(),
                title: "Song A".into(),
                artist: "Artist A".into(),
                duration_ms: 180_000,
                ..Track::default()
            }),
            position_ms: 15_000,
            duration_ms: 180_000,
            is_playing: true,
            sent_at_ms: 0,
            queue: Vec::new(),
            queue_index: 0,
            is_ready: true,
            volume_milli: Some(800),
            muted: Some(false),
        }));
        let b_state = Arc::new(Mutex::new(ConnectPlaybackState {
            owner_id: "dev_b".into(),
            track: Some(Track {
                id: "trk_b".into(),
                title: "Song B".into(),
                artist: "Artist B".into(),
                duration_ms: 210_000,
                ..Track::default()
            }),
            position_ms: 30_000,
            duration_ms: 210_000,
            is_playing: true,
            sent_at_ms: 0,
            queue: Vec::new(),
            queue_index: 0,
            is_ready: true,
            volume_milli: Some(600),
            muted: Some(false),
        }));

        eng_b.send_engine_standalone_mode(true);

        let (a_tx, a_rx) = mpsc::channel();
        let (b_tx, b_rx) = mpsc::channel();
        let keys = vec!["sync:standalone_test".to_string()];

        eng_a.start_full(
            &keys,
            "Desktop A",
            Arc::new({
                let s = Arc::clone(&a_state);
                move || s.lock().ok().and_then(|g| Some(g.clone()))
            }),
            Arc::new(move |ev| {
                let _ = a_tx.send(ev);
            }),
            false,
        );
        eng_b.start_full(
            &keys,
            "Phone B",
            Arc::new({
                let s = Arc::clone(&b_state);
                move || s.lock().ok().and_then(|g| Some(g.clone()))
            }),
            Arc::new(move |ev| {
                let _ = b_tx.send(ev);
            }),
            false,
        );

        eng_b.send_engine(EngineMsg::ConnectTcpPeer(SocketAddr::V4(
            SocketAddrV4::new(Ipv4Addr::LOCALHOST, port_a_tcp),
        )));

        let mut paired_standalone = false;
        let deadline = std::time::Instant::now() + Duration::from_secs(4);
        while std::time::Instant::now() < deadline {
            if eng_a
                .devices()
                .iter()
                .any(|d| d.id == "dev_b" && d.standalone)
                && eng_b.devices().iter().any(|d| d.id == "dev_a")
            {
                paired_standalone = true;
                break;
            }
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            paired_standalone,
            "Engine A should see standalone Engine B via TCP discovery"
        );

        eng_a.take_playback_ownership(true);
        assert!(!eng_b.send_volume(0.25, true));
        eng_a.send_volume(0.90, false);

        let mut b_got_remote_or_vol = false;
        let mut b_got_recap = false;
        assert!(eng_a.send_recap_sync(
            Some("dev_b"),
            r#"{"v":1,"events":[{"trackId":"trk_a","atMs":1780000000000,"playTimeMs":180000}]}"#
        ));

        let deadline2 = std::time::Instant::now() + Duration::from_millis(1200);
        while std::time::Instant::now() < deadline2 {
            if let Ok(ev) = b_rx.recv_timeout(Duration::from_millis(50)) {
                match ev {
                    ConnectEvent::RemoteState(_)
                    | ConnectEvent::Command { .. }
                    | ConnectEvent::VolumeSync { .. }
                    | ConnectEvent::TakeoverPrepare(_) => b_got_remote_or_vol = true,
                    ConnectEvent::RecapSync { payload_json, .. }
                        if payload_json.contains("trk_a") =>
                    {
                        b_got_recap = true;
                    }
                    _ => {}
                }
            }
        }
        while a_rx.try_recv().is_ok() {}
        assert!(
            !b_got_remote_or_vol,
            "Standalone Engine B must never receive RemoteState, Command, or VolumeSync"
        );
        assert!(
            b_got_recap,
            "Standalone Engine B must still receive RecapSync from Engine A"
        );
        assert_eq!(eng_b.remote_owner_id(), None);
        assert_eq!(eng_a.remote_owner_id(), None);

        eng_a.stop();
        eng_b.stop();
    }
}
