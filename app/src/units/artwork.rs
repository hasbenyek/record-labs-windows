//! `rl-core-cli artwork <normalize|hls>`:
//! stdin (UTF-8 JSON) to single-line JSON, matching `parity-harness/.../Main.kt`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct NormalizeIn {
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    album: String,
    #[serde(default)]
    streams: String,
    #[serde(default)]
    expected: String,
    #[serde(default)]
    actual: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct NormalizeOut {
    clean_noise: String,
    clean_meta: String,
    version_tags: Vec<String>,
    cache_key: String,
    matches: bool,
    artist_key: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HlsIn {
    #[serde(default)]
    master: String,
    #[serde(default)]
    media: String,
    #[serde(default)]
    url: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HlsOut {
    avc: Option<String>,
    seconds: String,
    mp4: Option<String>,
    allowed: bool,
}

/// Answers `artwork <normalize|hls>`; others go to Kotlin.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 {
        return None;
    }
    let sub = args[0].as_os_str();
    let handled = matches!(sub.to_str(), Some("normalize" | "hls"));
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
        Some("normalize") => {
            let Ok(req) = serde_json::from_str::<NormalizeIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let tags: Vec<String> = rl_ytm::artwork::extract_version_tags(&req.title)
                .into_iter()
                .collect();
            let res = NormalizeOut {
                clean_noise: rl_ytm::artwork::clean_video_noise(&req.title),
                clean_meta: rl_ytm::artwork::clean_metadata_string(&req.title),
                version_tags: tags,
                cache_key: rl_ytm::artwork::cache_key(
                    &req.title,
                    &req.artist,
                    &req.album,
                    &req.streams,
                ),
                matches: rl_ytm::artwork::metadata_matches(&req.expected, &req.actual),
                artist_key: rl_ytm::artist_logo::name_key(&req.artist),
            };
            match serde_json::to_string(&res) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("hls") => {
            let Ok(req) = serde_json::from_str::<HlsIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let seconds = rl_ytm::artwork::hls_playlist_seconds(&req.media);
            let res = HlsOut {
                avc: rl_ytm::artwork::select_compatible_apple_avc_playlist(&req.master),
                seconds: rl_jvm::format_java_double(seconds),
                mp4: rl_ytm::artwork::first_apple_mp4_path(&req.media),
                allowed: rl_ytm::artwork::is_allowed_apple_video_url(&req.url),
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
