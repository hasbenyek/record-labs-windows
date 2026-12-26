//! Playlist migration parsers & exporters (`PlaylistMigration.kt`).

use std::collections::HashSet;
use std::fmt::Write as _;
use std::sync::LazyLock;

use regex::Regex;
use rl_core::models::{Track, is_placeholder_artist};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationTrack {
    pub title: String,
    pub artist: String,
    #[serde(default)]
    pub duration_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationSource {
    pub service: String,
    pub name: String,
    pub tracks: Vec<MigrationTrack>,
    #[serde(default)]
    pub ready: Vec<Track>,
}

fn compile_regex(pattern: &str) -> Regex {
    // INFALLIBLE: constant regex pattern covered by tests.
    Regex::new(pattern).expect("constant regex")
}

static NUMBERED_PREFIX_RE: LazyLock<Regex> =
    LazyLock::new(|| compile_regex(r"^[0-9]+[.)][\t\n\x0B\f\r ]*"));
static DASH_SEP_RE: LazyLock<Regex> =
    LazyLock::new(|| compile_regex(r"[\t\n\x0B\f\r ][-–—][\t\n\x0B\f\r ]"));
static WORD_PARENS_RE: LazyLock<Regex> =
    LazyLock::new(|| compile_regex(r"\((?:feat|ft|with)[^)]*\)|\[(?:feat|ft|with)[^\]]*\]"));
static NON_ALNUM_RE: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"[^\p{L}\p{N}]+"));
static ILLEGAL_FILENAME_RE: LazyLock<Regex> =
    LazyLock::new(|| compile_regex(r#"[\\/:*?"<>|\x00-\x1F\x7F]"#));

/// Identifies the migration service of `input`, or `None` when it is a pasted track list.
pub fn service_of(input: &str) -> Option<&'static str> {
    let text = rl_jvm::trim(input).to_lowercase();
    if text.contains("spotify.com") || text.contains("spotify.link") {
        Some("Spotify")
    } else if text.contains("music.apple.com") || text.contains("itunes.apple.com") {
        Some("Apple Music")
    } else if text.contains("deezer.com")
        || text.contains("deezer.page.link")
        || text.contains("link.deezer.com")
    {
        Some("Deezer")
    } else if text.contains("youtube.com") || text.contains("youtu.be") {
        Some("YouTube")
    } else if text.starts_with("http") {
        Some("Link")
    } else {
        None
    }
}

/// Parses a pasted `"Artist - Title"` / `"Title by Artist"` / plain-title list.
pub fn parse_pasted_list(text: &str) -> Result<MigrationSource, String> {
    let mut tracks = Vec::new();
    for raw_line in rl_jvm::lines(text) {
        let line = rl_jvm::trim(raw_line);
        if rl_jvm::is_blank(line) {
            continue;
        }
        let no_bullet = rl_jvm::trim(line.strip_prefix('•').unwrap_or(line));
        let clean = NUMBERED_PREFIX_RE.replace(no_bullet, "");
        let candidate = if let Some(m) = DASH_SEP_RE.find(&clean) {
            MigrationTrack {
                title: rl_jvm::trim(&clean[m.end()..]).to_string(),
                artist: rl_jvm::trim(&clean[..m.start()]).to_string(),
                duration_ms: 0,
            }
        } else if let Some((title, artist)) = clean.rsplit_once(" by ") {
            MigrationTrack {
                title: rl_jvm::trim(title).to_string(),
                artist: rl_jvm::trim(artist).to_string(),
                duration_ms: 0,
            }
        } else {
            MigrationTrack {
                title: clean.into_owned(),
                artist: String::new(),
                duration_ms: 0,
            }
        };
        if !rl_jvm::is_blank(&candidate.title) {
            tracks.push(candidate);
        }
    }
    if tracks.is_empty() {
        return Err("Paste a playlist link, or a list of songs (one per line).".to_string());
    }
    Ok(MigrationSource {
        service: "List".to_string(),
        name: "Imported playlist".to_string(),
        tracks,
        ready: Vec::new(),
    })
}

fn words(text: &str) -> HashSet<String> {
    let lower = text.to_lowercase();
    let no_feat = WORD_PARENS_RE.replace_all(&lower, " ");
    let cleaned = NON_ALNUM_RE.replace_all(&no_feat, " ");
    cleaned
        .split(' ')
        .filter(|w| w.chars().count() > 1 || w.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(str::to_string)
        .collect()
}

/// Match confidence in `0.0..=1.0` (`PlaylistMigration.score`).
pub fn match_score(wanted: &MigrationTrack, candidate: &Track) -> f64 {
    let title_words = words(&wanted.title);
    let candidate_words = words(&candidate.title);
    let title_score = if title_words.is_empty() {
        0.0
    } else {
        title_words
            .iter()
            .filter(|w| candidate_words.contains(*w))
            .count() as f64
            / title_words.len() as f64
    };
    let artist_score = if rl_jvm::is_blank(&wanted.artist) {
        0.5
    } else {
        let wanted_artists = words(&wanted.artist);
        let candidate_artists = words(&candidate.artist);
        if wanted_artists.is_empty() {
            0.5
        } else {
            wanted_artists
                .iter()
                .filter(|w| candidate_artists.contains(*w))
                .count() as f64
                / wanted_artists.len() as f64
        }
    };
    let length_score = if wanted.duration_ms <= 0 || candidate.duration_ms <= 0 {
        0.5
    } else {
        let diff = (wanted.duration_ms - candidate.duration_ms).abs();
        if diff < 4_000 {
            1.0
        } else if diff < 12_000 {
            0.6
        } else if diff < 30_000 {
            0.3
        } else {
            0.0
        }
    };
    title_score * 0.55 + artist_score * 0.3 + length_score * 0.15
}

/// Exports playlist as `"Artist - Title"` lines (`PlaylistMigration.exportText`).
pub fn export_text(name: &str, tracks: &[Track], link: Option<&str>) -> String {
    let mut out = String::new();
    out.push_str(name);
    out.push('\n');
    if let Some(l) = link {
        out.push_str(l);
        out.push('\n');
    }
    out.push('\n');
    for track in tracks {
        match (
            rl_jvm::is_blank(&track.artist),
            rl_jvm::is_blank(&track.title),
        ) {
            (false, false) => {
                out.push_str(&track.artist);
                out.push_str(" - ");
                out.push_str(&track.title);
            }
            (false, true) => out.push_str(&track.artist),
            (true, false) => out.push_str(&track.title),
            (true, true) => {}
        }
        out.push('\n');
    }
    out.trim_end_matches(rl_jvm::is_whitespace).to_string()
}

/// Exports playlist as TuneMyMusic/Soundiiz/SongShift CSV (`PlaylistMigration.exportCsv`).
pub fn export_csv(name: &str, tracks: &[Track]) -> String {
    fn cell(value: &str) -> String {
        if value.chars().any(|c| matches!(c, ',' | '"' | '\n' | '\r')) {
            format!("\"{}\"", value.replace('"', "\"\""))
        } else {
            value.to_string()
        }
    }
    let mut out = String::from(
        "Track name,Artist name,Album,Playlist name,Duration (seconds),YouTube video ID\r\n",
    );
    for track in tracks {
        let artist = if is_placeholder_artist(&track.artist) {
            ""
        } else {
            track.artist.as_str()
        };
        let dur = if track.duration_ms > 0 {
            (track.duration_ms / 1000).to_string()
        } else {
            String::new()
        };
        let cols = [
            cell(&track.title),
            cell(artist),
            cell(&track.album),
            cell(name),
            cell(&dur),
            cell(&track.id),
        ];
        out.push_str(&cols.join(","));
        out.push_str("\r\n");
    }
    out
}

/// Sanitizes playlist filename (`PlaylistMigration.exportFileName`).
pub fn export_file_name(name: &str, extension: &str) -> String {
    let cleaned = ILLEGAL_FILENAME_RE.replace_all(name, " ");
    let trimmed = rl_jvm::trim(&cleaned);
    let base = if rl_jvm::is_blank(trimmed) {
        "Playlist"
    } else {
        trimmed
    };
    let truncated: String = base.chars().take(80).collect();
    format!("{truncated}.{extension}")
}

/// Parses Deezer API playlist JSON payload into `(name, tracks, next_page_url)`.
pub fn parse_deezer_playlist_json(
    raw: &str,
) -> Result<(String, Vec<MigrationTrack>, Option<String>), String> {
    let root: Value = serde_json::from_str(raw).map_err(|e| format!("Invalid Deezer JSON: {e}"))?;
    let obj = root
        .as_object()
        .ok_or_else(|| "Invalid Deezer response".to_string())?;
    if obj.contains_key("error") {
        return Err("Deezer did not show this playlist (it may be private).".to_string());
    }
    let name = obj
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !rl_jvm::is_blank(s))
        .unwrap_or("Deezer playlist")
        .to_string();
    let tracks_obj = obj.get("tracks").and_then(Value::as_object).unwrap_or(obj);
    let tracks = parse_deezer_tracks_page(tracks_obj);
    let next = tracks_obj
        .get("next")
        .and_then(Value::as_str)
        .filter(|s| !rl_jvm::is_blank(s))
        .map(str::to_string);
    Ok((name, tracks, next))
}

fn parse_deezer_tracks_page(obj: &serde_json::Map<String, Value>) -> Vec<MigrationTrack> {
    let mut out = Vec::new();
    let Some(Value::Array(items)) = obj.get("data") else {
        return out;
    };
    for item in items {
        let Some(item_obj) = item.as_object() else {
            continue;
        };
        let Some(title) = item_obj
            .get("title")
            .and_then(Value::as_str)
            .filter(|s| !rl_jvm::is_blank(s))
        else {
            continue;
        };
        let artist = item_obj
            .get("artist")
            .and_then(Value::as_object)
            .and_then(|a| a.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let duration_ms = item_obj
            .get("duration")
            .and_then(Value::as_i64)
            .unwrap_or(0)
            .saturating_mul(1000);
        out.push(MigrationTrack {
            title: title.to_string(),
            artist: artist.to_string(),
            duration_ms,
        });
    }
    out
}

/// Helper for formatting `u128` hex or debug text if needed.
#[allow(dead_code)]
fn _unused_write_marker(buf: &mut String, text: &str) {
    let _ = write!(buf, "{text}");
}

pub fn html_decode_basic(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

pub fn extract_spotify_playlist_id(text: &str) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"playlist[/:]([A-Za-z0-9]{10,})"));
    RE.captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub fn extract_deezer_playlist_id(text: &str) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"playlist/(\d+)"));
    RE.captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

pub fn extract_youtube_playlist_id(text: &str) -> Option<String> {
    static RE: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"[?&]list=([A-Za-z0-9_-]+)"));
    RE.captures(text)
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_string())
}

fn find_script_json(page: &str, id: &str) -> Option<Value> {
    let pat = format!(r#"<script[^>]*id="{}"[^>]*>"#, regex::escape(id));
    let re = Regex::new(&pat).ok()?;
    let m = re.find(page)?;
    let end = page[m.end()..].find("</script>")?;
    serde_json::from_str(&page[m.end()..m.end() + end]).ok()
}

fn find_ld_playlist_json(page: &str) -> Option<serde_json::Map<String, Value>> {
    static RE: LazyLock<Regex> = LazyLock::new(|| {
        compile_regex(r#"(?is)<script[^>]*type="application/ld\+json"[^>]*>(.*?)</script>"#)
    });
    for cap in RE.captures_iter(page) {
        if let Some(raw) = cap.get(1)
            && let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(raw.as_str())
            && obj
                .get("@type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.contains("Playlist"))
        {
            return Some(obj);
        }
    }
    None
}

fn find_value_with_array_key<'a>(
    node: &'a Value,
    key: &str,
) -> Option<&'a serde_json::Map<String, Value>> {
    match node {
        Value::Object(obj) => {
            if obj.get(key).is_some_and(Value::is_array) {
                return Some(obj);
            }
            for v in obj.values() {
                if let Some(found) = find_value_with_array_key(v, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => {
            for v in arr {
                if let Some(found) = find_value_with_array_key(v, key) {
                    return Some(found);
                }
            }
            None
        }
        _ => None,
    }
}

fn collect_apple_track_objects<'a>(
    node: &'a Value,
    out: &mut Vec<&'a serde_json::Map<String, Value>>,
) {
    match node {
        Value::Object(obj) => {
            let has_title = obj
                .get("title")
                .and_then(Value::as_str)
                .is_some_and(|s| !rl_jvm::is_blank(s));
            let has_artist = obj
                .get("artistName")
                .and_then(Value::as_str)
                .is_some_and(|s| !rl_jvm::is_blank(s));
            if has_title && has_artist {
                out.push(obj);
            } else {
                for v in obj.values() {
                    collect_apple_track_objects(v, out);
                }
            }
        }
        Value::Array(arr) => {
            for v in arr {
                collect_apple_track_objects(v, out);
            }
        }
        _ => {}
    }
}

pub fn parse_spotify_embed_html(page: &str) -> Result<MigrationSource, String> {
    let mut tracks = Vec::new();
    let entity_name: Option<String>;
    if let Some(data) = find_script_json(page, "__NEXT_DATA__")
        && let Some(entity) = find_value_with_array_key(&data, "trackList")
    {
        entity_name = entity
            .get("name")
            .or_else(|| entity.get("title"))
            .and_then(Value::as_str)
            .filter(|s| !rl_jvm::is_blank(s))
            .map(str::to_string);
        if let Some(Value::Array(arr)) = entity.get("trackList") {
            for el in arr {
                let Some(obj) = el.as_object() else { continue };
                let Some(title) = obj
                    .get("title")
                    .and_then(Value::as_str)
                    .filter(|s| !rl_jvm::is_blank(s))
                else {
                    continue;
                };
                let subtitle = obj
                    .get("subtitle")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .replace('\u{00a0}', " ");
                let dur = obj
                    .get("duration")
                    .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
                    .unwrap_or(0);
                tracks.push(MigrationTrack {
                    title: title.to_string(),
                    artist: subtitle,
                    duration_ms: dur,
                });
            }
        }
    } else {
        entity_name = None;
    }

    if tracks.is_empty() {
        let mut unescaped = page.replace(r#"\\""#, "\"").replace(r#"\""#, "\"");
        unescaped = unescaped.replace(r#"\\""#, "\"").replace(r#"\""#, "\"");
        static URI_RE: LazyLock<Regex> =
            LazyLock::new(|| compile_regex(r#""uri":"spotify:track:([A-Za-z0-9]+)""#));
        static TITLE_RE: LazyLock<Regex> =
            LazyLock::new(|| compile_regex(r#""title":"((?:[^"\\]|\\.)*)""#));
        static SUB_RE: LazyLock<Regex> =
            LazyLock::new(|| compile_regex(r#""subtitle":"((?:[^"\\]|\\.)*)""#));
        static DUR_RE: LazyLock<Regex> = LazyLock::new(|| compile_regex(r#""duration":(\d+)"#));
        let mut seen = HashSet::new();
        for m in URI_RE.captures_iter(&unescaped) {
            let Some(id_m) = m.get(1) else { continue };
            let id = id_m.as_str();
            if !seen.insert(id.to_string()) {
                continue;
            }
            let start = m.get(0).map_or(0, |x| x.end());
            let end = (start + 900).min(unescaped.len());
            let slice = &unescaped[start..end];
            let sub_end = slice
                .find(r#""uri":"spotify:"#)
                .filter(|&i| i > 0)
                .unwrap_or(slice.len());
            let item = &slice[..sub_end];
            let Some(title) = TITLE_RE
                .captures(item)
                .and_then(|c| c.get(1))
                .map(|x| x.as_str().to_string())
            else {
                continue;
            };
            let artist = SUB_RE
                .captures(item)
                .and_then(|c| c.get(1))
                .map_or(String::new(), |x| x.as_str().replace('\u{00a0}', " "));
            let duration_ms = DUR_RE
                .captures(item)
                .and_then(|c| c.get(1))
                .and_then(|x| x.as_str().parse::<i64>().ok())
                .unwrap_or(0);
            tracks.push(MigrationTrack {
                title,
                artist,
                duration_ms,
            });
        }
    }

    static OG_RE: LazyLock<Regex> =
        LazyLock::new(|| compile_regex(r#"<meta[^>]*property="og:title"[^>]*content="([^"]+)""#));
    static TITLE_TAG_RE: LazyLock<Regex> =
        LazyLock::new(|| compile_regex(r"<title>([^<]+)</title>"));
    let name = entity_name
        .or_else(|| {
            OG_RE
                .captures(page)
                .and_then(|c| c.get(1))
                .map(|m| html_decode_basic(m.as_str()))
        })
        .or_else(|| {
            TITLE_TAG_RE.captures(page).and_then(|c| c.get(1)).map(|m| {
                let d = html_decode_basic(m.as_str());
                d.split(" | ")
                    .next()
                    .unwrap_or(&d)
                    .split(" - playlist")
                    .next()
                    .unwrap_or(&d)
                    .to_string()
            })
        })
        .filter(|s| !rl_jvm::is_blank(s))
        .unwrap_or_else(|| "Spotify playlist".to_string());

    if tracks.is_empty() {
        return Err("Spotify did not show the songs of this playlist (it may be private, or made for your account only).".into());
    }
    Ok(MigrationSource {
        service: "Spotify".into(),
        name,
        tracks,
        ready: Vec::new(),
    })
}

pub fn parse_apple_music_html(page: &str) -> Result<MigrationSource, String> {
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    if let Some(data) = find_script_json(page, "serialized-server-data") {
        let mut objs = Vec::new();
        collect_apple_track_objects(&data, &mut objs);
        for obj in objs {
            let title = obj.get("title").and_then(Value::as_str).unwrap_or("");
            let artist = obj.get("artistName").and_then(Value::as_str).unwrap_or("");
            let dur = obj
                .get("duration")
                .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
                .unwrap_or(0);
            if !rl_jvm::is_blank(title) && seen.insert((title.to_string(), artist.to_string())) {
                tracks.push(MigrationTrack {
                    title: title.to_string(),
                    artist: artist.to_string(),
                    duration_ms: dur,
                });
            }
        }
    }
    let ld = find_ld_playlist_json(page);
    if tracks.is_empty()
        && let Some(ref obj) = ld
        && let Some(Value::Array(arr)) = obj.get("track")
    {
        for el in arr {
            if let Some(t) = el
                .as_object()
                .and_then(|o| o.get("name"))
                .and_then(Value::as_str)
                .filter(|s| !rl_jvm::is_blank(s))
                && seen.insert((t.to_string(), String::new()))
            {
                tracks.push(MigrationTrack {
                    title: t.to_string(),
                    artist: String::new(),
                    duration_ms: 0,
                });
            }
        }
    }
    static OG_RE: LazyLock<Regex> =
        LazyLock::new(|| compile_regex(r#"<meta[^>]*property="og:title"[^>]*content="([^"]+)""#));
    let name = ld
        .as_ref()
        .and_then(|o| o.get("name"))
        .and_then(Value::as_str)
        .filter(|s| !rl_jvm::is_blank(s))
        .map(str::to_string)
        .or_else(|| {
            OG_RE.captures(page).and_then(|c| c.get(1)).map(|m| {
                let d = html_decode_basic(m.as_str());
                d.split(" by ")
                    .next()
                    .unwrap_or(&d)
                    .split(" - ")
                    .next()
                    .unwrap_or(&d)
                    .to_string()
            })
        })
        .filter(|s| !rl_jvm::is_blank(s))
        .unwrap_or_else(|| "Apple Music playlist".to_string());

    if tracks.is_empty() {
        return Err("Apple Music did not show the songs of this playlist.".into());
    }
    Ok(MigrationSource {
        service: "Apple Music".into(),
        name,
        tracks,
        ready: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pasted_variants() {
        let src = parse_pasted_list(
            "1. Daft Punk - Around the World\n• Creep by Radiohead\nOnly Title\n",
        )
        .expect("parsed");
        assert_eq!(src.tracks.len(), 3);
        assert_eq!(src.tracks[0].artist, "Daft Punk");
        assert_eq!(src.tracks[0].title, "Around the World");
        assert_eq!(src.tracks[1].artist, "Radiohead");
        assert_eq!(src.tracks[1].title, "Creep");
        assert_eq!(src.tracks[2].title, "Only Title");
    }

    #[test]
    fn exports_csv_with_crlf_and_escaping() {
        let csv = export_csv(
            "My, \"Mix\"",
            &[Track {
                id: "vid1".into(),
                title: "Hello, World".into(),
                artist: "YouTube Music".into(),
                album: "Alb".into(),
                streams: String::new(),
                artwork_url: None,
                duration_ms: 65_000,
                explicit: false,
                music_video_type: None,
                is_official: false,
                local_path: None,
            }],
        );
        assert!(csv.ends_with("\r\n"));
        assert!(csv.contains("\"Hello, World\",,Alb,\"My, \"\"Mix\"\"\",65,vid1\r\n"));
    }
}
