//! `rl-core-cli store <most-played|library-merge|migration-service|migration-pasted|migration-export>`:
//! stdin JSON/text -> stdout JSON Lines matching `parity-harness/.../Main.kt`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;
use rl_core::models::Track;
use rl_store::library::{WindowsLibrarySnapshot, WindowsPlaylist};
use rl_store::playlist_migration::{
    export_csv, export_file_name, export_text, parse_pasted_list, service_of,
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MostPlayedIn {
    snapshot: WindowsLibrarySnapshot,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    since_ms: Option<i64>,
}

#[derive(Serialize)]
struct ShortTrackOut {
    id: String,
    title: String,
    artist: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MergeIn {
    current: WindowsLibrarySnapshot,
    liked: Vec<Track>,
    playlists: Vec<WindowsPlaylist>,
    #[serde(default)]
    complete: bool,
    #[serde(default)]
    now_ms: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MergedPlaylistOut {
    name: String,
    browse_id: Option<String>,
    track_ids: Vec<String>,
    keep_local: bool,
    seen_on_account: bool,
    pinned: bool,
    description: String,
    privacy: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MergeOut {
    liked_ids: Vec<String>,
    playlists: Vec<MergedPlaylistOut>,
}

#[derive(Serialize)]
struct ServiceOut {
    service: Option<&'static str>,
}

#[derive(Serialize)]
struct ErrorOut {
    error: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PastedTrackOut {
    title: String,
    artist: String,
    duration_ms: i64,
}

#[derive(Serialize)]
struct PastedOut {
    service: String,
    name: String,
    tracks: Vec<PastedTrackOut>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportIn {
    mode: String,
    name: String,
    #[serde(default)]
    tracks: Vec<Track>,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    extension: String,
}

#[derive(Serialize)]
struct ExportOut {
    out: String,
}

/// Answers Wave 2 `store` parity subcommands; others go to the Kotlin original.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 {
        return None;
    }
    let sub = args[0].to_str()?;
    if !matches!(
        sub,
        "most-played"
            | "library-merge"
            | "migration-service"
            | "migration-pasted"
            | "migration-export"
    ) {
        return None;
    }

    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }

    let mut out = String::new();
    match sub {
        "most-played" => {
            let Ok(req) = serde_json::from_slice::<MostPlayedIn>(&input) else {
                return Some(ExitCode::FAILURE);
            };
            let limit = req.limit.unwrap_or(usize::MAX);
            for track in req.snapshot.most_played(limit, req.since_ms) {
                let Ok(json) = serde_json::to_string(&ShortTrackOut {
                    id: track.id,
                    title: track.title,
                    artist: track.artist,
                }) else {
                    return Some(ExitCode::FAILURE);
                };
                out.push_str(&json);
                out.push('\n');
            }
        }
        "library-merge" => {
            let Ok(req) = serde_json::from_slice::<MergeIn>(&input) else {
                return Some(ExitCode::FAILURE);
            };
            let merged =
                req.current
                    .merge_remote_at(&req.liked, &req.playlists, req.complete, req.now_ms);
            let res = MergeOut {
                liked_ids: merged.liked.into_iter().map(|t| t.id).collect(),
                playlists: merged
                    .playlists
                    .into_iter()
                    .map(|p| MergedPlaylistOut {
                        name: p.name,
                        browse_id: p.browse_id,
                        track_ids: p.tracks.into_iter().map(|t| t.id).collect(),
                        keep_local: p.keep_local,
                        seen_on_account: p.seen_on_account,
                        pinned: p.pinned,
                        description: p.description,
                        privacy: p.privacy,
                    })
                    .collect(),
            };
            let Ok(json) = serde_json::to_string(&res) else {
                return Some(ExitCode::FAILURE);
            };
            out.push_str(&json);
            out.push('\n');
        }
        "migration-service" => {
            let raw = String::from_utf8_lossy(&input);
            let Ok(json) = serde_json::to_string(&ServiceOut {
                service: service_of(&raw),
            }) else {
                return Some(ExitCode::FAILURE);
            };
            out.push_str(&json);
            out.push('\n');
        }
        "migration-pasted" => {
            let raw = String::from_utf8_lossy(&input);
            let json = match parse_pasted_list(&raw) {
                Ok(src) => serde_json::to_string(&PastedOut {
                    service: src.service,
                    name: src.name,
                    tracks: src
                        .tracks
                        .into_iter()
                        .map(|t| PastedTrackOut {
                            title: t.title,
                            artist: t.artist,
                            duration_ms: t.duration_ms,
                        })
                        .collect(),
                }),
                Err(error) => serde_json::to_string(&ErrorOut { error }),
            };
            let Ok(line) = json else {
                return Some(ExitCode::FAILURE);
            };
            out.push_str(&line);
            out.push('\n');
        }
        "migration-export" => {
            let Ok(req) = serde_json::from_slice::<ExportIn>(&input) else {
                return Some(ExitCode::FAILURE);
            };
            let rendered = match req.mode.as_str() {
                "text" => export_text(&req.name, &req.tracks, req.link.as_deref()),
                "csv" => export_csv(&req.name, &req.tracks),
                "filename" => export_file_name(&req.name, &req.extension),
                _ => String::new(),
            };
            let Ok(json) = serde_json::to_string(&ExportOut { out: rendered }) else {
                return Some(ExitCode::FAILURE);
            };
            out.push_str(&json);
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
