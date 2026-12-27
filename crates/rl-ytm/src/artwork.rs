//! Apple Music animated artwork metadata matching, query candidate generation,
//! HLS playlist filtering, and iTunes album scoring,
//! ported from `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/WindowsAnimatedArtworkRepository.kt`.

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::OnceLock;

use regex::{Captures, Regex};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArtworkQueryCandidate {
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_seconds: i32,
}

fn youtube_media_noise_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(
            r"(?i)\s*(?:\(|\[)\s*(?:official\s+(?:music\s+)?video|official\s+audio|official\s+lyric\s+video|official\s+visualizer|music\s+video|lyric\s+video|video\s+clip|clip\s+officiel|visualizer|lyrics?|audio|performance\s+video|\d+k|hd|hq)[^()\[\]]*(?:\)|\])",
        )
        .expect("INFALLIBLE: static regex")
    })
}

fn youtube_trailing_noise_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(
            r"(?i)\s*(?:[|\-–—/]|//)\s*(?:official\s+(?:music\s+)?video|official\s+audio|official\s+video|lyrics?|audio|visualizer)\s*$",
        )
        .expect("INFALLIBLE: static regex")
    })
}

fn metadata_clean_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(
            r"(?i)\s*(?:\(|\[)\s*[^()\[\]]*(?:feat\.?|ft\.?|featuring|remaster(?:ed)?|deluxe|anniversary|expanded|edition|bonus\s+track)[^()\[\]]*(?:\)|\])",
        )
        .expect("INFALLIBLE: static regex")
    })
}

fn taylors_version_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)\b(taylor['’]s\s*version)\b").expect("INFALLIBLE: static regex")
    })
}

fn version_tag_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(
            r"(?i)\b(taylor['’]s\s*version|10\s*minute\s*version|a\s*cap+el+a(?:\s*version)?|acappella|instrumental(?:\s*version)?|karaoke|live(?:\s*version)?|acoustic(?:\s*version)?|remix|orchestral|demo|sped\s*up|slowed)\b",
        )
        .expect("INFALLIBLE: static regex")
    })
}

fn norm_noise_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(
            r"(?i)\s*(?:\(|\[)[^()\[\]]*(?:official|video|audio|lyrics?|visualizer)[^()\[\]]*(?:\)|\])",
        )
        .expect("INFALLIBLE: static regex")
    })
}

fn whitespace_run_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"\s+").expect("INFALLIBLE: static regex")
    })
}

fn non_alnum_run_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"[^\p{L}\p{N}]+").expect("INFALLIBLE: static regex")
    })
}

fn artist_split_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)[,&]|\s+(?:feat\.?|ft\.?|featuring)\s+").expect("INFALLIBLE: static regex")
    })
}

fn itunes_collection_noise_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // Matches Kotlin's `\s*[\\(\[].*?(?:message|bonus).*?[\\)\]]`.
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)\s*[\\(\[].*?(?:message|bonus).*?[\\)\]]")
            .expect("INFALLIBLE: static regex")
    })
}

fn apple_hls_resolution_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)\bRESOLUTION=(\d+)x(\d+)").expect("INFALLIBLE: static regex")
    })
}

fn apple_hls_bandwidth_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"(?i)\b(?:AVERAGE-BANDWIDTH|BANDWIDTH)=(\d+)")
            .expect("INFALLIBLE: static regex")
    })
}

fn apple_hls_map_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r#"(?i)#EXT-X-MAP:URI="([^"]+)""#).expect("INFALLIBLE: static regex")
    })
}

fn hls_extinf_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"#EXTINF:([\d.]+)").expect("INFALLIBLE: static regex")
    })
}

pub fn clean_video_noise(value: &str) -> String {
    let step1 = youtube_media_noise_regex().replace_all(value, "");
    let step2 = youtube_trailing_noise_regex().replace_all(&step1, "");
    rl_jvm::trim(&step2).to_string()
}

pub fn primary_artist(artist: &str) -> String {
    artist_split_regex()
        .split(artist)
        .map(rl_jvm::trim)
        .find(|s| !rl_jvm::is_blank(s))
        .unwrap_or_else(|| rl_jvm::trim(artist))
        .to_string()
}

pub fn clean_metadata_string(value: &str) -> String {
    let protected = taylors_version_regex().replace_all(value, "###TAYLORS_VERSION###");
    let stripped = metadata_clean_regex().replace_all(&protected, "");
    let restored = stripped.replace("###TAYLORS_VERSION###", "Taylor's Version");
    let trimmed = rl_jvm::trim(&restored);
    if rl_jvm::is_blank(trimmed) {
        rl_jvm::trim(value).to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn canonical_version_tag(tag: &str) -> String {
    let normalized = tag.to_lowercase().replace('’', "'");
    let collapsed = whitespace_run_regex().replace_all(&normalized, " ");
    let v = rl_jvm::trim(&collapsed);
    if v.contains("cap") {
        "a cappella".to_string()
    } else if v.contains("instrumental") {
        "instrumental".to_string()
    } else if v.contains("live") {
        "live".to_string()
    } else if v.contains("acoustic") {
        "acoustic".to_string()
    } else {
        v.to_string()
    }
}

pub fn extract_version_tags(value: &str) -> BTreeSet<String> {
    version_tag_regex()
        .find_iter(value)
        .map(|m| canonical_version_tag(m.as_str()))
        .collect()
}

fn normalize_version_text(value: &str) -> Cow<'_, str> {
    version_tag_regex().replace_all(value, |caps: &Captures<'_>| {
        format!(" {} ", canonical_version_tag(&caps[0]))
    })
}

pub fn normalize(value: &str) -> String {
    let lowered = value.to_lowercase();
    let stripped = norm_noise_regex().replace_all(&lowered, "");
    let with_versions = normalize_version_text(&stripped);
    let spaced = non_alnum_run_regex().replace_all(&with_versions, " ");
    rl_jvm::trim(&spaced).to_string()
}

pub fn cache_key(title: &str, artist: &str, album: &str, streams: &str) -> String {
    let album_or_streams = if rl_jvm::is_blank(album) {
        streams
    } else {
        album
    };
    format!(
        "{}|{}|{}",
        normalize(title),
        normalize(artist),
        normalize(album_or_streams)
    )
}

pub fn metadata_matches(expected: &str, actual: &str) -> bool {
    if rl_jvm::is_blank(expected) || rl_jvm::is_blank(actual) {
        return false;
    }
    if extract_version_tags(expected) != extract_version_tags(actual) {
        return false;
    }
    let a = normalize(expected);
    let b = normalize(actual);
    if a == b {
        return true;
    }
    let words_a: Vec<&str> = a.split(' ').filter(|w| !rl_jvm::is_blank(w)).collect();
    let words_b: Vec<&str> = b.split(' ').filter(|w| !rl_jvm::is_blank(w)).collect();
    if words_a.is_empty() || words_b.is_empty() {
        return false;
    }
    if words_a == words_b {
        return true;
    }
    let (shorter, longer) = if words_a.len() <= words_b.len() {
        (&words_a, &words_b)
    } else {
        (&words_b, &words_a)
    };
    if shorter.iter().all(|w| longer.contains(w)) {
        let ratio = shorter.len() as f64 / longer.len() as f64;
        if ratio >= 0.65 || (shorter.len() >= 2 && longer.len() - shorter.len() <= 2) {
            return true;
        }
    }
    false
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .to_ascii_lowercase()
        .contains(&needle.to_ascii_lowercase())
}

fn starts_with_ignore_ascii_case(haystack: &str, prefix: &str) -> bool {
    haystack.len() >= prefix.len() && haystack[..prefix.len()].eq_ignore_ascii_case(prefix)
}

fn ends_with_ignore_ascii_case(haystack: &str, suffix: &str) -> bool {
    haystack.len() >= suffix.len()
        && haystack[haystack.len() - suffix.len()..].eq_ignore_ascii_case(suffix)
}

/// Port of `WindowsAnimatedArtworkRepository.selectCompatibleAppleAvcPlaylist`.
///
/// Uses an explicit strict `>` loop to match Kotlin `maxWithOrNull` first-max tie-breaking.
pub fn select_compatible_apple_avc_playlist(master_playlist: &str) -> Option<String> {
    let lines: Vec<&str> = rl_jvm::lines(master_playlist)
        .into_iter()
        .map(rl_jvm::trim)
        .filter(|s| !s.is_empty())
        .collect();

    let mut best_score: Option<(i32, i32)> = None;
    let mut best_uri: Option<String> = None;

    for (index, line) in lines.iter().enumerate() {
        if !starts_with_ignore_ascii_case(line, "#EXT-X-STREAM-INF:")
            || !contains_ignore_ascii_case(line, "CODECS=\"avc1")
        {
            continue;
        }
        let Some(caps) = apple_hls_resolution_regex().captures(line) else {
            continue;
        };
        let Ok(width) = caps[1].parse::<i32>() else {
            continue;
        };
        let Ok(height) = caps[2].parse::<i32>() else {
            continue;
        };
        let Some(&uri) = lines[index + 1..].iter().find(|l| !l.starts_with('#')) else {
            continue;
        };
        if width.max(height) > 1440 {
            continue;
        }
        let bandwidth = apple_hls_bandwidth_regex()
            .captures(line)
            .and_then(|c| c[1].parse::<i32>().ok())
            .unwrap_or(0);
        let score = (width * height, bandwidth);
        if best_score.is_none_or(|best| score > best) {
            best_score = Some(score);
            best_uri = Some(uri.to_string());
        }
    }
    best_uri
}

/// Returns the first HEVC (`hvc1`) media playlist URI from an Apple master HLS playlist,
/// used to detect stale H.264 renditions whose loop duration differs from HEVC.
pub fn first_apple_hevc_playlist(master_playlist: &str) -> Option<String> {
    let lines: Vec<&str> = rl_jvm::lines(master_playlist)
        .into_iter()
        .map(rl_jvm::trim)
        .filter(|s| !s.is_empty())
        .collect();
    for (index, line) in lines.iter().enumerate() {
        if starts_with_ignore_ascii_case(line, "#EXT-X-STREAM-INF:")
            && contains_ignore_ascii_case(line, "CODECS=\"hvc1")
            && let Some(&uri) = lines[index + 1..].iter().find(|l| !l.starts_with('#'))
        {
            return Some(uri.to_string());
        }
    }
    None
}

pub fn hls_playlist_seconds(media_playlist: &str) -> f64 {
    hls_extinf_regex()
        .captures_iter(media_playlist)
        .fold(0.0_f64, |acc, caps| {
            acc + caps[1].parse::<f64>().unwrap_or(0.0)
        })
}

pub fn first_apple_mp4_path(media_playlist: &str) -> Option<String> {
    if let Some(caps) = apple_hls_map_regex().captures(media_playlist) {
        let map_uri = rl_jvm::trim(&caps[1]);
        if !map_uri.is_empty()
            && ends_with_ignore_ascii_case(map_uri.split('?').next().unwrap_or(""), ".mp4")
        {
            return Some(map_uri.to_string());
        }
    }
    rl_jvm::lines(media_playlist)
        .into_iter()
        .map(rl_jvm::trim)
        .find(|line| {
            !line.is_empty()
                && !line.starts_with('#')
                && ends_with_ignore_ascii_case(line.split('?').next().unwrap_or(""), ".mp4")
        })
        .map(ToOwned::to_owned)
}

pub fn is_allowed_apple_video_url(value: &str) -> bool {
    if !starts_with_ignore_ascii_case(value, "https://") {
        return false;
    }
    let Ok(parsed) = Url::parse(value) else {
        return false;
    };
    let host = parsed.host_str().unwrap_or("");
    ends_with_ignore_ascii_case(host, "apple.com")
        || ends_with_ignore_ascii_case(host, "mzstatic.com")
}

/// Port of iTunes album candidate scoring from `resolveAlbumFromItunes`.
pub fn select_best_itunes_album(itunes_json: &str, title: &str) -> Option<String> {
    let root: serde_json::Value = serde_json::from_str(itunes_json).ok()?;
    let results = root.get("results")?.as_array()?;
    let clean_title = clean_video_noise(title);
    let expected_title_versions = extract_version_tags(&clean_title);

    let mut best_score: Option<i32> = None;
    let mut best_name: Option<String> = None;

    for item in results {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let track_name = obj.get("trackName").and_then(|v| v.as_str()).unwrap_or("");
        let collection_name = obj
            .get("collectionName")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if rl_jvm::is_blank(collection_name)
            || (!metadata_matches(title, track_name) && !metadata_matches(&clean_title, track_name))
        {
            continue;
        }
        let collection_versions = extract_version_tags(collection_name);
        if collection_versions
            .difference(&expected_title_versions)
            .next()
            .is_some()
        {
            continue;
        }

        let mut score = 0i32;
        let replaced = itunes_collection_noise_regex().replace_all(collection_name, "");
        let clean_collection = rl_jvm::trim(&replaced).to_string();
        let base_collection = clean_metadata_string(&clean_collection);

        if collection_name.eq_ignore_ascii_case(&clean_title)
            || collection_name.to_lowercase() == clean_title.to_lowercase()
        {
            score += 50;
        } else if base_collection.eq_ignore_ascii_case(&clean_title)
            || base_collection.to_lowercase() == clean_title.to_lowercase()
        {
            score += 40;
        }

        let word_count = collection_name
            .split(' ')
            .filter(|s| !rl_jvm::is_blank(s))
            .count() as i32;
        score -= word_count;
        if collection_name.contains(':') || collection_name.contains(" - ") {
            score -= 10;
        }
        if contains_ignore_ascii_case(collection_name, "deluxe") {
            score -= 5;
        }

        let candidate_name = if rl_jvm::is_blank(&clean_collection) {
            collection_name.to_string()
        } else {
            clean_collection
        };
        if best_score.is_none_or(|best| score > best) {
            best_score = Some(score);
            best_name = Some(candidate_name);
        }
    }
    best_name
}

pub fn build_query_candidates_offline(
    title: &str,
    artist: &str,
    album: &str,
    streams: &str,
    duration_ms: i64,
    resolved_album: Option<&str>,
) -> Vec<ArtworkQueryCandidate> {
    let duration_sec = if duration_ms > 0 {
        (duration_ms / 1_000) as i32
    } else {
        0
    };
    let mut candidates: Vec<ArtworkQueryCandidate> = Vec::new();
    let trimmed_artist = rl_jvm::trim(artist);
    let primary_artist = artist_split_regex()
        .split(artist)
        .next()
        .map(rl_jvm::trim)
        .filter(|s| !rl_jvm::is_blank(s))
        .unwrap_or(trimmed_artist);

    let cleaned_title_raw = clean_video_noise(title);
    let clean_title = if rl_jvm::is_blank(&cleaned_title_raw) {
        rl_jvm::trim(title).to_string()
    } else {
        cleaned_title_raw
    };
    let raw_album = if rl_jvm::is_blank(album) {
        rl_jvm::trim(streams)
    } else {
        rl_jvm::trim(album)
    };
    let clean_album = if rl_jvm::is_blank(raw_album) {
        None
    } else {
        Some(clean_video_noise(raw_album))
    };
    let expected_title_versions = extract_version_tags(&clean_title);

    if let Some(ca) = &clean_album
        && !rl_jvm::is_blank(ca)
    {
        let album_versions = extract_version_tags(ca);
        let mismatch = album_versions
            .difference(&expected_title_versions)
            .next()
            .is_some();
        if !mismatch {
            candidates.push(ArtworkQueryCandidate {
                title: clean_title.clone(),
                artist: trimmed_artist.to_string(),
                album: Some(raw_album.to_string()),
                duration_seconds: duration_sec,
            });
            if ca != raw_album {
                candidates.push(ArtworkQueryCandidate {
                    title: clean_title.clone(),
                    artist: trimmed_artist.to_string(),
                    album: Some(ca.clone()),
                    duration_seconds: duration_sec,
                });
            }
            if trimmed_artist != primary_artist {
                candidates.push(ArtworkQueryCandidate {
                    title: clean_title.clone(),
                    artist: primary_artist.to_string(),
                    album: Some(ca.clone()),
                    duration_seconds: duration_sec,
                });
            }
            let base_album = clean_metadata_string(ca);
            if &base_album != ca && !rl_jvm::is_blank(&base_album) {
                candidates.push(ArtworkQueryCandidate {
                    title: clean_title.clone(),
                    artist: primary_artist.to_string(),
                    album: Some(base_album),
                    duration_seconds: duration_sec,
                });
            }
        }
    }

    candidates.push(ArtworkQueryCandidate {
        title: clean_title.clone(),
        artist: primary_artist.to_string(),
        album: None,
        duration_seconds: duration_sec,
    });
    if trimmed_artist != primary_artist {
        candidates.push(ArtworkQueryCandidate {
            title: clean_title.clone(),
            artist: trimmed_artist.to_string(),
            album: None,
            duration_seconds: duration_sec,
        });
    }

    let resolved = resolved_album
        .filter(|s| !rl_jvm::is_blank(s))
        .map(ToOwned::to_owned);
    if let Some(ra) = &resolved {
        candidates.push(ArtworkQueryCandidate {
            title: clean_title.clone(),
            artist: primary_artist.to_string(),
            album: Some(ra.clone()),
            duration_seconds: duration_sec,
        });
    }

    let trimmed_title = rl_jvm::trim(title);
    let fallback_album = clean_album
        .filter(|s| !rl_jvm::is_blank(s))
        .or_else(|| resolved.clone());
    if trimmed_title != clean_title {
        candidates.push(ArtworkQueryCandidate {
            title: trimmed_title.to_string(),
            artist: primary_artist.to_string(),
            album: fallback_album.clone(),
            duration_seconds: duration_sec,
        });
    }

    let relaxed_title = clean_metadata_string(&clean_title);
    if relaxed_title != clean_title && expected_title_versions.is_empty() {
        candidates.push(ArtworkQueryCandidate {
            title: relaxed_title.clone(),
            artist: primary_artist.to_string(),
            album: fallback_album,
            duration_seconds: duration_sec,
        });
        candidates.push(ArtworkQueryCandidate {
            title: relaxed_title,
            artist: primary_artist.to_string(),
            album: None,
            duration_seconds: duration_sec,
        });
    }

    let mut deduped = Vec::with_capacity(candidates.len());
    for cand in candidates {
        if !deduped.contains(&cand) {
            deduped.push(cand);
        }
    }
    deduped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleaning_and_version_tags_preserve_taylors_version() {
        assert_eq!(
            clean_video_noise("Cruel Summer (Official Music Video)"),
            "Cruel Summer"
        );
        assert_eq!(clean_video_noise("Lover - Official Audio"), "Lover");
        assert_eq!(
            clean_metadata_string("All Too Well (Taylor's Version) (Deluxe Edition)"),
            "All Too Well (Taylor's Version)"
        );
        assert!(metadata_matches(
            "All Too Well (10 Minute Version) (Taylor's Version)",
            "All Too Well (10 Minute Version) (Taylor’s Version)"
        ));
        assert!(!metadata_matches("Song (Live)", "Song"));
    }

    #[test]
    fn hls_avc_selection_and_mp4_extraction() {
        let master = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=8000000,RESOLUTION=2160x2160,CODECS=\"avc1.640033\"
avc_2160.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1080x1080,CODECS=\"avc1.640028\"
avc_1080_first.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=3000000,RESOLUTION=1080x1080,CODECS=\"avc1.640028\"
avc_1080_second.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=4000000,RESOLUTION=1080x1080,CODECS=\"hvc1.1.6.L120.90\"
hevc_1080.m3u8
";
        assert_eq!(
            select_compatible_apple_avc_playlist(master),
            Some("avc_1080_first.m3u8".to_string())
        );

        let media = "#EXTM3U\n#EXT-X-MAP:URI=\"init.mp4?t=1\"\n#EXTINF:4.5,\nseg.mp4\n#EXTINF:3.5,\nseg2.mp4";
        assert!((hls_playlist_seconds(media) - 8.0).abs() < 1e-9);
        assert_eq!(
            first_apple_mp4_path(media),
            Some("init.mp4?t=1".to_string())
        );
        assert!(is_allowed_apple_video_url(
            "https://mvod.itunes.apple.com/a.mp4"
        ));
        assert!(!is_allowed_apple_video_url(
            "http://mvod.itunes.apple.com/a.mp4"
        ));
        assert!(!is_allowed_apple_video_url(
            "https://apple.com.evil.org/a.mp4"
        ));
    }
}
