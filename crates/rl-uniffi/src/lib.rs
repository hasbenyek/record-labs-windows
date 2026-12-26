//! UniFFI bindings exposing Record Labs' shared pure Rust core crates (`rl-lyrics`,
//! `rl-core`, `rl-recognize`, `rl-media`, `rl-ytm`, `rl-stream`, `rl-connect`, `rl-cache`,
//! `rl-social`, `rl-store`, `rl-update`) to Android (Kotlin) and iOS (Swift).

use std::collections::BTreeMap;
use std::fmt;

uniffi::setup_scaffolding!();

/// Error type propagated cleanly across the UniFFI boundary to Kotlin and Swift.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Error)]
pub enum CoreError {
    InvalidInput(String),
    CryptoFailed(String),
    ParseFailed(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput(msg) => write!(f, "invalid input: {msg}"),
            Self::CryptoFailed(msg) => write!(f, "crypto failed: {msg}"),
            Self::ParseFailed(msg) => write!(f, "parse failed: {msg}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiPlainLyricLine {
    pub start_ms: i64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct FfiEffectsVolume {
    pub volume: f32,
    pub fading_in: bool,
    pub normalization_gain: f32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiSongSignature {
    pub uri: String,
    pub sample_ms: i64,
    pub peak_count: i32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiCounterpartSegment {
    pub from_start_ms: i64,
    pub to_start_ms: i64,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiKeyValue {
    pub key: String,
    pub value: String,
}

#[uniffi::export]
pub fn core_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

// ---- Lyrics (`rl-lyrics`) ----------------------------------------------------

#[uniffi::export]
pub fn parse_plain_lrc(raw: String) -> Vec<FfiPlainLyricLine> {
    rl_lyrics::parse_plain_lrc(&raw)
        .into_iter()
        .map(|line| FfiPlainLyricLine {
            start_ms: line.start_ms,
            text: line.text,
        })
        .collect()
}

#[uniffi::export]
pub fn parse_rich_lyrics_json(raw: String) -> String {
    let lines = rl_lyrics::parse(&raw);
    serde_json::to_string(&lines).unwrap_or_else(|_| "[]".to_string())
}

#[uniffi::export]
pub fn ttml_to_enhanced_lrc(xml: String) -> String {
    rl_lyrics::ttml_to_enhanced_lrc(&xml)
}

#[uniffi::export]
pub fn romanize_text(text: String) -> Option<String> {
    rl_lyrics::romanize(&text)
}

#[uniffi::export]
pub fn chinese_to_traditional(text: String) -> String {
    rl_lyrics::chinese_to_traditional(&text)
}

// ---- Core Effects, Color, Search Ranking, Stream Index (`rl-core`) -----------

#[uniffi::export]
pub fn compute_effects_volume(
    user_volume: f32,
    normalize_volume: bool,
    loudness_db: Option<f64>,
    crossfade_seconds: i32,
    fading_in: bool,
    position_ms: i64,
    duration_ms: i64,
) -> FfiEffectsVolume {
    let (volume, next_fading_in) = rl_core::playback_effects::effective_volume(
        user_volume,
        normalize_volume,
        loudness_db,
        crossfade_seconds,
        fading_in,
        position_ms,
        duration_ms,
    );
    let norm = rl_core::playback_effects::normalization_gain(normalize_volume, loudness_db);
    FfiEffectsVolume {
        volume,
        fading_in: next_fading_in,
        normalization_gain: norm,
    }
}

#[uniffi::export]
pub fn extract_accent_color_argb(argb_pixels: Vec<u32>, width: u32, height: u32) -> u32 {
    let w = usize::try_from(width).unwrap_or(0);
    let h = usize::try_from(height).unwrap_or(0);
    if w == 0 || h == 0 || argb_pixels.len() < w.saturating_mul(h) {
        return 0xFFFF_FFFF;
    }
    if w == 48 && h == 48 {
        return rl_core::color::extract_vibrant_argb(&argb_pixels);
    }
    let mut grid = Vec::with_capacity(48 * 48);
    for gy in 0..48 {
        let sy = (gy * h) / 48;
        for gx in 0..48 {
            let sx = (gx * w) / 48;
            grid.push(argb_pixels[sy * w + sx]);
        }
    }
    rl_core::color::extract_vibrant_argb(&grid)
}

#[uniffi::export]
pub fn song_match_score(query: String, title: String, artist: String) -> i32 {
    rl_core::search_ranking::song_match_score(&query, &title, &artist)
}

#[uniffi::export]
pub fn build_hls_playlist_from_sidx(
    sidx_bytes: Vec<u8>,
    init_end: i64,
    index_start: i64,
    media_url: String,
) -> Option<String> {
    rl_core::stream_index::playlist(&media_url, init_end, index_start, &sidx_bytes)
}

// ---- Recognition & Media (`rl-recognize`, `rl-media`) ------------------------

#[uniffi::export]
pub fn generate_song_signature(
    pcm_16khz_mono: Vec<i16>,
    max_seconds: f64,
) -> Option<FfiSongSignature> {
    rl_recognize::generate(&pcm_16khz_mono, 0, max_seconds).map(|sig| FfiSongSignature {
        uri: sig.uri,
        sample_ms: sig.sample_ms,
        peak_count: sig.peak_count,
    })
}

#[uniffi::export]
pub fn align_counterpart_pcm(
    song_8khz_mono: Vec<i16>,
    video_8khz_mono: Vec<i16>,
) -> Option<Vec<FfiCounterpartSegment>> {
    rl_media::alignment::align(&song_8khz_mono, &video_8khz_mono).map(|segs| {
        segs.into_iter()
            .map(|s| FfiCounterpartSegment {
                from_start_ms: s.from_start_ms,
                to_start_ms: s.to_start_ms,
                duration_ms: s.duration_ms,
            })
            .collect()
    })
}

#[uniffi::export]
pub fn parse_captions_json(raw: String) -> String {
    let cues = rl_media::captions::parse_caption_cues(&raw);
    serde_json::to_string(&cues).unwrap_or_else(|_| "[]".to_string())
}

// ---- YouTube Music Auth, Parsing, Cipher (`rl-ytm`, `rl-stream`) -------------

#[uniffi::export]
pub fn build_sapisidhash_header(cookie: String, origin: String, timestamp_secs: i64) -> String {
    rl_ytm::auth::sapisid_hash(&cookie, &origin, timestamp_secs, false)
}

#[uniffi::export]
pub fn parse_ytm_home_json(raw_json: String) -> Result<String, CoreError> {
    let val: serde_json::Value =
        serde_json::from_str(&raw_json).map_err(|e| CoreError::ParseFailed(e.to_string()))?;
    let feed = rl_ytm::parse::parse_home_feed(&val);
    serde_json::to_string(&feed).map_err(|e| CoreError::ParseFailed(e.to_string()))
}

#[uniffi::export]
pub fn parse_ytm_search_json(
    raw_json: String,
    query: String,
    filter: Option<String>,
) -> Result<String, CoreError> {
    let val: serde_json::Value =
        serde_json::from_str(&raw_json).map_err(|e| CoreError::ParseFailed(e.to_string()))?;
    let results = rl_ytm::parse::parse_search_offline(&val, &query, filter.as_deref());
    serde_json::to_string(&results).map_err(|e| CoreError::ParseFailed(e.to_string()))
}

#[uniffi::export]
pub fn deobfuscate_stream_url(
    player_js: String,
    stream_url: String,
    sig_cipher: Option<String>,
) -> Result<String, CoreError> {
    let analysis = rl_stream::cipher::extractor::analyze_player_js(&player_js, None);
    let mut engine = rl_stream::cipher::engine::CipherEngine::load(
        &player_js,
        analysis.sig_info.as_ref(),
        analysis.n_func_info.as_ref(),
    )
    .map_err(CoreError::ParseFailed)?;

    let mut url = match sig_cipher {
        Some(raw) if !raw.trim().is_empty() => {
            let parsed = rl_stream::cipher::extractor::parse_signature_cipher(&raw)
                .ok_or_else(|| CoreError::InvalidInput("invalid signatureCipher".to_string()))?;
            let sig = engine
                .deobfuscate_signature(&parsed.s)
                .map_err(CoreError::ParseFailed)?;
            rl_stream::cipher::extractor::build_deciphered_url(&parsed.url, &parsed.sp, &sig)
        }
        _ => stream_url,
    };

    if engine.n_function_available()
        && let Some(n_val) = rl_stream::cipher::extractor::extract_n_param(&url)
    {
        let transformed = engine.transform_n(&n_val).map_err(CoreError::ParseFailed)?;
        url = rl_stream::cipher::extractor::replace_n_param(&url, &transformed);
    }
    Ok(url)
}

// ---- Connect & Listen Together (`rl-connect`) --------------------------------

#[uniffi::export]
pub fn connect_seal_relay_packet(secret: String, plaintext: String) -> Result<String, CoreError> {
    rl_connect::relay::seal(&secret, &plaintext).map_err(CoreError::CryptoFailed)
}

#[uniffi::export]
pub fn connect_open_relay_packet(secret: String, frame_b64: String) -> Result<String, CoreError> {
    rl_connect::relay::open(&secret, &frame_b64).map_err(CoreError::CryptoFailed)
}

#[uniffi::export]
pub fn listen_together_auth_token(timestamp_ms: i64) -> Option<String> {
    rl_connect::listen_together::auth_token(timestamp_ms)
}

#[uniffi::export]
#[allow(clippy::too_many_arguments)]
pub fn connect_owner_wins(
    sender: String,
    incoming_term: i64,
    claimant_playing: Option<bool>,
    handoff: bool,
    current_remote: Option<String>,
    pending_transfer_target: Option<String>,
    owner_term: i64,
    remote_last_seen_ms: i64,
    local_playing: bool,
    local_owner_active: bool,
    local_id: String,
    now_ms: i64,
) -> bool {
    let input = rl_connect::lan::OwnerWinsInput {
        sender,
        incoming_term,
        claimant_playing,
        handoff,
        current_remote,
        pending_transfer_target,
        owner_term,
        remote_last_seen_ms,
        local_playing,
        local_owner_active,
        local_id,
        now_ms,
    };
    rl_connect::lan::owner_wins(&input)
}

// ---- Cache, Social, Store, Updates (`rl-cache`, `rl-social`, `rl-store`, `rl-update`)

#[uniffi::export]
pub fn detect_audio_container_mime(header: Vec<u8>) -> String {
    rl_cache::container::detect_audio_container(&header)
        .mime_type()
        .to_string()
}

#[uniffi::export]
pub fn rewrite_highres_artwork_url(url: String) -> String {
    rl_cache::range::high_res_artwork_url(&url)
}

#[uniffi::export]
pub fn lastfm_api_signature(params: Vec<FfiKeyValue>, secret: String) -> String {
    let map: BTreeMap<String, String> = params.into_iter().map(|kv| (kv.key, kv.value)).collect();
    rl_social::lastfm::signature(&map, &secret)
}

#[uniffi::export]
pub fn parse_playlist_text_json(raw: String) -> Result<String, CoreError> {
    let source =
        rl_store::playlist_migration::parse_pasted_list(&raw).map_err(CoreError::ParseFailed)?;
    serde_json::to_string(&source).map_err(|e| CoreError::ParseFailed(e.to_string()))
}

#[uniffi::export]
pub fn compare_versions(a: String, b: String) -> i32 {
    rl_update::compare_versions(&a, &b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lyrics_and_core_bindings_roundtrip() {
        let lines = parse_plain_lrc("[00:12.34]Hello\n[00:15.00]World".into());
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].start_ms, 12_340);

        let eff = compute_effects_volume(1.0, true, Some(6.0), 0, false, 1_000, 10_000);
        assert!(eff.normalization_gain < 0.6 && eff.normalization_gain > 0.45);
        assert!((eff.volume - eff.normalization_gain).abs() < 1e-5);

        let blue = vec![0xFF1E_66F5; 48 * 48];
        let accent = extract_accent_color_argb(blue, 48, 48);
        assert_ne!(accent, 0xFFFF_FFFF);

        assert_eq!(
            song_match_score("hello world".into(), "Hello World".into(), "Artist".into()),
            3
        );
    }

    #[test]
    fn connect_cache_update_and_auth_bindings_work() {
        let sealed = connect_seal_relay_packet("my-secret-key".into(), "{\"k\":1}".into()).unwrap();
        let opened = connect_open_relay_packet("my-secret-key".into(), sealed).unwrap();
        assert_eq!(opened, "{\"k\":1}");

        assert_eq!(
            detect_audio_container_mime(vec![0x1A, 0x45, 0xDF, 0xA3]),
            "audio/webm"
        );
        assert_eq!(compare_versions("0.2.0".into(), "0.1.9".into()), 1);

        let header = build_sapisidhash_header(
            "SAPISID=abc123; __Secure-1PAPISID=p1val".into(),
            "https://music.youtube.com".into(),
            1_700_000_000,
        );
        assert!(header.contains("SAPISIDHASH 1700000000_"));
        assert!(header.contains("SAPISID1PHASH 1700000000_"));

        let sig = lastfm_api_signature(
            vec![
                FfiKeyValue {
                    key: "method".into(),
                    value: "track.scrobble".into(),
                },
                FfiKeyValue {
                    key: "artist".into(),
                    value: "Test".into(),
                },
            ],
            "secret".into(),
        );
        assert_eq!(sig.len(), 32);
    }
}
