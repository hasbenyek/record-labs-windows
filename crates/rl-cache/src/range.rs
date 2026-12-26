//! Byte-range parsing, YouTube stream `clen` probing, token sanitization,
//! and artwork high-resolution URL rewriting.

use std::sync::OnceLock;

use regex::Regex;
use url::Url;

pub const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131 Safari/537.36";
pub const CDN_CHUNK_SIZE: i64 = 512 * 1024;
pub const OFFLINE_CHUNK_SIZE: u64 = 1 << 20;

fn unsafe_token_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern.
        Regex::new(r"[^a-zA-Z0-9_-]").expect("INFALLIBLE: static regex")
    })
}

fn highres_eq_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern matching Kotlin `=w\d+-h\d+.*$`.
        Regex::new(r"=w\d+-h\d+.*$").expect("INFALLIBLE: static regex")
    })
}

fn highres_dash_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern matching Kotlin `-w\d+-h\d+.*$`.
        Regex::new(r"-w\d+-h\d+.*$").expect("INFALLIBLE: static regex")
    })
}

pub fn safe_token(value: &str) -> String {
    unsafe_token_re().replace_all(value, "").into_owned()
}

pub fn query_param(remote_url: &str, name: &str) -> Option<String> {
    let parsed = Url::parse(remote_url).ok()?;
    parsed
        .query_pairs()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.into_owned())
}

pub fn extract_clen(remote_url: &str) -> Option<i64> {
    query_param(remote_url, "clen").and_then(|v| v.parse::<i64>().ok())
}

pub fn parse_range_header(header: Option<&str>) -> (Option<i64>, Option<i64>) {
    let Some(raw) = header else {
        return (None, None);
    };
    let Some(spec) = raw.strip_prefix("bytes=") else {
        return (None, None);
    };
    let (start_str, end_str) = spec.split_once('-').unwrap_or((spec, ""));
    (
        start_str.parse::<i64>().ok(),
        if end_str.is_empty() {
            None
        } else {
            end_str.parse::<i64>().ok()
        },
    )
}

pub fn parse_content_range_total(header: &str) -> Option<i64> {
    let total = header.split_once('/')?.1;
    rl_jvm::trim(total).parse::<i64>().ok()
}

pub fn can_stream_probe_points(remote_url: &str) -> Vec<i64> {
    let raw = match extract_clen(remote_url) {
        Some(len) if len > 4 => vec![0, len / 3, len * 2 / 3, len - 2],
        _ => vec![0, CDN_CHUNK_SIZE * 2, CDN_CHUNK_SIZE * 4],
    };
    let mut dedup = Vec::with_capacity(raw.len());
    for point in raw {
        if !dedup.contains(&point) {
            dedup.push(point);
        }
    }
    dedup
}

pub fn can_start_stream_probe_points(remote_url: &str) -> Vec<i64> {
    match extract_clen(remote_url) {
        Some(len) if len > 4 => vec![0, len - 2],
        _ => vec![0],
    }
}

fn highres_s_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: compile-time constant regex pattern matching Google CDN `=s\d+.*$`.
        Regex::new(r"=s\d+.*$").expect("INFALLIBLE: static regex")
    })
}

fn is_google_artwork_cdn(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("lh3.googleusercontent.com") || lower.contains("yt3.ggpht.com")
}

fn is_ytimg_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("i.ytimg.com") || lower.contains("img.youtube.com")
}

/// Port of `WindowsOfflineArtworkCache.kt:23-25`, extended to also upgrade
/// Google CDN `=s\d+` avatar/thumbnail params to `=w1200-h1200-l90-rj`.
pub fn high_res_artwork_url(url: &str) -> String {
    let step1 = highres_eq_re().replace(url, "=w1200-h1200-l90-rj");
    let step2 = highres_dash_re().replace(&step1, "-w1200-h1200-l90-rj");
    if step2 == url && is_google_artwork_cdn(url) {
        highres_s_re()
            .replace(&step2, "=w1200-h1200-l90-rj")
            .into_owned()
    } else {
        step2.into_owned()
    }
}

/// Ordered candidate URLs for downloading full-resolution offline artwork.
pub fn artwork_download_candidates(url: &str) -> Vec<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::with_capacity(4);
    let mut push_unique = |cand: String| {
        if !cand.is_empty() && !out.contains(&cand) {
            out.push(cand);
        }
    };
    if is_ytimg_url(trimmed) {
        let (base, query) = trimmed
            .split_once('?')
            .map_or((trimmed, ""), |(b, q)| (b, q));
        let suffix = if query.is_empty() {
            String::new()
        } else {
            format!("?{query}")
        };
        let replaced_name = |name: &str| -> Option<String> {
            for old in [
                "maxresdefault.jpg",
                "sddefault.jpg",
                "hqdefault.jpg",
                "mqdefault.jpg",
                "default.jpg",
            ] {
                if let Some(prefix) = base.strip_suffix(old) {
                    return Some(format!("{prefix}{name}{suffix}"));
                }
            }
            None
        };
        for target in ["maxresdefault.jpg", "sddefault.jpg", "hqdefault.jpg"] {
            if let Some(cand) = replaced_name(target) {
                push_unique(cand);
            }
        }
        push_unique(trimmed.to_string());
    } else if is_google_artwork_cdn(trimmed) {
        push_unique(high_res_artwork_url(trimmed));
        let w720 = {
            let s1 = highres_eq_re().replace(trimmed, "=w720-h720-l90-rj");
            let s2 = highres_dash_re().replace(&s1, "-w720-h720-l90-rj");
            if s2 == trimmed {
                highres_s_re()
                    .replace(&s2, "=w720-h720-l90-rj")
                    .into_owned()
            } else {
                s2.into_owned()
            }
        };
        let w544 = {
            let s1 = highres_eq_re().replace(trimmed, "=w544-h544-l90-rj");
            let s2 = highres_dash_re().replace(&s1, "-w544-h544-l90-rj");
            if s2 == trimmed {
                highres_s_re()
                    .replace(&s2, "=w544-h544-l90-rj")
                    .into_owned()
            } else {
                s2.into_owned()
            }
        };
        push_unique(w720);
        push_unique(w544);
        push_unique(trimmed.to_string());
    } else {
        push_unique(high_res_artwork_url(trimmed));
        push_unique(trimmed.to_string());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ranges_clen_and_probe_points() {
        assert_eq!(
            parse_range_header(Some("bytes=0-1023")),
            (Some(0), Some(1023))
        );
        assert_eq!(parse_range_header(Some("bytes=512-")), (Some(512), None));
        assert_eq!(parse_range_header(None), (None, None));

        let url = "https://example.googlevideo.com/videoplayback?clen=3000000&mime=audio%2Fmp4";
        assert_eq!(extract_clen(url), Some(3_000_000));
        assert_eq!(
            can_stream_probe_points(url),
            vec![0, 1_000_000, 2_000_000, 2_999_998]
        );
        assert_eq!(can_start_stream_probe_points(url), vec![0, 2_999_998]);
    }

    #[test]
    fn rewrites_artwork_urls_for_offline_high_res() {
        assert_eq!(
            high_res_artwork_url("https://lh3.googleusercontent.com/abc=w60-h60-l90-rj"),
            "https://lh3.googleusercontent.com/abc=w1200-h1200-l90-rj"
        );
        assert_eq!(
            high_res_artwork_url("https://lh3.googleusercontent.com/abc-w226-h226"),
            "https://lh3.googleusercontent.com/abc-w1200-h1200-l90-rj"
        );
        assert_eq!(
            high_res_artwork_url("https://lh3.googleusercontent.com/abc=s120-c-k"),
            "https://lh3.googleusercontent.com/abc=w1200-h1200-l90-rj"
        );
        let yt_cands = artwork_download_candidates("https://i.ytimg.com/vi/abc123/mqdefault.jpg");
        assert_eq!(
            yt_cands,
            vec![
                "https://i.ytimg.com/vi/abc123/maxresdefault.jpg",
                "https://i.ytimg.com/vi/abc123/sddefault.jpg",
                "https://i.ytimg.com/vi/abc123/hqdefault.jpg",
                "https://i.ytimg.com/vi/abc123/mqdefault.jpg",
            ]
        );
        let g_cands =
            artwork_download_candidates("https://lh3.googleusercontent.com/xyz=w120-h120-l90-rj");
        assert_eq!(
            g_cands,
            vec![
                "https://lh3.googleusercontent.com/xyz=w1200-h1200-l90-rj",
                "https://lh3.googleusercontent.com/xyz=w720-h720-l90-rj",
                "https://lh3.googleusercontent.com/xyz=w544-h544-l90-rj",
                "https://lh3.googleusercontent.com/xyz=w120-h120-l90-rj",
            ]
        );
    }
}
