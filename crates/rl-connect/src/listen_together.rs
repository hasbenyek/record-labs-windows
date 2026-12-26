//! Listen Together protocol client: hand-rolled Protobuf wire codec, gzip envelope
//! decompression, HMAC-SHA256 build token (`X-RecordLabs-Auth`), guest commands, and room state.
//!
//! Ported from `ListenTogetherAuth.kt` and `WindowsListenTogetherClient.kt`.

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flate2::read::GzDecoder;
use ring::hmac;
use rl_core::models::Track;
use serde::{Deserialize, Serialize};
use tungstenite::Message as WsMessage;
use tungstenite::client::IntoClientRequest;
use tungstenite::stream::MaybeTlsStream;

include!(concat!(env!("OUT_DIR"), "/listen_together_key.rs"));

pub const DEFAULT_SERVER_URL: &str = "wss://record-labs-listen-server.onrender.com/ws";
pub const AUTH_HEADER: &str = "X-RecordLabs-Auth";
pub const GUEST_CONTROLS_MARK: &str = " · guest controls";
pub const GUEST_TRACK_COMMANDS: &[&str] = &["PLAY_NOW", "QUEUE_NEXT"];
pub const MAX_ROOM_QUEUE: usize = 200;
pub const GUEST_COMMAND_REASON: &str = "guest-command";
pub const MOVED_UP_REASON: &str = "Moved up to play next";
pub const LOST_SESSION_ERRORS: &[&str] = &[
    "session_not_found",
    "session_expired",
    "room_not_found",
    "room_invalid",
];
const MAX_GZIP_ENVELOPE_BYTES: usize = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ListenTogetherConnection {
    Disconnected,
    Connecting,
    Connected,
    InRoom,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenTogetherJoinRequest {
    pub user_id: String,
    pub username: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenTogetherPlaybackSync {
    pub action: String,
    pub track: Option<Track>,
    pub track_id: Option<String>,
    pub position_ms: i64,
    pub server_time_ms: i64,
    pub queue: Vec<Track>,
    pub queue_title: Option<String>,
    pub sequence: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenTogetherTrackSuggestion {
    pub suggestion_id: String,
    pub username: String,
    pub track: Track,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenTogetherUser {
    pub user_id: String,
    pub username: String,
    pub is_host: bool,
    pub is_connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenTogetherGuestCommand {
    pub action: String,
    pub sequence: i64,
    pub track: Option<Track>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenTogetherNotice {
    pub text: String,
    pub sequence: i64,
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Computes `v1.<unix seconds>.<hex HMAC-SHA256>` with `key`, or `None` when `key` is blank.
pub fn auth_token_with_key(key: &str, now_millis: i64) -> Option<String> {
    if rl_jvm::is_blank(key) {
        return None;
    }
    let seconds = now_millis / 1000;
    let signing_key = hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes());
    let msg = format!("recordlabs-listen.v1.{seconds}");
    let tag = hmac::sign(&signing_key, msg.as_bytes());
    Some(format!("v1.{seconds}.{}", hex_lower(tag.as_ref())))
}

/// Computes `X-RecordLabs-Auth` token from the build-time masked `LISTEN_TOGETHER_KEY`.
pub fn auth_token(now_millis: i64) -> Option<String> {
    auth_token_with_key(&listen_together_build_key(), now_millis)
}

/// Formats the host queue title carrying guest-control permission suffix.
pub fn host_queue_title(title: Option<&str>, guest_controls: bool) -> String {
    let base = title
        .filter(|t| !rl_jvm::is_blank(t))
        .unwrap_or("Record Labs queue");
    let stripped = base.strip_suffix(GUEST_CONTROLS_MARK).unwrap_or(base);
    if guest_controls {
        format!("{stripped}{GUEST_CONTROLS_MARK}")
    } else {
        stripped.to_string()
    }
}

/// Builds the synthetic `Track` carrying a listener command about `track`.
pub fn guest_track_command_track(action: &str, track: &Track) -> Track {
    Track {
        id: format!("GUEST_CMD:{action}:{}", track.id),
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        streams: String::new(),
        artwork_url: track.artwork_url.clone(),
        duration_ms: track.duration_ms,
        explicit: false,
        music_video_type: None,
        is_official: false,
        local_path: None,
    }
}

/// Parses a listener command back into `ListenTogetherGuestCommand`.
pub fn guest_command_of(sent: &Track, sequence: i64) -> ListenTogetherGuestCommand {
    let action = sent.id.strip_prefix("GUEST_CMD:").unwrap_or(&sent.id);
    let (name, song_id) = match action.split_once(':') {
        Some((n, s)) => (n, s),
        None => (action, ""),
    };
    let song = if GUEST_TRACK_COMMANDS.contains(&name) && !rl_jvm::is_blank(song_id) {
        Some(Track {
            id: song_id.to_string(),
            is_official: true,
            ..sent.clone()
        })
    } else {
        None
    };
    ListenTogetherGuestCommand {
        action: if song.is_some() {
            name.to_string()
        } else {
            action.to_string()
        },
        sequence,
        track: song,
    }
}

pub fn varint_u32(value: u32) -> Vec<u8> {
    let mut rem = value;
    let mut out = Vec::new();
    loop {
        let mut next = (rem & 0x7F) as u8;
        rem >>= 7;
        if rem != 0 {
            next |= 0x80;
        }
        out.push(next);
        if rem == 0 {
            break;
        }
    }
    out
}

pub fn varint_i64(value: i64) -> Vec<u8> {
    let mut rem = value.max(0) as u64;
    let mut out = Vec::new();
    loop {
        let mut next = (rem & 0x7F) as u8;
        rem >>= 7;
        if rem != 0 {
            next |= 0x80;
        }
        out.push(next);
        if rem == 0 {
            break;
        }
    }
    out
}

pub fn decode_varint(bytes: &[u8]) -> i64 {
    let mut result = 0_i64;
    let mut shift = 0_u32;
    for &byte in bytes {
        let val = i64::from(byte & 0x7F);
        result |= val.wrapping_shl(shift);
        if (byte & 0x80) == 0 {
            return result;
        }
        shift += 7;
        if shift >= 64 {
            break;
        }
    }
    result
}

pub fn wire_bytes(field_num: u32, value: &[u8]) -> Vec<u8> {
    let mut out = varint_u32((field_num << 3) | 2);
    out.extend_from_slice(&varint_u32(value.len() as u32));
    out.extend_from_slice(value);
    out
}

pub fn wire_varint(field_num: u32, value: i64) -> Vec<u8> {
    let mut out = varint_u32(field_num << 3);
    out.extend_from_slice(&varint_i64(value));
    out
}

pub fn proto_message(fields: &[(u32, &str)]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(num, val) in fields {
        out.extend_from_slice(&wire_bytes(num, val.as_bytes()));
    }
    out
}

pub fn proto_bytes(fields: &[(u32, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(num, val) in fields {
        out.extend_from_slice(&wire_bytes(num, val));
    }
    out
}

pub fn envelope(msg_type: &str, payload: &[u8]) -> Vec<u8> {
    let mut out = wire_bytes(1, msg_type.as_bytes());
    out.extend_from_slice(&wire_bytes(2, payload));
    out
}

pub fn encode_track(track: &Track) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&wire_bytes(1, track.id.as_bytes()));
    out.extend_from_slice(&wire_bytes(2, track.title.as_bytes()));
    out.extend_from_slice(&wire_bytes(3, track.artist.as_bytes()));
    out.extend_from_slice(&wire_bytes(4, track.album.as_bytes()));
    out.extend_from_slice(&wire_varint(5, track.duration_ms));
    out.extend_from_slice(&wire_bytes(
        6,
        track.artwork_url.as_deref().unwrap_or("").as_bytes(),
    ));
    out
}

pub fn decode_track(payload: &[u8]) -> Option<Track> {
    let fields = parse_fields(payload);
    let id = fields
        .get(&1)
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    if rl_jvm::is_blank(&id) {
        return None;
    }
    Some(Track {
        id,
        title: fields
            .get(&2)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default(),
        artist: fields
            .get(&3)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default(),
        album: fields
            .get(&4)
            .map(|b| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default(),
        streams: String::new(),
        artwork_url: fields
            .get(&6)
            .map(|b| String::from_utf8_lossy(b).into_owned()),
        duration_ms: fields.get(&5).map_or(0, |b| decode_varint(b)),
        explicit: false,
        music_video_type: None,
        is_official: false,
        local_path: None,
    })
}

fn read_varint_u32(bytes: &[u8], start: usize) -> Option<(u32, usize)> {
    let mut result = 0_u32;
    let mut shift = 0_u32;
    let mut cursor = start;
    while cursor < bytes.len() && shift < 32 {
        let value = bytes[cursor];
        cursor += 1;
        result |= u32::from(value & 0x7F) << shift;
        if (value & 0x80) == 0 {
            return Some((result, cursor));
        }
        shift += 7;
    }
    None
}

fn read_varint_i64(bytes: &[u8], start: usize) -> Option<(i64, usize)> {
    let mut result = 0_i64;
    let mut shift = 0_u32;
    let mut cursor = start;
    while cursor < bytes.len() && shift < 64 {
        let value = bytes[cursor];
        cursor += 1;
        result |= i64::from(value & 0x7F) << shift;
        if (value & 0x80) == 0 {
            return Some((result, cursor));
        }
        shift += 7;
    }
    None
}

pub fn parse_field_list(bytes: &[u8]) -> Vec<(u32, Vec<u8>)> {
    let mut out = Vec::new();
    let mut cursor = 0_usize;
    while cursor < bytes.len() {
        let Some((tag, next)) = read_varint_u32(bytes, cursor) else {
            break;
        };
        cursor = next;
        let field = tag >> 3;
        match tag & 7 {
            0 => {
                let Some((val, after)) = read_varint_i64(bytes, cursor) else {
                    break;
                };
                cursor = after;
                out.push((field, varint_i64(val)));
            }
            2 => {
                let Some((length, after)) = read_varint_u32(bytes, cursor) else {
                    break;
                };
                cursor = after;
                let end = cursor.saturating_add(length as usize).min(bytes.len());
                out.push((field, bytes[cursor..end].to_vec()));
                cursor = end;
            }
            _ => break,
        }
    }
    out
}

pub fn parse_fields(bytes: &[u8]) -> HashMap<u32, Vec<u8>> {
    let mut map = HashMap::new();
    for (k, v) in parse_field_list(bytes) {
        map.insert(k, v);
    }
    map
}

pub fn encode_playback_action(
    action: &str,
    track: Option<&Track>,
    position_ms: i64,
    queue: &[Track],
    queue_title: Option<&str>,
    guest_controls: bool,
    now_ms: i64,
) -> Vec<u8> {
    let upcoming = track
        .and_then(|t| queue.iter().position(|item| item.id == t.id))
        .map_or(queue, |idx| &queue[idx + 1..]);

    let mut payload = Vec::new();
    payload.extend_from_slice(&wire_bytes(1, action.as_bytes()));
    if let Some(t) = track
        && !rl_jvm::is_blank(&t.id)
    {
        payload.extend_from_slice(&wire_bytes(2, t.id.as_bytes()));
    }
    payload.extend_from_slice(&wire_varint(3, position_ms));
    if let Some(t) = track {
        payload.extend_from_slice(&wire_bytes(4, &encode_track(t)));
    }
    for item in upcoming.iter().take(MAX_ROOM_QUEUE) {
        payload.extend_from_slice(&wire_bytes(6, &encode_track(item)));
    }
    payload.extend_from_slice(&wire_bytes(
        7,
        host_queue_title(queue_title, guest_controls).as_bytes(),
    ));
    payload.extend_from_slice(&wire_varint(9, now_ms));
    envelope("playback_action", &payload)
}

/// Decodes a server/client protobuf envelope, decompressing gzip payload if field 3 == 1.
pub fn decode_envelope(raw: &[u8]) -> Option<(String, Vec<u8>)> {
    let fields = parse_fields(raw);
    let msg_type = fields
        .get(&1)
        .map(|b| String::from_utf8_lossy(b).into_owned())
        .unwrap_or_default();
    let payload_raw = fields.get(&2).cloned().unwrap_or_default();
    let compressed = fields
        .get(&3)
        .and_then(|b| b.first().copied())
        .is_some_and(|v| v == 1);
    let payload = if compressed {
        let mut decoder = GzDecoder::new(payload_raw.as_slice());
        let mut decompressed = Vec::new();
        let mut chunk = [0_u8; 16 * 1024];
        loop {
            let Ok(n) = decoder.read(&mut chunk) else {
                decompressed = payload_raw.clone();
                break;
            };
            if n == 0 {
                break;
            }
            if decompressed.len() + n > MAX_GZIP_ENVELOPE_BYTES {
                break;
            }
            decompressed.extend_from_slice(&chunk[..n]);
        }
        decompressed
    } else {
        payload_raw
    };
    Some((msg_type, payload))
}

/// Pure Listen Together room state machine for desktop/mobile clients.
pub struct ListenTogetherRoomState {
    pub connection: ListenTogetherConnection,
    pub room_code: Option<String>,
    pub message: String,
    pub is_host: bool,
    pub local_user_id: String,
    pub local_username: String,
    pub session_token: String,
    pub users: Vec<ListenTogetherUser>,
    pub buffering_users: Vec<String>,
    pub pending_join_requests: Vec<ListenTogetherJoinRequest>,
    pub pending_suggestions: Vec<ListenTogetherTrackSuggestion>,
    pub playback_sync: Option<ListenTogetherPlaybackSync>,
    pub guest_command: Option<ListenTogetherGuestCommand>,
    pub guest_controls_allowed: bool,
    pub notice: Option<ListenTogetherNotice>,
    sync_sequence: i64,
    guest_cmd_sequence: i64,
    notice_sequence: i64,
    last_remote_track: Option<Track>,
    last_remote_queue: Vec<Track>,
    answered: HashSet<String>,
}

impl Default for ListenTogetherRoomState {
    fn default() -> Self {
        Self {
            connection: ListenTogetherConnection::Disconnected,
            room_code: None,
            message: "Not connected".into(),
            is_host: false,
            local_user_id: String::new(),
            local_username: String::new(),
            session_token: String::new(),
            users: Vec::new(),
            buffering_users: Vec::new(),
            pending_join_requests: Vec::new(),
            pending_suggestions: Vec::new(),
            playback_sync: None,
            guest_command: None,
            guest_controls_allowed: false,
            notice: None,
            sync_sequence: 0,
            guest_cmd_sequence: 0,
            notice_sequence: 0,
            last_remote_track: None,
            last_remote_queue: Vec::new(),
            answered: HashSet::new(),
        }
    }
}

impl ListenTogetherRoomState {
    fn post_notice(&mut self, text: impl Into<String>) {
        self.notice_sequence += 1;
        self.notice = Some(ListenTogetherNotice {
            text: text.into(),
            sequence: self.notice_sequence,
        });
    }

    fn apply_room_state(&mut self, payload: &[u8]) {
        let fields = parse_field_list(payload);
        let host_id = fields
            .iter()
            .rfind(|(k, _)| *k == 2)
            .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
            .unwrap_or_default();
        let parsed_users: Vec<ListenTogetherUser> = fields
            .iter()
            .filter(|(k, _)| *k == 3)
            .filter_map(|(_, bytes)| {
                let uf = parse_fields(bytes);
                let id = uf
                    .get(&1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                if rl_jvm::is_blank(&id) {
                    return None;
                }
                let username = uf
                    .get(&2)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .filter(|s| !rl_jvm::is_blank(s))
                    .unwrap_or_else(|| "Listener".into());
                let is_host = uf.get(&3).is_some_and(|b| decode_varint(b) == 1) || id == host_id;
                let is_connected = uf.get(&4).is_none_or(|b| decode_varint(b) != 0);
                Some(ListenTogetherUser {
                    user_id: id,
                    username,
                    is_host,
                    is_connected,
                })
            })
            .collect();
        if !parsed_users.is_empty() {
            self.users = parsed_users;
        }
        self.is_host = !rl_jvm::is_blank(&host_id) && host_id == self.local_user_id;
    }

    pub fn apply_envelope(&mut self, raw: &[u8]) {
        let Some((msg_type, payload)) = decode_envelope(raw) else {
            return;
        };
        let pf = parse_fields(&payload);
        match msg_type.as_str() {
            "room_created" | "join_approved" | "reconnected" => {
                self.room_code = pf.get(&1).map(|b| String::from_utf8_lossy(b).into_owned());
                self.connection = ListenTogetherConnection::InRoom;
                self.is_host = msg_type == "room_created";
                self.message = if msg_type == "room_created" {
                    "Room created".into()
                } else {
                    "Joined room".into()
                };
                let user_id = pf
                    .get(&2)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                self.local_user_id = user_id.clone();
                if msg_type != "reconnected"
                    && let Some(tok) = pf
                        .get(&3)
                        .map(|b| String::from_utf8_lossy(b).into_owned())
                        .filter(|s| !rl_jvm::is_blank(s))
                {
                    self.session_token = tok;
                }
                if !rl_jvm::is_blank(&user_id) {
                    let uname = if rl_jvm::is_blank(&self.local_username) {
                        "You".into()
                    } else {
                        self.local_username.clone()
                    };
                    self.users = vec![ListenTogetherUser {
                        user_id,
                        username: uname,
                        is_host: msg_type == "room_created",
                        is_connected: true,
                    }];
                }
                let state_bytes = match msg_type.as_str() {
                    "join_approved" => pf.get(&4),
                    "reconnected" => pf.get(&3),
                    _ => None,
                };
                if let Some(sb) = state_bytes {
                    self.apply_room_state(sb);
                }
                if msg_type == "reconnected" {
                    self.is_host = pf.get(&4).is_some_and(|b| decode_varint(b) == 1);
                    self.message = "Reconnected".into();
                }
            }
            "join_request" => {
                let user_id = pf
                    .get(&1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                let username = pf
                    .get(&2)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .filter(|s| !rl_jvm::is_blank(s))
                    .unwrap_or_else(|| "A listener".into());
                if !rl_jvm::is_blank(&user_id)
                    && !self.answered.contains(&user_id)
                    && !self
                        .pending_join_requests
                        .iter()
                        .any(|r| r.user_id == user_id)
                {
                    self.pending_join_requests.push(ListenTogetherJoinRequest {
                        user_id,
                        username: username.clone(),
                    });
                    self.message = format!("Approval needed for {username}");
                }
            }
            "sync_playback" => {
                let fl = parse_field_list(&payload);
                let action = pf
                    .get(&1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                let track_id = pf.get(&2).map(|b| String::from_utf8_lossy(b).into_owned());
                let position_ms = pf.get(&3).map_or(0, |b| decode_varint(b));
                let track = pf.get(&4).and_then(|b| decode_track(b));
                let server_time_ms = pf.get(&9).map_or(0, |b| decode_varint(b));
                let queue: Vec<Track> = fl
                    .iter()
                    .filter(|(k, _)| *k == 6)
                    .filter_map(|(_, b)| decode_track(b))
                    .collect();
                let queue_title = pf.get(&7).map(|b| String::from_utf8_lossy(b).into_owned());
                if !self.is_host
                    && let Some(ref qt) = queue_title
                {
                    self.guest_controls_allowed = qt.ends_with(GUEST_CONTROLS_MARK);
                }
                if let Some(ref t) = track {
                    self.last_remote_track = Some(t.clone());
                }
                if !queue.is_empty() {
                    self.last_remote_queue = queue.clone();
                }
                let effective_track = track.or_else(|| {
                    self.last_remote_track
                        .as_ref()
                        .filter(|t| track_id.as_ref().is_none_or(|tid| &t.id == tid))
                        .cloned()
                });
                let effective_id =
                    track_id.or_else(|| effective_track.as_ref().map(|t| t.id.clone()));
                self.sync_sequence += 1;
                self.playback_sync = Some(ListenTogetherPlaybackSync {
                    action,
                    track: effective_track,
                    track_id: effective_id,
                    position_ms,
                    server_time_ms,
                    queue: if queue.is_empty() {
                        self.last_remote_queue.clone()
                    } else {
                        queue
                    },
                    queue_title,
                    sequence: self.sync_sequence,
                });
            }
            "sync_state" => {
                let fl = parse_field_list(&payload);
                let track = pf.get(&1).and_then(|b| decode_track(b));
                let playing = pf.get(&2).is_some_and(|b| decode_varint(b) == 1);
                let position_ms = pf.get(&3).map_or(0, |b| decode_varint(b));
                let server_time_ms = pf.get(&4).map_or(0, |b| decode_varint(b));
                let queue: Vec<Track> = fl
                    .iter()
                    .filter(|(k, _)| *k == 5)
                    .filter_map(|(_, b)| decode_track(b))
                    .collect();
                if let Some(ref t) = track {
                    self.last_remote_track = Some(t.clone());
                }
                if !queue.is_empty() {
                    self.last_remote_queue = queue.clone();
                }
                let track_id = track.as_ref().map(|t| t.id.clone());
                self.sync_sequence += 1;
                self.playback_sync = Some(ListenTogetherPlaybackSync {
                    action: if playing { "play" } else { "pause" }.into(),
                    track,
                    track_id,
                    position_ms,
                    server_time_ms,
                    queue,
                    queue_title: None,
                    sequence: self.sync_sequence,
                });
            }
            "suggestion_received" => {
                let suggestion_id = pf
                    .get(&1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                let username = pf
                    .get(&3)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .filter(|s| !rl_jvm::is_blank(s))
                    .unwrap_or_else(|| "A listener".into());
                if let Some(track) = pf.get(&4).and_then(|b| decode_track(b))
                    && !rl_jvm::is_blank(&suggestion_id)
                    && !self.answered.contains(&suggestion_id)
                {
                    if track.id.starts_with("GUEST_CMD:") {
                        self.answered.insert(suggestion_id);
                        self.guest_cmd_sequence += 1;
                        self.guest_command =
                            Some(guest_command_of(&track, self.guest_cmd_sequence));
                        return;
                    }
                    if !self
                        .pending_suggestions
                        .iter()
                        .any(|s| s.track.id == track.id)
                    {
                        let title = track.title.clone();
                        self.pending_suggestions
                            .push(ListenTogetherTrackSuggestion {
                                suggestion_id,
                                username: username.clone(),
                                track,
                            });
                        self.post_notice(format!(
                            "{username} suggested \"{title}\" · open Listen Together to add it"
                        ));
                    }
                }
            }
            "suggestion_approved" => {
                let title = pf.get(&2).and_then(|b| decode_track(b)).map(|t| t.title);
                self.post_notice(match title {
                    Some(t) => format!("The host added \"{t}\""),
                    None => "The host added your suggestion".into(),
                });
            }
            "suggestion_rejected" => {
                let reason = pf
                    .get(&2)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                match reason.as_str() {
                    GUEST_COMMAND_REASON => {}
                    MOVED_UP_REASON => {
                        self.post_notice("Your suggestion is already playing or up next")
                    }
                    "" => self.post_notice("The host declined your suggestion"),
                    other => self.post_notice(format!("Suggestion not added: {other}")),
                }
            }
            "user_joined" | "user_reconnected" => {
                let user_id = pf
                    .get(&1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                let username = pf
                    .get(&2)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .filter(|s| !rl_jvm::is_blank(s))
                    .unwrap_or_else(|| "Listener".into());
                if !rl_jvm::is_blank(&user_id) {
                    self.users.retain(|u| u.user_id != user_id);
                    self.users.push(ListenTogetherUser {
                        user_id,
                        username,
                        is_host: false,
                        is_connected: true,
                    });
                }
            }
            "user_left" => {
                let user_id = pf
                    .get(&1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                self.users.retain(|u| u.user_id != user_id);
            }
            "user_disconnected" => {
                let user_id = pf
                    .get(&1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                for u in &mut self.users {
                    if u.user_id == user_id {
                        u.is_connected = false;
                    }
                }
            }
            "buffer_wait" => {
                let fl = parse_field_list(&payload);
                self.buffering_users = fl
                    .iter()
                    .filter(|(k, _)| *k == 2)
                    .map(|(_, b)| String::from_utf8_lossy(b).into_owned())
                    .collect();
                self.message = format!("Waiting for {} listener(s)…", self.buffering_users.len());
            }
            "buffer_complete" => {
                self.buffering_users.clear();
                self.message = "Everyone is ready".into();
            }
            "host_changed" => {
                let new_host_id = pf
                    .get(&1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                self.is_host = new_host_id == self.local_user_id;
                for user in &mut self.users {
                    user.is_host = user.user_id == new_host_id;
                }
                self.message = if self.is_host {
                    "You are now the host".into()
                } else {
                    "Host changed".into()
                };
            }
            "kicked" => {
                self.message = pf
                    .get(&1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .filter(|s| !rl_jvm::is_blank(s))
                    .unwrap_or_else(|| "Removed from room".into());
                self.room_code = None;
                self.is_host = false;
                self.users.clear();
                self.pending_join_requests.clear();
                self.pending_suggestions.clear();
                self.session_token.clear();
                self.connection = ListenTogetherConnection::Connected;
            }
            "join_rejected" => {
                self.connection = ListenTogetherConnection::Error;
                self.message = pf
                    .get(&1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .filter(|s| !rl_jvm::is_blank(s))
                    .unwrap_or_else(|| "Join request rejected".into());
                self.room_code = None;
                self.session_token.clear();
            }
            "room_closed" => {
                self.room_code = None;
                self.is_host = false;
                self.users.clear();
                self.pending_join_requests.clear();
                self.pending_suggestions.clear();
                self.session_token.clear();
                self.connection = ListenTogetherConnection::Disconnected;
                self.message = "The room has ended".into();
            }
            "error" => {
                let code = pf
                    .get(&1)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .unwrap_or_default();
                let text = pf
                    .get(&2)
                    .map(|b| String::from_utf8_lossy(b).into_owned())
                    .filter(|s| !rl_jvm::is_blank(s))
                    .unwrap_or_else(|| "Server error".into());
                if LOST_SESSION_ERRORS.contains(&code.as_str())
                    && (!self.session_token.is_empty()
                        || self.connection == ListenTogetherConnection::InRoom)
                {
                    let was_host = self.is_host;
                    self.room_code = None;
                    self.is_host = false;
                    self.users.clear();
                    self.pending_join_requests.clear();
                    self.pending_suggestions.clear();
                    self.session_token.clear();
                    self.connection = ListenTogetherConnection::Disconnected;
                    self.message = if was_host {
                        "The room ended (the server lost it). Create a new room.".into()
                    } else {
                        "The room has ended.".into()
                    };
                } else if self.connection == ListenTogetherConnection::InRoom {
                    self.message = text;
                } else {
                    self.connection = ListenTogetherConnection::Error;
                    self.message = text;
                }
            }
            _ => {}
        }
    }

    pub fn snapshot(&self) -> ListenTogetherSnapshot {
        ListenTogetherSnapshot {
            connection: self.connection,
            room_code: self.room_code.clone(),
            message: self.message.clone(),
            is_host: self.is_host,
            local_user_id: self.local_user_id.clone(),
            local_username: self.local_username.clone(),
            users: self.users.clone(),
            buffering_users: self.buffering_users.clone(),
            pending_join_requests: self.pending_join_requests.clone(),
            pending_suggestions: self.pending_suggestions.clone(),
            playback_sync: self.playback_sync.clone(),
            guest_command: self.guest_command.clone(),
            guest_controls_allowed: self.guest_controls_allowed,
            notice: self.notice.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ListenTogetherSnapshot {
    pub connection: ListenTogetherConnection,
    pub room_code: Option<String>,
    pub message: String,
    pub is_host: bool,
    pub local_user_id: String,
    pub local_username: String,
    pub users: Vec<ListenTogetherUser>,
    pub buffering_users: Vec<String>,
    pub pending_join_requests: Vec<ListenTogetherJoinRequest>,
    pub pending_suggestions: Vec<ListenTogetherTrackSuggestion>,
    pub playback_sync: Option<ListenTogetherPlaybackSync>,
    pub guest_command: Option<ListenTogetherGuestCommand>,
    pub guest_controls_allowed: bool,
    pub notice: Option<ListenTogetherNotice>,
}

impl Default for ListenTogetherSnapshot {
    fn default() -> Self {
        ListenTogetherRoomState::default().snapshot()
    }
}

#[derive(Debug, Clone)]
enum WsCmd {
    ConnectAndSend {
        username: String,
        frame: Vec<u8>,
        message: String,
    },
    SendEnvelope {
        msg_type: String,
        payload: Vec<u8>,
    },
    MarkAnsweredAndSend {
        id: String,
        remove_join: bool,
        remove_suggestion: bool,
        msg_type: String,
        payload: Vec<u8>,
        message: Option<String>,
    },
    Leave,
}

#[derive(Clone)]
pub struct ListenTogetherClient {
    cmd_tx: Sender<WsCmd>,
    state: Arc<Mutex<ListenTogetherRoomState>>,
}

impl ListenTogetherClient {
    pub fn start(on_update: Arc<dyn Fn(ListenTogetherSnapshot) + Send + Sync>) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<WsCmd>();
        let state = Arc::new(Mutex::new(ListenTogetherRoomState::default()));
        let state_bg = Arc::clone(&state);
        thread::spawn(move || run_ws_loop(cmd_rx, state_bg, on_update));
        Self { cmd_tx, state }
    }

    pub fn snapshot(&self) -> ListenTogetherSnapshot {
        self.state
            .lock()
            .map_or_else(|_| ListenTogetherSnapshot::default(), |g| g.snapshot())
    }

    pub fn create_room(&self, username: &str) {
        let clean = rl_jvm::trim(username);
        let name = if clean.is_empty() { "Host" } else { clean }.to_string();
        let frame = envelope("create_room", &proto_message(&[(1, &name)]));
        let _ = self.cmd_tx.send(WsCmd::ConnectAndSend {
            username: name,
            frame,
            message: "Connecting to Listen Together…".into(),
        });
    }

    pub fn join_room(&self, room_code: &str, username: &str) {
        let code: String = rl_jvm::trim(room_code)
            .to_ascii_uppercase()
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .take(8)
            .collect();
        let clean = rl_jvm::trim(username);
        let name = if clean.is_empty() { "Listener" } else { clean }.to_string();
        let frame = envelope("join_room", &proto_message(&[(1, &code), (2, &name)]));
        let _ = self.cmd_tx.send(WsCmd::ConnectAndSend {
            username: name,
            frame,
            message: format!("Joining room {code}…"),
        });
    }

    pub fn leave_room(&self) {
        let _ = self.cmd_tx.send(WsCmd::Leave);
    }

    pub fn approve_join(&self, user_id: &str) {
        let uid = user_id.to_string();
        let payload = proto_message(&[(1, &uid)]);
        let _ = self.cmd_tx.send(WsCmd::MarkAnsweredAndSend {
            id: uid,
            remove_join: true,
            remove_suggestion: false,
            msg_type: "approve_join".into(),
            payload,
            message: Some("Join request approved".into()),
        });
    }

    pub fn reject_join(&self, user_id: &str, reason: &str) {
        let uid = user_id.to_string();
        let mut fields = vec![(1_u32, uid.as_str())];
        if !rl_jvm::is_blank(reason) {
            fields.push((2, reason));
        }
        let payload = proto_message(&fields);
        let _ = self.cmd_tx.send(WsCmd::MarkAnsweredAndSend {
            id: uid,
            remove_join: true,
            remove_suggestion: false,
            msg_type: "reject_join".into(),
            payload,
            message: Some("Join request declined".into()),
        });
    }

    pub fn approve_suggestion(&self, suggestion_id: &str) {
        let sid = suggestion_id.to_string();
        let payload = proto_message(&[(1, &sid)]);
        let _ = self.cmd_tx.send(WsCmd::MarkAnsweredAndSend {
            id: sid,
            remove_join: false,
            remove_suggestion: true,
            msg_type: "approve_suggestion".into(),
            payload,
            message: None,
        });
    }

    pub fn reject_suggestion(&self, suggestion_id: &str, reason: &str) {
        let sid = suggestion_id.to_string();
        let payload = proto_message(&[(1, &sid), (2, reason)]);
        let _ = self.cmd_tx.send(WsCmd::MarkAnsweredAndSend {
            id: sid,
            remove_join: false,
            remove_suggestion: true,
            msg_type: "reject_suggestion".into(),
            payload,
            message: None,
        });
    }

    pub fn suggest_track(&self, track: &Track) {
        let tbytes = encode_track(track);
        let payload = proto_bytes(&[(1, &tbytes)]);
        let _ = self.cmd_tx.send(WsCmd::SendEnvelope {
            msg_type: "suggest_track".into(),
            payload,
        });
    }

    pub fn send_guest_command(&self, action: &str) {
        let track = Track {
            id: format!("GUEST_CMD:{action}"),
            title: "Guest Command".into(),
            ..Track::default()
        };
        let tbytes = encode_track(&track);
        let payload = proto_bytes(&[(1, &tbytes)]);
        let _ = self.cmd_tx.send(WsCmd::SendEnvelope {
            msg_type: "suggest_track".into(),
            payload,
        });
    }

    pub fn send_guest_track_command(&self, action: &str, track: &Track) {
        let cmd_track = guest_track_command_track(action, track);
        let tbytes = encode_track(&cmd_track);
        let payload = proto_bytes(&[(1, &tbytes)]);
        let _ = self.cmd_tx.send(WsCmd::SendEnvelope {
            msg_type: "suggest_track".into(),
            payload,
        });
    }

    pub fn broadcast_playback(
        &self,
        action: &str,
        track: Option<&Track>,
        position_ms: i64,
        queue: &[Track],
        queue_title: Option<&str>,
        guest_controls: bool,
    ) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let full = encode_playback_action(
            action,
            track,
            position_ms,
            queue,
            queue_title,
            guest_controls,
            now,
        );
        if let Some((_, payload)) = decode_envelope(&full) {
            let _ = self.cmd_tx.send(WsCmd::SendEnvelope {
                msg_type: "playback_action".into(),
                payload,
            });
        }
    }

    pub fn send_buffer_ready(&self, track_id: &str) {
        if rl_jvm::is_blank(track_id) {
            return;
        }
        let payload = proto_message(&[(1, rl_jvm::trim(track_id))]);
        let _ = self.cmd_tx.send(WsCmd::SendEnvelope {
            msg_type: "buffer_ready".into(),
            payload,
        });
    }

    pub fn kick_user(&self, user_id: &str) {
        if rl_jvm::is_blank(user_id) {
            return;
        }
        let payload = proto_message(&[(1, user_id)]);
        let _ = self.cmd_tx.send(WsCmd::SendEnvelope {
            msg_type: "kick_user".into(),
            payload,
        });
    }

    pub fn transfer_host(&self, user_id: &str) {
        if rl_jvm::is_blank(user_id) {
            return;
        }
        let payload = proto_message(&[(1, user_id)]);
        let _ = self.cmd_tx.send(WsCmd::SendEnvelope {
            msg_type: "transfer_host".into(),
            payload,
        });
    }

    pub fn request_sync(&self) {
        let _ = self.cmd_tx.send(WsCmd::SendEnvelope {
            msg_type: "request_sync".into(),
            payload: Vec::new(),
        });
    }
}

fn ws_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn open_ws_socket() -> Result<tungstenite::WebSocket<MaybeTlsStream<std::net::TcpStream>>, String> {
    let mut req = DEFAULT_SERVER_URL
        .into_client_request()
        .map_err(|e| format!("Invalid Listen Together URL: {e}"))?;
    if let Some(tok) = auth_token(ws_now_ms())
        && let Ok(hv) = tungstenite::http::HeaderValue::from_str(&tok)
    {
        req.headers_mut().insert(AUTH_HEADER, hv);
    }
    let (socket, _) = tungstenite::connect(req).map_err(|e| format!("Couldn't connect: {e}"))?;
    match socket.get_ref() {
        MaybeTlsStream::Plain(tcp) => {
            let _ = tcp.set_read_timeout(Some(Duration::from_millis(80)));
            let _ = tcp.set_nodelay(true);
        }
        MaybeTlsStream::Rustls(tls) => {
            let _ = tls.sock.set_read_timeout(Some(Duration::from_millis(80)));
            let _ = tls.sock.set_nodelay(true);
        }
        _ => {}
    }
    Ok(socket)
}

fn run_ws_loop(
    cmd_rx: Receiver<WsCmd>,
    state: Arc<Mutex<ListenTogetherRoomState>>,
    on_update: Arc<dyn Fn(ListenTogetherSnapshot) + Send + Sync>,
) {
    let mut socket: Option<tungstenite::WebSocket<MaybeTlsStream<std::net::TcpStream>>> = None;
    let mut last_ping = Instant::now();
    let emit = |s: &Arc<Mutex<ListenTogetherRoomState>>| {
        if let Ok(g) = s.lock() {
            on_update(g.snapshot());
        }
    };

    loop {
        if socket.is_none() {
            let Ok(cmd) = cmd_rx.recv() else {
                return;
            };
            match cmd {
                WsCmd::ConnectAndSend {
                    username,
                    frame,
                    message,
                } => {
                    if let Ok(mut g) = state.lock() {
                        *g = ListenTogetherRoomState::default();
                        g.local_username = username;
                        g.connection = ListenTogetherConnection::Connecting;
                        g.message = message;
                    }
                    emit(&state);
                    match open_ws_socket() {
                        Ok(mut ws) => {
                            let _ = ws.send(WsMessage::Binary(
                                envelope("client_capabilities", &wire_varint(1, 1)).into(),
                            ));
                            if let Err(e) = ws.send(WsMessage::Binary(frame.into())) {
                                if let Ok(mut g) = state.lock() {
                                    g.connection = ListenTogetherConnection::Error;
                                    g.message = format!("Send failed: {e}");
                                }
                                emit(&state);
                            } else {
                                if let Ok(mut g) = state.lock() {
                                    g.connection = ListenTogetherConnection::Connected;
                                }
                                emit(&state);
                                socket = Some(ws);
                                last_ping = Instant::now();
                            }
                        }
                        Err(e) => {
                            if let Ok(mut g) = state.lock() {
                                g.connection = ListenTogetherConnection::Error;
                                g.message = e;
                            }
                            emit(&state);
                        }
                    }
                }
                WsCmd::Leave => {
                    if let Ok(mut g) = state.lock() {
                        *g = ListenTogetherRoomState::default();
                    }
                    emit(&state);
                }
                _ => {}
            }
            continue;
        }

        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                WsCmd::ConnectAndSend {
                    username,
                    frame,
                    message,
                } => {
                    if let Some(mut old) = socket.take() {
                        let _ = old.send(WsMessage::Binary(envelope("leave_room", &[]).into()));
                        let _ = old.close(None);
                    }
                    if let Ok(mut g) = state.lock() {
                        *g = ListenTogetherRoomState::default();
                        g.local_username = username;
                        g.connection = ListenTogetherConnection::Connecting;
                        g.message = message;
                    }
                    emit(&state);
                    if let Ok(mut ws) = open_ws_socket() {
                        let _ = ws.send(WsMessage::Binary(
                            envelope("client_capabilities", &wire_varint(1, 1)).into(),
                        ));
                        let _ = ws.send(WsMessage::Binary(frame.into()));
                        socket = Some(ws);
                        last_ping = Instant::now();
                    }
                }
                WsCmd::SendEnvelope { msg_type, payload } => {
                    if let Some(ws) = socket.as_mut() {
                        let frame = envelope(&msg_type, &payload);
                        let _ = ws.send(WsMessage::Binary(frame.into()));
                    }
                }
                WsCmd::MarkAnsweredAndSend {
                    id,
                    remove_join,
                    remove_suggestion,
                    msg_type,
                    payload,
                    message,
                } => {
                    if let Ok(mut g) = state.lock() {
                        g.answered.insert(id.clone());
                        if remove_join {
                            g.pending_join_requests.retain(|r| r.user_id != id);
                        }
                        if remove_suggestion {
                            g.pending_suggestions.retain(|s| s.suggestion_id != id);
                        }
                        if let Some(m) = message {
                            g.message = m;
                        }
                    }
                    if let Some(ws) = socket.as_mut() {
                        let _ = ws.send(WsMessage::Binary(envelope(&msg_type, &payload).into()));
                    }
                    emit(&state);
                }
                WsCmd::Leave => {
                    if let Some(mut ws) = socket.take() {
                        let _ = ws.send(WsMessage::Binary(envelope("leave_room", &[]).into()));
                        let _ = ws.close(None);
                    }
                    if let Ok(mut g) = state.lock() {
                        *g = ListenTogetherRoomState::default();
                    }
                    emit(&state);
                    break;
                }
            }
        }

        let Some(ws) = socket.as_mut() else {
            continue;
        };

        if last_ping.elapsed() >= Duration::from_secs(20) {
            last_ping = Instant::now();
            if ws
                .send(WsMessage::Binary(envelope("ping", &[]).into()))
                .is_err()
            {
                socket = None;
            }
        }

        let Some(ws) = socket.as_mut() else {
            continue;
        };

        match ws.read() {
            Ok(WsMessage::Binary(bytes)) => {
                if let Ok(mut g) = state.lock() {
                    g.apply_envelope(&bytes);
                }
                emit(&state);
            }
            Ok(WsMessage::Ping(p)) => {
                let _ = ws.send(WsMessage::Pong(p));
            }
            Ok(WsMessage::Close(_)) => {
                socket = None;
                let token = state
                    .lock()
                    .map_or_else(|_| String::new(), |g| g.session_token.clone());
                if !token.is_empty()
                    && let Ok(mut next_ws) = open_ws_socket()
                {
                    let _ = next_ws.send(WsMessage::Binary(
                        envelope("reconnect", &proto_message(&[(1, &token)])).into(),
                    ));
                    socket = Some(next_ws);
                    last_ping = Instant::now();
                    continue;
                }
                if let Ok(mut g) = state.lock() {
                    g.connection = ListenTogetherConnection::Disconnected;
                    g.room_code = None;
                    g.is_host = false;
                    g.message = "Disconnected".into();
                }
                emit(&state);
            }
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref e))
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) => {}
            Err(e) => {
                socket = None;
                let token = state
                    .lock()
                    .map_or_else(|_| String::new(), |g| g.session_token.clone());
                if !token.is_empty()
                    && let Ok(mut next_ws) = open_ws_socket()
                {
                    let _ = next_ws.send(WsMessage::Binary(
                        envelope("reconnect", &proto_message(&[(1, &token)])).into(),
                    ));
                    socket = Some(next_ws);
                    last_ping = Instant::now();
                    continue;
                }
                if let Ok(mut g) = state.lock() {
                    g.connection = ListenTogetherConnection::Error;
                    g.message = format!("Connection lost: {e}");
                }
                emit(&state);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;

    #[test]
    fn hmac_token_formats_v1_seconds_and_hex() {
        assert_eq!(auth_token_with_key("   ", 1_700_000_000_000), None);
        let tok = auth_token_with_key("secret-key", 1_700_000_000_123).expect("token");
        let parts: Vec<&str> = tok.split('.').collect();
        assert_eq!(parts.len(), 3);
        assert_eq!(parts[0], "v1");
        assert_eq!(parts[1], "1700000000");
        assert_eq!(parts[2].len(), 64);
    }

    #[test]
    fn guest_command_and_protobuf_track_roundtrip() {
        let base_track = Track {
            id: "vid123".into(),
            title: "Song A".into(),
            artist: "Artist B".into(),
            album: "Album C".into(),
            artwork_url: Some("https://img/a.jpg".into()),
            duration_ms: 195_000,
            ..Track::default()
        };
        let cmd_track = guest_track_command_track("PLAY_NOW", &base_track);
        assert_eq!(cmd_track.id, "GUEST_CMD:PLAY_NOW:vid123");
        let parsed = guest_command_of(&cmd_track, 42);
        assert_eq!(parsed.action, "PLAY_NOW");
        assert_eq!(parsed.sequence, 42);
        assert_eq!(parsed.track.as_ref().map(|t| t.id.as_str()), Some("vid123"));
        assert!(parsed.track.as_ref().is_some_and(|t| t.is_official));

        let raw_track = encode_track(&base_track);
        let decoded = decode_track(&raw_track).expect("decoded track");
        assert_eq!(decoded.id, base_track.id);
        assert_eq!(decoded.title, base_track.title);
        assert_eq!(decoded.artist, base_track.artist);
        assert_eq!(decoded.album, base_track.album);
        assert_eq!(decoded.duration_ms, base_track.duration_ms);
        assert_eq!(decoded.artwork_url, base_track.artwork_url);
    }

    #[test]
    fn decode_envelope_handles_gzip_payload_flag() {
        let inner = encode_track(&Track {
            id: "t1".into(),
            title: "Hi".into(),
            ..Track::default()
        });
        let mut enc = GzEncoder::new(Vec::new(), Compression::default());
        enc.write_all(&inner).expect("gz write");
        let gz = enc.finish().expect("gz finish");
        let mut raw = wire_bytes(1, b"sync_playback");
        raw.extend_from_slice(&wire_bytes(2, &gz));
        raw.extend_from_slice(&wire_bytes(3, &[1]));
        let (t, payload) = decode_envelope(&raw).expect("decoded envelope");
        assert_eq!(t, "sync_playback");
        assert_eq!(payload, inner);
    }

    #[test]
    fn room_state_applies_join_sync_suggestion_and_kicked_envelopes() {
        let env = |ty: &str, payload: &[u8]| {
            [wire_bytes(1, ty.as_bytes()), wire_bytes(2, payload)].concat()
        };
        let mut st = ListenTogetherRoomState {
            room_code: Some("ROOM1234".into()),
            connection: ListenTogetherConnection::InRoom,
            ..Default::default()
        };

        let join_req = [wire_bytes(1, b"u-42"), wire_bytes(2, b"Alice")].concat();
        st.apply_envelope(&env("join_request", &join_req));
        assert_eq!(st.pending_join_requests.len(), 1);
        assert_eq!(st.pending_join_requests[0].username, "Alice");

        let trk = Track {
            id: "v-99".into(),
            title: "Night Drive".into(),
            artist: "Synth".into(),
            duration_ms: 210_000,
            ..Track::default()
        };
        let sync_state = [
            wire_bytes(1, &encode_track(&trk)),
            wire_varint(2, 1),
            wire_varint(3, 12_500),
            wire_varint(4, 1_700_000_000_000),
        ]
        .concat();
        st.apply_envelope(&env("sync_state", &sync_state));
        let sync = st.playback_sync.as_ref().expect("sync_state applied");
        assert_eq!(sync.action, "play");
        assert_eq!(sync.position_ms, 12_500);
        assert_eq!(sync.track_id.as_deref(), Some("v-99"));

        let sug_approved = wire_bytes(2, &encode_track(&trk));
        st.apply_envelope(&env("suggestion_approved", &sug_approved));
        assert!(
            st.notice
                .as_ref()
                .is_some_and(|n| n.text.contains("Night Drive"))
        );

        let kicked = wire_bytes(1, b"Removed by host");
        st.apply_envelope(&env("kicked", &kicked));
        assert!(st.room_code.is_none());
        assert_eq!(st.connection, ListenTogetherConnection::Connected);
    }
}
