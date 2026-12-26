//! `rl-core-cli social <lastfm-sign|lastfm-error|lastfm-params|discord-payload>`:
//! stdin (UTF-8 JSON) to single-line JSON, matching `parity-harness/.../Main.kt`.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;
use rl_core::models::Track;
use rl_social::discord::DiscordActivityContent;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SignIn {
    #[serde(default)]
    params: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    secret: String,
}

#[derive(Serialize)]
struct SigOut {
    sig: String,
}

#[derive(Serialize)]
struct ErrorOut {
    message: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TrackParamsIn {
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    album: String,
    #[serde(default)]
    duration_sec: i64,
    #[serde(default)]
    timestamp_sec: Option<i64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscordPayloadIn {
    #[serde(default)]
    template: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    album: String,
    #[serde(default)]
    fit_text: String,
    #[serde(default = "default_fit_max")]
    fit_max: usize,
    #[serde(default = "default_display")]
    display: i32,
    #[serde(default)]
    simple: bool,
    #[serde(default)]
    details: String,
    #[serde(default)]
    state: String,
    #[serde(default)]
    large_image: Option<String>,
    #[serde(default)]
    large_text: Option<String>,
    #[serde(default)]
    button_label: Option<String>,
    #[serde(default)]
    button_url: Option<String>,
    #[serde(default)]
    start_ms: Option<i64>,
    #[serde(default)]
    end_ms: Option<i64>,
}

fn default_fit_max() -> usize {
    128
}

fn default_display() -> i32 {
    1
}

#[derive(Serialize)]
struct DiscordPayloadOut {
    rendered: String,
    fitted: Option<String>,
    payload: serde_json::Value,
}

/// Answers `social <lastfm-sign|lastfm-error|lastfm-params|discord-payload>`; others go to Kotlin.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 {
        return None;
    }
    let sub = args[0].as_os_str();
    let handled = matches!(
        sub.to_str(),
        Some("lastfm-sign" | "lastfm-error" | "lastfm-params" | "discord-payload")
    );
    if !handled {
        return None;
    }

    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }
    let raw = String::from_utf8_lossy(&input);

    let mut out = String::new();
    match sub.to_str() {
        Some("lastfm-sign") => {
            let Ok(req) = serde_json::from_str::<SignIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let params: BTreeMap<String, String> = req
                .params
                .into_iter()
                .map(|(k, v)| {
                    let s = match v {
                        serde_json::Value::String(s) => s,
                        serde_json::Value::Null => String::new(),
                        other => other.to_string(),
                    };
                    (k, s)
                })
                .collect();
            let sig = rl_social::lastfm::signature(&params, &req.secret);
            match serde_json::to_string(&SigOut { sig }) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("lastfm-error") => {
            let Ok(reply) = serde_json::from_str::<serde_json::Value>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let message = rl_social::lastfm::error_message(&reply);
            match serde_json::to_string(&ErrorOut { message }) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("lastfm-params") => {
            let Ok(req) = serde_json::from_str::<TrackParamsIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let params = rl_social::lastfm::track_params(
                &req.title,
                &req.artist,
                &req.album,
                req.duration_sec,
                req.timestamp_sec,
            );
            match serde_json::to_string(&params) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("discord-payload") => {
            let Ok(req) = serde_json::from_str::<DiscordPayloadIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let track = Track {
                id: req.id,
                title: req.title,
                artist: req.artist,
                album: req.album,
                streams: String::new(),
                artwork_url: None,
                duration_ms: 0,
                explicit: false,
                music_video_type: None,
                is_official: false,
                local_path: None,
            };
            let content = DiscordActivityContent {
                details: req.details,
                state: req.state,
                large_image: req.large_image,
                large_text: req.large_text,
                button_label: req.button_label,
                button_url: req.button_url,
                start_ms: req.start_ms,
                end_ms: req.end_ms,
            };
            let res = DiscordPayloadOut {
                rendered: rl_social::discord::render_template(&req.template, &track),
                fitted: rl_social::discord::fit(&req.fit_text, req.fit_max),
                payload: rl_social::discord::payload_for(&content, req.display, req.simple),
            };
            match serde_json::to_string(&res) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        _ => return None,
    }

    let mut stdout = std::io::stdout().lock();
    if stdout
        .write_all(out.as_bytes())
        .and_then(|()| stdout.flush())
        .is_err()
    {
        return Some(ExitCode::FAILURE);
    }
    Some(ExitCode::SUCCESS)
}
