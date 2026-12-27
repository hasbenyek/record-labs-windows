//! Discord Rich Presence activity rendering and local IPC transport,
//! ported from `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/DiscordRichPresence.kt`,
//! `shared/src/jvmSharedMain/kotlin/com/recordlabs/desktop/data/DiscordRichPresence.kt`,
//! and `shared/src/jvmMain/kotlin/com/recordlabs/desktop/data/DiscordWindowsPipe.kt`.

use std::io::{self, Read, Write};
use std::sync::OnceLock;

use regex::Regex;
use rl_core::models::Track;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const APPLICATION_ID: &str = "1525699798076887183";
pub const DEFAULT_DETAILS: &str = "{song.name}";
pub const DEFAULT_STATE: &str = "{artist.name}";
pub const DEFAULT_BUTTON_LABEL: &str = "Listen to my music";
pub const DEFAULT_BUTTON_URL: &str = "https://music.youtube.com/watch?v={song.id}";
pub const PLACEHOLDERS: &[&str] = &["{song.name}", "{artist.name}", "{album.name}", "{song.id}"];

pub const MIN_SEND_GAP_MS: i64 = 4_000;
pub const PAUSE_CLEAR_MS: i64 = 60_000;
pub const RECONNECT_MS: i64 = 15_000;
pub const SEEK_TOLERANCE_MS: i64 = 2_500;

pub const OP_HANDSHAKE: i32 = 0;
pub const OP_FRAME: i32 = 1;
pub const OP_CLOSE: i32 = 2;
pub const OP_PING: i32 = 3;
pub const OP_PONG: i32 = 4;

fn ws_run_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex matching Java `\s+`.
        Regex::new(r"[\t\n\x0B\f\r ]+").expect("INFALLIBLE: static regex")
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordPlayback {
    pub track: Option<Track>,
    pub is_playing: bool,
    pub position_ms: i64,
    pub duration_ms: i64,
    pub speed: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordSettings {
    pub enabled: bool,
    pub advanced: bool,
    pub details_template: String,
    pub state_template: String,
    pub button_enabled: bool,
    pub button_label: String,
    pub button_url: String,
    pub status_display: String,
}

impl Default for DiscordSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            advanced: false,
            details_template: DEFAULT_DETAILS.to_string(),
            state_template: DEFAULT_STATE.to_string(),
            button_enabled: false,
            button_label: DEFAULT_BUTTON_LABEL.to_string(),
            button_url: DEFAULT_BUTTON_URL.to_string(),
            status_display: "state".to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordActivityContent {
    pub details: String,
    pub state: String,
    pub large_image: Option<String>,
    pub large_text: Option<String>,
    pub button_label: Option<String>,
    pub button_url: Option<String>,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscordReadyUser {
    pub user_name: Option<String>,
    pub avatar_url: Option<String>,
}

pub fn render_template(template: &str, track: &Track) -> String {
    let artist = if rl_jvm::is_blank(&track.artist) {
        "Unknown Artist"
    } else {
        track.artist.as_str()
    };
    let album = if rl_jvm::is_blank(&track.album) {
        "Unknown Album"
    } else {
        track.album.as_str()
    };
    template
        .replace("{song.name}", &track.title)
        .replace("{song.id}", &track.id)
        .replace("{artist.name}", artist)
        .replace("{album.name}", album)
}

fn take_utf16(s: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    let mut end_byte = 0usize;
    for ch in s.chars() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        units += len;
        end_byte += ch.len_utf8();
    }
    &s[..end_byte]
}

/// Fits text into Discord's `[2, max_len]` UTF-16 character range (`\u{2800}` pad, `…` cut).
pub fn fit(text: &str, max_len: usize) -> Option<String> {
    let collapsed = ws_run_re().replace_all(text, " ");
    let clean = rl_jvm::trim(&collapsed);
    if clean.is_empty() {
        return None;
    }
    let clean_u16 = clean.encode_utf16().count();
    let cut = if clean_u16 > max_len {
        let trimmed =
            take_utf16(clean, max_len.saturating_sub(1)).trim_end_matches(rl_jvm::is_whitespace);
        format!("{trimmed}…")
    } else {
        clean.to_string()
    };
    if cut.encode_utf16().count() < 2 {
        Some(format!("{cut}\u{2800}"))
    } else {
        Some(cut)
    }
}

pub fn status_display_type(mode: &str) -> i32 {
    match mode {
        "name" => 0,
        "details" => 2,
        _ => 1,
    }
}

pub fn build_content(
    playback: &DiscordPlayback,
    settings: &DiscordSettings,
    now_ms: i64,
) -> Option<DiscordActivityContent> {
    let track = playback.track.as_ref()?;
    let details_template = if settings.advanced && !rl_jvm::is_blank(&settings.details_template) {
        settings.details_template.as_str()
    } else {
        DEFAULT_DETAILS
    };
    let state_template = if settings.advanced && !rl_jvm::is_blank(&settings.state_template) {
        settings.state_template.as_str()
    } else {
        DEFAULT_STATE
    };
    let speed_suffix = if (playback.speed - 1.0).abs() > 0.01 {
        format!(" [{:.2}x]", playback.speed)
    } else {
        String::new()
    };
    let details = fit(
        &format!(
            "{}{}",
            render_template(details_template, track),
            speed_suffix
        ),
        128,
    )
    .or_else(|| fit(&track.title, 128))?;
    let state = fit(&render_template(state_template, track), 128)
        .unwrap_or_else(|| "Record Labs".to_string());
    let large_image = track
        .artwork_url
        .as_ref()
        .filter(|u| {
            (u.starts_with("https://") || u.starts_with("http://"))
                && u.encode_utf16().count() <= 256
        })
        .cloned();
    let has_online_id = track.local_path.is_none() && !rl_jvm::is_blank(&track.id);
    let button_wanted = has_online_id && settings.button_enabled;
    let raw_label = if settings.advanced && !rl_jvm::is_blank(&settings.button_label) {
        settings.button_label.as_str()
    } else {
        DEFAULT_BUTTON_LABEL
    };
    let raw_url = if settings.advanced && !rl_jvm::is_blank(&settings.button_url) {
        settings.button_url.as_str()
    } else {
        DEFAULT_BUTTON_URL
    };
    let rendered_url_full = render_template(raw_url, track);
    let rendered_url_trimmed = rl_jvm::trim(&rendered_url_full);
    let rendered_url = if rendered_url_trimmed.starts_with("https://")
        || rendered_url_trimmed.starts_with("http://")
    {
        Some(take_utf16(rendered_url_trimmed, 512).to_string())
    } else {
        None
    };

    let speed = playback.speed.max(0.1);
    let start_ms = if playback.is_playing {
        Some(now_ms - ((playback.position_ms as f32) / speed) as i64)
    } else {
        None
    };
    let end_ms = if playback.is_playing && playback.duration_ms > 0 {
        let remaining = (playback.duration_ms - playback.position_ms).max(0);
        Some(now_ms + ((remaining as f32) / speed) as i64)
    } else {
        None
    };

    Some(DiscordActivityContent {
        details,
        state,
        large_image,
        large_text: (!rl_jvm::is_blank(&track.album))
            .then(|| fit(&track.album, 128))
            .flatten(),
        button_label: if button_wanted && rendered_url.is_some() {
            fit(&render_template(raw_label, track), 32)
        } else {
            None
        },
        button_url: if button_wanted { rendered_url } else { None },
        start_ms,
        end_ms,
    })
}

pub fn same_content(
    a: Option<&DiscordActivityContent>,
    b: Option<&DiscordActivityContent>,
) -> bool {
    let (Some(a), Some(b)) = (a, b) else {
        return a == b;
    };
    fn close(x: Option<i64>, y: Option<i64>) -> bool {
        match (x, y) {
            (None, None) => true,
            (Some(xv), Some(yv)) => (xv - yv).abs() <= SEEK_TOLERANCE_MS,
            _ => false,
        }
    }
    a.details == b.details
        && a.state == b.state
        && a.large_image == b.large_image
        && a.large_text == b.large_text
        && a.button_label == b.button_label
        && a.button_url == b.button_url
        && close(a.start_ms, b.start_ms)
        && close(a.end_ms, b.end_ms)
}

/// Builds Discord IPC activity JSON in Kotlin's exact insertion order.
pub fn payload_for(content: &DiscordActivityContent, display: i32, simple: bool) -> Value {
    let mut map = Map::new();
    if !simple {
        map.insert("type".to_string(), Value::from(2));
        map.insert("status_display_type".to_string(), Value::from(display));
    }
    map.insert("details".to_string(), Value::from(content.details.as_str()));
    map.insert("state".to_string(), Value::from(content.state.as_str()));

    if content.start_ms.is_some() || content.end_ms.is_some() {
        let mut ts = Map::new();
        if let Some(start) = content.start_ms {
            ts.insert("start".to_string(), Value::from(start));
        }
        if let Some(end) = content.end_ms {
            ts.insert("end".to_string(), Value::from(end));
        }
        map.insert("timestamps".to_string(), Value::Object(ts));
    }

    if let Some(large_image) = &content.large_image {
        let mut assets = Map::new();
        assets.insert("large_image".to_string(), Value::from(large_image.as_str()));
        if let Some(large_text) = &content.large_text {
            assets.insert("large_text".to_string(), Value::from(large_text.as_str()));
        }
        map.insert("assets".to_string(), Value::Object(assets));
    }

    if !simple && let (Some(label), Some(url)) = (&content.button_label, &content.button_url) {
        let mut btn = Map::new();
        btn.insert("label".to_string(), Value::from(label.as_str()));
        btn.insert("url".to_string(), Value::from(url.as_str()));
        map.insert(
            "buttons".to_string(),
            Value::Array(vec![Value::Object(btn)]),
        );
    }

    Value::Object(map)
}

pub fn encode_frame(op: i32, body: &str) -> Vec<u8> {
    let payload = body.as_bytes();
    let mut frame = Vec::with_capacity(8 + payload.len());
    frame.extend_from_slice(&op.to_le_bytes());
    frame.extend_from_slice(&(payload.len() as i32).to_le_bytes());
    frame.extend_from_slice(payload);
    frame
}

pub fn decode_frame(bytes: &[u8]) -> io::Result<(i32, String)> {
    if bytes.len() < 8 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Short Discord IPC header",
        ));
    }
    let op = i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
    let length = i32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if !(0..=1_000_000).contains(&length) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Bad Discord frame",
        ));
    }
    let total = 8 + (length as usize);
    if bytes.len() < total {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "Incomplete Discord payload",
        ));
    }
    let body = String::from_utf8(bytes[8..total].to_vec())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok((op, body))
}

pub fn build_handshake_payload(client_id: &str) -> String {
    let mut map = Map::new();
    map.insert("v".to_string(), Value::from(1));
    map.insert("client_id".to_string(), Value::from(client_id));
    Value::Object(map).to_string()
}

pub fn build_set_activity_payload(pid: u32, nonce: &str, activity: Option<&Value>) -> String {
    let mut args = Map::new();
    args.insert("pid".to_string(), Value::from(pid));
    args.insert(
        "activity".to_string(),
        activity.cloned().unwrap_or(Value::Null),
    );
    let mut map = Map::new();
    map.insert("cmd".to_string(), Value::from("SET_ACTIVITY"));
    map.insert("nonce".to_string(), Value::from(nonce));
    map.insert("args".to_string(), Value::Object(args));
    Value::Object(map).to_string()
}

pub fn parse_ready_user(body: &str) -> Option<DiscordReadyUser> {
    let root: Value = serde_json::from_str(body).ok()?;
    if root.get("evt")?.as_str()? != "READY" {
        return None;
    }
    let user = root.get("data")?.get("user")?.as_object()?;
    let user_name = user
        .get("global_name")
        .and_then(|v| v.as_str())
        .filter(|s| !rl_jvm::is_blank(s))
        .or_else(|| user.get("username").and_then(|v| v.as_str()))
        .map(ToOwned::to_owned);
    let id = user.get("id").and_then(|v| v.as_str());
    let avatar = user.get("avatar").and_then(|v| v.as_str());
    let avatar_url = match (id, avatar) {
        (Some(id), Some(avatar)) => Some(format!(
            "https://cdn.discordapp.com/avatars/{id}/{avatar}.png?size=128"
        )),
        _ => None,
    };
    Some(DiscordReadyUser {
        user_name,
        avatar_url,
    })
}

pub fn windows_pipe_paths() -> Vec<String> {
    (0..=9)
        .map(|index| format!(r"\\.\pipe\discord-ipc-{index}"))
        .collect()
}

pub fn unix_socket_candidates(bases: &[String], index: u8) -> Vec<String> {
    let mut out = Vec::with_capacity(bases.len() * 3);
    for base in bases {
        out.push(format!("{base}/discord-ipc-{index}"));
        out.push(format!(
            "{base}/app/com.discordapp.Discord/discord-ipc-{index}"
        ));
        out.push(format!("{base}/snap.discord/discord-ipc-{index}"));
    }
    out
}

pub struct DiscordIpcClient {
    #[cfg(windows)]
    stream: std::fs::File,
    #[cfg(unix)]
    stream: std::os::unix::net::UnixStream,
    #[cfg(not(any(windows, unix)))]
    _unsupported: (),
    pub ready: DiscordReadyUser,
}

impl DiscordIpcClient {
    #[cfg(windows)]
    pub fn connect(client_id: &str) -> io::Result<Self> {
        for path in windows_pipe_paths() {
            let Ok(mut pipe) = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&path)
            else {
                continue;
            };
            if let Ok(ready) = Self::handshake(&mut pipe, client_id) {
                return Ok(Self {
                    stream: pipe,
                    ready,
                });
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Discord IPC named pipe not found",
        ))
    }

    #[cfg(unix)]
    pub fn connect(client_id: &str) -> io::Result<Self> {
        use std::path::Path;
        use std::time::Duration;

        let mut bases: Vec<String> = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
            .iter()
            .filter_map(|k| std::env::var(k).ok())
            .collect();
        bases.push("/tmp".to_string());
        bases.dedup();

        for index in 0..=9_u8 {
            for path in unix_socket_candidates(&bases, index) {
                if !Path::new(&path).exists() {
                    continue;
                }
                let Ok(mut stream) = std::os::unix::net::UnixStream::connect(&path) else {
                    continue;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
                if let Ok(ready) = Self::handshake(&mut stream, client_id) {
                    return Ok(Self { stream, ready });
                }
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "Discord IPC Unix socket not found",
        ))
    }

    #[cfg(not(any(windows, unix)))]
    pub fn connect(_client_id: &str) -> io::Result<Self> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Discord IPC unsupported on this target",
        ))
    }

    fn handshake<S: Read + Write>(stream: &mut S, client_id: &str) -> io::Result<DiscordReadyUser> {
        let frame = encode_frame(OP_HANDSHAKE, &build_handshake_payload(client_id));
        stream.write_all(&frame)?;
        stream.flush()?;
        for _ in 0..8 {
            let (op, body) = read_stream_frame(stream)?;
            if op == OP_CLOSE {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "Discord closed during handshake",
                ));
            }
            if op == OP_PING {
                let pong = encode_frame(OP_PONG, &body);
                stream.write_all(&pong)?;
                stream.flush()?;
                continue;
            }
            if let Some(user) = parse_ready_user(&body) {
                return Ok(user);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Did not receive Discord READY event",
        ))
    }

    #[cfg(any(windows, unix))]
    pub fn set_activity(
        &mut self,
        pid: u32,
        nonce: &str,
        activity: Option<&Value>,
    ) -> io::Result<bool> {
        let payload = build_set_activity_payload(pid, nonce, activity);
        let frame = encode_frame(OP_FRAME, &payload);
        self.stream.write_all(&frame)?;
        self.stream.flush()?;
        let (op, body) = read_stream_frame(&mut self.stream)?;
        match op {
            OP_CLOSE => Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "Discord closed connection",
            )),
            OP_FRAME => {
                let is_err = serde_json::from_str::<Value>(&body)
                    .ok()
                    .and_then(|v| v.get("evt").and_then(|e| e.as_str()).map(|s| s == "ERROR"))
                    .unwrap_or(false);
                Ok(!is_err)
            }
            _ => Ok(true),
        }
    }
}

fn read_stream_frame<R: Read>(reader: &mut R) -> io::Result<(i32, String)> {
    let mut header = [0_u8; 8];
    reader.read_exact(&mut header)?;
    let op = i32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let length = i32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if !(0..=1_000_000).contains(&length) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Bad Discord frame",
        ));
    }
    let mut buf = vec![0_u8; length as usize];
    reader.read_exact(&mut buf)?;
    let body = String::from_utf8(buf).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok((op, body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_pads_short_text_and_truncates_long_text() {
        assert_eq!(fit("A", 128), Some("A\u{2800}".to_string()));
        assert_eq!(fit("   ", 128), None);
        let long = "x".repeat(130);
        let cut = fit(&long, 128).expect("fitted");
        assert_eq!(cut.chars().count(), 128);
        assert!(cut.ends_with('…'));
    }

    #[test]
    fn ipc_frame_and_ready_parsing_roundtrip() {
        let encoded = encode_frame(OP_FRAME, r#"{"cmd":"SET_ACTIVITY"}"#);
        let (op, body) = decode_frame(&encoded).expect("decoded");
        assert_eq!(op, OP_FRAME);
        assert_eq!(body, r#"{"cmd":"SET_ACTIVITY"}"#);

        let user = parse_ready_user(
            r#"{"evt":"READY","data":{"user":{"id":"42","username":"hasbi","global_name":"Hasbi","avatar":"abc"}}}"#,
        )
        .expect("ready");
        assert_eq!(user.user_name.as_deref(), Some("Hasbi"));
        assert_eq!(
            user.avatar_url.as_deref(),
            Some("https://cdn.discordapp.com/avatars/42/abc.png?size=128")
        );
    }

    #[test]
    fn socket_candidates_cover_flatpak_and_snap() {
        let paths = unix_socket_candidates(&["/run/user/1000".into()], 0);
        assert_eq!(
            paths,
            vec![
                "/run/user/1000/discord-ipc-0",
                "/run/user/1000/app/com.discordapp.Discord/discord-ipc-0",
                "/run/user/1000/snap.discord/discord-ipc-0",
            ]
        );
    }
}
