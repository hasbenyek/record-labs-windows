//! `rl-core-cli lyrics <parse|ttml|plain|romanize|romanize-words|hans-hant|translate-casual|translate-meta>`:
//! stdin (UTF-8) to JSON Lines, matching `parity-harness/.../Main.kt`.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;
use serde::{Deserialize, Serialize};

#[derive(Serialize)]
struct ElrcOut {
    elrc: String,
}

#[derive(Serialize)]
struct LatinOut {
    latin: Option<String>,
}

#[derive(Serialize)]
struct TextOut {
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CasualIn {
    #[serde(default)]
    text: String,
    #[serde(default)]
    target: String,
}

#[derive(Serialize)]
struct CasualOut {
    out: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TranslateMetaIn {
    #[serde(default)]
    detected: Option<String>,
    #[serde(default)]
    target: String,
    #[serde(default)]
    lines: Vec<String>,
    #[serde(default)]
    entity: String,
    #[serde(default)]
    escape: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TranslateMetaOut {
    same: bool,
    batches: Vec<Vec<String>>,
    cache_key: String,
    decoded: String,
    escaped: String,
    unescaped: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderMatchIn {
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    cand_title: String,
    #[serde(default)]
    cand_artist: String,
    #[serde(default)]
    album: String,
    #[serde(default)]
    cand_album: String,
    #[serde(default)]
    duration_ms: i64,
    #[serde(default)]
    cand_duration_ms: i64,
    #[serde(default)]
    script: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderMatchOut {
    same_title: bool,
    same_artist: bool,
    score: i32,
    token: Option<String>,
    variants: Vec<rl_lyrics::providers::QueryVariant>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ProviderParseIn {
    #[serde(default)]
    paxsenix: Option<serde_json::Value>,
    #[serde(default)]
    richsync: String,
    #[serde(default)]
    priority_text: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ProviderParseOut {
    paxsenix_lrc: Option<String>,
    richsync_lrc: Option<String>,
    priority: i32,
}

/// Answers `lyrics <...>`; others go to Kotlin.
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
        Some(
            "parse"
                | "ttml"
                | "plain"
                | "romanize"
                | "romanize-words"
                | "hans-hant"
                | "translate-casual"
                | "translate-meta"
                | "provider-match"
                | "provider-parse"
        )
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
        Some("parse") => {
            for line in rl_lyrics::parse(&raw) {
                match serde_json::to_string(&line) {
                    Ok(json) => out.push_str(&json),
                    Err(_) => return Some(ExitCode::FAILURE),
                }
                out.push('\n');
            }
        }
        Some("plain") => {
            for line in rl_lyrics::parse_plain_lrc(&raw) {
                match serde_json::to_string(&line) {
                    Ok(json) => out.push_str(&json),
                    Err(_) => return Some(ExitCode::FAILURE),
                }
                out.push('\n');
            }
        }
        Some("ttml") => {
            let elrc = rl_lyrics::ttml_to_enhanced_lrc(&raw);
            match serde_json::to_string(&ElrcOut { elrc }) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("romanize") => {
            let latin = rl_lyrics::romanize(&raw);
            match serde_json::to_string(&LatinOut { latin }) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("romanize-words") => {
            for word in rl_lyrics::romanize_words(&raw).unwrap_or_default() {
                match serde_json::to_string(&word) {
                    Ok(json) => out.push_str(&json),
                    Err(_) => return Some(ExitCode::FAILURE),
                }
                out.push('\n');
            }
        }
        Some("hans-hant") => {
            let text = rl_lyrics::chinese_to_traditional(&raw);
            match serde_json::to_string(&TextOut { text }) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("translate-casual") => {
            let Ok(req) = serde_json::from_str::<CasualIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let res = CasualOut {
                out: rl_lyrics::translate::casual(&req.text, &req.target),
            };
            match serde_json::to_string(&res) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("translate-meta") => {
            let Ok(req) = serde_json::from_str::<TranslateMetaIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let escaped = rl_lyrics::translate::escape(&req.escape);
            let unescaped = rl_lyrics::translate::unescape(&escaped);
            let res = TranslateMetaOut {
                same: rl_lyrics::translate::same_language(req.detected.as_deref(), &req.target),
                batches: rl_lyrics::translate::batches(&req.lines),
                cache_key: rl_lyrics::translate::cache_key(&req.lines, &req.target),
                decoded: rl_lyrics::translate::decode_entities(&req.entity),
                escaped,
                unescaped,
            };
            match serde_json::to_string(&res) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("provider-match") => {
            let Ok(req) = serde_json::from_str::<ProviderMatchIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let cand = rl_lyrics::providers::AppleLyricsCandidate {
                id: "1".to_string(),
                title: req.cand_title.clone(),
                artist: req.cand_artist.clone(),
                album: req.cand_album,
                duration_ms: req.cand_duration_ms,
            };
            let res = ProviderMatchOut {
                same_title: rl_lyrics::providers::titles_refer_to_same_song(
                    &req.title,
                    &req.cand_title,
                ),
                same_artist: rl_lyrics::providers::artists_refer_to_same_artist(
                    &req.artist,
                    &req.cand_artist,
                ),
                score: rl_lyrics::providers::score_candidate(
                    &req.title,
                    &req.artist,
                    &req.album,
                    req.duration_ms,
                    &cand,
                ),
                token: rl_lyrics::providers::find_web_token(&req.script),
                variants: rl_lyrics::providers::lyrics_query_variants(&req.title, &req.artist),
            };
            match serde_json::to_string(&res) {
                Ok(json) => out.push_str(&json),
                Err(_) => return Some(ExitCode::FAILURE),
            }
            out.push('\n');
        }
        Some("provider-parse") => {
            let Ok(req) = serde_json::from_str::<ProviderParseIn>(&raw) else {
                return Some(ExitCode::FAILURE);
            };
            let res = ProviderParseOut {
                paxsenix_lrc: req
                    .paxsenix
                    .as_ref()
                    .and_then(rl_lyrics::providers::paxsenix_content_to_lrc),
                richsync_lrc: rl_lyrics::providers::musixmatch_richsync_to_lrc(&req.richsync),
                priority: rl_lyrics::providers::lyrics_timing_priority(&req.priority_text),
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
