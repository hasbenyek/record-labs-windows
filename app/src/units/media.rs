//! `rl-core-cli media align`:
//! stdin (UTF-8 JSON) to single-line JSON, matching `parity-harness/.../Main.kt`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use base64::Engine as _;
use clap::ArgMatches;
use rl_core::models::CounterpartSegment;
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AlignIn {
    #[serde(default)]
    song_base64: String,
    #[serde(default)]
    video_base64: String,
}

#[derive(Serialize)]
struct AlignOut {
    segments: Option<Vec<CounterpartSegment>>,
}

fn decode_pcm(b64: &str) -> Result<Vec<i16>, base64::DecodeError> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(b64)?;
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for &chunk in bytes.as_chunks::<2>().0 {
        out.push(i16::from_le_bytes(chunk));
    }
    Ok(out)
}

/// Answers `media align` and `media self-test`; others go to Kotlin.
pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    let args: Vec<&OsString> = matches
        .get_many::<OsString>("args")
        .map(Iterator::collect)
        .unwrap_or_default();
    if args.len() != 1 {
        return None;
    }

    if args[0] == "self-test" {
        let report = match rl_media::player::run_audio_self_test() {
            Ok(r) => r,
            Err(err) => {
                eprintln!("{err}");
                return Some(ExitCode::FAILURE);
            }
        };
        let Ok(mut out) = serde_json::to_string_pretty(&report) else {
            return Some(ExitCode::FAILURE);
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
        return Some(if report.ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }

    if args[0] != "align" {
        return None;
    }

    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }
    let raw = String::from_utf8_lossy(&input);
    let Ok(req) = serde_json::from_str::<AlignIn>(&raw) else {
        return Some(ExitCode::FAILURE);
    };
    let (Ok(song), Ok(video)) = (decode_pcm(&req.song_base64), decode_pcm(&req.video_base64))
    else {
        return Some(ExitCode::FAILURE);
    };

    let res = AlignOut {
        segments: rl_media::alignment::align(&song, &video),
    };
    let Ok(mut out) = serde_json::to_string(&res) else {
        return Some(ExitCode::FAILURE);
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
