//! `rl-core-cli connect <relay|listen|lan>`:
//! stdin JSON -> single-line JSON matching `parity-harness/.../Main.kt`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use clap::ArgMatches;
use rl_connect::lan::{
    ConnectDevice, ConnectPlaybackState, OwnerWinsInput, account_fingerprint, owner_wins,
    packet_dedup_key, parse_playback_state, stable_device_order,
};
use rl_connect::listen_together::{
    ListenTogetherGuestCommand, auth_token_with_key, decode_envelope, decode_track,
    encode_playback_action, encode_track, guest_command_of, guest_track_command_track,
    host_queue_title,
};
use rl_connect::relay::{account_secret, key_bytes, open, room_id, seal_with_nonce};
use rl_core::models::Track;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RelayIn {
    #[serde(default)]
    account_keys: Vec<String>,
    #[serde(default)]
    secret: String,
    #[serde(default)]
    plaintext: String,
    #[serde(default)]
    nonce_base64: String,
    #[serde(default)]
    foreign_blob_base64: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RelayOut {
    account_secret: Option<String>,
    room_id: String,
    key_hex: String,
    opened_self: Option<String>,
    opened_foreign: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ListenIn {
    #[serde(default)]
    key: String,
    #[serde(default)]
    now_millis: i64,
    #[serde(default)]
    queue_title: Option<String>,
    #[serde(default)]
    guest_controls: bool,
    #[serde(default)]
    action: String,
    #[serde(default)]
    track: Track,
    #[serde(default)]
    queue: Vec<Track>,
    #[serde(default)]
    position_ms: i64,
    #[serde(default)]
    compressed_envelope_base64: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ListenOut {
    auth_token: Option<String>,
    host_queue_title: String,
    guest_track: Track,
    guest_command: ListenTogetherGuestCommand,
    track_bytes_base64: String,
    decoded_track: Option<Track>,
    playback_envelope_base64: String,
    decoded_envelope_type: Option<String>,
    decoded_envelope_payload_base64: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LanIn {
    #[serde(default)]
    account_key: String,
    #[serde(default)]
    devices: Vec<ConnectDevice>,
    #[serde(default)]
    state_json: Value,
    #[serde(default)]
    sender: String,
    #[serde(default)]
    now_ms: i64,
    owner_wins_input: OwnerWinsInput,
    #[serde(default)]
    dedup_raw: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct LanOut {
    fingerprint: String,
    ordered_devices: Vec<ConnectDevice>,
    parsed_state: ConnectPlaybackState,
    owner_wins: bool,
    dedup_key: String,
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Answers `connect <relay|listen|lan>`; any other arguments go to Kotlin.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 {
        return None;
    }
    let sub = args[0].to_str()?;
    if !matches!(sub, "relay" | "listen" | "lan") {
        return None;
    }

    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }

    let mut out = match sub {
        "relay" => {
            let Ok(req) = serde_json::from_slice::<RelayIn>(&input) else {
                return Some(ExitCode::FAILURE);
            };
            let nonce_vec = STANDARD
                .decode(req.nonce_base64.as_bytes())
                .unwrap_or_default();
            let opened_self = if nonce_vec.len() == 12 {
                let mut nonce = [0_u8; 12];
                nonce.copy_from_slice(&nonce_vec);
                seal_with_nonce(&req.secret, &req.plaintext, nonce)
                    .ok()
                    .and_then(|s| open(&req.secret, &s).ok())
            } else {
                None
            };
            let opened_foreign = if req.foreign_blob_base64.is_empty() {
                None
            } else {
                open(&req.secret, &req.foreign_blob_base64).ok()
            };
            let dto = RelayOut {
                account_secret: account_secret(&req.account_keys),
                room_id: room_id(&req.secret),
                key_hex: hex_lower(&key_bytes(&req.secret)),
                opened_self,
                opened_foreign,
            };
            let Ok(json) = serde_json::to_string(&dto) else {
                return Some(ExitCode::FAILURE);
            };
            json
        }
        "listen" => {
            let Ok(req) = serde_json::from_slice::<ListenIn>(&input) else {
                return Some(ExitCode::FAILURE);
            };
            let g_track = guest_track_command_track(&req.action, &req.track);
            let g_cmd = guest_command_of(&g_track, 7);
            let track_bytes = encode_track(&req.track);
            let decoded_track = decode_track(&track_bytes);
            let track_opt = if rl_jvm::is_blank(&req.track.id) {
                None
            } else {
                Some(&req.track)
            };
            let playback_env = encode_playback_action(
                &req.action,
                track_opt,
                req.position_ms,
                &req.queue,
                req.queue_title.as_deref(),
                req.guest_controls,
                req.now_millis,
            );
            let compressed = STANDARD
                .decode(req.compressed_envelope_base64.as_bytes())
                .unwrap_or_default();
            let decoded_env = if compressed.is_empty() {
                None
            } else {
                decode_envelope(&compressed)
            };
            let (decoded_envelope_type, decoded_envelope_payload_base64) = match decoded_env {
                Some((t, p)) => (Some(t), Some(STANDARD.encode(&p))),
                None => (None, None),
            };
            let dto = ListenOut {
                auth_token: auth_token_with_key(&req.key, req.now_millis),
                host_queue_title: host_queue_title(req.queue_title.as_deref(), req.guest_controls),
                guest_track: g_track,
                guest_command: g_cmd,
                track_bytes_base64: STANDARD.encode(&track_bytes),
                decoded_track,
                playback_envelope_base64: STANDARD.encode(&playback_env),
                decoded_envelope_type,
                decoded_envelope_payload_base64,
            };
            let Ok(json) = serde_json::to_string(&dto) else {
                return Some(ExitCode::FAILURE);
            };
            json
        }
        "lan" => {
            let Ok(req) = serde_json::from_slice::<LanIn>(&input) else {
                return Some(ExitCode::FAILURE);
            };
            let dto = LanOut {
                fingerprint: account_fingerprint(&req.account_key),
                ordered_devices: stable_device_order(req.devices),
                parsed_state: parse_playback_state(&req.state_json, &req.sender, req.now_ms),
                owner_wins: owner_wins(&req.owner_wins_input),
                dedup_key: packet_dedup_key(&req.dedup_raw),
            };
            let Ok(json) = serde_json::to_string(&dto) else {
                return Some(ExitCode::FAILURE);
            };
            json
        }
        _ => return None,
    };

    out.push('\n');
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
