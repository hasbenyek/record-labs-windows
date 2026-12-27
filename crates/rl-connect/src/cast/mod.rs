//! Cross-platform Google Cast (mDNS + Cast v2 TLS/Protobuf) and DLNA/UPnP (SSDP + SOAP) engine.
//!
//! Zero background threads or sockets run while idle: discovery only runs on demand via
//! `discover_once()`, and a single session worker + local media proxy exist only while casting.

pub mod chromecast;
pub mod dlna;
pub mod mdns;
pub mod proxy;

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use self::chromecast::ChromecastClient;
use self::dlna::DlnaClient;
use self::proxy::CastMediaProxy;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CastProtocol {
    GoogleCast,
    Dlna,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CastDevice {
    pub id: String,
    pub name: String,
    pub model: String,
    pub ip: Ipv4Addr,
    pub port: u16,
    pub protocol: CastProtocol,
    pub supports_video: bool,
    pub location_url: Option<String>,
    pub control_url: Option<String>,
    pub rendering_control_url: Option<String>,
}

#[derive(Debug, Clone)]
pub enum CastMediaSource {
    File(PathBuf),
    Url {
        url: String,
        headers: HashMap<String, String>,
    },
}

#[derive(Debug, Clone)]
pub struct CastMediaItem {
    pub track_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork_url: Option<String>,
    pub duration_ms: i64,
    pub content_type: String,
    pub source: CastMediaSource,
    pub start_position_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CastSessionState {
    pub device_id: String,
    pub device_name: String,
    pub protocol: CastProtocol,
    pub connected: bool,
    pub is_playing: bool,
    pub is_buffering: bool,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub volume: f32,
    pub muted: bool,
    pub track_id: Option<String>,
}

#[derive(Debug, Clone)]
pub enum CastEvent {
    DevicesChanged(Vec<CastDevice>),
    SessionUpdated(Option<CastSessionState>),
    TrackFinished { device_id: String, track_id: String },
    StatusToast(String),
    Error(String),
}

enum SessionCmd {
    LoadMedia(CastMediaItem),
    SetPlaying(bool),
    Seek(i64),
    SetVolume { volume: f32, muted: bool },
    Disconnect,
}

struct ActiveSession {
    device_id: String,
    cmd_tx: mpsc::Sender<SessionCmd>,
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

pub struct CastEngine {
    event_tx: mpsc::Sender<CastEvent>,
    devices: Arc<Mutex<Vec<CastDevice>>>,
    discovering: Arc<AtomicBool>,
    session: Mutex<Option<ActiveSession>>,
}

impl CastEngine {
    pub fn new(event_tx: mpsc::Sender<CastEvent>) -> Self {
        Self {
            event_tx,
            devices: Arc::new(Mutex::new(Vec::new())),
            discovering: Arc::new(AtomicBool::new(false)),
            session: Mutex::new(None),
        }
    }

    pub fn is_session_active(&self) -> bool {
        self.session.lock().ok().is_some_and(|g| g.is_some())
    }

    pub fn cached_devices(&self) -> Vec<CastDevice> {
        self.devices.lock().map(|g| g.clone()).unwrap_or_default()
    }

    /// Runs a single bounded mDNS + SSDP LAN discovery pass on a short-lived background thread.
    pub fn discover_once(&self) {
        if self.discovering.swap(true, Ordering::AcqRel) {
            return;
        }
        let discovering = Arc::clone(&self.discovering);
        let devices_slot = Arc::clone(&self.devices);
        let event_tx = self.event_tx.clone();

        let _ = thread::Builder::new()
            .name("rl-cast-discover".to_string())
            .spawn(move || {
                let cast_handle =
                    thread::spawn(|| mdns::discover_google_cast(Duration::from_millis(1800)));
                let dlna_handle =
                    thread::spawn(|| dlna::discover_dlna(Duration::from_millis(1800)));

                let mut merged = cast_handle.join().unwrap_or_default();
                let dlna_devs = dlna_handle.join().unwrap_or_default();
                for d in dlna_devs {
                    // Avoid duplicate entries when a TV advertises both Cast and DLNA on the same IP.
                    let dup_ip_name = merged
                        .iter()
                        .any(|c| c.ip == d.ip && c.name.eq_ignore_ascii_case(&d.name));
                    if !dup_ip_name {
                        merged.push(d);
                    }
                }
                merged.sort_by(|a, b| {
                    let ord_proto = match (a.protocol, b.protocol) {
                        (CastProtocol::GoogleCast, CastProtocol::Dlna) => std::cmp::Ordering::Less,
                        (CastProtocol::Dlna, CastProtocol::GoogleCast) => {
                            std::cmp::Ordering::Greater
                        }
                        _ => std::cmp::Ordering::Equal,
                    };
                    ord_proto.then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                });

                if let Ok(mut guard) = devices_slot.lock() {
                    *guard = merged.clone();
                }
                discovering.store(false, Ordering::Release);
                let _ = event_tx.send(CastEvent::DevicesChanged(merged));
            });
    }

    pub fn connect_and_load(&self, device_id: &str, initial_item: Option<CastMediaItem>) {
        let device = {
            let Ok(guard) = self.devices.lock() else {
                return;
            };
            guard.iter().find(|d| d.id == device_id).cloned()
        };
        let Some(device) = device else {
            let _ = self.event_tx.send(CastEvent::Error(
                "Selected cast device is no longer available.".into(),
            ));
            return;
        };

        self.disconnect();

        let (cmd_tx, cmd_rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let event_tx = self.event_tx.clone();
        let dev_id = device.id.clone();

        let spawned = thread::Builder::new()
            .name("rl-cast-session".to_string())
            .spawn(move || match device.protocol {
                CastProtocol::GoogleCast => {
                    run_chromecast_session(device, initial_item, cmd_rx, stop_bg, event_tx);
                }
                CastProtocol::Dlna => {
                    run_dlna_session(device, initial_item, cmd_rx, stop_bg, event_tx);
                }
            });

        match spawned {
            Ok(handle) => {
                if let Ok(mut guard) = self.session.lock() {
                    *guard = Some(ActiveSession {
                        device_id: dev_id,
                        cmd_tx,
                        stop,
                        handle,
                    });
                }
            }
            Err(e) => {
                let _ = self.event_tx.send(CastEvent::Error(format!(
                    "Failed to start cast session: {e}"
                )));
            }
        }
    }

    pub fn load_media(&self, item: CastMediaItem) {
        if let Ok(guard) = self.session.lock() {
            if let Some(ref active) = *guard {
                let _ = active.cmd_tx.send(SessionCmd::LoadMedia(item));
            }
        }
    }

    pub fn set_playing(&self, playing: bool) {
        if let Ok(guard) = self.session.lock() {
            if let Some(ref active) = *guard {
                let _ = active.cmd_tx.send(SessionCmd::SetPlaying(playing));
            }
        }
    }

    pub fn seek_ms(&self, pos_ms: i64) {
        if let Ok(guard) = self.session.lock() {
            if let Some(ref active) = *guard {
                let _ = active.cmd_tx.send(SessionCmd::Seek(pos_ms));
            }
        }
    }

    pub fn set_volume(&self, volume: f32, muted: bool) {
        if let Ok(guard) = self.session.lock() {
            if let Some(ref active) = *guard {
                let _ = active.cmd_tx.send(SessionCmd::SetVolume { volume, muted });
            }
        }
    }

    pub fn active_device_id(&self) -> Option<String> {
        self.session
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|s| s.device_id.clone()))
    }

    pub fn disconnect(&self) {
        let taken = self.session.lock().ok().and_then(|mut g| g.take());
        if let Some(active) = taken {
            active.stop.store(true, Ordering::Release);
            let _ = active.cmd_tx.send(SessionCmd::Disconnect);
            // Join in a short helper thread so UI callers never block on slow sockets.
            let _ = thread::spawn(move || {
                let _ = active.handle.join();
            });
        }
    }
}

impl Drop for CastEngine {
    fn drop(&mut self) {
        let taken = self.session.lock().ok().and_then(|mut g| g.take());
        if let Some(active) = taken {
            active.stop.store(true, Ordering::Release);
            let _ = active.cmd_tx.send(SessionCmd::Disconnect);
        }
    }
}

fn direct_https_url(item: &CastMediaItem) -> Option<String> {
    match &item.source {
        CastMediaSource::Url { url, .. }
            if url.starts_with("https://") || url.starts_with("http://") =>
        {
            Some(url.clone())
        }
        _ => None,
    }
}

fn run_chromecast_session(
    device: CastDevice,
    initial_item: Option<CastMediaItem>,
    cmd_rx: mpsc::Receiver<SessionCmd>,
    stop: Arc<AtomicBool>,
    event_tx: mpsc::Sender<CastEvent>,
) {
    let proxy = match CastMediaProxy::start() {
        Ok(p) => p,
        Err(e) => {
            let _ = event_tx.send(CastEvent::Error(e));
            let _ = event_tx.send(CastEvent::SessionUpdated(None));
            return;
        }
    };

    let mut client = match ChromecastClient::connect(device.ip, device.port) {
        Ok(c) => c,
        Err(e) => {
            let _ = event_tx.send(CastEvent::Error(format!(
                "Could not connect to {}: {e}",
                device.name
            )));
            let _ = event_tx.send(CastEvent::SessionUpdated(None));
            return;
        }
    };

    let mut state = CastSessionState {
        device_id: device.id.clone(),
        device_name: device.name.clone(),
        protocol: CastProtocol::GoogleCast,
        connected: true,
        is_playing: false,
        is_buffering: initial_item.is_some(),
        position_ms: initial_item
            .as_ref()
            .map_or(0, |i| i.start_position_ms.max(0)),
        duration_ms: initial_item.as_ref().map_or(0, |i| i.duration_ms.max(0)),
        volume: client.volume,
        muted: client.muted,
        track_id: initial_item.as_ref().map(|i| i.track_id.clone()),
    };
    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
    let _ = event_tx.send(CastEvent::StatusToast(format!(
        "Connected to {}",
        device.name
    )));

    let mut current_item: Option<CastMediaItem> = None;
    let mut proxy_hit_check: Option<(Arc<AtomicU64>, Instant, bool)> = None;
    let mut last_status_poll = Instant::now();
    let mut finished_emitted_for: Option<String> = None;

    if let Some(item) = initial_item {
        let (url, hits) = proxy.register(device.ip, item.source.clone(), &item.content_type);
        if let Err(e) = client.load_media(&item, &url) {
            let _ = event_tx.send(CastEvent::Error(e));
        } else {
            proxy_hit_check = Some((hits, Instant::now(), false));
            current_item = Some(item);
        }
    }

    while !stop.load(Ordering::Acquire) {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                SessionCmd::LoadMedia(item) => {
                    state.track_id = Some(item.track_id.clone());
                    state.position_ms = item.start_position_ms.max(0);
                    state.duration_ms = item.duration_ms.max(0);
                    state.is_buffering = true;
                    finished_emitted_for = None;
                    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
                    let (url, hits) =
                        proxy.register(device.ip, item.source.clone(), &item.content_type);
                    if let Err(e) = client.load_media(&item, &url) {
                        let _ = event_tx.send(CastEvent::Error(e));
                    } else {
                        proxy_hit_check = Some((hits, Instant::now(), false));
                        current_item = Some(item);
                    }
                }
                SessionCmd::SetPlaying(playing) => {
                    let _ = client.set_playing(playing);
                    state.is_playing = playing;
                    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
                }
                SessionCmd::Seek(pos_ms) => {
                    let _ = client.seek_ms(pos_ms);
                    state.position_ms = pos_ms.max(0);
                    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
                }
                SessionCmd::SetVolume { volume, muted } => {
                    let _ = client.set_volume(volume, muted);
                    state.volume = volume.clamp(0.0, 1.0);
                    state.muted = muted;
                    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
                }
                SessionCmd::Disconnect => {
                    stop.store(true, Ordering::Release);
                    break;
                }
            }
        }
        if stop.load(Ordering::Acquire) {
            break;
        }

        // Firewall fallback: if local proxy got 0 requests within 4s, retry with direct HTTPS URL.
        if let Some((ref hits, started_at, ref mut retried)) = proxy_hit_check {
            if !*retried
                && hits.load(Ordering::Relaxed) == 0
                && started_at.elapsed() >= Duration::from_secs(4)
            {
                *retried = true;
                if let Some(ref item) = current_item {
                    if let Some(direct_url) = direct_https_url(item) {
                        let _ = client.load_media(item, &direct_url);
                    }
                }
            }
        }

        if let Err(e) = client.send_ping_if_due() {
            let _ = event_tx.send(CastEvent::Error(e));
            break;
        }

        if last_status_poll.elapsed() >= Duration::from_secs(1) {
            last_status_poll = Instant::now();
            let _ = client.send_media_status_request();
        }

        match client.try_read() {
            Ok(Some(msg)) => {
                let prev_vol = state.volume;
                let prev_muted = state.muted;
                if let Some(ms) = client.handle_system_message(&msg) {
                    state.position_ms = ms.current_time_ms;
                    if ms.duration_ms > 0 {
                        state.duration_ms = ms.duration_ms;
                    }
                    state.is_playing = ms.player_state == "PLAYING";
                    state.is_buffering = ms.player_state == "BUFFERING";
                    if ms.player_state == "IDLE" && ms.idle_reason.as_deref() == Some("FINISHED") {
                        if let Some(ref tid) = state.track_id {
                            if finished_emitted_for.as_deref() != Some(tid.as_str()) {
                                finished_emitted_for = Some(tid.clone());
                                let _ = event_tx.send(CastEvent::TrackFinished {
                                    device_id: device.id.clone(),
                                    track_id: tid.clone(),
                                });
                            }
                        }
                    }
                    state.volume = client.volume;
                    state.muted = client.muted;
                    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
                } else if (client.volume - prev_vol).abs() > 0.01 || client.muted != prev_muted {
                    state.volume = client.volume;
                    state.muted = client.muted;
                    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
                }
            }
            Ok(None) => {}
            Err(e) => {
                let _ = event_tx.send(CastEvent::Error(e));
                break;
            }
        }
    }

    client.stop_and_close();
    let _ = event_tx.send(CastEvent::SessionUpdated(None));
}

fn run_dlna_session(
    device: CastDevice,
    initial_item: Option<CastMediaItem>,
    cmd_rx: mpsc::Receiver<SessionCmd>,
    stop: Arc<AtomicBool>,
    event_tx: mpsc::Sender<CastEvent>,
) {
    let proxy = match CastMediaProxy::start() {
        Ok(p) => p,
        Err(e) => {
            let _ = event_tx.send(CastEvent::Error(e));
            let _ = event_tx.send(CastEvent::SessionUpdated(None));
            return;
        }
    };

    let client = match DlnaClient::new(&device) {
        Ok(c) => c,
        Err(e) => {
            let _ = event_tx.send(CastEvent::Error(e));
            let _ = event_tx.send(CastEvent::SessionUpdated(None));
            return;
        }
    };

    let mut state = CastSessionState {
        device_id: device.id.clone(),
        device_name: device.name.clone(),
        protocol: CastProtocol::Dlna,
        connected: true,
        is_playing: false,
        is_buffering: initial_item.is_some(),
        position_ms: initial_item
            .as_ref()
            .map_or(0, |i| i.start_position_ms.max(0)),
        duration_ms: initial_item.as_ref().map_or(0, |i| i.duration_ms.max(0)),
        volume: 1.0,
        muted: false,
        track_id: initial_item.as_ref().map(|i| i.track_id.clone()),
    };
    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
    let _ = event_tx.send(CastEvent::StatusToast(format!(
        "Connected to {}",
        device.name
    )));

    let mut finished_emitted_for: Option<String> = None;
    let mut ever_played = false;

    let load_item = |item: &CastMediaItem, state: &mut CastSessionState| {
        let (url, _) = proxy.register(device.ip, item.source.clone(), &item.content_type);
        let _ = client.stop();
        if let Err(e) = client.set_av_transport_uri(item, &url) {
            let _ = event_tx.send(CastEvent::Error(e));
            return false;
        }
        if let Err(e) = client.play() {
            let _ = event_tx.send(CastEvent::Error(e));
            return false;
        }
        if item.start_position_ms > 2_000 {
            let _ = client.seek_ms(item.start_position_ms);
        }
        state.is_playing = true;
        state.is_buffering = false;
        true
    };

    if let Some(ref item) = initial_item {
        let _ = load_item(item, &mut state);
        let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
    }

    let mut last_poll = Instant::now();
    while !stop.load(Ordering::Acquire) {
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                SessionCmd::LoadMedia(item) => {
                    state.track_id = Some(item.track_id.clone());
                    state.position_ms = item.start_position_ms.max(0);
                    state.duration_ms = item.duration_ms.max(0);
                    state.is_buffering = true;
                    finished_emitted_for = None;
                    ever_played = false;
                    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
                    let _ = load_item(&item, &mut state);
                    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
                }
                SessionCmd::SetPlaying(playing) => {
                    let _ = if playing {
                        client.play()
                    } else {
                        client.pause()
                    };
                    state.is_playing = playing;
                    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
                }
                SessionCmd::Seek(pos_ms) => {
                    let _ = client.seek_ms(pos_ms);
                    state.position_ms = pos_ms.max(0);
                    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
                }
                SessionCmd::SetVolume { volume, muted } => {
                    let _ = client.set_volume(volume);
                    let _ = client.set_mute(muted);
                    state.volume = volume.clamp(0.0, 1.0);
                    state.muted = muted;
                    let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
                }
                SessionCmd::Disconnect => {
                    stop.store(true, Ordering::Release);
                    break;
                }
            }
        }
        if stop.load(Ordering::Acquire) {
            break;
        }

        if last_poll.elapsed() >= Duration::from_secs(1) {
            last_poll = Instant::now();
            if let Ok((pos, dur)) = client.get_position_info() {
                state.position_ms = pos;
                if dur > 0 {
                    state.duration_ms = dur;
                }
            }
            if let Ok(tstate) = client.get_transport_state() {
                match tstate.as_str() {
                    "PLAYING" => {
                        ever_played = true;
                        state.is_playing = true;
                        state.is_buffering = false;
                    }
                    "PAUSED_PLAYBACK" => {
                        state.is_playing = false;
                        state.is_buffering = false;
                    }
                    "TRANSITIONING" => {
                        state.is_buffering = true;
                    }
                    "STOPPED" if ever_played => {
                        state.is_playing = false;
                        state.is_buffering = false;
                        if let Some(ref tid) = state.track_id {
                            if finished_emitted_for.as_deref() != Some(tid.as_str()) {
                                finished_emitted_for = Some(tid.clone());
                                let _ = event_tx.send(CastEvent::TrackFinished {
                                    device_id: device.id.clone(),
                                    track_id: tid.clone(),
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
            let _ = event_tx.send(CastEvent::SessionUpdated(Some(state.clone())));
        }

        thread::sleep(Duration::from_millis(120));
    }

    let _ = client.stop();
    let _ = event_tx.send(CastEvent::SessionUpdated(None));
}
