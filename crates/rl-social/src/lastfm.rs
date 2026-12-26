//! Last.fm 2.0 scrobbling helpers & playback state machine,
//! ported from `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/LastFmScrobbler.kt`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub const API_URL: &str = "https://ws.audioscrobbler.com/2.0/";
pub const USER_AGENT: &str = "Record Labs Windows";

/// Builds the MD5 hex `api_sig` matching `LastFmScrobbler.signature`.
///
/// Sorts keys in JVM UTF-16 lexicographical order, joins `k + v`, appends `secret`,
/// and returns 32 lowercase hexadecimal characters.
pub fn signature(params: &BTreeMap<String, String>, secret: &str) -> String {
    let mut entries: Vec<(&str, &str)> = params
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    entries.sort_by(|(a, _), (b, _)| a.encode_utf16().cmp(b.encode_utf16()));

    let mut payload = String::new();
    for (k, v) in entries {
        payload.push_str(k);
        payload.push_str(v);
    }
    payload.push_str(secret);
    format!("{:x}", md5::compute(payload.as_bytes()))
}

/// Maps Last.fm API error codes to user-facing messages matching `JsonObject.errorMessage`.
pub fn error_message(reply: &serde_json::Value) -> Option<String> {
    let err_val = reply.get("error")?;
    let code = match err_val {
        serde_json::Value::Number(n) => n.as_i64()?,
        serde_json::Value::String(s) => s.trim().parse::<i64>().ok()?,
        _ => return None,
    };
    let message = reply.get("message").and_then(|v| v.as_str()).unwrap_or("");
    let mapped = match code {
        4 => "Wrong username or password".to_string(),
        6 => "Missing or invalid details".to_string(),
        9 => "Session expired · sign in again".to_string(),
        10 => "Invalid API key".to_string(),
        13 => "Invalid API secret".to_string(),
        26 => "This API key was suspended".to_string(),
        29 => "Too many requests · try again later".to_string(),
        _ => {
            if rl_jvm::is_blank(message) {
                format!("Last.fm error {code}")
            } else {
                message.to_string()
            }
        }
    };
    Some(mapped)
}

pub fn main_artist(artist: &str) -> &str {
    if rl_jvm::is_blank(artist) {
        "Unknown Artist"
    } else {
        artist
    }
}

/// Builds request parameters for `track.updateNowPlaying`, `track.scrobble`, etc.
pub fn track_params(
    title: &str,
    artist: &str,
    album: &str,
    duration_sec: i64,
    timestamp_sec: Option<i64>,
) -> BTreeMap<String, String> {
    let suffix = if timestamp_sec.is_some() { "[0]" } else { "" };
    let mut map = BTreeMap::new();
    map.insert(format!("artist{suffix}"), main_artist(artist).to_string());
    map.insert(format!("track{suffix}"), title.to_string());
    if let Some(ts) = timestamp_sec {
        map.insert(format!("timestamp{suffix}"), ts.to_string());
    }
    if !rl_jvm::is_blank(album) {
        map.insert(format!("album{suffix}"), album.to_string());
    }
    if duration_sec > 0 {
        map.insert(format!("duration{suffix}"), duration_sec.to_string());
    }
    map
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScrobbleTrack {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScrobbleConfig {
    pub signed_in: bool,
    pub scrobbling_enabled: bool,
    pub now_playing_enabled: bool,
    pub min_duration_sec: i64,
    pub delay_percent: f64,
    pub delay_seconds: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrobbleAction {
    UpdateNowPlaying {
        params: BTreeMap<String, String>,
    },
    Scrobble {
        track_id: String,
        started_sec: i64,
        params: BTreeMap<String, String>,
    },
}

#[derive(Debug, Default, Clone)]
pub struct LastFmState {
    play_id: Option<String>,
    play_started_sec: i64,
    played_ms: i64,
    last_report_at: i64,
    last_position_ms: i64,
    now_playing_sent: bool,
    scrobbled: bool,
}

impl LastFmState {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn report_at(
        &mut self,
        now_ms: i64,
        track: Option<&ScrobbleTrack>,
        is_playing: bool,
        position_ms: i64,
        duration_ms: i64,
        config: &ScrobbleConfig,
    ) -> Vec<ScrobbleAction> {
        let Some(track) = track else {
            self.play_id = None;
            self.last_report_at = now_ms;
            return Vec::new();
        };
        if rl_jvm::is_blank(&track.id) || track.id.starts_with("pending:") {
            self.play_id = None;
            self.last_report_at = now_ms;
            return Vec::new();
        }

        let restarted = self.play_id.as_deref() == Some(track.id.as_str())
            && position_ms < 3_000
            && self.last_position_ms > 10_000;
        if self.play_id.as_deref() != Some(track.id.as_str()) || restarted {
            self.play_id = Some(track.id.clone());
            self.play_started_sec = now_ms / 1_000;
            self.played_ms = 0;
            self.now_playing_sent = false;
            self.scrobbled = false;
        } else if is_playing {
            self.played_ms += (now_ms - self.last_report_at).clamp(0, 2_000);
        }
        self.last_report_at = now_ms;
        self.last_position_ms = position_ms;

        if !config.signed_in || !config.scrobbling_enabled {
            return Vec::new();
        }

        let effective_duration_ms = if duration_ms > 0 {
            duration_ms
        } else {
            track.duration_ms
        };
        let duration_sec = effective_duration_ms / 1_000;
        let mut actions = Vec::new();

        if is_playing && !self.now_playing_sent && config.now_playing_enabled {
            self.now_playing_sent = true;
            actions.push(ScrobbleAction::UpdateNowPlaying {
                params: track_params(
                    &track.title,
                    &track.artist,
                    &track.album,
                    duration_sec,
                    None,
                ),
            });
        }

        if self.scrobbled || duration_sec < config.min_duration_sec {
            return actions;
        }

        let percent_ms = ((duration_sec as f64) * 1_000.0 * config.delay_percent) as i64;
        let needed_ms = percent_ms.min(config.delay_seconds * 1_000);
        if self.played_ms >= needed_ms {
            self.scrobbled = true;
            actions.push(ScrobbleAction::Scrobble {
                track_id: track.id.clone(),
                started_sec: self.play_started_sec,
                params: track_params(
                    &track.title,
                    &track.artist,
                    &track.album,
                    duration_sec,
                    Some(self.play_started_sec),
                ),
            });
        }
        actions
    }

    pub fn mark_scrobble_failed(&mut self, track_id: &str, started_sec: i64) {
        if self.play_id.as_deref() == Some(track_id) && self.play_started_sec == started_sec {
            self.scrobbled = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_sorts_keys_and_appends_secret() {
        let mut params = BTreeMap::new();
        params.insert("track".into(), "Hype Boy".into());
        params.insert("artist".into(), "NewJeans".into());
        params.insert("method".into(), "track.updateNowPlaying".into());
        let expected = format!(
            "{:x}",
            md5::compute(b"artistNewJeansmethodtrack.updateNowPlayingtrackHype Boymysecret")
        );
        assert_eq!(signature(&params, "mysecret"), expected);
    }

    #[test]
    fn error_message_maps_known_codes() {
        assert_eq!(
            error_message(&serde_json::json!({"error": 9, "message": "Invalid session key"})),
            Some("Session expired · sign in again".to_string())
        );
        assert_eq!(
            error_message(&serde_json::json!({"error": 99, "message": "   "})),
            Some("Last.fm error 99".to_string())
        );
        assert_eq!(error_message(&serde_json::json!({"session": {}})), None);
    }

    #[test]
    fn scrobble_state_machine_triggers_now_playing_scrobble_and_repeat() {
        let mut state = LastFmState::default();
        let cfg = ScrobbleConfig {
            signed_in: true,
            scrobbling_enabled: true,
            now_playing_enabled: true,
            min_duration_sec: 30,
            delay_percent: 0.5,
            delay_seconds: 10,
        };
        let track = ScrobbleTrack {
            id: "abc".into(),
            title: "Song".into(),
            artist: " ".into(),
            album: "".into(),
            duration_ms: 180_000,
        };
        let a0 = state.report_at(100_000, Some(&track), true, 0, 180_000, &cfg);
        assert_eq!(a0.len(), 1);
        assert!(matches!(a0[0], ScrobbleAction::UpdateNowPlaying { .. }));

        for step in 1..=5 {
            let actions = state.report_at(
                100_000 + step * 2_000,
                Some(&track),
                true,
                step * 2_000,
                180_000,
                &cfg,
            );
            if step < 5 {
                assert!(actions.is_empty());
            } else {
                assert!(matches!(
                    actions.as_slice(),
                    [ScrobbleAction::Scrobble { .. }]
                ));
            }
        }

        // Simulate retry after network error
        state.mark_scrobble_failed("abc", 100);
        let retry = state.report_at(112_000, Some(&track), true, 12_000, 180_000, &cfg);
        assert!(matches!(
            retry.as_slice(),
            [ScrobbleAction::Scrobble { .. }]
        ));

        // Simulate repeat back to <3s after >10s
        let repeat = state.report_at(114_000, Some(&track), true, 500, 180_000, &cfg);
        assert!(matches!(
            repeat.as_slice(),
            [ScrobbleAction::UpdateNowPlaying { .. }]
        ));
    }
}
