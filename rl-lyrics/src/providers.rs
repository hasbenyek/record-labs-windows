//! Offline lyrics provider matchers, scorers, token extractors, and payload parsers,
//! ported from `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/WindowsLyricsProviderRegistry.kt`.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::OnceLock;

use base64::Engine as _;
use regex::Regex;
use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization as _;

use crate::jvm;

pub const AUTOMATIC_MATCH_VERSION: i32 = 2;
pub const ALL_PROVIDERS: &[&str] = &[
    "LRC.RED",
    "Paxsenix",
    "BetterLyrics",
    "Musixmatch",
    "KuGou",
    "LRCLIB",
    "YouTube Music",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsResult {
    pub lyrics: String,
    pub provider: String,
    #[serde(default)]
    pub manually_selected: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub songwriters: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LyricsCandidate {
    pub provider: String,
    pub lyrics: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub songwriters: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppleLyricsCandidate {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LrcRedHit {
    pub isrc: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryVariant {
    pub title: String,
    pub artist: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusixmatchMessage {
    pub status: i32,
    pub hint: Option<String>,
    pub body: Option<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MusixmatchTrack {
    pub commontrack_id: i64,
    pub has_richsync: bool,
    pub has_subtitles: bool,
    pub has_lyrics: bool,
}

fn clean_title_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)\(official.*?\)|\[official.*?\]|\s+(?:ft|feat)\..*")
            .expect("INFALLIBLE: static regex")
    })
}

fn canonical_title_noise_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(
            r"(?i)\s*[\[(](?:feat\.?|ft\.?|featuring|with|from|official|audio|video|lyrics?|visuali[sz]er|remaster(?:ed)?|explicit|radio\s+edit|clean|deluxe).*?[\])]",
        )
        .expect("INFALLIBLE: static regex")
    })
}

fn title_feat_paren_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\s*[\[(](?:feat\.?|ft\.?|featuring|with)\s+([^\]\)]+)[\])]")
            .expect("INFALLIBLE: static regex")
    })
}

fn title_feat_inline_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)\s+(?:feat\.?|ft\.?|featuring)\s+([^\(\[\-–—]+)")
            .expect("INFALLIBLE: static regex")
    })
}

fn title_dash_suffix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\s*[-–—]\s*(?:from\b|official\b|remaster(?:ed)?\b|radio\s+edit\b|explicit\b|clean\b|single\s+version\b|album\s+version\b).*",
        )
        .expect("INFALLIBLE: static regex")
    })
}

fn title_version_paren_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\s*[\[(][^\])\r\n]*\b(?:remix|acoustic|live|sped\s*up|slowed|instrumental|karaoke|demo|unplugged|stripped|extended|reprise|duet|version)\b[^\])\r\n]*[\])]",
        )
        .expect("INFALLIBLE: static regex")
    })
}

fn non_alnum_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"[^\p{L}\p{N}]+").expect("INFALLIBLE: static regex")
    })
}

fn marks_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"\p{M}+").expect("INFALLIBLE: static regex")
    })
}

fn artist_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)\s+(?:feat\.?|featuring|with|x)\s+|[&,;/×]+")
            .expect("INFALLIBLE: static regex")
    })
}

fn bracket_alias_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"[\[(（【]([^\]\)）】]+)[\]\)）】]").expect("INFALLIBLE: static regex")
    })
}

fn line_timestamp_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern matching Kotlin `(?m)^\s*\[...`.
        Regex::new(r"(?m)^[ \t\r]*\[\d{1,3}:\d{2}[.:]\d{2,3}\]").expect("INFALLIBLE: static regex")
    })
}

fn java_ws_run_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"[\t\n\x0B\f\r ]+").expect("INFALLIBLE: static regex")
    })
}

fn digits_paren_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"^\(\d{6,}\)$").expect("INFALLIBLE: static regex")
    })
}

pub fn clean_title(title: &str) -> String {
    let cleaned = clean_title_re().replace_all(title, "");
    jvm::trim(&cleaned).to_string()
}

pub fn canonical_title(value: &str) -> String {
    let base = clean_title(value);
    let stripped = canonical_title_noise_re().replace_all(&base, "");
    let lower = stripped.to_lowercase();
    let spaced = non_alnum_re().replace_all(&lower, " ");
    jvm::trim(&spaced).to_string()
}

pub fn canonical_artist(value: &str) -> String {
    let nfkd: String = value.nfkd().collect();
    let no_marks = marks_re().replace_all(&nfkd, "");
    let lower = no_marks.to_lowercase();
    let spaced = non_alnum_re().replace_all(&lower, " ");
    jvm::trim(&spaced).to_string()
}

pub fn han_to_traditional(value: &str) -> String {
    if !crate::romanize::has_han(value) {
        value.to_string()
    } else {
        crate::romanize::chinese_to_traditional(value)
    }
}

pub fn titles_refer_to_same_song(expected: &str, candidate: &str) -> bool {
    let expected_title = canonical_title(expected);
    let candidate_title = canonical_title(candidate);
    if jvm::is_blank(&expected_title) || jvm::is_blank(&candidate_title) {
        return false;
    }
    if expected_title == candidate_title {
        return true;
    }
    let expected_tokens: HashSet<&str> = expected_title
        .split(' ')
        .filter(|s| !jvm::is_blank(s))
        .collect();
    let candidate_tokens: HashSet<&str> = candidate_title
        .split(' ')
        .filter(|s| !jvm::is_blank(s))
        .collect();
    let shared = expected_tokens.intersection(&candidate_tokens).count();
    let max_len = expected_tokens.len().max(candidate_tokens.len());
    if max_len == 0 {
        return false;
    }
    let coverage = shared as f64 / max_len as f64;
    coverage >= 0.85 && shared >= expected_tokens.len().min(2)
}

pub fn artists_refer_to_same_artist(expected: &str, candidate: &str) -> bool {
    let expected_artist = canonical_artist(expected);
    let candidate_artist = canonical_artist(candidate);
    if jvm::is_blank(&expected_artist) {
        return true;
    }
    if jvm::is_blank(&candidate_artist) {
        return false;
    }
    if expected_artist == candidate_artist {
        return true;
    }

    fn parts(value: &str) -> Vec<HashSet<String>> {
        artist_split_re()
            .split(value)
            .map(|part| {
                canonical_artist(part)
                    .split(' ')
                    .filter(|token| {
                        !jvm::is_blank(token)
                            && !matches!(*token, "the" | "official" | "topic" | "vevo")
                    })
                    .map(ToOwned::to_owned)
                    .collect::<HashSet<String>>()
            })
            .filter(|set| !set.is_empty())
            .collect()
    }

    fn part_matches(left: &HashSet<String>, right: &HashSet<String>) -> bool {
        if left == right {
            return true;
        }
        let shared = left.intersection(right).count();
        if shared == 0 || left.len() == 1 || right.len() == 1 {
            return false;
        }
        let left_cov = shared as f64 / left.len() as f64;
        let right_cov = shared as f64 / right.len() as f64;
        left_cov >= 0.8 && right_cov >= 0.6
    }

    let expected_parts = parts(expected);
    let candidate_parts = parts(candidate);
    if expected_parts.is_empty() || candidate_parts.is_empty() {
        return false;
    }
    expected_parts.iter().all(|wanted| {
        candidate_parts
            .iter()
            .any(|found| part_matches(wanted, found))
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TitleMetadata {
    pub core_title: String,
    pub featured_artists: Vec<String>,
    pub version_tags: Vec<&'static str>,
}

const KNOWN_VERSION_TAGS: &[(&str, &str)] = &[
    ("remix", "remix"),
    ("acoustic", "acoustic"),
    ("live", "live"),
    ("sped up", "sped up"),
    ("slowed", "slowed"),
    ("instrumental", "instrumental"),
    ("karaoke", "karaoke"),
    ("demo", "demo"),
    ("unplugged", "unplugged"),
    ("stripped", "stripped"),
    ("extended", "extended"),
    ("reprise", "reprise"),
    ("taylor's version", "taylor's version"),
    ("duet", "duet"),
];

pub fn extract_title_metadata(title: &str) -> TitleMetadata {
    let mut featured_artists = Vec::new();
    let mut seen_feat = HashSet::new();
    let push_feats = |raw: &str, out: &mut Vec<String>, seen: &mut HashSet<String>| {
        for part in artist_split_re().split(raw) {
            let trimmed = jvm::trim(part);
            if !jvm::is_blank(trimmed) && seen.insert(canonical_artist(trimmed)) {
                out.push(trimmed.to_string());
            }
        }
    };

    for cap in title_feat_paren_re().captures_iter(title) {
        if let Some(m) = cap.get(1) {
            push_feats(m.as_str(), &mut featured_artists, &mut seen_feat);
        }
    }
    let without_feat_paren = title_feat_paren_re().replace_all(title, " ");
    for cap in title_feat_inline_re().captures_iter(&without_feat_paren) {
        if let Some(m) = cap.get(1) {
            push_feats(m.as_str(), &mut featured_artists, &mut seen_feat);
        }
    }

    let lower = title.to_lowercase();
    let mut version_tags = Vec::new();
    for (needle, tag) in KNOWN_VERSION_TAGS {
        if let Some(idx) = lower.find(needle) {
            let before_ok = idx == 0
                || !lower[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric);
            let after_idx = idx + needle.len();
            let after_ok = after_idx >= lower.len()
                || !lower[after_idx..]
                    .chars()
                    .next()
                    .is_some_and(char::is_alphanumeric);
            if before_ok && after_ok {
                version_tags.push(*tag);
            }
        }
    }

    let s1 = clean_title(title);
    let s2 = title_feat_paren_re().replace_all(&s1, " ");
    let s3 = title_feat_inline_re().replace_all(&s2, " ");
    let s4 = canonical_title_noise_re().replace_all(&s3, " ");
    let s5 = title_version_paren_re().replace_all(&s4, " ");
    let s6 = title_dash_suffix_re().replace_all(&s5, " ");
    let collapsed = java_ws_run_re().replace_all(&s6, " ");
    let trimmed = jvm::trim(&collapsed).trim_end_matches(['-', '–', '—', ' ']);
    let core_title = if jvm::is_blank(trimmed) {
        s1
    } else {
        trimmed.to_string()
    };

    TitleMetadata {
        core_title,
        featured_artists,
        version_tags,
    }
}

pub fn score_candidate(
    track_title: &str,
    track_artist: &str,
    track_album: &str,
    track_duration_ms: i64,
    candidate: &AppleLyricsCandidate,
) -> i32 {
    let title = canonical_title(track_title);
    let candidate_title = canonical_title(&candidate.title);
    let mut score = 0;
    if candidate_title == title {
        score += 100;
    } else if candidate_title.contains(&title) || title.contains(&candidate_title) {
        score += 45;
    }
    if artists_refer_to_same_artist(track_artist, &candidate.artist) {
        score += 90;
    }
    if !jvm::is_blank(track_album)
        && (candidate.album.eq_ignore_ascii_case(track_album)
            || candidate.album.to_lowercase() == track_album.to_lowercase())
    {
        score += 45;
    }
    if track_duration_ms > 0 && candidate.duration_ms > 0 {
        let diff = (track_duration_ms - candidate.duration_ms).abs();
        score += match diff {
            0..=2_000 => 80,
            2_001..=5_000 => 40,
            5_001..=10_000 => 10,
            _ => -60,
        };
    }

    // Version-safe scoring: disambiguate `(feat. ...)` variants and prevent studio/live/remix mismatches.
    let exp_meta = extract_title_metadata(track_title);
    let cand_meta = extract_title_metadata(&candidate.title);
    let cand_combined_people =
        canonical_artist(&format!("{} {}", candidate.artist, candidate.title));
    let track_artist_canon = canonical_artist(track_artist);

    if !exp_meta.featured_artists.is_empty() {
        let all_feat_match = exp_meta.featured_artists.iter().all(|f| {
            let fc = canonical_artist(f);
            !fc.is_empty() && cand_combined_people.contains(&fc)
        });
        if all_feat_match {
            score += 65;
        } else if track_duration_ms > 0
            && candidate.duration_ms > 0
            && (track_duration_ms - candidate.duration_ms).abs() <= 2_500
        {
            score += 10;
        } else {
            score -= 25;
        }
    } else if !cand_meta.featured_artists.is_empty() {
        let track_already_mentions = cand_meta.featured_artists.iter().all(|f| {
            let fc = canonical_artist(f);
            !fc.is_empty() && track_artist_canon.contains(&fc)
        });
        if !track_already_mentions {
            score -= 45;
        }
    }

    for &tag in &exp_meta.version_tags {
        if cand_meta.version_tags.contains(&tag) {
            score += 55;
        } else {
            score -= 80;
        }
    }
    for &tag in &cand_meta.version_tags {
        if !exp_meta.version_tags.contains(&tag) {
            score -= 80;
        }
    }

    score
}

/// Scans `script` for the first JWT `"eyJ..."` with 3 dot-separated base64url/`=` segments.
pub fn find_web_token(script: &str) -> Option<String> {
    fn is_token_byte(b: u8) -> bool {
        b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'=')
    }
    let bytes = script.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = script[from..].find("eyJ") {
        let start = from + rel;
        let mut i = start + 3;
        let mut ok = true;
        for part in 0..3 {
            let part_start = i;
            while i < bytes.len() && is_token_byte(bytes[i]) {
                i += 1;
            }
            if i == part_start {
                ok = false;
                break;
            }
            if part < 2 {
                if i < bytes.len() && bytes[i] == b'.' {
                    i += 1;
                } else {
                    ok = false;
                    break;
                }
            }
        }
        if ok {
            return Some(script[start..i].to_string());
        }
        from = start + 1;
    }
    None
}

pub fn lyrics_query_variants(title: &str, artist: &str) -> Vec<QueryVariant> {
    let orig_title = clean_title(title);
    let meta = extract_title_metadata(title);
    let primary_artist = artist_split_re()
        .split(artist)
        .map(jvm::trim)
        .find(|s| !jvm::is_blank(s))
        .unwrap_or_else(|| jvm::trim(artist));

    let mut raw_variants: Vec<QueryVariant> = Vec::new();
    let mut combined = orig_title.clone();
    combined.push_str(artist);

    if crate::romanize::has_non_latin_letter(&combined) {
        fn latin_alias(value: &str) -> Option<String> {
            let bracket = bracket_alias_re()
                .captures_iter(value)
                .map(|c| jvm::trim(&c[1]).to_string())
                .find(|alias| {
                    alias.encode_utf16().count() >= 2
                        && alias.bytes().any(|b| b.is_ascii_alphabetic())
                });
            if bracket.is_some() {
                return bracket;
            }
            crate::romanize::romanize(value).filter(|s| !jvm::is_blank(s))
        }

        let latin = QueryVariant {
            title: latin_alias(&orig_title).unwrap_or_else(|| orig_title.clone()),
            artist: latin_alias(artist).unwrap_or_else(|| artist.to_string()),
        };
        raw_variants.push(latin);
    }

    raw_variants.push(QueryVariant {
        title: orig_title.clone(),
        artist: artist.to_string(),
    });

    if !meta.core_title.eq_ignore_ascii_case(&orig_title) {
        if !meta.featured_artists.is_empty() {
            let artist_low = artist.to_lowercase();
            let mut joined = jvm::trim(artist).to_string();
            for feat in &meta.featured_artists {
                if !artist_low.contains(&feat.to_lowercase()) {
                    if !joined.is_empty() {
                        joined.push_str(", ");
                    }
                    joined.push_str(feat);
                }
            }
            if joined != artist {
                raw_variants.push(QueryVariant {
                    title: meta.core_title.clone(),
                    artist: joined,
                });
            }
        }
        raw_variants.push(QueryVariant {
            title: meta.core_title.clone(),
            artist: artist.to_string(),
        });
        if !primary_artist.eq_ignore_ascii_case(jvm::trim(artist)) {
            raw_variants.push(QueryVariant {
                title: meta.core_title,
                artist: primary_artist.to_string(),
            });
        }
    } else if !meta.featured_artists.is_empty() {
        let artist_low = artist.to_lowercase();
        let mut joined = jvm::trim(artist).to_string();
        for feat in &meta.featured_artists {
            if !artist_low.contains(&feat.to_lowercase()) {
                if !joined.is_empty() {
                    joined.push_str(", ");
                }
                joined.push_str(feat);
            }
        }
        if joined != artist {
            raw_variants.push(QueryVariant {
                title: orig_title,
                artist: joined,
            });
        }
    }

    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut out = Vec::new();
    for item in raw_variants {
        let key = (
            item.title.trim().to_lowercase(),
            jvm::trim(&item.artist.to_lowercase()).to_string(),
        );
        if seen.insert(key) {
            out.push(item);
        }
    }
    out
}

/// Returns `true` when synchronized timestamped lyrics have all lines stuck at `00:00`
/// (broken non-advancing timing that prevents autoscroll). Plain lyrics without `[mm:ss]`
/// timestamps return `false`.
pub fn has_all_zero_timestamps(lyrics: &str) -> bool {
    if jvm::is_blank(lyrics) || !line_timestamp_re().is_match(lyrics) {
        return false;
    }
    let lines = crate::rich::parse(lyrics);
    if lines.len() < 2 {
        return false;
    }
    let first_start = lines[0].start_ms;
    if first_start >= 1_000 {
        return false;
    }
    lines.iter().all(|line| {
        line.start_ms < 1_000
            && line.start_ms == first_start
            && line.words.iter().all(|w| w.start_ms <= 0 && w.end_ms <= 0)
    })
}

/// Returns a coarse quality tier for provider arbitration:
/// - `3`: word-by-word highlight (`<mm:ss.xx>`)
/// - `2`: line-synced (`[mm:ss.xx]`)
/// - `1`: plain text
/// - `0`: empty or broken all-`00:00` timestamps (must be ignored)
pub fn lyrics_quality_tier(lyrics: &str) -> u8 {
    if jvm::is_blank(lyrics) || has_all_zero_timestamps(lyrics) {
        return 0;
    }
    let prio = lyrics_timing_priority(lyrics);
    if prio >= 1_000_000 {
        3
    } else if prio >= 500_000 {
        2
    } else {
        1
    }
}

pub fn lyrics_timing_priority(lyrics: &str) -> i32 {
    if has_all_zero_timestamps(lyrics) {
        return 0;
    }
    let lines = crate::rich::parse(lyrics);
    let word_timed_lines = lines.iter().filter(|l| !l.words.is_empty()).count() as i32;
    let timed_words = lines.iter().map(|l| l.words.len() as i32).sum::<i32>();
    let has_line_timestamps = line_timestamp_re().is_match(lyrics);
    (if timed_words > 0 { 1_000_000 } else { 0 })
        + (if has_line_timestamps { 500_000 } else { 0 })
        + word_timed_lines * 1_000
        + timed_words * 10
        + lines.len() as i32
}

pub fn paxsenix_replaces(lyrics: &str, current_provider: &str, current_lyrics: &str) -> bool {
    match current_provider {
        "Paxsenix" => lyrics_timing_priority(lyrics) > lyrics_timing_priority(current_lyrics),
        "BetterLyrics" => lyrics_timing_priority(lyrics) >= lyrics_timing_priority(current_lyrics),
        _ => true,
    }
}

fn format_time(time_ms: i64) -> String {
    let mins = time_ms / 60_000;
    let secs = (time_ms / 1_000) % 60;
    let hundredths = (time_ms % 1_000) / 10;
    format!("[{mins:02}:{secs:02}.{hundredths:02}]")
}

fn json_string(val: &serde_json::Value) -> Option<String> {
    match val {
        serde_json::Value::String(s) => Some(s.clone()),
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn json_i64(val: &serde_json::Value) -> Option<i64> {
    match val {
        serde_json::Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        serde_json::Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn json_f64(val: &serde_json::Value) -> Option<f64> {
    match val {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => jvm::to_double_or_null(s),
        _ => None,
    }
}

fn collect_paxsenix_words(
    arr: &[serde_json::Value],
    fallback_start: i64,
) -> Vec<(String, i64, i64)> {
    let mut out = Vec::new();
    for word_val in arr {
        let Some(word) = word_val.as_object() else {
            continue;
        };
        let Some(text) = word.get("text").and_then(json_string) else {
            continue;
        };
        let word_start = word
            .get("timestamp")
            .and_then(json_i64)
            .unwrap_or(fallback_start);
        let word_end = word
            .get("endtime")
            .and_then(json_i64)
            .unwrap_or(word_start + 500);
        out.push((text, word_start, word_end));
    }
    out
}

fn append_timed_words(out: &mut String, words: &[(String, i64, i64)]) {
    out.push('<');
    for (index, (text, start_ms, end_ms)) in words.iter().enumerate() {
        let _ = write!(
            out,
            "{text}:{}:{}",
            jvm::format_java_double(*start_ms as f64 / 1000.0),
            jvm::format_java_double(*end_ms as f64 / 1000.0)
        );
        if index + 1 < words.len() {
            out.push('|');
        }
    }
    out.push_str(">\n");
}

pub fn paxsenix_content_to_lrc(response: &serde_json::Value) -> Option<String> {
    let content = response.get("content")?.as_array()?;
    let mut out = String::new();
    for item in content {
        let Some(line) = item.as_object() else {
            continue;
        };
        let Some(start) = line.get("timestamp").and_then(json_i64) else {
            continue;
        };
        let word_items = line
            .get("text")
            .and_then(|v| v.as_array())
            .map(|a| collect_paxsenix_words(a, start))
            .unwrap_or_default();
        let joined: String = word_items
            .iter()
            .map(|(t, _, _)| t.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let text = jvm::trim(&joined);
        let is_bg = line.get("background").and_then(json_string).as_deref() == Some("true");
        let is_opp = line.get("oppositeTurn").and_then(json_string).as_deref() == Some("true");
        let marker = if is_bg {
            "{bg}"
        } else if is_opp {
            "{agent:v2}"
        } else {
            "{agent:v1}"
        };

        if !jvm::is_blank(text) {
            out.push_str(&format_time(start));
            out.push_str(marker);
            out.push_str(text);
            out.push('\n');
            if !word_items.is_empty() {
                append_timed_words(&mut out, &word_items);
            }
        }

        let background_items = line
            .get("backgroundText")
            .and_then(|v| v.as_array())
            .map(|a| collect_paxsenix_words(a, start))
            .unwrap_or_default();
        let bg_joined: String = background_items
            .iter()
            .map(|(t, _, _)| t.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        let bg_text = jvm::trim(&bg_joined);
        if !jvm::is_blank(bg_text) {
            let bg_start = background_items
                .iter()
                .map(|(_, s, _)| *s)
                .min()
                .unwrap_or(start);
            out.push_str(&format_time(bg_start));
            out.push_str("{bg}");
            out.push_str(bg_text);
            out.push('\n');
            append_timed_words(&mut out, &background_items);
        }
    }
    Some(out)
}

pub fn parse_paxsenix_response(response: &serde_json::Value) -> Option<String> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(ttml) = response
        .get("ttmlContent")
        .and_then(json_string)
        .filter(|s| !jvm::is_blank(s))
    {
        let elrc = crate::ttml::ttml_to_enhanced_lrc(&ttml);
        if !jvm::is_blank(&elrc) {
            candidates.push(elrc);
        }
    }
    for key in ["elrcMultiPerson", "elrc"] {
        if let Some(val) = response
            .get(key)
            .and_then(json_string)
            .filter(|s| !jvm::is_blank(s))
        {
            candidates.push(val);
        }
    }
    if let Some(content_lrc) = paxsenix_content_to_lrc(response).filter(|s| !jvm::is_blank(s)) {
        candidates.push(content_lrc);
    }
    if let Some(plain) = response
        .get("plain")
        .and_then(json_string)
        .filter(|s| !jvm::is_blank(s))
    {
        candidates.push(plain);
    }

    let mut best_score: Option<i32> = None;
    let mut best: Option<String> = None;
    for cand in candidates {
        let score = lyrics_timing_priority(&cand);
        if best_score.is_none_or(|b| score > b) {
            best_score = Some(score);
            best = Some(cand);
        }
    }
    best
}

pub fn parse_better_lyrics_response(response: &serde_json::Value) -> Option<String> {
    let ttml = response.get("ttml").and_then(json_string)?;
    Some(crate::ttml::ttml_to_enhanced_lrc(&ttml))
}

pub fn extract_paxsenix_songwriters(response: &serde_json::Value) -> Vec<String> {
    if let Some(ttml) = response
        .get("ttmlContent")
        .and_then(json_string)
        .filter(|s| !jvm::is_blank(s))
    {
        let writers = crate::ttml::extract_ttml_songwriters(&ttml);
        if !writers.is_empty() {
            return writers;
        }
    }
    let mut out = Vec::new();
    let arr_opt = response
        .get("songwriters")
        .or_else(|| response.get("writers"))
        .or_else(|| response.get("metadata").and_then(|m| m.get("songwriters")));
    if let Some(arr) = arr_opt.and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(s) = json_string(item) {
                let t = jvm::trim(&s);
                if !jvm::is_blank(t) && !out.iter().any(|e: &String| e.eq_ignore_ascii_case(t)) {
                    out.push(t.to_string());
                }
            }
        }
    }
    out
}

pub fn extract_better_lyrics_songwriters(response: &serde_json::Value) -> Vec<String> {
    response
        .get("ttml")
        .and_then(json_string)
        .map(|ttml| crate::ttml::extract_ttml_songwriters(&ttml))
        .unwrap_or_default()
}

pub fn valid_musixmatch_token(value: Option<&str>) -> bool {
    let Some(s) = value else {
        return false;
    };
    if s.encode_utf16().count() < 20 {
        return false;
    }
    let unique: HashSet<char> = s.chars().collect();
    unique.len() > 2
}

pub fn parse_musixmatch_message(body: &str) -> Option<MusixmatchMessage> {
    let root: serde_json::Value = serde_json::from_str(body).ok()?;
    let message = root.get("message")?.as_object()?;
    let header = message.get("header").and_then(|h| h.as_object());
    let status = header
        .and_then(|h| h.get("status_code"))
        .and_then(json_i64)
        .unwrap_or(0) as i32;
    let hint = header.and_then(|h| h.get("hint")).and_then(json_string);
    let msg_body = message.get("body").and_then(|b| b.as_object()).cloned();
    Some(MusixmatchMessage {
        status,
        hint,
        body: msg_body,
    })
}

pub fn parse_musixmatch_track_match(
    msg: &MusixmatchMessage,
    title: &str,
    artist: &str,
    duration_ms: i64,
) -> Option<MusixmatchTrack> {
    if msg.status != 200 {
        return None;
    }
    let item = msg.body.as_ref()?.get("track")?.as_object()?;
    let get_str = |key: &str| -> String { item.get(key).and_then(json_string).unwrap_or_default() };
    let flag = |key: &str| -> bool { get_str(key) == "1" };
    if flag("instrumental") {
        return None;
    }
    let track_name = get_str("track_name");
    let artist_name = get_str("artist_name");
    if !titles_refer_to_same_song(title, &track_name)
        && !titles_refer_to_same_song(&han_to_traditional(title), &han_to_traditional(&track_name))
    {
        return None;
    }
    if !artists_refer_to_same_artist(artist, &artist_name)
        && !artists_refer_to_same_artist(
            &han_to_traditional(artist),
            &han_to_traditional(&artist_name),
        )
    {
        return None;
    }
    let length_sec = get_str("track_length").parse::<i64>().unwrap_or(0);
    if duration_ms > 0 && length_sec > 0 && (duration_ms / 1_000 - length_sec).abs() > 15 {
        return None;
    }
    let commontrack_id = get_str("commontrack_id").parse::<i64>().ok()?;
    Some(MusixmatchTrack {
        commontrack_id,
        has_richsync: flag("has_richsync"),
        has_subtitles: flag("has_subtitles"),
        has_lyrics: flag("has_lyrics"),
    })
}

pub fn musixmatch_richsync_to_lrc(body: &str) -> Option<String> {
    let rows = serde_json::from_str::<serde_json::Value>(body)
        .ok()?
        .as_array()?
        .clone();
    let mut out = String::new();
    for row in rows {
        let Some(line) = row.as_object() else {
            continue;
        };
        let Some(start_sec) = line.get("ts").and_then(json_f64) else {
            continue;
        };
        let end_sec = line.get("te").and_then(json_f64).unwrap_or(start_sec);
        let mut parts: Vec<(String, f64)> = Vec::new();
        if let Some(arr) = line.get("l").and_then(|v| v.as_array()) {
            for val in arr {
                let Some(part) = val.as_object() else {
                    continue;
                };
                let Some(chars) = part.get("c").and_then(json_string) else {
                    continue;
                };
                let Some(offset) = part.get("o").and_then(json_f64) else {
                    continue;
                };
                parts.push((chars, offset));
            }
        }
        let raw_text = line
            .get("x")
            .and_then(json_string)
            .unwrap_or_else(|| parts.iter().map(|(c, _)| c.as_str()).collect::<String>());
        let text_collapsed = java_ws_run_re().replace_all(&raw_text, " ");
        let text = jvm::trim(&text_collapsed);
        if jvm::is_blank(text) {
            continue;
        }

        let mut words: Vec<(String, i64, i64)> = Vec::new();
        for (index, (chars, offset)) in parts.iter().enumerate() {
            let word = jvm::trim(chars)
                .replace('|', "/")
                .replace('<', "(")
                .replace('>', ")");
            if word.is_empty() {
                continue;
            }
            let start = ((start_sec + *offset) * 1000.0) as i64;
            let raw_end_sec = parts
                .get(index + 1)
                .map_or(end_sec, |(_, next_off)| start_sec + *next_off);
            let end = ((raw_end_sec * 1000.0) as i64).max(start + 40);
            words.push((word, start, end));
        }

        let line_start_ms = (start_sec * 1000.0) as i64;
        out.push_str(&format_time(line_start_ms));
        out.push_str(text);
        out.push('\n');
        if !words.is_empty() {
            append_timed_words(&mut out, &words);
        }
    }
    let trimmed = jvm::trim(&out);
    if jvm::is_blank(trimmed) {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn clean_musixmatch_plain_lyrics(body: &str) -> Option<String> {
    let lines: Vec<&str> = jvm::lines(body)
        .into_iter()
        .filter(|line| {
            let t = jvm::trim(line);
            !t.starts_with("*******") && !digits_paren_re().is_match(t)
        })
        .collect();
    let joined = lines.join("\n");
    let trimmed = jvm::trim(&joined);
    if jvm::is_blank(trimmed) {
        None
    } else {
        Some(trimmed.to_string())
    }
}

pub fn parse_lrclib_get(body: &str, title: &str, artist: &str) -> Option<String> {
    let obj = serde_json::from_str::<serde_json::Value>(body)
        .ok()?
        .as_object()?
        .clone();
    let track_name = obj.get("trackName").and_then(|v| v.as_str());
    let artist_name = obj.get("artistName").and_then(|v| v.as_str());
    if let Some(tn) = track_name
        && !jvm::is_blank(tn)
        && !titles_refer_to_same_song(title, tn)
    {
        return None;
    }
    if let Some(an) = artist_name
        && !jvm::is_blank(an)
        && !artists_refer_to_same_artist(artist, an)
    {
        return None;
    }
    obj.get("syncedLyrics")
        .and_then(|v| v.as_str())
        .filter(|s| !jvm::is_blank(s))
        .or_else(|| {
            obj.get("plainLyrics")
                .and_then(|v| v.as_str())
                .filter(|s| !jvm::is_blank(s))
        })
        .map(ToOwned::to_owned)
}

pub fn parse_lrclib_search(body: &str, title: &str, artist: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let rt = obj.get("trackName").and_then(|v| v.as_str()).unwrap_or("");
        let ra = obj.get("artistName").and_then(|v| v.as_str()).unwrap_or("");
        if !titles_refer_to_same_song(title, rt) || !artists_refer_to_same_artist(artist, ra) {
            continue;
        }
        let lyrics = obj
            .get("syncedLyrics")
            .and_then(|v| v.as_str())
            .filter(|s| !jvm::is_blank(s))
            .or_else(|| {
                obj.get("plainLyrics")
                    .and_then(|v| v.as_str())
                    .filter(|s| !jvm::is_blank(s))
            });
        if let Some(text) = lyrics {
            let owned = text.to_string();
            if seen.insert(owned.clone()) {
                out.push(owned);
                if out.len() >= 12 {
                    break;
                }
            }
        }
    }
    out
}

pub fn parse_kugou_search_candidates(
    body: &str,
    title: &str,
    artist: &str,
) -> Vec<(String, String)> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(candidates) = val.get("candidates").and_then(|c| c.as_array()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for val in candidates.iter().take(10) {
        let Some(c) = val.as_object() else {
            continue;
        };
        let filename = c.get("filename").and_then(json_string);
        let result_title = c
            .get("song")
            .and_then(json_string)
            .or_else(|| c.get("songname").and_then(json_string))
            .or_else(|| {
                filename.as_deref().map(|f| {
                    f.split_once(" - ")
                        .map_or_else(|| f.to_string(), |(_, after)| after.to_string())
                })
            });
        let result_artist = c
            .get("singer")
            .and_then(json_string)
            .or_else(|| c.get("singername").and_then(json_string))
            .or_else(|| {
                filename.as_deref().map(|f| {
                    f.split_once(" - ")
                        .map_or_else(|| f.to_string(), |(before, _)| before.to_string())
                })
            });
        if let Some(rt) = &result_title
            && !jvm::is_blank(rt)
            && !titles_refer_to_same_song(title, rt)
        {
            continue;
        }
        if let Some(ra) = &result_artist
            && !jvm::is_blank(ra)
            && !artists_refer_to_same_artist(artist, ra)
        {
            continue;
        }
        let Some(id) = c.get("id").and_then(json_string) else {
            continue;
        };
        let Some(access_key) = c.get("accesskey").and_then(json_string) else {
            continue;
        };
        out.push((id, access_key));
    }
    out
}

pub fn decode_kugou_download(body: &str) -> Option<String> {
    let val: serde_json::Value = serde_json::from_str(body).ok()?;
    let encoded = val.get("content")?.as_str()?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let text = String::from_utf8(bytes).ok()?;
    if jvm::is_blank(&text) {
        None
    } else {
        Some(text)
    }
}

pub fn cache_filename(track_id: &str) -> String {
    let hash = jvm::java_string_hash_code(track_id) as u32;
    format!("{hash:x}.lyrics")
}

pub fn format_cache_entry(result: &LyricsResult) -> String {
    if result.songwriters.is_empty() {
        format!(
            "provider:{}\nselected:{}\nmatch-version:{}\n{}",
            result.provider, result.manually_selected, AUTOMATIC_MATCH_VERSION, result.lyrics
        )
    } else {
        format!(
            "provider:{}\nselected:{}\nmatch-version:{}\nwritten-by:{}\n{}",
            result.provider,
            result.manually_selected,
            AUTOMATIC_MATCH_VERSION,
            result.songwriters.join(" | "),
            result.lyrics
        )
    }
}

pub fn parse_cache_entry(content: &str) -> Option<LyricsResult> {
    let lines = jvm::lines(content);
    let provider = lines
        .first()
        .map(|l| l.strip_prefix("provider:").unwrap_or(l))
        .unwrap_or("")
        .to_string();
    let mut header_index = 1usize;
    let mut manually_selected = false;
    let mut match_version = 0i32;
    let mut songwriters: Vec<String> = Vec::new();
    while header_index < lines.len() {
        let header = lines[header_index];
        if let Some(val) = header.strip_prefix("selected:") {
            manually_selected = val == "true";
        } else if let Some(val) = header.strip_prefix("match-version:") {
            match_version = val.parse::<i32>().unwrap_or(0);
        } else if let Some(val) = header.strip_prefix("written-by:") {
            songwriters = val
                .split(" | ")
                .map(jvm::trim)
                .filter(|s| !jvm::is_blank(s))
                .map(ToString::to_string)
                .collect();
        } else {
            break;
        }
        header_index += 1;
    }
    let lyrics = lines[header_index..].join("\n");
    if jvm::is_blank(&provider) || jvm::is_blank(&lyrics) {
        return None;
    }
    if !manually_selected && match_version < AUTOMATIC_MATCH_VERSION {
        return None;
    }
    Some(LyricsResult {
        lyrics,
        provider,
        manually_selected,
        songwriters,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_and_artist_matching_prevents_covers() {
        assert!(titles_refer_to_same_song(
            "Cruel Summer (Official Video)",
            "Cruel Summer"
        ));
        assert!(!titles_refer_to_same_song(
            "Just Keep Watching",
            "Revolving Door"
        ));
        assert!(artists_refer_to_same_artist(
            "Taylor Swift",
            "Taylor Swift feat. Ice Spice"
        ));
        assert!(!artists_refer_to_same_artist("BTS", "BTS Cover Band"));
    }

    #[test]
    fn find_web_token_and_variants_work() {
        let script =
            r#"const x="eyJnot"; const tok="eyJhbGciOiJFUzI1NiJ9.payload123.sig_456="; const z=1;"#;
        assert_eq!(
            find_web_token(script).as_deref(),
            Some("eyJhbGciOiJFUzI1NiJ9.payload123.sig_456=")
        );
        let variants = lyrics_query_variants("晴天", "周杰倫");
        assert_eq!(variants.len(), 2);
        assert_eq!(variants[1].title, "晴天");
    }

    #[test]
    fn paxsenix_musixmatch_kugou_lrclib_parsers_work() {
        let pax = serde_json::json!({
            "content": [{
                "timestamp": 1200,
                "oppositeTurn": "true",
                "text": [{"text": "Hello", "timestamp": 1200, "endtime": 1700}],
                "backgroundText": [{"text": "Ooh", "timestamp": 1800}]
            }]
        });
        let lrc = paxsenix_content_to_lrc(&pax).expect("paxsenix");
        assert!(lrc.contains("[00:01.20]{agent:v2}Hello"));
        assert!(lrc.contains("<Hello:1.2:1.7>"));
        assert!(lrc.contains("[00:01.80]{bg}Ooh\n<Ooh:1.8:2.3>"));

        let rich =
            r#"[{"ts":1.0,"te":2.0,"l":[{"c":"a|b","o":0.0},{"c":"c","o":0.01}],"x":"a|bc"}]"#;
        let rlrc = musixmatch_richsync_to_lrc(rich).expect("richsync");
        assert!(rlrc.contains("<a/b:1.0:1.04|c:1.01:2.0>"));

        let encoded = base64::engine::general_purpose::STANDARD.encode("[00:00.00]Hi");
        assert_eq!(
            decode_kugou_download(&format!(r#"{{"content":"{encoded}"}}"#)).as_deref(),
            Some("[00:00.00]Hi")
        );
        assert_eq!(
            parse_lrclib_get(
                r#"{"trackName":"Hype Boy","artistName":"NewJeans","syncedLyrics":"[00:01.00]One"}"#,
                "Hype Boy",
                "NewJeans"
            )
            .as_deref(),
            Some("[00:01.00]One")
        );
    }

    #[test]
    fn cache_roundtrip_and_version_check() {
        assert_eq!(
            cache_filename("abc"),
            format!("{:x}.lyrics", jvm::java_string_hash_code("abc") as u32)
        );
        let formatted = format_cache_entry(&LyricsResult {
            lyrics: "[00:01.00]Hi".into(),
            provider: "Paxsenix".into(),
            manually_selected: false,
            songwriters: vec!["Writer One".into()],
        });
        let parsed = parse_cache_entry(&formatted).expect("parsed cache");
        assert_eq!(parsed.songwriters, vec!["Writer One".to_string()]);
        assert!(
            parse_cache_entry("provider:LRCLIB\nselected:false\nmatch-version:1\nhi").is_none()
        );
    }

    #[test]
    fn lrc_red_is_first_in_all_providers() {
        assert_eq!(ALL_PROVIDERS[0], "LRC.RED");
        assert_eq!(ALL_PROVIDERS[1], "Paxsenix");
    }

    #[test]
    fn title_metadata_and_feat_variants_prevent_version_mismatch() {
        let meta =
            extract_title_metadata("Die For You (Remix) [feat. Ariana Grande] (Official Video)");
        assert_eq!(meta.core_title, "Die For You");
        assert_eq!(meta.featured_artists, vec!["Ariana Grande".to_string()]);
        assert!(meta.version_tags.contains(&"remix"));

        let variants =
            lyrics_query_variants("Silence (feat. Khalid & Friends) (Acoustic)", "Marshmello");
        assert!(
            variants
                .iter()
                .any(|v| v.title == "Silence" && v.artist == "Marshmello"),
            "variants should include stripped core title with primary artist: {variants:?}"
        );
        assert!(
            variants
                .iter()
                .any(|v| v.title == "Silence" && v.artist.contains("Khalid")),
            "variants should include featured artist combination: {variants:?}"
        );

        let studio = AppleLyricsCandidate {
            id: "1".into(),
            title: "Die For You".into(),
            artist: "The Weeknd".into(),
            album: "Starboy".into(),
            duration_ms: 260_000,
        };
        let feat_match = AppleLyricsCandidate {
            id: "2".into(),
            title: "Die For You (feat. Ariana Grande)".into(),
            artist: "The Weeknd, Ariana Grande".into(),
            album: "Starboy (Deluxe)".into(),
            duration_ms: 233_000,
        };
        let acoustic = AppleLyricsCandidate {
            id: "3".into(),
            title: "Die For You (Acoustic Live)".into(),
            artist: "The Weeknd".into(),
            album: "Live".into(),
            duration_ms: 233_000,
        };

        let s_feat = score_candidate(
            "Die For You (feat. Ariana Grande)",
            "The Weeknd",
            "",
            233_000,
            &feat_match,
        );
        let s_studio = score_candidate(
            "Die For You (feat. Ariana Grande)",
            "The Weeknd",
            "",
            233_000,
            &studio,
        );
        let s_acoustic = score_candidate(
            "Die For You (feat. Ariana Grande)",
            "The Weeknd",
            "",
            233_000,
            &acoustic,
        );
        assert!(
            s_feat > s_studio,
            "matching featured artist should beat studio: {s_feat} vs {s_studio}"
        );
        assert!(
            s_studio > s_acoustic,
            "mismatched acoustic tag should lose: {s_studio} vs {s_acoustic}"
        );
    }

    #[test]
    fn rejects_all_zero_timestamp_lyrics_and_ranks_quality_tiers() {
        let broken = "[00:00.00] Line one\n[00:00.00] Line two\n[00:00.00] Line three";
        assert!(has_all_zero_timestamps(broken));
        assert_eq!(lyrics_quality_tier(broken), 0);
        assert_eq!(lyrics_timing_priority(broken), 0);

        let valid_synced = "[00:00.00] Intro\n[00:05.10] Verse one\n[00:10.20] Verse two";
        assert!(!has_all_zero_timestamps(valid_synced));
        assert_eq!(lyrics_quality_tier(valid_synced), 2);

        let word_synced = "[00:01.00] <00:01.00>Hi <00:01.40>there\n[00:04.00] <00:04.00>Next";
        assert!(!has_all_zero_timestamps(word_synced));
        assert_eq!(lyrics_quality_tier(word_synced), 3);

        let plain = "First plain line\nSecond plain line";
        assert!(!has_all_zero_timestamps(plain));
        assert_eq!(lyrics_quality_tier(plain), 1);
    }

    #[test]
    fn lrc_red_hits_rank_exact_song_match_above_duration_only_match() {
        let json = r#"{
          "hits": [
            {
              "isrc": "GBAHS1900791",
              "title": "February 2017 (feat. Clairo & Yaeji)",
              "artist": "Charli xcx",
              "album": "Charli",
              "duration": 153.093,
              "score": 5.152
            },
            {
              "isrc": "USAT22401342",
              "title": "Club Classics",
              "artist": "Charli xcx",
              "album": "BRAT",
              "duration": 153.527,
              "score": 5.228
            },
            {
              "isrc": "USAT22408050",
              "title": "Club classics featuring bb trickz",
              "artist": "Charli xcx, Bb trickz",
              "album": "Brat and it's completely different",
              "duration": 168.0,
              "score": 4.1
            }
          ]
        }"#;
        let hits = parse_lrc_red_hits(json, "Club classics", "Charli xcx", 153_000);
        assert!(!hits.is_empty());
        assert_eq!(hits[0].isrc, "USAT22401342");
        assert!(hits.iter().all(|h| h.isrc != "GBAHS1900791"));
    }

    #[test]
    fn lrc_red_ttml_parses_word_sync_and_songwriters_with_lrc_fallback() {
        let ttml = r#"<tt xmlns="http://www.w3.org/ns/ttml" xmlns:lrc="http://lrc.red/lyric-ttml-internal" xmlns:ttm="http://www.w3.org/ns/ttml#metadata" lrc:timing="Word" xml:lang="en"><head><metadata><ttm:agent type="person" xml:id="v1"/><sourceMetadata xmlns="http://lrc.red/lyric-ttml-internal" leadingSilence="0.160"><translations/><songwriters><songwriter>Charlotte Aitchison</songwriter><songwriter>George Daniel</songwriter></songwriters></sourceMetadata></metadata></head><body dur="2:33.526"><div begin="0.290" end="6.724" lrc:songPart="Intro"><p begin="0.290" end="0.974" lrc:key="L1" ttm:agent="v1"><span begin="0.290" end="0.546">Right</span> <span begin="0.546" end="0.974">now</span></p><p begin="1.130" end="1.810" lrc:key="L2" ttm:agent="v1"><span begin="1.130" end="1.400">Right</span> <span begin="1.400" end="1.810">now</span></p></div></body></tt>"#;
        let (lyrics, writers) =
            parse_lrc_red_lyrics_payload(Some(ttml), None).expect("lrc.red TTML should parse");
        assert_eq!(lyrics_quality_tier(&lyrics), 3);
        assert!(lyrics.contains("Right"));
        assert!(lyrics.contains("now"));
        assert_eq!(writers, vec!["Charlotte Aitchison", "George Daniel"]);

        let fallback_lrc = "[00:01.00] First line\n[00:04.50] Second line";
        let (lrc_only, no_writers) =
            parse_lrc_red_lyrics_payload(Some("not-xml"), Some(fallback_lrc))
                .expect("lrc.red .lrc fallback should parse");
        assert_eq!(lrc_only, fallback_lrc);
        assert!(no_writers.is_empty());
    }
}

/// Parses and ranks `lrc.red` `/search.json` or `/match.json` responses by title/artist/duration match.
pub fn parse_lrc_red_hits(
    body: &str,
    query_title: &str,
    query_artist: &str,
    duration_ms: i64,
) -> Vec<LrcRedHit> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };
    let Some(hits) = val.get("hits").and_then(serde_json::Value::as_array) else {
        return Vec::new();
    };
    let mut scored: Vec<(i32, LrcRedHit)> = Vec::new();
    let mut seen = HashSet::new();
    for item in hits {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let isrc = obj
            .get("isrc")
            .and_then(serde_json::Value::as_str)
            .map(jvm::trim)
            .unwrap_or("");
        let title = obj
            .get("title")
            .and_then(serde_json::Value::as_str)
            .map(jvm::trim)
            .unwrap_or("");
        let artist = obj
            .get("artist")
            .and_then(serde_json::Value::as_str)
            .map(jvm::trim)
            .unwrap_or("");
        let album = obj
            .get("album")
            .and_then(serde_json::Value::as_str)
            .map(jvm::trim)
            .unwrap_or("");
        if jvm::is_blank(isrc) || jvm::is_blank(title) {
            continue;
        }
        if !titles_refer_to_same_song(query_title, title)
            || (!jvm::is_blank(query_artist) && !artists_refer_to_same_artist(query_artist, artist))
        {
            continue;
        }
        let dur_ms = obj
            .get("duration")
            .and_then(serde_json::Value::as_f64)
            .filter(|d| d.is_finite() && *d > 0.0)
            .map_or(0, |d| (d * 1000.0).round() as i64);
        let cand = AppleLyricsCandidate {
            id: isrc.to_string(),
            title: title.to_string(),
            artist: artist.to_string(),
            album: album.to_string(),
            duration_ms: dur_ms,
        };
        let score = score_candidate(query_title, query_artist, "", duration_ms, &cand);
        if score <= 0 || !seen.insert(isrc.to_ascii_uppercase()) {
            continue;
        }
        scored.push((
            score,
            LrcRedHit {
                isrc: isrc.to_string(),
                title: title.to_string(),
                artist: artist.to_string(),
                album: album.to_string(),
                duration_ms: dur_ms,
            },
        ));
    }
    scored.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    scored.into_iter().map(|(_, hit)| hit).collect()
}

/// Converts an `lrc.red` TTML payload (preferred, with word-sync & songwriters) or `.lrc` fallback.
pub fn parse_lrc_red_lyrics_payload(
    ttml_opt: Option<&str>,
    lrc_opt: Option<&str>,
) -> Option<(String, Vec<String>)> {
    if let Some(ttml) = ttml_opt
        && !jvm::is_blank(ttml)
    {
        let enhanced = crate::ttml::ttml_to_enhanced_lrc(ttml);
        let writers = crate::ttml::extract_ttml_songwriters(ttml);
        if !jvm::is_blank(&enhanced) && !has_all_zero_timestamps(&enhanced) {
            return Some((enhanced, writers));
        }
    }
    if let Some(lrc) = lrc_opt
        && !jvm::is_blank(lrc)
        && !has_all_zero_timestamps(lrc)
    {
        return Some((lrc.trim().to_string(), Vec::new()));
    }
    None
}
