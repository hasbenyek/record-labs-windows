//! `rl-core-cli stream <sidx|cipher-extract|mv-parse|player-select>`:
//! stdin JSON -> single-line JSON matching `parity-harness/.../Main.kt`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use clap::ArgMatches;
use rl_stream::cipher::extractor::{
    NFunctionInfo, ParsedSignatureCipher, SigFunctionInfo, analyze_player_js, extract_n_param,
    parse_signature_cipher, replace_n_param,
};
use rl_stream::music_video::{MusicVideoFragment, MusicVideoStream};
use rl_stream::resolver::{
    MusicVideoCaptionTrack, MusicVideoFormat, extract_caption_tracks, extract_loudness_db,
    extract_music_video_formats, is_player_for, select_best_audio_format,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SidxIn {
    url: String,
    init_end: i64,
    index_start: i64,
    sidx_base64: String,
}

#[derive(Serialize)]
struct SidxOut {
    playlist: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CipherExtractIn {
    #[serde(default)]
    player_js: String,
    #[serde(default)]
    known_hash: Option<String>,
    #[serde(default)]
    signature_cipher: String,
    #[serde(default)]
    sample_url: String,
    #[serde(default)]
    new_n: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct CipherExtractOut {
    player_hash: Option<String>,
    has_q_array_obfuscation: bool,
    sig_info: Option<SigFunctionInfo>,
    n_func_info: Option<NFunctionInfo>,
    signature_timestamp: Option<i32>,
    parsed_cipher: Option<ParsedSignatureCipher>,
    #[serde(rename = "extractedN")]
    extracted_n: Option<String>,
    replaced_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct MvParseIn {
    #[serde(default)]
    video_id: String,
    #[serde(default)]
    remote_url: String,
    #[serde(default)]
    user_agent: String,
    #[serde(default)]
    content_length: i64,
    #[serde(default)]
    head_base64: String,
    #[serde(default)]
    positions_ms: Vec<i64>,
    #[serde(default)]
    offsets: Vec<i64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct MvParsedOut {
    duration_ms: i64,
    init_length: usize,
    fragments: Vec<MusicVideoFragment>,
    pos_indices: Vec<usize>,
    offset_indices: Vec<usize>,
    fragment_ends: Vec<i64>,
}

#[derive(Serialize)]
struct MvParseOut {
    parsed: Option<MvParsedOut>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PlayerSelectIn {
    #[serde(default)]
    response: Value,
    #[serde(default)]
    video_id: String,
    #[serde(default)]
    is_ios: bool,
    #[serde(default)]
    low_quality: bool,
    #[serde(default)]
    user_agent: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlayerSelectOut {
    is_player_for: bool,
    loudness_db: Option<f64>,
    best_audio_url: Option<String>,
    mv_formats: Vec<MusicVideoFormat>,
    captions: Vec<MusicVideoCaptionTrack>,
}

/// Answers `stream <sidx|cipher-extract|mv-parse|player-select>`; any other arguments go to Kotlin.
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
        "sidx" | "cipher-extract" | "mv-parse" | "player-select"
    ) {
        return None;
    }

    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return Some(ExitCode::FAILURE);
    }

    let mut out = match sub {
        "sidx" => {
            let Ok(req) = serde_json::from_slice::<SidxIn>(&input) else {
                return Some(ExitCode::FAILURE);
            };
            let Ok(bytes) = STANDARD.decode(req.sidx_base64.as_bytes()) else {
                return Some(ExitCode::FAILURE);
            };
            let playlist =
                rl_core::stream_index::playlist(&req.url, req.init_end, req.index_start, &bytes);
            let Ok(json) = serde_json::to_string(&SidxOut { playlist }) else {
                return Some(ExitCode::FAILURE);
            };
            json
        }
        "cipher-extract" => {
            let Ok(req) = serde_json::from_slice::<CipherExtractIn>(&input) else {
                return Some(ExitCode::FAILURE);
            };
            let analysis = analyze_player_js(&req.player_js, req.known_hash.as_deref());
            let parsed_cipher = parse_signature_cipher(&req.signature_cipher);
            let extracted_n = extract_n_param(&req.sample_url);
            let replaced_url = replace_n_param(&req.sample_url, &req.new_n);
            let dto = CipherExtractOut {
                player_hash: analysis.player_hash,
                has_q_array_obfuscation: analysis.has_q_array_obfuscation,
                sig_info: analysis.sig_info,
                n_func_info: analysis.n_func_info,
                signature_timestamp: analysis.signature_timestamp,
                parsed_cipher,
                extracted_n,
                replaced_url,
            };
            let Ok(json) = serde_json::to_string(&dto) else {
                return Some(ExitCode::FAILURE);
            };
            json
        }
        "mv-parse" => {
            let Ok(req) = serde_json::from_slice::<MvParseIn>(&input) else {
                return Some(ExitCode::FAILURE);
            };
            let Ok(head) = STANDARD.decode(req.head_base64.as_bytes()) else {
                return Some(ExitCode::FAILURE);
            };
            let parsed = MusicVideoStream::parse(
                &req.video_id,
                &req.remote_url,
                &req.user_agent,
                req.content_length,
                &head,
            )
            .map(|mv| {
                let pos_indices = req
                    .positions_ms
                    .iter()
                    .map(|&p| mv.fragment_index_for(p))
                    .collect();
                let offset_indices = req
                    .offsets
                    .iter()
                    .map(|&o| mv.fragment_index_at_offset(o))
                    .collect();
                let fragment_ends = (0..mv.fragments.len())
                    .map(|i| mv.fragment_end(i))
                    .collect();
                MvParsedOut {
                    duration_ms: mv.duration_ms,
                    init_length: mv.init.len(),
                    fragments: mv.fragments,
                    pos_indices,
                    offset_indices,
                    fragment_ends,
                }
            });
            let Ok(json) = serde_json::to_string(&MvParseOut { parsed }) else {
                return Some(ExitCode::FAILURE);
            };
            json
        }
        "player-select" => {
            let Ok(req) = serde_json::from_slice::<PlayerSelectIn>(&input) else {
                return Some(ExitCode::FAILURE);
            };
            let best_audio_url =
                select_best_audio_format(&req.response, req.is_ios, req.low_quality)
                    .and_then(|obj| obj.get("url"))
                    .and_then(rl_ytm::parse::primitive_content);
            let mv_formats = extract_music_video_formats(&req.response, &req.user_agent);
            let captions = extract_caption_tracks(&req.response);
            let dto = PlayerSelectOut {
                is_player_for: is_player_for(&req.response, &req.video_id),
                loudness_db: extract_loudness_db(&req.response),
                best_audio_url,
                mv_formats,
                captions,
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
