//! Offline InnerTube JSON parsers for Home, Search, Album/Artist/Playlist catalog pages,
//! and Song/Video counterparts, ported from
//! `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/WindowsMusicRepository.kt`.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use regex::Regex;
use rl_core::models::{
    CounterpartSegment, Track, TrackCounterpart, UNKNOWN_ARTIST, catalog_kind_for,
    is_placeholder_artist,
};
use serde_json::{Map, Value};

use crate::models::{
    CatalogItem, CatalogPageData, CatalogShelf, CatalogShelfItem, HomeChip, HomeFeed, HomeItem,
    HomeShelf, HomeShelfLayout, SearchResults, SearchSummaryShelf, SearchTopResult,
};

pub const DEFAULT_ARTWORK_URL: &str = "https://music.youtube.com/img/avatar_single_500.png";

fn subtitle_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern matching Kotlin subtitle splitter.
        Regex::new(" • |  | \u{2022} | \u{FFFD}").expect("INFALLIBLE: static regex")
    })
}

fn top_result_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(" • |  | \u{2022} ").expect("INFALLIBLE: static regex")
    })
}

fn duration_full_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"^\d{1,2}:\d{2}(?::\d{2})?$").expect("INFALLIBLE: static regex")
    })
}

fn stats_full_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(
            r"(?i)^(?:no|[\d.,]+\s*[KMB]?)\s*(?:plays?|views?|subscribers?|listeners?|monthly audience|watching)(?: .*)?$",
        )
        .expect("INFALLIBLE: static regex")
    })
}

fn date_full_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(
            r"(?i)^(?:(?:jan|january|feb|february|mar|march|apr|april|may|jun|june|jul|july|aug|august|sep|sept|september|oct|october|nov|november|dec|december)\.?\s+\d{1,4}(?:,?\s*\d{4})?|\d{1,2}\s+(?:jan|january|feb|february|mar|march|apr|april|may|jun|june|jul|july|aug|august|sep|sept|september|oct|october|nov|november|dec|december)\.?(?:\s+\d{4})?|\d+\s+(?:seconds?|minutes?|hours?|days?|weeks?|months?|years?)\s+ago)$",
        )
        .expect("INFALLIBLE: static regex")
    })
}

fn artist_names_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)\s*(?:,|&|\band\b|\bfeat\.?|\bft\.?|\bfeaturing\b|\bwith\b|\sx\s)\s*")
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

fn ascii_alnum_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"[^a-z0-9]+").expect("INFALLIBLE: static regex")
    })
}

fn four_digits_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"^\d{4}$").expect("INFALLIBLE: static regex")
    })
}

fn video_tags_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)\s*[(\[][^)\]]*(?:official|video|lyric|audio|visuali[sz]er|\bmv\b|m/v)[^)\]]*[)\]]")
            .expect("INFALLIBLE: static regex")
    })
}

fn primary_artist_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)\s*(,|&|\bft\b\.?|\bfeat\b\.?|\bx\b|\bwith\b)\s*")
            .expect("INFALLIBLE: static regex")
    })
}

pub fn primitive_content(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

fn value_contains_str(v: &Value, needle: &str) -> bool {
    match v {
        Value::String(s) => s.contains(needle),
        Value::Array(arr) => arr.iter().any(|item| value_contains_str(item, needle)),
        Value::Object(map) => map
            .iter()
            .any(|(k, val)| k.contains(needle) || value_contains_str(val, needle)),
        _ => false,
    }
}

pub fn find_string(elem: &Value, key: &str) -> Option<String> {
    match elem {
        Value::Object(map) => {
            for (k, v) in map {
                if k == key
                    && let Some(text) = primitive_content(v)
                    && !rl_jvm::is_blank(&text)
                {
                    return Some(text);
                }
                if let Some(found) = find_string(v, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for item in arr {
                if let Some(found) = find_string(item, key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

pub fn find_string_in_obj(obj: &Map<String, Value>, key: &str) -> Option<String> {
    for (k, v) in obj {
        if k == key
            && let Some(text) = primitive_content(v)
            && !rl_jvm::is_blank(&text)
        {
            return Some(text);
        }
        if let Some(found) = find_string(v, key) {
            return Some(found);
        }
    }
    None
}

pub fn find_objects<'a>(elem: &'a Value, key: &str) -> Vec<&'a Map<String, Value>> {
    let mut out = Vec::new();
    match elem {
        Value::Object(map) => {
            for (k, v) in map {
                if k == key {
                    match v {
                        Value::Object(inner) => out.push(inner),
                        Value::Array(arr) => {
                            for item in arr {
                                if let Some(inner) = item.as_object() {
                                    out.push(inner);
                                }
                            }
                        }
                        _ => out.extend(find_objects(v, key)),
                    }
                } else {
                    out.extend(find_objects(v, key));
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                out.extend(find_objects(item, key));
            }
        }
        _ => {}
    }
    out
}

pub fn find_objects_in_obj<'a>(
    obj: &'a Map<String, Value>,
    key: &str,
) -> Vec<&'a Map<String, Value>> {
    let mut out = Vec::new();
    for (k, v) in obj {
        if k == key {
            match v {
                Value::Object(inner) => out.push(inner),
                Value::Array(arr) => {
                    for item in arr {
                        if let Some(inner) = item.as_object() {
                            out.push(inner);
                        }
                    }
                }
                _ => out.extend(find_objects(v, key)),
            }
        } else {
            out.extend(find_objects(v, key));
        }
    }
    out
}

pub fn find_strings(elem: &Value, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    match elem {
        Value::Object(map) => {
            for (k, v) in map {
                if k == key
                    && let Some(text) = primitive_content(v)
                {
                    out.push(text);
                } else {
                    out.extend(find_strings(v, key));
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                out.extend(find_strings(item, key));
            }
        }
        _ => {}
    }
    out
}

pub fn find_arrays<'a>(elem: &'a Value, key: &str) -> Vec<&'a Vec<Value>> {
    let mut out = Vec::new();
    match elem {
        Value::Object(map) => {
            for (k, v) in map {
                if k == key
                    && let Some(arr) = v.as_array()
                {
                    out.push(arr);
                } else {
                    out.extend(find_arrays(v, key));
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                out.extend(find_arrays(item, key));
            }
        }
        _ => {}
    }
    out
}

pub fn all_run_text(elem: &Value) -> String {
    let joined = find_strings(elem, "text").join("");
    rl_jvm::trim(&joined).to_string()
}

pub fn all_run_text_obj(obj: &Map<String, Value>) -> String {
    let mut out = Vec::new();
    for (k, v) in obj {
        if k == "text"
            && let Some(text) = primitive_content(v)
        {
            out.push(text);
        } else {
            out.extend(find_strings(v, "text"));
        }
    }
    let joined = out.join("");
    rl_jvm::trim(&joined).to_string()
}

pub fn flex_text(obj: &Map<String, Value>, index: usize) -> Option<String> {
    let cols = find_objects_in_obj(obj, "flexColumns");
    let col = cols.get(index)?;
    let text = all_run_text_obj(col);
    if rl_jvm::is_blank(&text) {
        None
    } else {
        Some(text)
    }
}

pub fn flex_texts(obj: &Map<String, Value>) -> Vec<String> {
    find_objects_in_obj(obj, "flexColumns")
        .into_iter()
        .map(all_run_text_obj)
        .filter(|s| !rl_jvm::is_blank(s))
        .collect()
}

fn normalize_artwork_url(url: String) -> Option<String> {
    let trimmed = rl_jvm::trim(&url);
    if rl_jvm::is_blank(trimmed) {
        return None;
    }
    if trimmed.starts_with("//") {
        Some(format!("https:{trimmed}"))
    } else {
        Some(trimmed.to_string())
    }
}

pub fn best_artwork_url_in_value(val: &Value) -> Option<String> {
    let mut best_area: Option<i64> = None;
    let mut best_url: Option<String> = None;
    for key in ["thumbnails", "sources"] {
        for thumb in find_objects(val, key) {
            let Some(url) = thumb
                .get("url")
                .and_then(primitive_content)
                .and_then(normalize_artwork_url)
            else {
                continue;
            };
            let width = thumb
                .get("width")
                .and_then(primitive_content)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let height = thumb
                .get("height")
                .and_then(primitive_content)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let area = width * height;
            if best_area.is_none_or(|b| area > b) {
                best_area = Some(area);
                best_url = Some(url);
            }
        }
        if best_url.is_some() {
            break;
        }
    }
    best_url
}

pub fn best_artwork_url(obj: &Map<String, Value>) -> Option<String> {
    let mut best_area: Option<i64> = None;
    let mut best_url: Option<String> = None;
    for key in ["thumbnails", "sources"] {
        for thumb in find_objects_in_obj(obj, key) {
            let Some(url) = thumb
                .get("url")
                .and_then(primitive_content)
                .and_then(normalize_artwork_url)
            else {
                continue;
            };
            let width = thumb
                .get("width")
                .and_then(primitive_content)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let height = thumb
                .get("height")
                .and_then(primitive_content)
                .and_then(|s| s.parse::<i64>().ok())
                .unwrap_or(0);
            let area = width * height;
            if best_area.is_none_or(|b| area > b) {
                best_area = Some(area);
                best_url = Some(url);
            }
        }
        if best_url.is_some() {
            break;
        }
    }
    best_url
}

pub fn to_duration_ms(s: &str) -> i64 {
    let parsed: Vec<i64> = s.split(':').filter_map(|p| p.parse::<i64>().ok()).collect();
    match parsed.as_slice() {
        [mins, secs] => (mins * 60 + secs) * 1_000,
        [hours, mins, secs] => (hours * 3_600 + mins * 60 + secs) * 1_000,
        _ => 0,
    }
}

pub fn looks_like_duration_or_stats(s: &str) -> bool {
    let text = rl_jvm::trim(s);
    duration_full_re().is_match(text)
        || stats_full_re().is_match(text)
        || date_full_re().is_match(text)
}

pub fn artist_names(s: &str) -> Vec<String> {
    artist_names_split_re()
        .split(s)
        .map(|part| {
            let lower = part.to_lowercase();
            let spaced = non_alnum_re().replace_all(&lower, " ");
            rl_jvm::trim(&spaced).to_string()
        })
        .filter(|part| !rl_jvm::is_blank(part))
        .collect()
}

pub fn is_not_album_artist_text(s: &str) -> bool {
    let text = rl_jvm::trim(s);
    rl_jvm::is_blank(text)
        || four_digits_re().is_match(text)
        || matches!(
            text.to_lowercase().as_str(),
            "album" | "single" | "ep" | "playlist" | "audiobook"
        )
}

pub fn normalized_title(s: &str) -> String {
    let lower = s.to_lowercase();
    let cleaned = ascii_alnum_re().replace_all(&lower, " ");
    rl_jvm::trim(&cleaned).to_string()
}

pub fn sorted_by_exact_title(mut items: Vec<CatalogItem>, query: &str) -> Vec<CatalogItem> {
    let query_norm = normalized_title(query);
    let query_lower = query.to_lowercase();
    items.sort_by(|a, b| {
        let a_exact = normalized_title(&a.title) != query_norm;
        let b_exact = normalized_title(&b.title) != query_norm;
        a_exact.cmp(&b_exact).then_with(|| {
            let a_no_sub = !a.title.to_lowercase().contains(&query_lower);
            let b_no_sub = !b.title.to_lowercase().contains(&query_lower);
            a_no_sub.cmp(&b_no_sub)
        })
    });
    items
}

pub fn is_player_for(root: &Value, video_id: &str) -> bool {
    let answered = root
        .get("videoDetails")
        .and_then(|v| v.as_object())
        .and_then(|d| d.get("videoId"))
        .and_then(primitive_content);
    answered.as_deref().is_none_or(|id| id == video_id)
}

pub fn prefer_official(tracks: Vec<Track>) -> Vec<Track> {
    let official: Vec<Track> = tracks.iter().filter(|t| t.is_official).cloned().collect();
    if official.is_empty() {
        tracks
    } else {
        official
    }
}

pub fn is_browsable_playlist_id(playlist_id: &str) -> bool {
    playlist_id.starts_with("PL")
        || playlist_id.starts_with("RDCLAK")
        || playlist_id.starts_with("RDTMAK")
        || playlist_id.starts_with("OLAK5uy_")
        || playlist_id.starts_with("VL")
}

pub fn without_video_tags(s: &str) -> String {
    let replaced = video_tags_re().replace_all(s, "");
    rl_jvm::trim(&replaced).to_string()
}

pub fn primary_artist_name(s: &str) -> String {
    primary_artist_split_re()
        .split(s)
        .next()
        .map(rl_jvm::trim)
        .unwrap_or("")
        .to_string()
}

pub fn track_from_search_item(item: &Map<String, Value>, fallback_artist: &str) -> Option<Track> {
    let video_id = find_string_in_obj(item, "videoId")?;
    let title = flex_text(item, 0)
        .or_else(|| find_string_in_obj(item, "text"))
        .unwrap_or_else(|| "Unknown Title".to_string());
    let subtitle = flex_text(item, 1).unwrap_or_default();
    let flex_streams = flex_text(item, 2);
    let flex_album = flex_text(item, 3);

    let subtitle_parts: Vec<&str> = subtitle_split_re()
        .split(&subtitle)
        .map(rl_jvm::trim)
        .filter(|s| !rl_jvm::is_blank(s))
        .collect();
    let media_type = subtitle_parts.first().map(|s| s.to_lowercase());
    let metadata: &[&str] = if subtitle_parts.len() > 1 {
        &subtitle_parts[1..]
    } else {
        &[]
    };

    let raw_artist = match media_type.as_deref() {
        Some("episode") => metadata.last().copied(),
        Some("song" | "video") => metadata
            .iter()
            .copied()
            .find(|s| !looks_like_duration_or_stats(s)),
        _ => subtitle_parts.first().copied(),
    }
    .unwrap_or("");

    let artist = if !rl_jvm::is_blank(raw_artist) {
        raw_artist.to_string()
    } else if !rl_jvm::is_blank(fallback_artist) {
        fallback_artist.to_string()
    } else {
        UNKNOWN_ARTIST.to_string()
    };

    let streams = flex_streams.unwrap_or_default();
    let candidate_album = if let Some(fa) = flex_album {
        fa
    } else if matches!(media_type.as_deref(), Some("song" | "video")) {
        metadata
            .iter()
            .copied()
            .skip_while(|s| *s != artist)
            .skip(1)
            .find(|s| !looks_like_duration_or_stats(s))
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };

    let album = if !rl_jvm::is_blank(&candidate_album) {
        candidate_album
    } else if !looks_like_duration_or_stats(&streams) {
        streams.clone()
    } else {
        String::new()
    };

    let duration_ms = subtitle_parts
        .iter()
        .rev()
        .find(|s| duration_full_re().is_match(s))
        .map(|s| to_duration_ms(s))
        .filter(|&d| d > 0)
        .unwrap_or(0);

    let artwork = best_artwork_url(item).unwrap_or_else(|| DEFAULT_ARTWORK_URL.to_string());
    let mut music_video_type = find_string_in_obj(item, "musicVideoType");
    if music_video_type.is_none() && media_type.as_deref() == Some("video") {
        music_video_type = Some("MUSIC_VIDEO_TYPE_UGC".to_string());
    }
    let official = music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV");
    let explicit = item
        .values()
        .any(|v| value_contains_str(v, "MUSIC_EXPLICIT_BADGE"));

    Some(Track {
        id: video_id,
        title,
        artist,
        album,
        streams,
        artwork_url: Some(artwork),
        duration_ms,
        explicit,
        music_video_type,
        is_official: official,
        local_path: None,
    })
}

pub fn track_from_playlist_panel_item(item: &Map<String, Value>) -> Option<Track> {
    let video_id = find_string_in_obj(item, "videoId")?;
    let title = item
        .get("title")
        .map(all_run_text)
        .filter(|s| !rl_jvm::is_blank(s))
        .or_else(|| find_string_in_obj(item, "text"))
        .unwrap_or_else(|| "Unknown Title".to_string());

    let short_byline = item
        .get("shortBylineText")
        .map(all_run_text)
        .unwrap_or_default();
    let byline = if !rl_jvm::is_blank(&short_byline) {
        short_byline
    } else {
        let long_byline = item
            .get("longBylineText")
            .map(all_run_text)
            .unwrap_or_default();
        if !rl_jvm::is_blank(&long_byline) {
            long_byline
        } else {
            item.get("subtitle").map(all_run_text).unwrap_or_default()
        }
    };

    let artist_candidate = rl_jvm::trim(byline.split('•').next().unwrap_or("")).to_string();
    let artist = if !rl_jvm::is_blank(&artist_candidate) {
        artist_candidate
    } else {
        let f_artist = find_string_in_obj(item, "artist").unwrap_or_default();
        if !rl_jvm::is_blank(&f_artist) {
            f_artist
        } else {
            let f_byline = find_string_in_obj(item, "byline").unwrap_or_default();
            if !rl_jvm::is_blank(&f_byline) {
                f_byline
            } else {
                UNKNOWN_ARTIST.to_string()
            }
        }
    };

    let artwork = best_artwork_url(item).unwrap_or_else(|| DEFAULT_ARTWORK_URL.to_string());
    let duration_text = find_string_in_obj(item, "lengthText").unwrap_or_default();
    let explicit = item
        .values()
        .any(|v| value_contains_str(v, "MUSIC_EXPLICIT_BADGE"));
    let music_video_type = find_string_in_obj(item, "musicVideoType");
    let is_official = music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV");

    Some(Track {
        id: video_id,
        title,
        artist,
        album: String::new(),
        streams: String::new(),
        artwork_url: Some(artwork),
        duration_ms: to_duration_ms(&duration_text),
        explicit,
        music_video_type,
        is_official,
        local_path: None,
    })
}

pub fn track_from_two_row(item: &Map<String, Value>) -> Option<Track> {
    let navigation = item.get("navigationEndpoint").and_then(|v| v.as_object());
    if navigation.and_then(|n| n.get("browseEndpoint")).is_some() {
        return None;
    }
    let watch = navigation
        .and_then(|n| n.get("watchEndpoint"))
        .and_then(|v| v.as_object());
    if let Some(nav) = navigation
        && watch.is_none()
        && nav.get("watchPlaylistEndpoint").is_some()
    {
        return None;
    }

    let video_id = watch
        .and_then(|w| find_string_in_obj(w, "videoId"))
        .or_else(|| find_string_in_obj(item, "videoId"))?;
    let mut music_video_type = watch
        .and_then(|w| find_string_in_obj(w, "musicVideoType"))
        .or_else(|| find_string_in_obj(item, "musicVideoType"));
    let title = item
        .get("title")
        .and_then(|v| find_string(v, "text"))
        .or_else(|| flex_text(item, 0))?;
    let subtitle_raw = item.get("subtitle").map(all_run_text).unwrap_or_default();
    let subtitle = if rl_jvm::is_blank(&subtitle_raw) {
        flex_text(item, 1).unwrap_or_default()
    } else {
        subtitle_raw
    };

    let parts: Vec<&str> = subtitle
        .split('•')
        .map(rl_jvm::trim)
        .filter(|s| !rl_jvm::is_blank(s))
        .collect();
    if music_video_type.is_none()
        && parts.first().is_some_and(|p| {
            p.eq_ignore_ascii_case("video") || p.eq_ignore_ascii_case("music video")
        })
    {
        music_video_type = Some("MUSIC_VIDEO_TYPE_UGC".to_string());
    }
    let artist = parts
        .iter()
        .copied()
        .find(|p| {
            !matches!(
                p.to_lowercase().as_str(),
                "song" | "video" | "single" | "ep" | "episode" | "music video"
            ) && !looks_like_duration_or_stats(p)
        })
        .unwrap_or("");
    let artist = if rl_jvm::is_blank(artist) {
        UNKNOWN_ARTIST.to_string()
    } else {
        artist.to_string()
    };

    let artwork_url = best_artwork_url(item).unwrap_or_else(|| DEFAULT_ARTWORK_URL.to_string());
    let explicit = item
        .values()
        .any(|v| value_contains_str(v, "MUSIC_EXPLICIT_BADGE"));
    let is_official = music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV");

    Some(Track {
        id: video_id,
        title,
        artist,
        album: String::new(),
        streams: String::new(),
        artwork_url: Some(artwork_url),
        duration_ms: 0,
        explicit,
        music_video_type,
        is_official,
        local_path: None,
    })
}

fn contains_ci(haystack: &str, needle: &str) -> bool {
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

fn starts_with_ci(haystack: &str, prefix: &str) -> bool {
    let lower = haystack.to_lowercase();
    lower.starts_with(&prefix.to_lowercase())
}

pub fn home_item_from_two_row(item: &Map<String, Value>) -> Option<HomeItem> {
    let title = item
        .get("title")
        .and_then(|v| find_string(v, "text"))
        .or_else(|| flex_text(item, 0))?;
    let sub_raw = item.get("subtitle").map(all_run_text).unwrap_or_default();
    let subtitle = if rl_jvm::is_blank(&sub_raw) {
        flex_text(item, 1).unwrap_or_default()
    } else {
        sub_raw
    };
    let artwork_url = best_artwork_url(item).unwrap_or_else(|| DEFAULT_ARTWORK_URL.to_string());
    let track = track_from_two_row(item);
    let navigation = item.get("navigationEndpoint").and_then(|v| v.as_object());

    let external_url = navigation
        .and_then(|n| n.get("urlEndpoint"))
        .and_then(|u| find_string(u, "url"))
        .filter(|u| u.starts_with("http"));
    if track.is_none()
        && let Some(url) = external_url
        && navigation.and_then(|n| n.get("browseEndpoint")).is_none()
    {
        return Some(HomeItem {
            title,
            subtitle,
            artwork_url: Some(artwork_url),
            track: None,
            browse_id: None,
            kind: Some("Event".to_string()),
            url: Some(url),
        });
    }

    let watch_playlist_browse_id =
        if track.is_none() && navigation.and_then(|n| n.get("browseEndpoint")).is_none() {
            navigation
                .and_then(|n| n.get("watchPlaylistEndpoint"))
                .and_then(|w| find_string(w, "playlistId"))
                .filter(|id| is_browsable_playlist_id(id))
                .map(|id| {
                    if id.starts_with("VL") {
                        id
                    } else {
                        format!("VL{id}")
                    }
                })
        } else {
            None
        };

    let browse_id = navigation
        .and_then(|n| n.get("browseEndpoint"))
        .and_then(|b| find_string(b, "browseId"))
        .or(watch_playlist_browse_id)
        .or_else(|| item.get("title").and_then(|t| find_string(t, "browseId")))
        .or_else(|| {
            find_objects_in_obj(item, "flexColumns")
                .into_iter()
                .next()
                .and_then(|c| find_string_in_obj(c, "browseId"))
        })
        .or_else(|| find_string_in_obj(item, "browseId"));

    let page_type = navigation.and_then(|n| find_string_in_obj(n, "pageType"));
    let kind = catalog_kind_for(browse_id.as_deref(), page_type.as_deref(), || {
        if contains_ci(&subtitle, "Playlist") {
            "Playlist".to_string()
        } else if contains_ci(&subtitle, "Artist")
            || browse_id.as_deref().is_some_and(|id| id.starts_with("UC"))
        {
            "Artist".to_string()
        } else {
            "Album".to_string()
        }
    });

    Some(HomeItem {
        title,
        subtitle,
        artwork_url: Some(artwork_url),
        track,
        browse_id,
        kind: Some(kind),
        url: None,
    })
}

pub fn home_item_from_responsive(item: &Map<String, Value>) -> Option<HomeItem> {
    let track = track_from_search_item(item, "");
    let title = item
        .get("title")
        .and_then(|v| find_string(v, "text"))
        .or_else(|| flex_text(item, 0))
        .or_else(|| track.as_ref().map(|t| t.title.clone()))?;
    let subtitle_raw = flex_text(item, 1).unwrap_or_default();
    let navigation = item.get("navigationEndpoint").and_then(|v| v.as_object());
    let browse_id = navigation
        .and_then(|n| find_string_in_obj(n, "browseId"))
        .or_else(|| item.get("title").and_then(|t| find_string(t, "browseId")))
        .or_else(|| {
            find_objects_in_obj(item, "flexColumns")
                .into_iter()
                .next()
                .and_then(|c| find_string_in_obj(c, "browseId"))
        })
        .or_else(|| find_string_in_obj(item, "browseId"));
    let page_type = navigation.and_then(|n| find_string_in_obj(n, "pageType"));
    let kind = catalog_kind_for(browse_id.as_deref(), page_type.as_deref(), || {
        if contains_ci(&subtitle_raw, "Playlist") {
            "Playlist".to_string()
        } else if contains_ci(&subtitle_raw, "Artist")
            || browse_id.as_deref().is_some_and(|id| id.starts_with("UC"))
        {
            "Artist".to_string()
        } else {
            "Album".to_string()
        }
    });
    let subtitle = if !rl_jvm::is_blank(&subtitle_raw) {
        subtitle_raw
    } else {
        track.as_ref().map_or(String::new(), |t| t.artist.clone())
    };
    let artwork_url = track
        .as_ref()
        .and_then(|t| t.artwork_url.clone())
        .or_else(|| best_artwork_url(item));

    Some(HomeItem {
        title,
        subtitle,
        artwork_url,
        track,
        browse_id,
        kind: Some(kind),
        url: None,
    })
}

pub fn home_shelf_of(shelf: &Map<String, Value>) -> Option<HomeShelf> {
    let title = find_string_in_obj(shelf, "text")
        .or_else(|| find_string_in_obj(shelf, "title"))
        .unwrap_or_else(|| "Recommended".to_string());
    let card_items: Vec<HomeItem> = find_objects_in_obj(shelf, "musicTwoRowItemRenderer")
        .into_iter()
        .filter_map(home_item_from_two_row)
        .collect();
    let list_items: Vec<HomeItem> = find_objects_in_obj(shelf, "musicResponsiveListItemRenderer")
        .into_iter()
        .filter_map(home_item_from_responsive)
        .collect();
    let card_count = card_items.len();
    let list_count = list_items.len();

    let mut seen: HashSet<String> = HashSet::new();
    let mut items = Vec::new();
    for item in card_items.into_iter().chain(list_items) {
        let key = item.track.as_ref().map_or_else(
            || format!("{}|{}", item.title, item.subtitle),
            |t| t.id.clone(),
        );
        if seen.insert(key) {
            items.push(item);
        }
    }
    if items.is_empty() {
        return None;
    }
    let layout = if list_count > card_count {
        HomeShelfLayout::List
    } else {
        HomeShelfLayout::Cards
    };
    let (more_browse_id, more_params) =
        extract_shelf_more_endpoint(shelf).map_or((None, None), |(id, params)| (Some(id), params));
    Some(HomeShelf {
        title,
        items,
        layout,
        more_browse_id,
        more_params,
    })
}

pub fn extract_shelf_more_endpoint(shelf: &Map<String, Value>) -> Option<(String, Option<String>)> {
    let header = shelf.get("header")?.as_object()?;
    let button = find_objects_in_obj(header, "moreContentButton")
        .into_iter()
        .next()?;
    let nav = find_objects_in_obj(button, "navigationEndpoint")
        .into_iter()
        .next()?;
    let browse = nav.get("browseEndpoint")?.as_object()?;
    let browse_id = browse
        .get("browseId")
        .and_then(primitive_content)
        .filter(|s| !rl_jvm::is_blank(s))?;
    if browse_id == "FEmusic_moods_and_genres" {
        return None;
    }
    let params = browse.get("params").and_then(primitive_content);
    Some((browse_id, params))
}

pub fn parse_home_feed(root: &Value) -> HomeFeed {
    let mut section_shelves: Vec<&Map<String, Value>> = Vec::new();
    for renderer in find_objects(root, "sectionListRenderer")
        .into_iter()
        .chain(find_objects(root, "sectionListContinuation"))
    {
        if let Some(arr) = renderer.get("contents").and_then(|c| c.as_array()) {
            for content in arr {
                let Some(obj) = content.as_object() else {
                    continue;
                };
                if let Some(carousel) = obj
                    .get("musicCarouselShelfRenderer")
                    .or_else(|| obj.get("musicImmersiveCarouselShelfRenderer"))
                    .and_then(|v| v.as_object())
                {
                    section_shelves.push(carousel);
                }
            }
        }
    }

    let shelves_raw = if !section_shelves.is_empty() {
        section_shelves
    } else {
        let mut fallback = find_objects(root, "musicCarouselShelfRenderer");
        fallback.extend(find_objects(root, "musicImmersiveCarouselShelfRenderer"));
        fallback
    };
    let shelves: Vec<HomeShelf> = shelves_raw.into_iter().filter_map(home_shelf_of).collect();

    let continuation = find_objects(root, "sectionListRenderer")
        .into_iter()
        .chain(find_objects(root, "sectionListContinuation"))
        .next()
        .and_then(|s| s.get("continuations"))
        .and_then(|c| {
            find_objects(c, "nextContinuationData")
                .into_iter()
                .find_map(|d| find_string_in_obj(d, "continuation"))
        });

    let mut seen_params = HashSet::new();
    let mut chips = Vec::new();
    for chip in find_objects(root, "chipCloudChipRenderer") {
        let Some(title) = find_string_in_obj(chip, "text") else {
            continue;
        };
        let Some(params) = find_string_in_obj(chip, "params") else {
            continue;
        };
        if seen_params.insert(params.clone()) {
            chips.push(HomeChip { title, params });
        }
    }

    HomeFeed {
        shelves,
        continuation,
        chips,
    }
}

pub fn top_result_from_card(card: &Map<String, Value>) -> Option<SearchTopResult> {
    let title_run = card
        .get("title")
        .and_then(|t| t.as_object())
        .and_then(|t| t.get("runs"))
        .and_then(|r| r.as_array())
        .and_then(|a| a.first())
        .and_then(|v| v.as_object())?;
    let title = title_run
        .get("text")
        .and_then(primitive_content)
        .filter(|s| !rl_jvm::is_blank(s))?;
    let navigation = title_run
        .get("navigationEndpoint")
        .and_then(|v| v.as_object())?;

    let subtitle_joined = card
        .get("subtitle")
        .and_then(|s| s.as_object())
        .and_then(|s| s.get("runs"))
        .and_then(|r| r.as_array())
        .map(|runs| {
            runs.iter()
                .filter_map(|it| {
                    it.as_object()
                        .and_then(|o| o.get("text"))
                        .and_then(primitive_content)
                })
                .collect::<Vec<_>>()
                .join("")
        })
        .unwrap_or_default();
    let subtitle = rl_jvm::trim(&subtitle_joined).to_string();
    let subtitle_parts: Vec<&str> = top_result_split_re()
        .split(&subtitle)
        .map(rl_jvm::trim)
        .filter(|s| !rl_jvm::is_blank(s))
        .collect();
    let artwork = card.get("thumbnail").and_then(best_artwork_url_in_value);

    if let Some(watch) = navigation.get("watchEndpoint").and_then(|v| v.as_object()) {
        let video_id = watch.get("videoId").and_then(primitive_content)?;
        let media_type = subtitle_parts.first().copied().unwrap_or("");
        let details: &[&str] = if subtitle_parts.len() > 1 {
            &subtitle_parts[1..]
        } else {
            &[]
        };
        let artist_raw = details
            .iter()
            .copied()
            .find(|s| !looks_like_duration_or_stats(s))
            .unwrap_or("");
        let artist = if rl_jvm::is_blank(artist_raw) {
            UNKNOWN_ARTIST.to_string()
        } else {
            artist_raw.to_string()
        };
        let album = if media_type.eq_ignore_ascii_case("Song") && details.len() > 1 {
            details[1..]
                .iter()
                .copied()
                .find(|s| !looks_like_duration_or_stats(s))
                .unwrap_or("")
                .to_string()
        } else {
            String::new()
        };
        let duration_ms = details
            .iter()
            .rev()
            .find(|s| duration_full_re().is_match(s))
            .map(|s| to_duration_ms(s))
            .filter(|&d| d > 0)
            .unwrap_or(0);
        let mut music_video_type = find_string_in_obj(watch, "musicVideoType")
            .or_else(|| find_string_in_obj(card, "musicVideoType"));
        if music_video_type.is_none() && media_type.eq_ignore_ascii_case("Video") {
            music_video_type = Some("MUSIC_VIDEO_TYPE_UGC".to_string());
        }
        let explicit = card
            .iter()
            .filter(|(k, _)| k.as_str() != "contents")
            .any(|(_, v)| value_contains_str(v, "MUSIC_EXPLICIT_BADGE"));
        let is_official = music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV");
        let track = Track {
            id: video_id,
            title,
            artist,
            album,
            streams: String::new(),
            artwork_url: Some(artwork.unwrap_or_else(|| DEFAULT_ARTWORK_URL.to_string())),
            duration_ms,
            explicit,
            music_video_type,
            is_official,
            local_path: None,
        };
        let kind = if media_type.eq_ignore_ascii_case("Video") {
            "Video".to_string()
        } else {
            "Song".to_string()
        };
        return Some(SearchTopResult {
            kind,
            track: Some(track),
            item: None,
        });
    }

    let browse = navigation
        .get("browseEndpoint")
        .and_then(|v| v.as_object())?;
    let browse_id = browse.get("browseId").and_then(primitive_content)?;
    let page_type = find_string_in_obj(browse, "pageType");
    let kind = catalog_kind_for(Some(&browse_id), page_type.as_deref(), String::new);
    if !matches!(kind.as_str(), "Artist" | "Album" | "Playlist") {
        return None;
    }
    Some(SearchTopResult {
        kind,
        track: None,
        item: Some(CatalogItem {
            browse_id,
            title,
            subtitle,
            artwork_url: artwork,
        }),
    })
}

pub fn is_song_item(item: &Map<String, Value>) -> bool {
    let navigation = item.get("navigationEndpoint").and_then(|v| v.as_object());
    let is_card = item.get("title").is_some()
        && item.get("subtitle").is_some()
        && item.get("flexColumns").is_none();
    if is_card && let Some(nav) = navigation {
        if nav.get("browseEndpoint").is_some() {
            return false;
        }
        if nav.get("watchEndpoint").is_some() {
            return true;
        }
    }
    find_string_in_obj(item, "videoId").is_some()
}

pub fn is_album_browse_id(browse_id: &str) -> bool {
    let upper = browse_id.to_uppercase();
    upper.starts_with("MPRE") || upper.starts_with("OLAK5UY_")
}

pub fn catalog_items(root: &Value) -> Vec<CatalogItem> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in find_objects(root, "musicResponsiveListItemRenderer")
        .into_iter()
        .chain(find_objects(root, "musicTwoRowItemRenderer"))
    {
        if is_song_item(item) {
            continue;
        }
        let Some(browse_id) = item
            .get("navigationEndpoint")
            .and_then(|v| find_string(v, "browseId"))
            .or_else(|| item.get("title").and_then(|v| find_string(v, "browseId")))
            .or_else(|| {
                find_objects_in_obj(item, "flexColumns")
                    .into_iter()
                    .next()
                    .and_then(|c| find_string_in_obj(c, "browseId"))
            })
            .or_else(|| find_string_in_obj(item, "browseId"))
        else {
            continue;
        };
        let Some(title) = flex_text(item, 0)
            .or_else(|| item.get("title").and_then(|v| find_string(v, "text")))
            .or_else(|| find_string_in_obj(item, "text"))
        else {
            continue;
        };
        let subtitle = flex_text(item, 1)
            .unwrap_or_else(|| item.get("subtitle").map(all_run_text).unwrap_or_default());
        let artwork_url = best_artwork_url(item);
        let cat = CatalogItem {
            browse_id,
            title,
            subtitle,
            artwork_url,
        };
        let keep = starts_with_ci(&cat.subtitle, "Artist")
            || starts_with_ci(&cat.subtitle, "Album")
            || starts_with_ci(&cat.subtitle, "Single")
            || contains_ci(&cat.subtitle, "Playlist")
            || cat.browse_id.starts_with("UC")
            || is_album_browse_id(&cat.browse_id)
            || cat.browse_id.starts_with("VL");
        if keep && seen.insert(cat.browse_id.clone()) {
            out.push(cat);
        }
    }
    out
}

pub fn parse_search_offline(root: &Value, query: &str, filter: Option<&str>) -> SearchResults {
    let filters = vec![
        "All".to_string(),
        "Songs".to_string(),
        "Videos".to_string(),
        "Albums".to_string(),
        "Artists".to_string(),
        "Playlists".to_string(),
    ];
    let is_all = filter.is_none_or(|f| f.eq_ignore_ascii_case("All"));
    let cat_items = catalog_items(root);

    if is_all {
        let mut summaries: Vec<SearchSummaryShelf> = Vec::new();
        let mut all_items: Vec<Track> = Vec::new();

        for shelf in find_objects(root, "musicCardShelfRenderer") {
            let card_subject = shelf.get("title").map(all_run_text).unwrap_or_default();
            let mut seen_ids = HashSet::new();
            let mut items = Vec::new();
            for row in find_objects_in_obj(shelf, "musicResponsiveListItemRenderer") {
                if let Some(track) = track_from_search_item(row, &card_subject)
                    && seen_ids.insert(track.id.clone())
                {
                    items.push(track);
                }
            }
            if !items.is_empty() {
                all_items.extend(items.iter().cloned());
                summaries.push(SearchSummaryShelf {
                    title: "Top result".to_string(),
                    items,
                });
            }
        }

        for header in find_objects(root, "musicShelfRenderer") {
            let Some(title) = find_string_in_obj(header, "title") else {
                continue;
            };
            let is_video_shelf =
                title.eq_ignore_ascii_case("Videos") || title.eq_ignore_ascii_case("Music videos");
            let items: Vec<Track> = find_objects_in_obj(header, "musicResponsiveListItemRenderer")
                .into_iter()
                .filter_map(|row| {
                    let mut t = track_from_search_item(row, "")?;
                    if is_video_shelf && t.music_video_type.is_none() {
                        t.music_video_type = Some("MUSIC_VIDEO_TYPE_UGC".to_string());
                        t.is_official = false;
                    }
                    Some(t)
                })
                .collect();
            if !items.is_empty() {
                all_items.extend(items.iter().cloned());
                summaries.push(SearchSummaryShelf { title, items });
            }
        }

        let mut known_ids: HashSet<String> = all_items.iter().map(|t| t.id.clone()).collect();
        let mut groups: HashMap<&'static str, Vec<Track>> = HashMap::new();
        for item in find_objects(root, "musicResponsiveListItemRenderer") {
            let Some(mut track) = track_from_search_item(item, "") else {
                continue;
            };
            if !known_ids.insert(track.id.clone()) {
                continue;
            }
            let flex1 = flex_text(item, 1).unwrap_or_default();
            let media_type = rl_jvm::trim(flex1.split('•').next().unwrap_or(""));
            let group_title = if media_type.eq_ignore_ascii_case("Song") {
                "Songs"
            } else if media_type.eq_ignore_ascii_case("Video") {
                if track.music_video_type.is_none() {
                    track.music_video_type = Some("MUSIC_VIDEO_TYPE_UGC".to_string());
                    track.is_official = false;
                }
                "Videos"
            } else if media_type.eq_ignore_ascii_case("Episode") {
                "Episodes"
            } else {
                "Other results"
            };
            groups.entry(group_title).or_default().push(track.clone());
            all_items.push(track);
        }

        for group_title in ["Songs", "Videos", "Episodes", "Other results"] {
            if let Some(items) = groups.remove(group_title)
                && !items.is_empty()
            {
                summaries.push(SearchSummaryShelf {
                    title: group_title.to_string(),
                    items,
                });
            }
        }

        let official_summaries = summaries
            .into_iter()
            .map(|shelf| {
                if shelf.title.eq_ignore_ascii_case("Songs")
                    || shelf.title.eq_ignore_ascii_case("Top result")
                {
                    SearchSummaryShelf {
                        title: shelf.title,
                        items: prefer_official(shelf.items),
                    }
                } else {
                    shelf
                }
            })
            .collect();

        let mut seen_tracks = HashSet::new();
        let dedup_tracks: Vec<Track> = all_items
            .into_iter()
            .filter(|t| seen_tracks.insert(t.id.clone()))
            .collect();

        let albums = sorted_by_exact_title(
            cat_items
                .iter()
                .filter(|c| {
                    starts_with_ci(&c.subtitle, "Album") && is_album_browse_id(&c.browse_id)
                })
                .cloned()
                .collect(),
            query,
        );
        let artists = sorted_by_exact_title(
            cat_items
                .iter()
                .filter(|c| starts_with_ci(&c.subtitle, "Artist") || c.browse_id.starts_with("UC"))
                .cloned()
                .collect(),
            query,
        );
        let playlists = cat_items
            .into_iter()
            .filter(|c| contains_ci(&c.subtitle, "Playlist"))
            .collect();

        SearchResults {
            tracks: prefer_official(dedup_tracks),
            albums,
            artists,
            playlists,
            summaries: official_summaries,
            filters,
            top_result: None,
        }
    } else {
        let is_songs_filter = filter.is_some_and(|f| f.eq_ignore_ascii_case("Songs"));
        let is_videos_filter = filter.is_some_and(|f| f.eq_ignore_ascii_case("Videos"));
        let mut seen_ids = HashSet::new();
        let mut tracks = Vec::new();
        for item in find_objects(root, "musicResponsiveListItemRenderer") {
            if let Some(mut track) = track_from_search_item(item, "") {
                if is_songs_filter && track.music_video_type.is_none() && !track.is_official {
                    track.music_video_type = Some("MUSIC_VIDEO_TYPE_ATV".to_string());
                    track.is_official = true;
                } else if is_videos_filter && track.music_video_type.is_none() {
                    track.music_video_type = Some("MUSIC_VIDEO_TYPE_UGC".to_string());
                    track.is_official = false;
                }
                if seen_ids.insert(track.id.clone()) {
                    tracks.push(track);
                }
            }
        }
        let albums = cat_items
            .iter()
            .filter(|c| starts_with_ci(&c.subtitle, "Album") && is_album_browse_id(&c.browse_id))
            .cloned()
            .collect();
        let artists = cat_items
            .iter()
            .filter(|c| {
                starts_with_ci(&c.subtitle, "Artist")
                    || (c.browse_id.starts_with("UC") && !is_album_browse_id(&c.browse_id))
            })
            .cloned()
            .collect();
        let playlists = cat_items
            .into_iter()
            .filter(|c| contains_ci(&c.subtitle, "Playlist"))
            .collect();

        SearchResults {
            tracks,
            albums,
            artists,
            playlists,
            summaries: Vec::new(),
            filters,
            top_result: None,
        }
    }
}

pub fn parse_catalog_page_offline(root: &Value, kind: &str) -> CatalogPageData {
    let is_album = kind.eq_ignore_ascii_case("Album");
    let is_playlist = kind.eq_ignore_ascii_case("Playlist");
    let is_artist = kind.eq_ignore_ascii_case("Artist");
    let is_shelf = kind.eq_ignore_ascii_case("Shelf");
    let is_browse = kind.eq_ignore_ascii_case("Browse");

    let empty_map = Map::new();
    let track_root: &Map<String, Value> = if is_album {
        find_objects(root, "musicShelfRenderer").into_iter().next()
    } else if is_playlist {
        find_objects(root, "musicPlaylistShelfRenderer")
            .into_iter()
            .next()
    } else {
        find_objects(root, "musicShelfRenderer")
            .into_iter()
            .find(|s| !find_objects_in_obj(s, "musicResponsiveListItemRenderer").is_empty())
    }
    .unwrap_or_else(|| root.as_object().unwrap_or(&empty_map));

    let mut first_tracks: Vec<Track> =
        find_objects_in_obj(track_root, "musicResponsiveListItemRenderer")
            .into_iter()
            .filter_map(|row| track_from_search_item(row, ""))
            .collect();
    if is_shelf {
        first_tracks.extend(
            find_objects(root, "musicTwoRowItemRenderer")
                .into_iter()
                .filter_map(track_from_two_row),
        );
    }

    let mut seen_track_ids = HashSet::new();
    let tracks: Vec<Track> = first_tracks
        .into_iter()
        .filter(|t| seen_track_ids.insert(t.id.clone()))
        .collect();
    let mut catalogs = catalog_items(root);
    let mut shelves: Vec<CatalogShelf> = Vec::new();

    if is_artist {
        let section_contents: Option<Vec<&Map<String, Value>>> =
            find_objects(root, "sectionListRenderer")
                .into_iter()
                .next()
                .and_then(|s| s.get("contents"))
                .and_then(|c| c.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item.as_object())
                        .filter_map(|obj| {
                            obj.get("musicShelfRenderer")
                                .or_else(|| obj.get("musicCarouselShelfRenderer"))
                                .and_then(|v| v.as_object())
                        })
                        .collect()
                });

        let contents = section_contents.unwrap_or_else(|| {
            let mut merged = find_objects(root, "musicShelfRenderer");
            merged.extend(find_objects(root, "musicCarouselShelfRenderer"));
            merged
        });

        for shelf_renderer in contents {
            let Some(title) =
                find_objects_in_obj(shelf_renderer, "musicCarouselShelfBasicHeaderRenderer")
                    .into_iter()
                    .next()
                    .and_then(|h| find_string_in_obj(h, "text"))
                    .or_else(|| {
                        shelf_renderer
                            .get("title")
                            .and_then(|v| find_string(v, "text"))
                    })
                    .or_else(|| {
                        shelf_renderer
                            .get("header")
                            .and_then(|v| find_string(v, "text"))
                    })
            else {
                continue;
            };

            let button = find_objects_in_obj(shelf_renderer, "moreContentButton")
                .into_iter()
                .next()
                .or_else(|| {
                    find_objects_in_obj(shelf_renderer, "bottomEndpoint")
                        .into_iter()
                        .next()
                });
            let browse_id = button.and_then(|b| find_string_in_obj(b, "browseId"));
            let params = button.and_then(|b| find_string_in_obj(b, "params"));

            let mut items: Vec<CatalogShelfItem> = Vec::new();
            for row in find_objects_in_obj(shelf_renderer, "musicResponsiveListItemRenderer") {
                if let Some(t) = track_from_search_item(row, "") {
                    items.push(CatalogShelfItem::Track(t));
                }
            }
            for card in find_objects_in_obj(shelf_renderer, "musicTwoRowItemRenderer") {
                let Some(c_browse_id) = card
                    .get("navigationEndpoint")
                    .and_then(|v| find_string(v, "browseId"))
                    .or_else(|| card.get("title").and_then(|v| find_string(v, "browseId")))
                    .or_else(|| {
                        find_objects_in_obj(card, "flexColumns")
                            .into_iter()
                            .next()
                            .and_then(|c| find_string_in_obj(c, "browseId"))
                    })
                    .or_else(|| find_string_in_obj(card, "browseId"))
                else {
                    continue;
                };
                let Some(c_title) = flex_text(card, 0)
                    .or_else(|| card.get("title").and_then(|v| find_string(v, "text")))
                    .or_else(|| find_string_in_obj(card, "text"))
                else {
                    continue;
                };
                let c_subtitle = flex_text(card, 1)
                    .unwrap_or_else(|| card.get("subtitle").map(all_run_text).unwrap_or_default());
                items.push(CatalogShelfItem::Catalog(CatalogItem {
                    browse_id: c_browse_id,
                    title: c_title,
                    subtitle: c_subtitle,
                    artwork_url: best_artwork_url(card),
                }));
            }

            if !items.is_empty() {
                shelves.push(CatalogShelf {
                    title,
                    items,
                    more_endpoint: browse_id,
                    more_params: params,
                });
            }
        }
    } else if is_browse || is_playlist {
        for grid in find_objects(root, "gridRenderer") {
            for card in find_objects_in_obj(grid, "musicTwoRowItemRenderer") {
                let Some(c_browse_id) = card
                    .get("navigationEndpoint")
                    .and_then(|v| find_string(v, "browseId"))
                    .or_else(|| find_string_in_obj(card, "browseId"))
                else {
                    continue;
                };
                let Some(c_title) = flex_text(card, 0).or_else(|| find_string_in_obj(card, "text"))
                else {
                    continue;
                };
                let c_subtitle = flex_text(card, 1)
                    .unwrap_or_else(|| card.get("subtitle").map(all_run_text).unwrap_or_default());
                catalogs.push(CatalogItem {
                    browse_id: c_browse_id,
                    title: c_title,
                    subtitle: c_subtitle,
                    artwork_url: best_artwork_url(card),
                });
            }
        }
    }

    let header_keys = [
        "musicImmersiveHeaderRenderer",
        "musicVisualHeaderRenderer",
        "musicDetailHeaderRenderer",
        "musicResponsiveHeaderRenderer",
        "musicEditablePlaylistDetailHeaderRenderer",
    ];
    let title = header_keys
        .iter()
        .find_map(|key| {
            find_objects(root, key)
                .into_iter()
                .next()
                .and_then(|h| h.get("title"))
                .map(all_run_text)
                .filter(|s| !rl_jvm::is_blank(s))
        })
        .or_else(|| {
            header_keys[..4].iter().find_map(|key| {
                find_objects(root, key)
                    .into_iter()
                    .next()
                    .and_then(|h| find_string_in_obj(h, "title"))
            })
        })
        .or_else(|| find_string(root, "title"))
        .unwrap_or_else(|| "Unknown ".to_string());

    let header = header_keys[..4]
        .iter()
        .find_map(|key| find_objects(root, key).into_iter().next());

    let page_artwork = header
        .and_then(best_artwork_url)
        .or_else(|| best_artwork_url_in_value(root));

    let header_runs: Vec<&Map<String, Value>> = header
        .and_then(|h| h.get("subtitle"))
        .and_then(|s| s.as_object())
        .and_then(|s| s.get("runs"))
        .and_then(|r| r.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_object()).collect())
        .unwrap_or_default();

    let album_artist = if is_album {
        header
            .and_then(|h| h.get("straplineTextOne"))
            .map(all_run_text)
            .map(|s| rl_jvm::trim(&s).to_string())
            .unwrap_or_default()
    } else {
        String::new()
    };

    let subtitle_joined = header
        .and_then(|h| h.get("subtitle"))
        .map(all_run_text)
        .unwrap_or_default();
    let subtitle_parts: Vec<&str> = subtitle_split_re()
        .split(&subtitle_joined)
        .map(rl_jvm::trim)
        .filter(|s| !rl_jvm::is_blank(s))
        .collect();

    let album_year = if is_album {
        subtitle_parts
            .iter()
            .rev()
            .find(|s| four_digits_re().is_match(s))
            .copied()
            .unwrap_or("")
            .to_string()
    } else {
        String::new()
    };

    let page_artist = if !rl_jvm::is_blank(&album_artist) {
        album_artist
    } else {
        let cand = header_runs
            .iter()
            .find(|r| r.contains_key("navigationEndpoint"))
            .and_then(|r| r.get("text"))
            .and_then(primitive_content)
            .or_else(|| subtitle_parts.get(1).map(|s| (*s).to_string()))
            .unwrap_or_default();
        if is_album && is_not_album_artist_text(&cand) {
            String::new()
        } else {
            cand
        }
    };

    let album_row_durations: HashMap<String, i64> = if is_album {
        find_objects_in_obj(track_root, "musicResponsiveListItemRenderer")
            .into_iter()
            .filter_map(|row| {
                let id = find_string_in_obj(row, "videoId")?;
                let length = find_objects_in_obj(row, "fixedColumns")
                    .into_iter()
                    .find_map(|col| {
                        let txt = all_run_text_obj(col);
                        if duration_full_re().is_match(&txt) {
                            let ms = to_duration_ms(&txt);
                            (ms > 0).then_some(ms)
                        } else {
                            None
                        }
                    })?;
                Some((id, length))
            })
            .collect()
    } else {
        HashMap::new()
    };

    let hydrated_tracks: Vec<Track> = tracks
        .into_iter()
        .map(|track| {
            let duration_ms = if track.duration_ms > 0 {
                track.duration_ms
            } else {
                album_row_durations.get(&track.id).copied().unwrap_or(0)
            };
            let artist =
                if !is_placeholder_artist(&track.artist) && !rl_jvm::is_blank(&track.artist) {
                    track.artist
                } else if !rl_jvm::is_blank(&page_artist) {
                    page_artist.clone()
                } else {
                    UNKNOWN_ARTIST.to_string()
                };
            let album = if !rl_jvm::is_blank(&track.album) {
                track.album
            } else if is_album {
                title.clone()
            } else {
                String::new()
            };
            let artwork_url = track
                .artwork_url
                .filter(|u| !rl_jvm::is_blank(u) && !u.contains("avatar_single_500"))
                .unwrap_or_else(|| page_artwork.clone().unwrap_or_default());
            Track {
                duration_ms,
                artist,
                album,
                artwork_url: Some(artwork_url),
                ..track
            }
        })
        .collect();

    let subtitle = header
        .and_then(|h| {
            find_string_in_obj(h, "subtitle")
                .filter(|s| !s.is_empty())
                .or_else(|| h.get("secondSubtitle").map(all_run_text))
        })
        .unwrap_or_default();

    let description = header
        .and_then(|h| h.get("description"))
        .and_then(|d| {
            d.as_object()
                .and_then(|obj| obj.get("musicDescriptionShelfRenderer"))
                .and_then(|s| s.as_object())
                .and_then(|s| find_string_in_obj(s, "description"))
                .or_else(|| find_string(d, "description"))
        })
        .unwrap_or_default();

    let albums = if is_album {
        catalogs
            .into_iter()
            .filter(|c| {
                starts_with_ci(&c.subtitle, "Album") || starts_with_ci(&c.subtitle, "Single")
            })
            .collect()
    } else {
        catalogs
    };

    CatalogPageData {
        title,
        subtitle,
        description,
        artwork_url: page_artwork,
        tracks: hydrated_tracks,
        albums,
        shelves,
        artist: if is_album { page_artist } else { String::new() },
        year: album_year,
    }
}

pub fn counterpart_from_wrapper(
    wrapper: &Map<String, Value>,
    video_id: &str,
) -> Option<TrackCounterpart> {
    let primary = wrapper.get("primaryRenderer").and_then(|v| {
        find_objects(v, "playlistPanelVideoRenderer")
            .into_iter()
            .next()
    })?;
    let entry = wrapper
        .get("counterpart")
        .and_then(|v| v.as_array())
        .and_then(|a| a.first())
        .and_then(|v| v.as_object())?;
    let other = entry.get("counterpartRenderer").and_then(|v| {
        find_objects(v, "playlistPanelVideoRenderer")
            .into_iter()
            .next()
    })?;

    let primary_id = find_string_in_obj(primary, "videoId");
    let other_id = find_string_in_obj(other, "videoId");
    let (mine, theirs, flipped) = if primary_id.as_deref() == Some(video_id) {
        (primary, other, false)
    } else if other_id.as_deref() == Some(video_id) {
        (other, primary, true)
    } else {
        return None;
    };

    let my_type = find_string_in_obj(mine, "musicVideoType");
    let mut track = track_from_playlist_panel_item(theirs)?;
    if track.music_video_type.is_none() {
        if my_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV") {
            track.music_video_type = Some("MUSIC_VIDEO_TYPE_OMV".to_string());
            track.is_official = false;
        } else {
            track.music_video_type = Some("MUSIC_VIDEO_TYPE_ATV".to_string());
            track.is_official = true;
        }
    }
    if track.id == video_id {
        return None;
    }

    fn millis(obj: &Map<String, Value>, words: &[&str]) -> Option<i64> {
        for (key, val) in obj {
            let lower = key.to_lowercase();
            if words.iter().all(|w| lower.contains(w)) {
                return primitive_content(val).and_then(|s| s.parse::<i64>().ok());
            }
        }
        None
    }

    let segments = entry
        .get("segmentMap")
        .map(|sm| find_objects(sm, "segment"))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|seg| {
            let primary_start = millis(seg, &["primary", "start"])?;
            let counterpart_start = millis(seg, &["counterpart", "start"])?;
            let duration = millis(seg, &["duration"])?;
            Some(if flipped {
                CounterpartSegment {
                    from_start_ms: counterpart_start,
                    to_start_ms: primary_start,
                    duration_ms: duration,
                }
            } else {
                CounterpartSegment {
                    from_start_ms: primary_start,
                    to_start_ms: counterpart_start,
                    duration_ms: duration,
                }
            })
        })
        .collect();

    Some(TrackCounterpart { track, segments })
}

/// Inspects a `/youtubei/v1/next` payload for `video_id`'s `playlistPanelVideoRenderer` to
/// recover its authoritative `musicVideoType`, or infer `MUSIC_VIDEO_TYPE_UGC` when only a
/// widescreen `i.ytimg.com` thumbnail is present.
pub fn detect_track_music_video_type_in_next(root: &Value, video_id: &str) -> Option<String> {
    if rl_jvm::is_blank(video_id) {
        return None;
    }
    let mut has_widescreen_ytimg = false;
    for renderer in find_objects(root, "playlistPanelVideoRenderer") {
        if find_string_in_obj(renderer, "videoId").as_deref() != Some(video_id) {
            continue;
        }
        if let Some(mvt) = find_string_in_obj(renderer, "musicVideoType")
            && !rl_jvm::is_blank(&mvt)
        {
            return Some(mvt);
        }
        if let Some(thumb) = renderer.get("thumbnail") {
            for arr in find_arrays(thumb, "thumbnails") {
                for entry in arr {
                    let Some(obj) = entry.as_object() else {
                        continue;
                    };
                    let url = obj
                        .get("url")
                        .and_then(primitive_content)
                        .unwrap_or_default();
                    let w = obj.get("width").and_then(Value::as_u64).unwrap_or(0);
                    let h = obj.get("height").and_then(Value::as_u64).unwrap_or(0);
                    if w > 0
                        && h > 0
                        && w.saturating_mul(10) > h.saturating_mul(11)
                        && url.contains("i.ytimg.com")
                    {
                        has_widescreen_ytimg = true;
                    }
                }
            }
        }
    }
    has_widescreen_ytimg.then(|| "MUSIC_VIDEO_TYPE_UGC".to_string())
}

/// Extracts items from an expanded shelf/grid/playlist browse response (used by Home shelf expansion).
pub fn parse_home_shelf_items(root: &Value) -> Vec<HomeItem> {
    let mut items = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for container in find_objects(root, "gridRenderer")
        .into_iter()
        .chain(find_objects(root, "musicPlaylistShelfRenderer"))
        .chain(find_objects(root, "musicShelfRenderer"))
        .chain(find_objects(root, "musicCarouselShelfRenderer"))
    {
        for card in find_objects_in_obj(container, "musicTwoRowItemRenderer") {
            if let Some(item) = home_item_from_two_row(card) {
                let key = item.track.as_ref().map_or_else(
                    || {
                        format!(
                            "{}|{}|{}",
                            item.browse_id.as_deref().unwrap_or(""),
                            item.title,
                            item.subtitle
                        )
                    },
                    |t| t.id.clone(),
                );
                if seen.insert(key) {
                    items.push(item);
                }
            }
        }
        for row in find_objects_in_obj(container, "musicResponsiveListItemRenderer") {
            if let Some(item) = home_item_from_responsive(row) {
                let key = item.track.as_ref().map_or_else(
                    || {
                        format!(
                            "{}|{}|{}",
                            item.browse_id.as_deref().unwrap_or(""),
                            item.title,
                            item.subtitle
                        )
                    },
                    |t| t.id.clone(),
                );
                if seen.insert(key) {
                    items.push(item);
                }
            }
        }
    }
    if items.is_empty() {
        for card in find_objects(root, "musicTwoRowItemRenderer") {
            if let Some(item) = home_item_from_two_row(card) {
                let key = item.track.as_ref().map_or_else(
                    || format!("{}|{}", item.browse_id.as_deref().unwrap_or(""), item.title),
                    |t| t.id.clone(),
                );
                if seen.insert(key) {
                    items.push(item);
                }
            }
        }
        for row in find_objects(root, "musicResponsiveListItemRenderer") {
            if let Some(item) = home_item_from_responsive(row) {
                let key = item.track.as_ref().map_or_else(
                    || format!("{}|{}", item.browse_id.as_deref().unwrap_or(""), item.title),
                    |t| t.id.clone(),
                );
                if seen.insert(key) {
                    items.push(item);
                }
            }
        }
    }
    items
}

/// Extracts the next continuation token from a shelf/grid/sectionList response.
pub fn extract_next_continuation(root: &Value) -> Option<String> {
    find_objects(root, "nextContinuationData")
        .into_iter()
        .find_map(|d| find_string_in_obj(d, "continuation"))
        .or_else(|| {
            find_objects(root, "continuationCommand")
                .into_iter()
                .find_map(|d| find_string_in_obj(d, "token"))
        })
}

fn extract_shelf_title_and_more(
    shelf_renderer: &Map<String, Value>,
) -> Option<(String, Option<String>, Option<String>)> {
    let basic_header = find_objects_in_obj(shelf_renderer, "musicCarouselShelfBasicHeaderRenderer")
        .into_iter()
        .next();
    let title = basic_header
        .and_then(|h| h.get("title").map(all_run_text))
        .filter(|s| !rl_jvm::is_blank(s))
        .or_else(|| basic_header.and_then(|h| find_string_in_obj(h, "text")))
        .or_else(|| {
            shelf_renderer
                .get("title")
                .map(all_run_text)
                .filter(|s| !rl_jvm::is_blank(s))
        })
        .or_else(|| {
            shelf_renderer
                .get("title")
                .and_then(|v| find_string(v, "text"))
        })
        .or_else(|| {
            shelf_renderer
                .get("header")
                .and_then(|v| find_string(v, "text"))
        })?;

    let button = find_objects_in_obj(shelf_renderer, "moreContentButton")
        .into_iter()
        .next()
        .or_else(|| {
            find_objects_in_obj(shelf_renderer, "bottomEndpoint")
                .into_iter()
                .next()
        });
    let mut browse_id = button.and_then(|b| find_string_in_obj(b, "browseId"));
    let mut params = button.and_then(|b| find_string_in_obj(b, "params"));

    if browse_id.is_none() {
        let title_sources = [
            basic_header.and_then(|h| h.get("title")),
            shelf_renderer.get("title"),
            shelf_renderer.get("header"),
        ];
        for src in title_sources.into_iter().flatten() {
            for ep in find_objects(src, "browseEndpoint") {
                if let Some(bid) = find_string_in_obj(ep, "browseId") {
                    browse_id = Some(bid);
                    params = find_string_in_obj(ep, "params");
                    break;
                }
            }
            if browse_id.is_some() {
                break;
            }
        }
    }

    Some((title, browse_id, params))
}

fn catalog_card_from_two_row(card: &Map<String, Value>) -> Option<CatalogItem> {
    let browse_id = card
        .get("navigationEndpoint")
        .and_then(|v| find_string(v, "browseId"))
        .or_else(|| card.get("title").and_then(|v| find_string(v, "browseId")))
        .or_else(|| {
            find_objects_in_obj(card, "flexColumns")
                .into_iter()
                .next()
                .and_then(|c| find_string_in_obj(c, "browseId"))
        })
        .or_else(|| find_string_in_obj(card, "browseId"))?;
    let title = flex_text(card, 0)
        .or_else(|| card.get("title").and_then(|v| find_string(v, "text")))
        .or_else(|| find_string_in_obj(card, "text"))?;
    let subtitle = flex_text(card, 1)
        .unwrap_or_else(|| card.get("subtitle").map(all_run_text).unwrap_or_default());
    Some(CatalogItem {
        browse_id,
        title,
        subtitle,
        artwork_url: best_artwork_url(card),
    })
}

/// Rebuilds artist page shelves in exact `sectionListRenderer.contents` order with `title.runs`
/// endpoints and inline video `musicTwoRowItemRenderer` items preserved, without altering
/// `parse_catalog_page_offline` outputs.
pub fn augment_artist_video_shelves(root: &Value, page: &mut CatalogPageData) {
    let containers: Vec<&Map<String, Value>> = find_objects(root, "sectionListRenderer")
        .into_iter()
        .next()
        .and_then(|s| s.get("contents"))
        .and_then(|c| c.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_object())
                .filter_map(|obj| {
                    obj.get("musicShelfRenderer")
                        .or_else(|| obj.get("musicCarouselShelfRenderer"))
                        .and_then(|v| v.as_object())
                })
                .collect()
        })
        .filter(|v: &Vec<&Map<String, Value>>| !v.is_empty())
        .unwrap_or_else(|| {
            let mut merged = find_objects(root, "musicShelfRenderer");
            merged.extend(find_objects(root, "musicCarouselShelfRenderer"));
            merged
        });

    let mut rebuilt: Vec<CatalogShelf> = Vec::new();
    for shelf_renderer in containers {
        let Some((title, more_endpoint, more_params)) =
            extract_shelf_title_and_more(shelf_renderer)
        else {
            continue;
        };

        let mut items: Vec<CatalogShelfItem> = Vec::new();
        let mut seen_keys: HashSet<String> = HashSet::new();

        let push_row = |row: &Map<String, Value>,
                        items: &mut Vec<CatalogShelfItem>,
                        seen_keys: &mut HashSet<String>| {
            if let Some(t) = track_from_search_item(row, "")
                && seen_keys.insert(format!("t:{}", t.id))
            {
                items.push(CatalogShelfItem::Track(t));
            }
        };
        let push_card = |card: &Map<String, Value>,
                         items: &mut Vec<CatalogShelfItem>,
                         seen_keys: &mut HashSet<String>| {
            let has_browse = card
                .get("navigationEndpoint")
                .and_then(|v| find_string(v, "browseId"))
                .is_some();
            if !has_browse && let Some(tr) = track_from_two_row(card) {
                if seen_keys.insert(format!("t:{}", tr.id)) {
                    items.push(CatalogShelfItem::Track(tr));
                }
                return;
            }
            if let Some(cat) = catalog_card_from_two_row(card) {
                if seen_keys.insert(format!("c:{}", cat.browse_id)) {
                    items.push(CatalogShelfItem::Catalog(cat));
                }
            } else if let Some(tr) = track_from_two_row(card)
                && seen_keys.insert(format!("t:{}", tr.id))
            {
                items.push(CatalogShelfItem::Track(tr));
            }
        };

        if let Some(contents) = shelf_renderer.get("contents").and_then(|c| c.as_array()) {
            for entry in contents {
                let Some(obj) = entry.as_object() else {
                    continue;
                };
                if let Some(row) = obj
                    .get("musicResponsiveListItemRenderer")
                    .and_then(|v| v.as_object())
                {
                    push_row(row, &mut items, &mut seen_keys);
                } else if let Some(card) = obj
                    .get("musicTwoRowItemRenderer")
                    .and_then(|v| v.as_object())
                {
                    push_card(card, &mut items, &mut seen_keys);
                } else {
                    for row in find_objects_in_obj(obj, "musicResponsiveListItemRenderer") {
                        push_row(row, &mut items, &mut seen_keys);
                    }
                    for card in find_objects_in_obj(obj, "musicTwoRowItemRenderer") {
                        push_card(card, &mut items, &mut seen_keys);
                    }
                }
            }
        }
        if items.is_empty() {
            for row in find_objects_in_obj(shelf_renderer, "musicResponsiveListItemRenderer") {
                push_row(row, &mut items, &mut seen_keys);
            }
            for card in find_objects_in_obj(shelf_renderer, "musicTwoRowItemRenderer") {
                push_card(card, &mut items, &mut seen_keys);
            }
        }

        if !items.is_empty() {
            rebuilt.push(CatalogShelf {
                title,
                items,
                more_endpoint,
                more_params,
            });
        }
    }

    if !rebuilt.is_empty() {
        page.shelves = rebuilt;
        if page.tracks.is_empty() {
            for shelf in &page.shelves {
                let low = shelf.title.trim().to_lowercase();
                if low == "top songs" || low == "lagu teratas" {
                    page.tracks = shelf
                        .items
                        .iter()
                        .filter_map(|it| match it {
                            CatalogShelfItem::Track(t) => Some(t.clone()),
                            CatalogShelfItem::Catalog(_) => None,
                        })
                        .collect();
                    break;
                }
            }
        }
    }
}

/// Fills empty playlist tracks from `musicShelfRenderer`, `musicPlaylistShelfRenderer`,
/// or `playlistVideoRenderer` when standard parsing yields no rows.
pub fn augment_playlist_tracks(root: &Value, page: &mut CatalogPageData) {
    if !page.tracks.is_empty() {
        return;
    }
    let mut seen = HashSet::new();
    for shelf_key in ["musicPlaylistShelfRenderer", "musicShelfRenderer"] {
        for shelf in find_objects(root, shelf_key) {
            for row in find_objects_in_obj(shelf, "musicResponsiveListItemRenderer") {
                if let Some(t) = track_from_search_item(row, "")
                    && seen.insert(t.id.clone())
                {
                    page.tracks.push(t);
                }
            }
        }
    }
    if page.tracks.is_empty() {
        for row in find_objects(root, "musicResponsiveListItemRenderer") {
            if let Some(t) = track_from_search_item(row, "")
                && seen.insert(t.id.clone())
            {
                page.tracks.push(t);
            }
        }
    }
    if page.tracks.is_empty() {
        for row in find_objects(root, "playlistVideoRenderer") {
            if let Some(mut t) = track_from_playlist_panel_item(row) {
                if t.duration_ms <= 0
                    && let Some(sec_str) = row.get("lengthSeconds").and_then(|v| v.as_str())
                    && let Ok(secs) = sec_str.trim().parse::<i64>()
                {
                    t.duration_ms = secs.saturating_mul(1000);
                }
                if seen.insert(t.id.clone()) {
                    page.tracks.push(t);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_filter_preserves_artist_names_like_coldplay_and_maroon_5() {
        assert!(!looks_like_duration_or_stats("Coldplay"));
        assert!(!looks_like_duration_or_stats("Maroon 5"));
        assert!(!looks_like_duration_or_stats("Novo Amor"));
        assert!(looks_like_duration_or_stats("3:42"));
        assert!(looks_like_duration_or_stats("14M plays"));
        assert!(looks_like_duration_or_stats("Nov 3, 2025"));
    }

    #[test]
    fn home_feed_parses_cards_events_and_chips() {
        let json: Value = serde_json::from_str(
            r#"{
                "contents": { "sectionListRenderer": {
                    "contents": [
                        { "musicCarouselShelfRenderer": {
                            "header": { "musicCarouselShelfBasicHeaderRenderer": { "title": { "runs": [{ "text": "Quick picks" }] } } },
                            "contents": [
                                { "musicTwoRowItemRenderer": {
                                    "title": { "runs": [{ "text": "My Song" }] },
                                    "subtitle": { "runs": [{ "text": "Song • Coldplay" }] },
                                    "navigationEndpoint": { "watchEndpoint": { "videoId": "vid1", "musicVideoType": "MUSIC_VIDEO_TYPE_ATV" } }
                                }},
                                { "musicTwoRowItemRenderer": {
                                    "title": { "runs": [{ "text": "My Album" }] },
                                    "subtitle": { "runs": [{ "text": "Album • Artist" }] },
                                    "navigationEndpoint": { "browseEndpoint": { "browseId": "MPREb_123" } },
                                    "thumbnailOverlay": { "play": { "videoId": "first_track_should_not_make_song" } }
                                }}
                            ]
                        }}
                    ],
                    "continuations": [{ "nextContinuationData": { "continuation": "cont_1" } }]
                }},
                "chips": [{ "chipCloudChipRenderer": { "text": { "runs": [{ "text": "Energize" }] }, "navigationEndpoint": { "browseEndpoint": { "params": "p1" } } } }]
            }"#,
        )
        .expect("INFALLIBLE: test JSON");
        let feed = parse_home_feed(&json);
        assert_eq!(feed.continuation.as_deref(), Some("cont_1"));
        assert_eq!(feed.chips.len(), 1);
        assert_eq!(feed.shelves[0].items.len(), 2);
        assert!(feed.shelves[0].items[0].track.is_some());
        assert!(feed.shelves[0].items[1].track.is_none());
        assert_eq!(feed.shelves[0].items[1].kind.as_deref(), Some("Album"));
    }

    #[test]
    fn counterpart_infers_missing_type_and_flips_segments() {
        let wrapper: Value = serde_json::from_str(
            r#"{
                "primaryRenderer": { "playlistPanelVideoRenderer": {
                    "videoId": "song1",
                    "title": { "runs": [{ "text": "Song" }] },
                    "shortBylineText": { "runs": [{ "text": "Artist" }] },
                    "musicVideoType": "MUSIC_VIDEO_TYPE_ATV"
                }},
                "counterpart": [{
                    "counterpartRenderer": { "playlistPanelVideoRenderer": {
                        "videoId": "vid1",
                        "title": { "runs": [{ "text": "Song (Video)" }] },
                        "shortBylineText": { "runs": [{ "text": "Artist" }] }
                    }},
                    "segmentMap": { "segment": [{ "primaryVideoStartTimeMilliseconds": "1000", "counterpartVideoStartTimeMilliseconds": "5000", "durationMilliseconds": "20000" }] }
                }]
            }"#,
        )
        .expect("INFALLIBLE: test JSON");
        let map = wrapper.as_object().expect("obj");
        let fwd = counterpart_from_wrapper(map, "song1").expect("fwd");
        assert_eq!(fwd.track.id, "vid1");
        assert_eq!(
            fwd.track.music_video_type.as_deref(),
            Some("MUSIC_VIDEO_TYPE_OMV")
        );
        assert_eq!(fwd.segments[0].from_start_ms, 1_000);
        assert_eq!(fwd.segments[0].to_start_ms, 5_000);

        let rev = counterpart_from_wrapper(map, "vid1").expect("rev");
        assert_eq!(rev.track.id, "song1");
        assert_eq!(rev.segments[0].from_start_ms, 5_000);
        assert_eq!(rev.segments[0].to_start_ms, 1_000);
    }

    #[test]
    fn augment_playlist_tracks_supports_shelf_and_playlist_video_renderer() {
        let json: Value = serde_json::from_str(
            r#"{
                "contents": {
                    "twoColumnBrowseResultsRenderer": {
                        "secondaryContents": {
                            "sectionListRenderer": {
                                "contents": [{
                                    "playlistVideoListRenderer": {
                                        "contents": [{
                                            "playlistVideoRenderer": {
                                                "videoId": "pv-1",
                                                "title": { "runs": [{ "text": "Recap Opener" }] },
                                                "shortBylineText": { "runs": [{ "text": "Hindia" }] },
                                                "lengthSeconds": "215"
                                            }
                                        }]
                                    }
                                }]
                            }
                        }
                    }
                }
            }"#,
        )
        .expect("INFALLIBLE: test JSON");
        let mut page = parse_catalog_page_offline(&json, "Playlist");
        assert!(page.tracks.is_empty());
        augment_playlist_tracks(&json, &mut page);
        assert_eq!(page.tracks.len(), 1);
        assert_eq!(page.tracks[0].id, "pv-1");
        assert_eq!(page.tracks[0].title, "Recap Opener");
        assert_eq!(page.tracks[0].artist, "Hindia");
        assert_eq!(page.tracks[0].duration_ms, 215_000);
    }

    #[test]
    fn video_only_detection_covers_two_row_filtered_search_and_next_payloads() {
        let two_row: Value = serde_json::from_str(
            r#"{
                "title": { "runs": [{ "text": "Live Session" }] },
                "subtitle": { "runs": [{ "text": "Video • Band" }] },
                "navigationEndpoint": { "watchEndpoint": { "videoId": "vid_tworow" } }
            }"#,
        )
        .expect("INFALLIBLE: test JSON");
        let t_two = track_from_two_row(two_row.as_object().expect("obj")).expect("track");
        assert!(t_two.has_music_video());
        assert!(!t_two.is_official);

        let two_row_fallback: Value = serde_json::from_str(
            r#"{
                "title": { "runs": [{ "text": "Clip" }] },
                "subtitle": { "runs": [{ "text": "Band" }] },
                "navigationEndpoint": { "watchEndpoint": { "videoId": "vid_omv" } },
                "menu": { "musicVideoType": "MUSIC_VIDEO_TYPE_OMV" }
            }"#,
        )
        .expect("INFALLIBLE: test JSON");
        let t_fb = track_from_two_row(two_row_fallback.as_object().expect("obj")).expect("track");
        assert_eq!(
            t_fb.music_video_type.as_deref(),
            Some("MUSIC_VIDEO_TYPE_OMV")
        );

        let songs_filter_json: Value = serde_json::from_str(
            r#"{
                "contents": { "tabbedSearchResultsRenderer": { "tabs": [{ "tabRenderer": { "content": { "sectionListRenderer": { "contents": [{ "musicShelfRenderer": { "contents": [
                    { "musicResponsiveListItemRenderer": {
                        "flexColumns": [
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Explicit OMV", "navigationEndpoint": { "watchEndpoint": { "videoId": "v_omv", "musicVideoType": "MUSIC_VIDEO_TYPE_OMV" } } }] } } },
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Song • Artist" }] } } }
                        ]
                    }},
                    { "musicResponsiveListItemRenderer": {
                        "flexColumns": [
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Missing Type", "navigationEndpoint": { "watchEndpoint": { "videoId": "v_atv" } } }] } } },
                            { "musicResponsiveListItemFlexColumnRenderer": { "text": { "runs": [{ "text": "Song • Artist" }] } } }
                        ]
                    }}
                ]}}]}}}}]}}
            }"#,
        )
        .expect("INFALLIBLE: test JSON");
        let songs_res = parse_search_offline(&songs_filter_json, "q", Some("Songs"));
        let omv = songs_res.tracks.iter().find(|t| t.id == "v_omv").unwrap();
        assert!(
            omv.has_music_video(),
            "Songs filter must not clobber explicit OMV type"
        );
        let atv = songs_res.tracks.iter().find(|t| t.id == "v_atv").unwrap();
        assert!(atv.is_official);

        let next_json: Value = serde_json::from_str(
            r#"{
                "contents": { "singleColumnMusicWatchNextResultsRenderer": { "tabbedRenderer": { "watchNextTabbedResultsRenderer": { "tabs": [{ "tabRenderer": { "content": { "musicQueueRenderer": { "content": { "playlistPanelRenderer": { "contents": [{
                    "playlistPanelVideoRenderer": {
                        "videoId": "vid_wide",
                        "thumbnail": { "thumbnails": [{ "url": "https://i.ytimg.com/vi/vid_wide/hq720.jpg", "width": 1280, "height": 720 }] }
                    }
                }]}}}}}}]}}}}
            }"#,
        )
        .expect("INFALLIBLE: test JSON");
        assert_eq!(
            detect_track_music_video_type_in_next(&next_json, "vid_wide").as_deref(),
            Some("MUSIC_VIDEO_TYPE_UGC")
        );
    }
}
