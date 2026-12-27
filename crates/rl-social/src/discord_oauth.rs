//! Discord OAuth2 PKCE + Gateway Rich Presence for Android,
//! ported from KMP Android (`DiscordAuth.kt`, `DiscordGateway.kt`,
//! `DiscordExternalAssets.kt`, `DiscordPresence.kt`, `DiscordRpcManager.kt`,
//! `DiscordReconnectStrategy.kt`, and `AndroidDiscord.kt`).

use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64_STANDARD;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64_URL_SAFE_NO_PAD;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use tungstenite::Message as WsMessage;
use tungstenite::WebSocket;
use tungstenite::stream::MaybeTlsStream;

use crate::discord::{
    APPLICATION_ID, DiscordActivityContent, DiscordPlayback, DiscordReadyUser, DiscordSettings,
    PAUSE_CLEAR_MS, build_content, same_content,
};

pub const DISCORD_REDIRECT_URI: &str = "recordlabsdiscord://oauth2/callback";
pub const DISCORD_SCOPES: &str = "openid sdk.social_layer_presence";
pub const DISCORD_OAUTH_AUTHORIZE: &str = "https://discord.com/oauth2/authorize";
pub const DISCORD_OAUTH_TOKEN: &str = "https://discord.com/api/v10/oauth2/token";
pub const DISCORD_GATEWAY_URL: &str = "wss://gateway.discord.gg/?v=10&encoding=json";
pub const DISCORD_USERS_ME_URL: &str = "https://discord.com/api/v10/users/@me";
const CLIENT_VERSION: &str = "314.13 - Stable";
const CLIENT_BUILD_NUMBER: i64 = 314_013;
const RELEASE_CHANNEL: &str = "googleRelease";
const USER_AGENT_ANDROID: &str = "Discord-Android/314013;RNA";
const MAX_RECONNECT_ATTEMPTS: u32 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordPkceRequest {
    pub authorize_url: String,
    pub code_verifier: String,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscordTokenBundle {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_sec: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DiscordOAuthError {
    InvalidGrant(String),
    Transient(String),
}

impl std::fmt::Display for DiscordOAuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidGrant(m) | Self::Transient(m) => f.write_str(m),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReconnectAction {
    Resume { seq: i64 },
    ReIdentify,
    RefreshAndReIdentify,
    SurfaceFatal,
}

/// Decides reconnect strategy matching `DiscordReconnectStrategy.kt`.
pub fn decide_reconnect_action(
    close_code: u16,
    had_session: bool,
    seq: i64,
    session_id: Option<&str>,
) -> ReconnectAction {
    match close_code {
        4000 => {
            if had_session && session_id.is_some_and(|s| !s.is_empty()) && seq > 0 {
                ReconnectAction::Resume { seq }
            } else {
                ReconnectAction::ReIdentify
            }
        }
        4004 => ReconnectAction::RefreshAndReIdentify,
        4014 => ReconnectAction::SurfaceFatal,
        4001 | 4003 | 4005 | 4007 | 4009 => ReconnectAction::ReIdentify,
        _ => ReconnectAction::ReIdentify,
    }
}

fn now_sec() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn random_url_token(blocks: usize) -> String {
    let mut bytes = Vec::with_capacity(blocks * 16);
    for _ in 0..blocks {
        bytes.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    B64_URL_SAFE_NO_PAD.encode(&bytes)
}

/// Generates PKCE verifier/challenge + anti-CSRF state and Discord authorize URL.
pub fn create_pkce_request() -> DiscordPkceRequest {
    let verifier = random_url_token(4); // 64 random bytes -> 86-char URL-safe verifier
    let challenge = B64_URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let state = random_url_token(1); // 16 random bytes
    let authorize_url =
        build_authorize_url(APPLICATION_ID, DISCORD_REDIRECT_URI, &state, &challenge);
    DiscordPkceRequest {
        authorize_url,
        code_verifier: verifier,
        state,
    }
}

pub fn build_authorize_url(
    client_id: &str,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> String {
    let mut url = url::Url::parse(DISCORD_OAUTH_AUTHORIZE)
        .expect("INFALLIBLE: constant Discord authorize URL");
    url.query_pairs_mut()
        .append_pair("client_id", client_id)
        .append_pair("response_type", "code")
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("scope", DISCORD_SCOPES)
        .append_pair("state", state)
        .append_pair("code_challenge_method", "S256")
        .append_pair("code_challenge", challenge);
    url.into()
}

pub fn build_http_agent() -> ureq::Agent {
    let cfg = ureq::config::Config::builder()
        .timeout_global(Some(Duration::from_secs(15)))
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(cfg)
}

pub fn exchange_authorization_code(
    agent: &ureq::Agent,
    code: &str,
    verifier: &str,
) -> Result<DiscordTokenBundle, DiscordOAuthError> {
    perform_token_exchange(
        agent,
        &[
            ("client_id", APPLICATION_ID),
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", DISCORD_REDIRECT_URI),
            ("code_verifier", verifier),
        ],
    )
}

pub fn refresh_access_token(
    agent: &ureq::Agent,
    refresh_token: &str,
) -> Result<DiscordTokenBundle, DiscordOAuthError> {
    perform_token_exchange(
        agent,
        &[
            ("client_id", APPLICATION_ID),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
        ],
    )
}

fn perform_token_exchange(
    agent: &ureq::Agent,
    params: &[(&str, &str)],
) -> Result<DiscordTokenBundle, DiscordOAuthError> {
    let form_body: String = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params.iter().copied())
        .finish();
    let mut resp = agent
        .post(DISCORD_OAUTH_TOKEN)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .header("Accept", "application/json")
        .send(form_body.as_str())
        .map_err(|e| DiscordOAuthError::Transient(format!("Network failure: {e}")))?;

    let status = resp.status().as_u16();
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| DiscordOAuthError::Transient(format!("Failed reading token response: {e}")))?;

    if (200..300).contains(&status) {
        let json: Value = serde_json::from_str(&body)
            .map_err(|e| DiscordOAuthError::Transient(format!("Invalid token JSON: {e}")))?;
        let access_token = json
            .get("access_token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if access_token.is_empty() {
            return Err(DiscordOAuthError::Transient(
                "Discord returned empty access_token".into(),
            ));
        }
        let refresh_token = json
            .get("refresh_token")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let expires_in = json.get("expires_in").and_then(Value::as_i64).unwrap_or(0);
        return Ok(DiscordTokenBundle {
            access_token,
            refresh_token,
            expires_at_sec: now_sec().saturating_add(expires_in),
        });
    }

    let err_code = serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| {
            v.get("error")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned)
        })
        .unwrap_or_default();
    if status == 400 && err_code == "invalid_grant" {
        return Err(DiscordOAuthError::InvalidGrant(
            "Your Discord login expired · log in again".into(),
        ));
    }
    Err(DiscordOAuthError::Transient(format!(
        "Discord token HTTP {status}: {err_code}"
    )))
}

pub fn fetch_current_user(agent: &ureq::Agent, access_token: &str) -> Option<DiscordReadyUser> {
    let mut resp = agent
        .get(DISCORD_USERS_ME_URL)
        .header("Authorization", &format!("Bearer {access_token}"))
        .header("Accept", "application/json")
        .call()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.body_mut().read_to_string().ok()?;
    let json: Value = serde_json::from_str(&body).ok()?;
    let id = json.get("id")?.as_str()?;
    let username = json.get("username")?.as_str()?;
    let display_name = json
        .get("global_name")
        .and_then(Value::as_str)
        .filter(|s| !rl_jvm::is_blank(s))
        .unwrap_or(username)
        .to_string();
    let avatar_hash = json
        .get("avatar")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && *s != "null");
    let avatar_url = avatar_hash
        .map(|hash| format!("https://cdn.discordapp.com/avatars/{id}/{hash}.png?size=128"));
    Some(DiscordReadyUser {
        user_name: Some(display_name),
        avatar_url,
    })
}

fn build_super_properties_base64(vendor_id: &str, client_uuid: &str) -> String {
    let props = json!({
        "os": "Android",
        "browser": "Discord Android",
        "device": "android",
        "system_locale": "en_US",
        "client_version": CLIENT_VERSION,
        "release_channel": RELEASE_CHANNEL,
        "device_vendor_id": vendor_id,
        "client_uuid": client_uuid,
        "client_launch_id": uuid::Uuid::new_v4().to_string(),
        "os_version": "14",
        "os_sdk_version": "34",
        "client_build_number": CLIENT_BUILD_NUMBER,
        "client_event_source": Value::Null,
        "design_id": 0,
    });
    B64_STANDARD.encode(props.to_string().as_bytes())
}

#[derive(Debug, Deserialize)]
struct ExternalAssetEntry {
    external_asset_path: Option<String>,
}

/// Resolves external HTTPS artwork URLs to `mp:external/...` paths for Discord Gateway `op 3`.
#[derive(Default)]
pub struct DiscordExternalAssetsCache {
    cache: HashMap<String, String>,
    super_props_b64: Option<String>,
}

impl DiscordExternalAssetsCache {
    pub fn get_cached<'a>(&'a self, image_url: &'a str) -> Option<&'a str> {
        if image_url.starts_with("mp:") {
            return Some(image_url);
        }
        self.cache.get(image_url).map(String::as_str)
    }

    pub fn insert(&mut self, image_url: String, resolved: String) {
        if self.cache.len() >= 128
            && let Some(oldest) = self.cache.keys().next().cloned()
        {
            self.cache.remove(&oldest);
        }
        self.cache.insert(image_url, resolved);
    }

    pub fn super_properties(&mut self, vendor_id: &str, client_uuid: &str) -> &str {
        self.super_props_b64
            .get_or_insert_with(|| build_super_properties_base64(vendor_id, client_uuid))
            .as_str()
    }
}

pub fn resolve_external_asset(
    agent: &ureq::Agent,
    image_url: &str,
    access_token: &str,
    super_props_b64: &str,
) -> Option<String> {
    if rl_jvm::is_blank(image_url) {
        return None;
    }
    if image_url.starts_with("mp:") {
        return Some(image_url.to_string());
    }
    let endpoint =
        format!("https://discord.com/api/v9/applications/{APPLICATION_ID}/external-assets");
    let body = json!({ "urls": [image_url] }).to_string();
    let mut resp = agent
        .post(&endpoint)
        .header("Authorization", &format!("Bearer {access_token}"))
        .header("User-Agent", USER_AGENT_ANDROID)
        .header("X-Super-Properties", super_props_b64)
        .header("Content-Type", "application/json")
        .send(body.as_str())
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let txt = resp.body_mut().read_to_string().ok()?;
    let parsed: Vec<ExternalAssetEntry> = serde_json::from_str(&txt).ok()?;
    let path = parsed
        .into_iter()
        .find_map(|entry| entry.external_asset_path)
        .filter(|p| !p.is_empty())?;
    Some(format!("mp:{path}"))
}

/// Builds Discord Gateway `op 3` (`PRESENCE_UPDATE`) frame matching KMP `AndroidDiscord.kt` & `DiscordPresence.kt`.
pub fn build_gateway_presence_update(
    content: Option<&DiscordActivityContent>,
    status_display: &str,
    resolved_large_image: Option<&str>,
) -> String {
    let activities = match content {
        None => Vec::new(),
        Some(c) => {
            let name = match status_display {
                "name" | "app" => "Record Labs",
                "details" => c.details.as_str(),
                _ => c.state.as_str(),
            };
            let mut obj = Map::new();
            obj.insert("name".to_string(), Value::from(name));
            obj.insert("type".to_string(), Value::from(2));
            obj.insert("details".to_string(), Value::from(c.details.as_str()));
            obj.insert("state".to_string(), Value::from(c.state.as_str()));

            if c.start_ms.is_some() || c.end_ms.is_some() {
                let mut ts = Map::new();
                if let Some(start) = c.start_ms {
                    ts.insert("start".to_string(), Value::from(start));
                }
                if let Some(end) = c.end_ms {
                    ts.insert("end".to_string(), Value::from(end));
                }
                obj.insert("timestamps".to_string(), Value::Object(ts));
            }

            if let Some(mp_img) = resolved_large_image {
                let mut assets = Map::new();
                assets.insert("large_image".to_string(), Value::from(mp_img));
                if let Some(ref large_text) = c.large_text {
                    assets.insert("large_text".to_string(), Value::from(large_text.as_str()));
                }
                obj.insert("assets".to_string(), Value::Object(assets));
            }

            if let (Some(label), Some(url)) = (&c.button_label, &c.button_url) {
                obj.insert(
                    "buttons".to_string(),
                    Value::Array(vec![Value::from(label.as_str())]),
                );
                if !url.is_empty() {
                    let mut meta = Map::new();
                    meta.insert(
                        "button_urls".to_string(),
                        Value::Array(vec![Value::from(url.as_str())]),
                    );
                    obj.insert("metadata".to_string(), Value::Object(meta));
                }
            }
            vec![Value::Object(obj)]
        }
    };

    json!({
        "op": 3,
        "d": {
            "since": 0,
            "activities": activities,
            "status": "online",
            "afk": false,
        }
    })
    .to_string()
}

fn build_identify_frame(access_token: &str) -> String {
    json!({
        "op": 2,
        "d": {
            "token": format!("Bearer {access_token}"),
            "intents": 0,
            "properties": {
                "os": "android",
                "browser": "Discord Android",
                "device": APPLICATION_ID,
            },
            "compress": false,
        }
    })
    .to_string()
}

fn build_resume_frame(session_id: &str, seq: i64, access_token: &str) -> String {
    json!({
        "op": 6,
        "d": {
            "token": format!("Bearer {access_token}"),
            "session_id": session_id,
            "seq": seq,
        }
    })
    .to_string()
}

fn build_heartbeat_frame(seq: i64) -> String {
    if seq > 0 {
        json!({ "op": 1, "d": seq }).to_string()
    } else {
        json!({ "op": 1, "d": Value::Null }).to_string()
    }
}

#[derive(Debug, Clone)]
pub enum DiscordGatewayEvent {
    Status {
        status: String,
        user: Option<DiscordReadyUser>,
        error: Option<String>,
    },
    TokensUpdated(DiscordTokenBundle),
    LoggedOut,
}

enum WorkerMsg {
    SetTokens {
        tokens: Option<DiscordTokenBundle>,
        vendor_id: String,
        client_uuid: String,
    },
    UpdatePlayback {
        enabled: bool,
        settings: Box<DiscordSettings>,
        playback: Box<DiscordPlayback>,
    },
    AssetResolved {
        activity_seq: u64,
        raw_url: String,
        mp_path: Option<String>,
    },
    Logout,
}

#[derive(Clone)]
pub struct DiscordGatewayHandle {
    tx: Sender<WorkerMsg>,
}

impl DiscordGatewayHandle {
    pub fn spawn<F>(on_event: F) -> Self
    where
        F: Fn(DiscordGatewayEvent) + Send + Sync + 'static,
    {
        let (tx, rx) = mpsc::channel::<WorkerMsg>();
        let worker_tx = tx.clone();
        let cb: Arc<dyn Fn(DiscordGatewayEvent) + Send + Sync> = Arc::new(on_event);
        let _ = thread::Builder::new()
            .name("rl-discord-gw".into())
            .spawn(move || run_gateway_loop(rx, worker_tx, cb));
        Self { tx }
    }

    pub fn set_tokens(
        &self,
        tokens: Option<DiscordTokenBundle>,
        vendor_id: String,
        client_uuid: String,
    ) {
        let _ = self.tx.send(WorkerMsg::SetTokens {
            tokens,
            vendor_id,
            client_uuid,
        });
    }

    pub fn update_playback(
        &self,
        enabled: bool,
        settings: DiscordSettings,
        playback: DiscordPlayback,
    ) {
        let _ = self.tx.send(WorkerMsg::UpdatePlayback {
            enabled,
            settings: Box::new(settings),
            playback: Box::new(playback),
        });
    }

    pub fn logout(&self) {
        let _ = self.tx.send(WorkerMsg::Logout);
    }
}

type WsConn = WebSocket<MaybeTlsStream<TcpStream>>;

fn set_ws_timeout(ws: &WsConn, dur: Duration) {
    match ws.get_ref() {
        MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(Some(dur));
        }
        MaybeTlsStream::Rustls(tls) => {
            let _ = tls.sock.set_read_timeout(Some(dur));
        }
        _ => {}
    }
}

fn jitter_interval(base_ms: u64) -> Duration {
    let jitter = (base_ms / 20).max(1);
    let nanos = u64::from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.subsec_nanos()),
    );
    let offset = nanos % (jitter * 2);
    let adjusted = base_ms.saturating_sub(jitter).saturating_add(offset);
    Duration::from_millis(adjusted.max(1000))
}

struct GatewayState {
    tokens: Option<DiscordTokenBundle>,
    vendor_id: String,
    client_uuid: String,
    enabled: bool,
    settings: DiscordSettings,
    playback: Option<DiscordPlayback>,
    ready_user: Option<DiscordReadyUser>,
    ws: Option<WsConn>,
    ws_ready: bool,
    gateway_url: String,
    session_id: Option<String>,
    seq: i64,
    heartbeat_interval: Duration,
    last_heartbeat_sent: Instant,
    last_heartbeat_ack: Instant,
    reconnect_at: Option<Instant>,
    pending_resume: Option<i64>,
    reconnect_attempts: u32,
    assets_cache: DiscordExternalAssetsCache,
    activity_seq: u64,
    last_sent_content: Option<DiscordActivityContent>,
    last_sent_at: Option<Instant>,
    paused_since: Option<Instant>,
    cleared_for_pause: bool,
}

impl GatewayState {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            tokens: None,
            vendor_id: uuid::Uuid::new_v4().to_string(),
            client_uuid: uuid::Uuid::new_v4().to_string(),
            enabled: false,
            settings: DiscordSettings::default(),
            playback: None,
            ready_user: None,
            ws: None,
            ws_ready: false,
            gateway_url: DISCORD_GATEWAY_URL.to_string(),
            session_id: None,
            seq: 0,
            heartbeat_interval: Duration::from_millis(41_250),
            last_heartbeat_sent: now,
            last_heartbeat_ack: now,
            reconnect_at: None,
            pending_resume: None,
            reconnect_attempts: 0,
            assets_cache: DiscordExternalAssetsCache::default(),
            activity_seq: 0,
            last_sent_content: None,
            last_sent_at: None,
            paused_since: None,
            cleared_for_pause: false,
        }
    }

    fn close_ws(&mut self, clear_session: bool) {
        if let Some(mut ws) = self.ws.take() {
            let _ = ws.close(None);
        }
        self.ws_ready = false;
        self.reconnect_at = None;
        self.pending_resume = None;
        if clear_session {
            self.session_id = None;
            self.seq = 0;
            self.gateway_url = DISCORD_GATEWAY_URL.to_string();
        }
    }

    fn emit_status(
        &self,
        cb: &Arc<dyn Fn(DiscordGatewayEvent) + Send + Sync>,
        status: &str,
        error: Option<String>,
    ) {
        cb(DiscordGatewayEvent::Status {
            status: status.to_string(),
            user: self.ready_user.clone(),
            error,
        });
    }
}

fn run_gateway_loop(
    rx: Receiver<WorkerMsg>,
    worker_tx: Sender<WorkerMsg>,
    cb: Arc<dyn Fn(DiscordGatewayEvent) + Send + Sync>,
) {
    let agent = build_http_agent();
    let mut st = GatewayState::new();

    loop {
        while let Ok(msg) = rx.try_recv() {
            if !handle_worker_msg(msg, &mut st, &agent, &worker_tx, &cb) {
                return;
            }
        }

        // Wait efficiently when disabled or logged out.
        if !st.enabled || st.tokens.is_none() {
            match rx.recv() {
                Ok(msg) => {
                    if !handle_worker_msg(msg, &mut st, &agent, &worker_tx, &cb) {
                        return;
                    }
                    continue;
                }
                Err(_) => return,
            }
        }

        // Connect or reconnect when needed.
        if st.ws.is_none() {
            let wait_due = st.reconnect_at.is_none_or(|t| Instant::now() >= t);
            if wait_due {
                try_connect_gateway(&mut st, &agent, &cb);
            }
        }

        // Poll WebSocket frames cleanly without busy spinning.
        if let Some(mut ws) = st.ws.take() {
            match ws.read() {
                Ok(WsMessage::Text(txt)) => {
                    st.ws = Some(ws);
                    handle_gateway_frame(&txt, &mut st, &agent, &worker_tx, &cb);
                }
                Ok(WsMessage::Close(frame)) => {
                    let code = frame.map_or(1000, |f| u16::from(f.code));
                    handle_ws_disconnect(code, &mut st, &agent, &cb);
                }
                Ok(WsMessage::Ping(p)) => {
                    let _ = ws.send(WsMessage::Pong(p));
                    st.ws = Some(ws);
                }
                Ok(_) => {
                    st.ws = Some(ws);
                }
                Err(tungstenite::Error::Io(ref e))
                    if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
                {
                    st.ws = Some(ws);
                }
                Err(_) => {
                    handle_ws_disconnect(4000, &mut st, &agent, &cb);
                }
            }
        } else {
            thread::sleep(Duration::from_millis(80));
        }

        // Send scheduled heartbeat & detect stale ACK.
        if st.ws.is_some() && st.last_heartbeat_sent.elapsed() >= st.heartbeat_interval {
            if st.last_heartbeat_ack < st.last_heartbeat_sent {
                st.close_ws(false);
                schedule_reconnect(4000, &mut st, &cb);
            } else if let Some(ref mut ws) = st.ws {
                let frame = build_heartbeat_frame(st.seq);
                if ws.send(WsMessage::Text(frame.into())).is_err() {
                    handle_ws_disconnect(4000, &mut st, &agent, &cb);
                } else {
                    st.last_heartbeat_sent = Instant::now();
                }
            }
        }

        // Auto-clear Rich Presence after 60s of being paused (matches desktop & KMP).
        if st.ws_ready
            && !st.cleared_for_pause
            && st
                .paused_since
                .is_some_and(|t| t.elapsed() >= Duration::from_millis(PAUSE_CLEAR_MS as u64))
        {
            st.cleared_for_pause = true;
            st.last_sent_content = None;
            st.activity_seq = st.activity_seq.wrapping_add(1);
            let clear_json = build_gateway_presence_update(None, &st.settings.status_display, None);
            if let Some(ref mut ws) = st.ws {
                let _ = ws.send(WsMessage::Text(clear_json.into()));
            }
        }
    }
}

fn handle_worker_msg(
    msg: WorkerMsg,
    st: &mut GatewayState,
    agent: &ureq::Agent,
    worker_tx: &Sender<WorkerMsg>,
    cb: &Arc<dyn Fn(DiscordGatewayEvent) + Send + Sync>,
) -> bool {
    match msg {
        WorkerMsg::SetTokens {
            tokens,
            vendor_id,
            client_uuid,
        } => {
            if !vendor_id.is_empty() {
                st.vendor_id = vendor_id;
            }
            if !client_uuid.is_empty() {
                st.client_uuid = client_uuid;
            }
            let changed = st.tokens != tokens;
            st.tokens = tokens;
            st.reconnect_attempts = 0;
            if changed {
                st.close_ws(true);
                st.ready_user = None;
                st.last_sent_content = None;
                if st.enabled && st.tokens.is_some() {
                    st.emit_status(cb, "connecting", None);
                } else if !st.enabled {
                    st.emit_status(cb, "off", None);
                } else {
                    st.emit_status(cb, "signed_out", None);
                }
            }
        }
        WorkerMsg::UpdatePlayback {
            enabled,
            settings,
            playback,
        } => {
            let was_enabled = st.enabled;
            st.enabled = enabled;
            st.settings = *settings;
            if playback.is_playing || playback.track.is_none() {
                st.paused_since = None;
                st.cleared_for_pause = false;
            } else if st.paused_since.is_none() {
                st.paused_since = Some(Instant::now());
            }
            st.playback = Some(*playback);

            if !enabled {
                if st.ws_ready
                    && let Some(ref mut ws) = st.ws
                {
                    let clear_json =
                        build_gateway_presence_update(None, &st.settings.status_display, None);
                    let _ = ws.send(WsMessage::Text(clear_json.into()));
                }
                st.close_ws(true);
                st.last_sent_content = None;
                st.emit_status(cb, "off", None);
                return true;
            }
            if st.tokens.is_none() {
                st.close_ws(true);
                st.emit_status(cb, "signed_out", None);
                return true;
            }
            if !was_enabled && !st.ws_ready {
                st.reconnect_attempts = 0;
                st.reconnect_at = None;
                st.emit_status(cb, "connecting", None);
            }
            if st.ws_ready {
                maybe_send_presence(st, agent, worker_tx, false);
            }
        }
        WorkerMsg::AssetResolved {
            activity_seq,
            raw_url,
            mp_path,
        } => {
            if let Some(ref mp) = mp_path {
                st.assets_cache.insert(raw_url, mp.clone());
                if activity_seq == st.activity_seq
                    && st.ws_ready
                    && let Some(ref content) = st.last_sent_content
                {
                    let payload = build_gateway_presence_update(
                        Some(content),
                        &st.settings.status_display,
                        Some(mp.as_str()),
                    );
                    if let Some(ref mut ws) = st.ws {
                        let _ = ws.send(WsMessage::Text(payload.into()));
                    }
                }
            }
        }
        WorkerMsg::Logout => {
            if st.ws_ready
                && let Some(ref mut ws) = st.ws
            {
                let clear_json =
                    build_gateway_presence_update(None, &st.settings.status_display, None);
                let _ = ws.send(WsMessage::Text(clear_json.into()));
            }
            st.close_ws(true);
            st.tokens = None;
            st.ready_user = None;
            st.last_sent_content = None;
            st.reconnect_attempts = 0;
            cb(DiscordGatewayEvent::LoggedOut);
            st.emit_status(cb, if st.enabled { "signed_out" } else { "off" }, None);
        }
    }
    true
}

fn ensure_fresh_token(
    st: &mut GatewayState,
    agent: &ureq::Agent,
    cb: &Arc<dyn Fn(DiscordGatewayEvent) + Send + Sync>,
    force_refresh: bool,
) -> bool {
    let Some(tokens) = st.tokens.clone() else {
        return false;
    };
    let should_refresh = force_refresh
        || (!tokens.refresh_token.is_empty()
            && tokens.expires_at_sec > 0
            && (tokens.expires_at_sec - now_sec()) < 3600);
    if !should_refresh {
        return true;
    }
    if tokens.refresh_token.is_empty() {
        return !force_refresh;
    }
    match refresh_access_token(agent, &tokens.refresh_token) {
        Ok(mut refreshed) => {
            if refreshed.refresh_token.is_empty() {
                refreshed.refresh_token = tokens.refresh_token;
            }
            st.tokens = Some(refreshed.clone());
            cb(DiscordGatewayEvent::TokensUpdated(refreshed));
            true
        }
        Err(DiscordOAuthError::InvalidGrant(msg)) => {
            st.tokens = None;
            st.ready_user = None;
            st.close_ws(true);
            cb(DiscordGatewayEvent::LoggedOut);
            st.emit_status(cb, "error", Some(msg));
            false
        }
        Err(_) => !force_refresh,
    }
}

fn try_connect_gateway(
    st: &mut GatewayState,
    agent: &ureq::Agent,
    cb: &Arc<dyn Fn(DiscordGatewayEvent) + Send + Sync>,
) {
    if !ensure_fresh_token(st, agent, cb, false) {
        return;
    }
    st.emit_status(cb, "connecting", None);
    match tungstenite::connect(&st.gateway_url) {
        Ok((ws, _)) => {
            set_ws_timeout(&ws, Duration::from_millis(80));
            let now = Instant::now();
            st.ws = Some(ws);
            st.ws_ready = false;
            st.reconnect_at = None;
            st.last_heartbeat_sent = now;
            st.last_heartbeat_ack = now;
        }
        Err(err) => {
            schedule_reconnect(4000, st, cb);
            if st.reconnect_attempts >= MAX_RECONNECT_ATTEMPTS {
                st.emit_status(cb, "error", Some(format!("Couldn't reach Discord ({err})")));
            }
        }
    }
}

fn handle_gateway_frame(
    text: &str,
    st: &mut GatewayState,
    agent: &ureq::Agent,
    worker_tx: &Sender<WorkerMsg>,
    cb: &Arc<dyn Fn(DiscordGatewayEvent) + Send + Sync>,
) {
    let Ok(json) = serde_json::from_str::<Value>(text) else {
        return;
    };
    if let Some(s) = json.get("s").and_then(Value::as_i64)
        && s > 0
    {
        st.seq = s;
    }
    let op = json.get("op").and_then(Value::as_i64).unwrap_or(-1);
    let t = json.get("t").and_then(Value::as_str);
    let d = json.get("d");

    match op {
        10 => {
            // HELLO
            let interval_ms = d
                .and_then(|v| v.get("heartbeat_interval"))
                .and_then(Value::as_u64)
                .unwrap_or(41_250);
            st.heartbeat_interval = jitter_interval(interval_ms);
            st.last_heartbeat_sent = Instant::now();
            st.last_heartbeat_ack = Instant::now();

            let Some(token) = st.tokens.as_ref().map(|tk| tk.access_token.clone()) else {
                st.close_ws(true);
                return;
            };
            let frame = if let (Some(seq), Some(sid)) =
                (st.pending_resume.take(), st.session_id.as_deref())
            {
                build_resume_frame(sid, seq, &token)
            } else {
                build_identify_frame(&token)
            };
            if let Some(ref mut ws) = st.ws
                && ws.send(WsMessage::Text(frame.into())).is_err()
            {
                handle_ws_disconnect(4000, st, agent, cb);
            }
        }
        11 => {
            // HEARTBEAT_ACK
            st.last_heartbeat_ack = Instant::now();
        }
        1 => {
            // Server requested immediate heartbeat
            if let Some(ref mut ws) = st.ws {
                let frame = build_heartbeat_frame(st.seq);
                if ws.send(WsMessage::Text(frame.into())).is_err() {
                    handle_ws_disconnect(4000, st, agent, cb);
                }
            }
        }
        7 => {
            // RECONNECT
            handle_ws_disconnect(4000, st, agent, cb);
        }
        9 => {
            // INVALID_SESSION
            let resumable = d.and_then(Value::as_bool).unwrap_or(false);
            if !resumable {
                st.session_id = None;
                st.seq = 0;
            }
            handle_ws_disconnect(4000, st, agent, cb);
        }
        0 => match t {
            Some("READY") => {
                st.ws_ready = true;
                st.reconnect_attempts = 0;
                st.session_id = d
                    .and_then(|v| v.get("session_id"))
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                if let Some(url) = d
                    .and_then(|v| v.get("resume_gateway_url"))
                    .and_then(Value::as_str)
                    .filter(|u| !u.is_empty())
                {
                    st.gateway_url = if url.contains("v=") {
                        url.to_string()
                    } else if url.contains('?') {
                        format!("{url}&v=10&encoding=json")
                    } else {
                        format!("{url}/?v=10&encoding=json")
                    };
                }
                if let Some(ref tok) = st.tokens
                    && let Some(user) = fetch_current_user(agent, &tok.access_token)
                {
                    st.ready_user = Some(user);
                }
                st.emit_status(cb, "connected", None);
                maybe_send_presence(st, agent, worker_tx, true);
            }
            Some("RESUMED") => {
                st.ws_ready = true;
                st.reconnect_attempts = 0;
                st.emit_status(cb, "connected", None);
                maybe_send_presence(st, agent, worker_tx, true);
            }
            _ => {}
        },
        _ => {}
    }
}

fn handle_ws_disconnect(
    close_code: u16,
    st: &mut GatewayState,
    agent: &ureq::Agent,
    cb: &Arc<dyn Fn(DiscordGatewayEvent) + Send + Sync>,
) {
    st.close_ws(false);
    let action = decide_reconnect_action(
        close_code,
        st.session_id.is_some(),
        st.seq,
        st.session_id.as_deref(),
    );
    match action {
        ReconnectAction::SurfaceFatal => {
            st.session_id = None;
            st.seq = 0;
            st.emit_status(
                cb,
                "error",
                Some("Discord did not accept the login · log in again".into()),
            );
        }
        ReconnectAction::RefreshAndReIdentify => {
            st.session_id = None;
            st.seq = 0;
            if ensure_fresh_token(st, agent, cb, true) {
                schedule_reconnect(4000, st, cb);
            }
        }
        ReconnectAction::Resume { seq } => {
            st.pending_resume = Some(seq);
            schedule_reconnect(close_code, st, cb);
        }
        ReconnectAction::ReIdentify => {
            st.session_id = None;
            st.pending_resume = None;
            schedule_reconnect(close_code, st, cb);
        }
    }
}

fn schedule_reconnect(
    close_code: u16,
    st: &mut GatewayState,
    cb: &Arc<dyn Fn(DiscordGatewayEvent) + Send + Sync>,
) {
    if !st.enabled || st.tokens.is_none() {
        return;
    }
    if st.reconnect_attempts >= MAX_RECONNECT_ATTEMPTS {
        let msg = match close_code {
            4004 => "Your Discord login expired · log in again",
            4001 => "Discord did not accept the login · log in again",
            _ => "Couldn't reach Discord · try reconnecting",
        };
        st.emit_status(cb, "error", Some(msg.into()));
        return;
    }
    st.reconnect_attempts += 1;
    let shift = st.reconnect_attempts.saturating_sub(1).min(6);
    let delay_ms = (1_000_u64 << shift).min(64_000);
    st.reconnect_at = Some(Instant::now() + Duration::from_millis(delay_ms));
}

fn maybe_send_presence(
    st: &mut GatewayState,
    _agent: &ureq::Agent,
    worker_tx: &Sender<WorkerMsg>,
    force: bool,
) {
    let Some(ref pb) = st.playback else {
        return;
    };
    if !pb.is_playing && st.cleared_for_pause {
        return;
    }
    let next_content = build_content(pb, &st.settings, now_ms());
    if !force
        && same_content(st.last_sent_content.as_ref(), next_content.as_ref())
        && st
            .last_sent_at
            .is_some_and(|t| t.elapsed() < Duration::from_secs(2))
    {
        return;
    }

    st.last_sent_at = Some(Instant::now());
    st.activity_seq = st.activity_seq.wrapping_add(1);
    let seq_now = st.activity_seq;
    st.last_sent_content = next_content.clone();

    let Some(ref content) = next_content else {
        let clear_json = build_gateway_presence_update(None, &st.settings.status_display, None);
        if let Some(ref mut ws) = st.ws {
            let _ = ws.send(WsMessage::Text(clear_json.into()));
        }
        return;
    };

    let cached_img = content
        .large_image
        .as_deref()
        .and_then(|url| st.assets_cache.get_cached(url))
        .map(ToOwned::to_owned);

    let initial_json = build_gateway_presence_update(
        Some(content),
        &st.settings.status_display,
        cached_img.as_deref(),
    );
    if let Some(ref mut ws) = st.ws {
        let _ = ws.send(WsMessage::Text(initial_json.into()));
    }

    if cached_img.is_none()
        && let Some(raw_url) = content.large_image.clone()
        && let Some(access_token) = st.tokens.as_ref().map(|tk| tk.access_token.clone())
    {
        let super_props = st
            .assets_cache
            .super_properties(&st.vendor_id, &st.client_uuid)
            .to_string();
        let tx_clone = worker_tx.clone();
        let _ = thread::Builder::new()
            .name("rl-discord-asset".into())
            .spawn(move || {
                let agent = build_http_agent();
                let mp_path = resolve_external_asset(&agent, &raw_url, &access_token, &super_props);
                let _ = tx_clone.send(WorkerMsg::AssetResolved {
                    activity_seq: seq_now,
                    raw_url,
                    mp_path,
                });
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_request_generates_s256_url_and_verifies_challenge() {
        let req = create_pkce_request();
        assert!(!req.code_verifier.is_empty());
        assert!(!req.state.is_empty());
        let expected_challenge =
            B64_URL_SAFE_NO_PAD.encode(Sha256::digest(req.code_verifier.as_bytes()));
        let parsed = url::Url::parse(&req.authorize_url).expect("valid authorize URL");
        let params: HashMap<_, _> = parsed.query_pairs().into_owned().collect();
        assert_eq!(
            params.get("client_id").map(String::as_str),
            Some(APPLICATION_ID)
        );
        assert_eq!(
            params.get("redirect_uri").map(String::as_str),
            Some(DISCORD_REDIRECT_URI)
        );
        assert_eq!(
            params.get("scope").map(String::as_str),
            Some(DISCORD_SCOPES)
        );
        assert_eq!(
            params.get("code_challenge_method").map(String::as_str),
            Some("S256")
        );
        assert_eq!(
            params.get("code_challenge").map(String::as_str),
            Some(expected_challenge.as_str())
        );
        assert_eq!(
            params.get("state").map(String::as_str),
            Some(req.state.as_str())
        );
    }

    #[test]
    fn gateway_presence_payload_matches_kmp_android_format() {
        let content = DiscordActivityContent {
            details: "Nightcall".into(),
            state: "Kavinsky".into(),
            large_image: Some("https://example.com/art.jpg".into()),
            large_text: Some("OutRun".into()),
            button_label: Some("Listen to my music".into()),
            button_url: Some("https://music.youtube.com/watch?v=MV_3Dpw-BRY".into()),
            start_ms: Some(1000),
            end_ms: Some(20000),
        };
        let raw =
            build_gateway_presence_update(Some(&content), "state", Some("mp:external/abc123"));
        let val: Value = serde_json::from_str(&raw).expect("valid json");
        assert_eq!(val["op"], 3);
        let act = &val["d"]["activities"][0];
        assert_eq!(act["name"], "Kavinsky");
        assert_eq!(act["type"], 2);
        assert_eq!(act["details"], "Nightcall");
        assert_eq!(act["assets"]["large_image"], "mp:external/abc123");
        assert_eq!(act["buttons"][0], "Listen to my music");
        assert_eq!(
            act["metadata"]["button_urls"][0],
            "https://music.youtube.com/watch?v=MV_3Dpw-BRY"
        );
        assert!(act.get("status_display_type").is_none());

        let name_mode: Value =
            serde_json::from_str(&build_gateway_presence_update(Some(&content), "name", None))
                .expect("valid json");
        assert_eq!(name_mode["d"]["activities"][0]["name"], "Record Labs");
        assert!(name_mode["d"]["activities"][0].get("assets").is_none());
    }

    #[test]
    fn reconnect_strategy_matches_kmp_codes() {
        assert_eq!(
            decide_reconnect_action(4000, true, 12, Some("sess-1")),
            ReconnectAction::Resume { seq: 12 }
        );
        assert_eq!(
            decide_reconnect_action(4000, false, 0, None),
            ReconnectAction::ReIdentify
        );
        assert_eq!(
            decide_reconnect_action(4004, true, 5, Some("sess-1")),
            ReconnectAction::RefreshAndReIdentify
        );
        assert_eq!(
            decide_reconnect_action(4014, true, 5, Some("sess-1")),
            ReconnectAction::SurfaceFatal
        );
    }
}
