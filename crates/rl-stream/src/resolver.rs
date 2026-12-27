//! InnerTube stream race resolver (`VISIONOS`, `WEB_REMIX`, `TVHTML5`, `ANDROID_VR`, `IOS`),
//! audio & music video format selection, caption track extraction, and optional `yt-dlp` fallback.
//!
//! Ported from `WindowsMusicRepository.kt`.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use rl_cache::range::{DEFAULT_USER_AGENT, can_start_stream_probe_points};
use rl_ytm::parse::{
    all_run_text, find_arrays, find_string, is_player_for as ytm_is_player_for, primitive_content,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use ureq::Agent;
use url::Url;

use crate::cipher::engine::CipherDeobfuscator;

pub const DEFAULT_STREAM_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131 Safari/537.36";

pub const MIN_MUSIC_VIDEO_HEIGHT: i32 = 360;
pub const STANDARD_MUSIC_VIDEO_HEIGHT: i32 = 1080;
pub const MAX_MUSIC_VIDEO_HEIGHT: i32 = 2160;
const YT_DLP_START_DELAY_MS: u64 = 1500;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackClient {
    pub name: &'static str,
    pub version: &'static str,
    pub id: &'static str,
    pub user_agent: &'static str,
    pub context_extras: &'static str,
    pub requires_js_player: bool,
    pub send_visitor_data: bool,
}

/// Ordered client list matching `WindowsMusicRepository.PLAYBACK_CLIENTS`.
pub const PLAYBACK_CLIENTS: &[PlaybackClient] = &[
    PlaybackClient {
        name: "VISIONOS",
        version: "0.1",
        id: "101",
        user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Safari/605.1.15",
        context_extras: "\"osName\":\"visionOS\",\"osVersion\":\"1.3.21O771\",\"deviceMake\":\"Apple\",\"deviceModel\":\"RealityDevice14,1\"",
        requires_js_player: false,
        send_visitor_data: true,
    },
    PlaybackClient {
        name: "WEB_REMIX",
        version: "1.20231214.00.00",
        id: "67",
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
        context_extras: "\"osName\":\"Windows\",\"osVersion\":\"10.0\",\"deviceMake\":\"\",\"deviceModel\":\"\"",
        requires_js_player: true,
        send_visitor_data: false,
    },
    PlaybackClient {
        name: "TVHTML5_SIMPLY_EMBEDDED_PLAYER",
        version: "2.0",
        id: "85",
        user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36",
        context_extras: "\"osName\":\"Windows\",\"osVersion\":\"10.0\",\"deviceMake\":\"\",\"deviceModel\":\"\"",
        requires_js_player: true,
        send_visitor_data: false,
    },
    PlaybackClient {
        name: "ANDROID_VR",
        version: "1.43.32",
        id: "28",
        user_agent: "com.google.android.apps.youtube.vr.oculus/1.43.32 (Linux; U; Android 12; en_US; Quest 3; Build/SQ3A.220605.009.A1; Cronet/107.0.5284.2)",
        context_extras: "\"osName\":\"Android\",\"osVersion\":\"12\",\"deviceMake\":\"Oculus\",\"deviceModel\":\"Quest 3\",\"androidSdkVersion\":\"32\"",
        requires_js_player: false,
        send_visitor_data: false,
    },
    PlaybackClient {
        name: "ANDROID_VR",
        version: "1.61.48",
        id: "28",
        user_agent: "com.google.android.apps.youtube.vr.oculus/1.61.48 (Linux; U; Android 12; en_US; Quest 3; Build/SQ3A.220605.009.A1; Cronet/132.0.6808.3)",
        context_extras: "\"osName\":\"Android\",\"osVersion\":\"12\",\"deviceMake\":\"Oculus\",\"deviceModel\":\"Quest 3\",\"androidSdkVersion\":\"32\"",
        requires_js_player: false,
        send_visitor_data: false,
    },
    PlaybackClient {
        name: "IOS",
        version: "21.03.1",
        id: "5",
        user_agent: "com.google.ios.youtube/21.03.1 (iPhone16,2; U; CPU iOS 18_2 like Mac OS X;)",
        context_extras: "\"osName\":\"iPhone\",\"osVersion\":\"18.2.22C152\",\"deviceMake\":\"Apple\",\"deviceModel\":\"iPhone16,2\"",
        requires_js_player: false,
        send_visitor_data: false,
    },
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedStream {
    pub url: String,
    pub user_agent: String,
    pub valid_until_ms: u64,
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicVideoFormat {
    pub url: String,
    pub codec: String,
    pub width: i32,
    pub height: i32,
    pub quality: i32,
    pub content_length: i64,
    pub index_end: i64,
    pub user_agent: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicVideoCaptionTrack {
    pub language_code: String,
    pub name: String,
    pub base_url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MusicVideoOptions {
    pub heights: Vec<i32>,
    pub captions: Vec<MusicVideoCaptionTrack>,
}

fn quality_height_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching WindowsMusicRepository.QUALITY_LABEL_HEIGHT.
        Regex::new(r"^(\d{3,4})p").expect("INFALLIBLE: static regex")
    })
}

fn visitor_data_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching `VISITOR_DATA` / `visitorData` JSON keys.
        Regex::new(r#""(?:VISITOR_DATA|visitorData)"\s*:\s*"([^"]+)""#)
            .expect("INFALLIBLE: static regex")
    })
}

fn ext_x_media_uri_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex.
        Regex::new(r#"URI="([^"]+)""#).expect("INFALLIBLE: static regex")
    })
}

fn ext_x_media_group_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex.
        Regex::new(r#"GROUP-ID="([^"]+)""#).expect("INFALLIBLE: static regex")
    })
}

pub fn is_player_for(response: &Value, video_id: &str) -> bool {
    ytm_is_player_for(response, video_id)
}

pub fn extract_loudness_db(response: &Value) -> Option<f64> {
    let audio = response
        .get("playerConfig")
        .and_then(|v| v.get("audioConfig"))
        .and_then(Value::as_object)?;
    audio
        .get("loudnessDb")
        .and_then(primitive_content)
        .and_then(|s| s.parse::<f64>().ok())
        .or_else(|| {
            audio
                .get("perceptualLoudnessDb")
                .and_then(primitive_content)
                .and_then(|s| s.parse::<f64>().ok())
        })
}

/// Selects best audio adaptiveFormat matching `WindowsMusicRepository.fetchInnerTubeUrl`.
pub fn select_best_audio_format(
    response: &Value,
    is_ios: bool,
    low_quality: bool,
) -> Option<&Map<String, Value>> {
    let mut candidates: Vec<&Map<String, Value>> = Vec::new();
    for arr in find_arrays(response, "adaptiveFormats") {
        for elem in arr {
            let Some(obj) = elem.as_object() else {
                continue;
            };
            let mime = obj
                .get("mimeType")
                .and_then(primitive_content)
                .unwrap_or_default();
            if mime.starts_with("audio/") {
                candidates.push(obj);
            }
        }
    }
    if candidates.is_empty() {
        return None;
    }

    let wanted_prefix = if is_ios { "audio/mp4" } else { "audio/webm" };
    // Stable descending sort matching Kotlin `sortedWith(compareByDescending { ... }.thenByDescending { ... })`.
    candidates.sort_by(|a, b| {
        let mime_a = a
            .get("mimeType")
            .and_then(primitive_content)
            .unwrap_or_default();
        let mime_b = b
            .get("mimeType")
            .and_then(primitive_content)
            .unwrap_or_default();

        let pref_a = mime_a.starts_with(wanted_prefix);
        let pref_b = mime_b.starts_with(wanted_prefix);
        let c1 = pref_b.cmp(&pref_a);
        if c1 != std::cmp::Ordering::Equal {
            return c1;
        }

        let aac_a = is_ios && mime_a.contains("mp4a.40.2");
        let aac_b = is_ios && mime_b.contains("mp4a.40.2");
        let c2 = aac_b.cmp(&aac_a);
        if c2 != std::cmp::Ordering::Equal {
            return c2;
        }

        let br_a = a
            .get("bitrate")
            .and_then(primitive_content)
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(0);
        let br_b = b
            .get("bitrate")
            .and_then(primitive_content)
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(0);
        let key_a = if low_quality { -br_a } else { br_a };
        let key_b = if low_quality { -br_b } else { br_b };
        key_b.cmp(&key_a)
    });

    candidates.into_iter().next()
}

pub fn extract_music_video_formats(response: &Value, user_agent: &str) -> Vec<MusicVideoFormat> {
    let mut out = Vec::new();
    for arr in find_arrays(response, "adaptiveFormats") {
        for elem in arr {
            let Some(fmt) = elem.as_object() else {
                continue;
            };
            let mime = fmt
                .get("mimeType")
                .and_then(primitive_content)
                .unwrap_or_default();
            if !mime.starts_with("video/mp4") {
                continue;
            }
            let transfer = fmt
                .get("colorInfo")
                .and_then(Value::as_object)
                .and_then(|c| c.get("transferCharacteristics"))
                .and_then(primitive_content)
                .unwrap_or_default();
            let label = fmt
                .get("qualityLabel")
                .and_then(primitive_content)
                .unwrap_or_default();
            if label.to_ascii_lowercase().contains("hdr")
                || transfer.contains("2084")
                || transfer.contains("B67")
            {
                continue;
            }
            let codec = if mime.contains("avc1") {
                "avc1"
            } else if mime.contains("av01") {
                "av01"
            } else {
                continue;
            };
            let Some(height) = fmt
                .get("height")
                .and_then(primitive_content)
                .and_then(|s| s.parse::<i32>().ok())
                .filter(|&h| h > 0)
            else {
                continue;
            };
            let Some(url) = fmt.get("url").and_then(primitive_content) else {
                continue;
            };
            let width = fmt
                .get("width")
                .and_then(primitive_content)
                .and_then(|s| s.parse::<i32>().ok())
                .unwrap_or(0);
            let quality = quality_height_re()
                .captures(&label)
                .and_then(|c| c.get(1))
                .and_then(|m| m.as_str().parse::<i32>().ok())
                .unwrap_or(height);
            let Some(content_length) = fmt
                .get("contentLength")
                .and_then(primitive_content)
                .and_then(|s| s.parse::<i64>().ok())
            else {
                continue;
            };
            let Some(index_end) = fmt
                .get("indexRange")
                .and_then(Value::as_object)
                .and_then(|r| r.get("end"))
                .and_then(primitive_content)
                .and_then(|s| s.parse::<i64>().ok())
                .filter(|&e| (1..=4 * 1024 * 1024).contains(&e))
            else {
                continue;
            };
            out.push(MusicVideoFormat {
                url,
                codec: codec.to_string(),
                width,
                height,
                quality,
                content_length,
                index_end,
                user_agent: user_agent.to_string(),
            });
        }
    }
    out
}

pub fn extract_caption_tracks(response: &Value) -> Vec<MusicVideoCaptionTrack> {
    let mut out = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();
    for arr in find_arrays(response, "captionTracks") {
        for elem in arr {
            let Some(track) = elem.as_object() else {
                continue;
            };
            if track.get("kind").and_then(primitive_content).as_deref() == Some("asr") {
                continue;
            }
            let Some(base_url) = track
                .get("baseUrl")
                .and_then(primitive_content)
                .filter(|u| u.starts_with("http"))
            else {
                continue;
            };
            let Some(language_code) = track
                .get("languageCode")
                .and_then(primitive_content)
                .filter(|s| !rl_jvm::is_blank(s))
            else {
                continue;
            };
            let name = track
                .get("name")
                .map(all_run_text)
                .filter(|s| !rl_jvm::is_blank(s))
                .or_else(|| {
                    track
                        .get("name")
                        .and_then(Value::as_object)
                        .and_then(|n| n.get("simpleText"))
                        .and_then(primitive_content)
                })
                .unwrap_or_else(|| language_code.clone());
            if seen.insert((language_code.clone(), name.clone())) {
                out.push(MusicVideoCaptionTrack {
                    language_code,
                    name,
                    base_url,
                });
            }
        }
    }
    out
}

pub fn select_music_video_format<'a>(
    vision_formats: &'a [MusicVideoFormat],
    extended_formats: &'a [MusicVideoFormat],
    target_height: i32,
) -> Option<&'a MusicVideoFormat> {
    select_music_video_format_with_codec_pref(
        vision_formats,
        extended_formats,
        target_height,
        false,
    )
}

/// Selects a music video format by height while preferring H.264 (`avc1`) over AV1 (`av01`).
///
/// When `prefer_avc1_only` is `true` (e.g. Windows Media Foundation without `ffmpeg`), any
/// available `avc1` stream is strongly preferred across both `extended_formats` and
/// `vision_formats`, only falling back to `av01` if zero `avc1` formats exist anywhere.
pub fn select_music_video_format_with_codec_pref<'a>(
    vision_formats: &'a [MusicVideoFormat],
    extended_formats: &'a [MusicVideoFormat],
    target_height: i32,
    prefer_avc1_only: bool,
) -> Option<&'a MusicVideoFormat> {
    let pick_closest_in_pool =
        |pool: &'a [MusicVideoFormat], codec: &str| -> Option<&'a MusicVideoFormat> {
            let matching: Vec<&'a MusicVideoFormat> =
                pool.iter().filter(|f| f.codec == codec).collect();
            let mut best_ge: Option<&'a MusicVideoFormat> = None;
            for &cand in &matching {
                if cand.height >= target_height && best_ge.is_none_or(|b| cand.height < b.height) {
                    best_ge = Some(cand);
                }
            }
            if best_ge.is_some() {
                return best_ge;
            }
            let mut best_max: Option<&'a MusicVideoFormat> = None;
            for &cand in &matching {
                if best_max.is_none_or(|b| cand.height > b.height) {
                    best_max = Some(cand);
                }
            }
            best_max
        };

    if prefer_avc1_only {
        let pick_avc1 = |pool: &'a [MusicVideoFormat],
                         min_quality: i32|
         -> Option<&'a MusicVideoFormat> {
            let matching = pool.iter().filter(|f| {
                f.codec == "avc1" && (min_quality..=MAX_MUSIC_VIDEO_HEIGHT).contains(&f.quality)
            });
            let mut best_ge: Option<&'a MusicVideoFormat> = None;
            let mut best_max: Option<&'a MusicVideoFormat> = None;
            for cand in matching {
                if cand.quality >= target_height && best_ge.is_none_or(|b| cand.quality < b.quality)
                {
                    best_ge = Some(cand);
                }
                if best_max.is_none_or(|b| cand.quality > b.quality) {
                    best_max = Some(cand);
                }
            }
            best_ge.or(best_max)
        };
        let best_avc = if target_height > STANDARD_MUSIC_VIDEO_HEIGHT {
            pick_avc1(extended_formats, STANDARD_MUSIC_VIDEO_HEIGHT + 1)
                .or_else(|| pick_avc1(vision_formats, MIN_MUSIC_VIDEO_HEIGHT))
                .or_else(|| pick_avc1(extended_formats, MIN_MUSIC_VIDEO_HEIGHT))
        } else {
            pick_avc1(vision_formats, MIN_MUSIC_VIDEO_HEIGHT)
                .or_else(|| pick_avc1(extended_formats, MIN_MUSIC_VIDEO_HEIGHT))
        };
        if best_avc.is_some() {
            return best_avc;
        }
    }

    let standard = pick_closest_in_pool(vision_formats, "avc1")
        .or_else(|| pick_closest_in_pool(vision_formats, "av01"));
    let sharper = if target_height > STANDARD_MUSIC_VIDEO_HEIGHT {
        let higher: Vec<&'a MusicVideoFormat> = extended_formats
            .iter()
            .filter(|f| f.codec == "av01" || f.codec == "avc1")
            .filter(|f| {
                ((STANDARD_MUSIC_VIDEO_HEIGHT + 1)..=MAX_MUSIC_VIDEO_HEIGHT).contains(&f.quality)
            })
            .collect();
        let pick_sharper = |codec: Option<&str>| -> Option<&'a MusicVideoFormat> {
            let matching: Vec<&'a MusicVideoFormat> = higher
                .iter()
                .copied()
                .filter(|f| codec.is_none_or(|c| f.codec == c))
                .collect();
            let mut best_ge: Option<&'a MusicVideoFormat> = None;
            for &cand in &matching {
                if cand.quality >= target_height && best_ge.is_none_or(|b| cand.quality < b.quality)
                {
                    best_ge = Some(cand);
                }
            }
            if best_ge.is_some() {
                return best_ge;
            }
            let mut best_max: Option<&'a MusicVideoFormat> = None;
            for &cand in &matching {
                if best_max.is_none_or(|b| cand.quality > b.quality) {
                    best_max = Some(cand);
                }
            }
            best_max
        };
        let picked = pick_sharper(Some("avc1")).or_else(|| pick_sharper(None));
        picked.filter(|f| f.quality > standard.map_or(0, |s| s.quality))
    } else {
        None
    };

    sharper.or(standard)
}

pub fn parse_ios_hls_audio_variant(
    master_playlist: &str,
    master_url: &str,
    low_quality: bool,
) -> Option<String> {
    let base = Url::parse(master_url).ok();
    let mut tracks: Vec<(String, String)> = Vec::new();
    for line in master_playlist.lines() {
        if line.starts_with("#EXT-X-MEDIA:")
            && line.contains("TYPE=AUDIO")
            && let Some(uri_cap) = ext_x_media_uri_re().captures(line)
            && let Some(uri_m) = uri_cap.get(1)
        {
            let uri = uri_m.as_str();
            let resolved = base
                .as_ref()
                .and_then(|b| b.join(uri).ok())
                .map_or_else(|| uri.to_string(), |u| u.to_string());
            let group = ext_x_media_group_re()
                .captures(line)
                .and_then(|c| c.get(1))
                .map_or_else(String::new, |m| m.as_str().to_string());
            tracks.push((group, resolved));
        }
    }

    let wanted = if low_quality { "233" } else { "234" };
    if let Some((_, u)) = tracks.iter().find(|(g, _)| g == wanted) {
        return Some(u.clone());
    }
    let mut best: Option<(i32, &str)> = None;
    for (g, u) in &tracks {
        let num = g.parse::<i32>().unwrap_or(0);
        if best.is_none_or(|(b_num, _)| num > b_num) {
            best = Some((num, u.as_str()));
        }
    }
    best.map(|(_, u)| u.to_string())
}

fn probe_range_with_agent(agent: &Agent, remote_url: &str, user_agent: &str, start: i64) -> bool {
    let range = format!("bytes={start}-{start}");
    let Ok(mut resp) = agent
        .get(remote_url)
        .header("User-Agent", user_agent)
        .header("Accept-Encoding", "identity")
        .header("Range", &range)
        .call()
    else {
        return false;
    };
    let status = resp.status().as_u16();
    if status != 200 && status != 206 {
        return false;
    }
    let mut byte = [0_u8; 1];
    resp.body_mut()
        .as_reader()
        .read(&mut byte)
        .is_ok_and(|n| n > 0)
}

fn can_start_stream_with_agent(agent: &Agent, remote_url: &str, user_agent: Option<&str>) -> bool {
    let points = can_start_stream_probe_points(remote_url);
    let ua = user_agent.unwrap_or(DEFAULT_USER_AGENT);
    if points.len() <= 1 {
        return points
            .into_iter()
            .all(|p| probe_range_with_agent(agent, remote_url, ua, p));
    }
    let handles: Vec<_> = points
        .into_iter()
        .map(|p| {
            let ag = agent.clone();
            let url = remote_url.to_string();
            let ua_s = ua.to_string();
            thread::spawn(move || probe_range_with_agent(&ag, &url, &ua_s, p))
        })
        .collect();
    handles.into_iter().all(|h| h.join().unwrap_or(false))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Multi-client InnerTube stream resolver & race coordinator with 10-min URL cache.
#[derive(Clone)]
pub struct StreamResolver {
    agent: Agent,
    cipher: Arc<CipherDeobfuscator>,
    visitor_data: Arc<Mutex<(Option<String>, u64)>>,
    visitor_fetch_lock: Arc<Mutex<()>>,
    stream_cache: Arc<Mutex<HashMap<String, CachedStream>>>,
    pub low_quality: bool,
}

impl Default for StreamResolver {
    fn default() -> Self {
        Self::new(Arc::new(CipherDeobfuscator::new()), false)
    }
}

impl StreamResolver {
    pub fn new(cipher: Arc<CipherDeobfuscator>, low_quality: bool) -> Self {
        let agent: Agent = Agent::config_builder()
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .timeout_connect(Some(Duration::from_secs(6)))
            .timeout_recv_body(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .build()
            .into();
        Self {
            agent,
            cipher,
            visitor_data: Arc::new(Mutex::new((None, 0))),
            visitor_fetch_lock: Arc::new(Mutex::new(())),
            stream_cache: Arc::new(Mutex::new(HashMap::new())),
            low_quality,
        }
    }

    pub fn seed_visitor_data(&self, vd: &str) {
        let trimmed = rl_jvm::trim(vd);
        if rl_jvm::is_blank(trimmed) {
            return;
        }
        if let Ok(mut guard) = self.visitor_data.lock() {
            guard.0 = Some(trimmed.to_string());
            guard.1 = 0;
        }
    }

    pub fn playback_visitor_data(&self) -> Option<String> {
        let now = now_ms();
        if let Ok(guard) = self.visitor_data.lock() {
            if let Some(ref vd) = guard.0 {
                return Some(vd.clone());
            }
            if now < guard.1 {
                return None;
            }
        }
        let _fetch_guard = self.visitor_fetch_lock.lock().ok();
        let now2 = now_ms();
        if let Ok(guard) = self.visitor_data.lock() {
            if let Some(ref vd) = guard.0 {
                return Some(vd.clone());
            }
            if now2 < guard.1 {
                return None;
            }
        }
        let fetched = self.fetch_anonymous_visitor_data();
        if let Ok(mut guard) = self.visitor_data.lock() {
            if let Some(ref vd) = fetched {
                guard.0 = Some(vd.clone());
                guard.1 = 0;
            } else {
                guard.1 = now_ms() + 1_500;
            }
        }
        fetched
    }

    fn fetch_anonymous_visitor_data(&self) -> Option<String> {
        let mut resp = self
            .agent
            .get("https://music.youtube.com/")
            .header("User-Agent", DEFAULT_STREAM_USER_AGENT)
            .header("Accept-Language", "en-US,en;q=0.9")
            .call()
            .ok()?;
        let html = resp.body_mut().read_to_string().ok()?;
        visitor_data_re()
            .captures(&html)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str().to_string())
            .filter(|s| !rl_jvm::is_blank(s))
    }

    fn player_request(&self, video_id: &str, client: &PlaybackClient) -> Option<Value> {
        let visitor_data = if client.send_visitor_data {
            Some(self.playback_visitor_data()?)
        } else {
            None
        };
        let visitor_extra = visitor_data
            .as_ref()
            .and_then(|v| serde_json::to_string(v).ok())
            .map(|quoted| format!(",\"visitorData\":{quoted}"))
            .unwrap_or_default();
        let extras = if rl_jvm::is_blank(client.context_extras) {
            String::new()
        } else {
            format!(",{}", client.context_extras)
        };
        let body = format!(
            "{{\"context\":{{\"client\":{{\"clientName\":\"{}\",\"clientVersion\":\"{}\",\"hl\":\"en\",\"gl\":\"US\"{}{extras}{visitor_extra}}}}},\"videoId\":\"{video_id}\",\"contentCheckOk\":true,\"racyCheckOk\":true}}",
            client.name, client.version, ""
        );
        let mut req = self
            .agent
            .post("https://music.youtube.com/youtubei/v1/player?prettyPrint=false")
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("Cache-Control", "no-cache")
            .header("User-Agent", client.user_agent)
            .header("X-Goog-Api-Format-Version", "1")
            .header("X-YouTube-Client-Name", client.id)
            .header("X-YouTube-Client-Version", client.version)
            .header("X-Origin", "https://music.youtube.com")
            .header("Origin", "https://music.youtube.com")
            .header("Referer", "https://music.youtube.com/");
        if let Some(ref vd) = visitor_data {
            req = req.header("X-Goog-Visitor-Id", vd);
        }
        let mut resp = req.send(&body).ok()?;
        let text = resp.body_mut().read_to_string().ok()?;
        let root: Value = serde_json::from_str(&text).ok()?;
        if !is_player_for(&root, video_id) {
            return None;
        }
        if let Ok(mut guard) = self.visitor_data.lock()
            && guard.0.is_none()
            && let Some(vd) = root
                .get("responseContext")
                .and_then(|r| r.get("visitorData"))
                .and_then(primitive_content)
                .filter(|s| !rl_jvm::is_blank(s))
        {
            guard.0 = Some(vd);
        }
        let _ = extract_loudness_db(&root);
        let _ = find_string(&root, "videoId");
        Some(root)
    }

    pub fn fetch_innertube_url(&self, video_id: &str, client: &PlaybackClient) -> Option<String> {
        self.fetch_innertube_url_with_quality(video_id, client, self.low_quality)
    }

    /// Quality-aware variant of [`Self::fetch_innertube_url`] honoring KMP `low_quality` preference.
    pub fn fetch_innertube_url_with_quality(
        &self,
        video_id: &str,
        client: &PlaybackClient,
        low_quality: bool,
    ) -> Option<String> {
        let never_cancel = AtomicBool::new(false);
        self.fetch_innertube_url_cancellable(video_id, client, low_quality, &never_cancel)
    }

    fn fetch_innertube_url_cancellable(
        &self,
        video_id: &str,
        client: &PlaybackClient,
        low_quality: bool,
        cancel: &AtomicBool,
    ) -> Option<String> {
        let root = self.player_request(video_id, client)?;
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        let best = select_best_audio_format(&root, false, low_quality)?;
        let url = best.get("url").and_then(primitive_content);
        if let Some(ref u) = url
            && !client.requires_js_player
        {
            return Some(u.clone());
        }
        let deciphered = match url {
            Some(u) => Some(u),
            None => {
                if cancel.load(Ordering::Acquire) {
                    return None;
                }
                best.get("signatureCipher")
                    .and_then(primitive_content)
                    .and_then(|c| self.cipher.deobfuscate_stream_url(&c))
            }
        }?;
        if cancel.load(Ordering::Acquire) {
            return None;
        }
        Some(self.cipher.transform_n_param_in_url(&deciphered))
    }

    /// Races all enabled InnerTube clients (+ optional `yt-dlp` fallback after 1500 ms) and caches winner for 10 min.
    pub fn resolve_stream(
        &self,
        video_id: &str,
        allow_slow_fallback: bool,
        enabled_sources: Option<&HashSet<String>>,
    ) -> Option<CachedStream> {
        self.resolve_stream_with_quality(
            video_id,
            allow_slow_fallback,
            enabled_sources,
            self.low_quality,
        )
    }

    /// Quality-aware variant of [`Self::resolve_stream`] honoring KMP `low_quality` preference.
    pub fn resolve_stream_with_quality(
        &self,
        video_id: &str,
        allow_slow_fallback: bool,
        enabled_sources: Option<&HashSet<String>>,
        low_quality: bool,
    ) -> Option<CachedStream> {
        let cache_key = format!("{video_id}:{}", if low_quality { "low" } else { "high" });
        let now = now_ms();
        if let Ok(guard) = self.stream_cache.lock()
            && let Some(cached) = guard.get(&cache_key)
            && cached.valid_until_ms > now
        {
            return Some(cached.clone());
        }

        let (tx, rx) = mpsc::channel::<CachedStream>();
        let clients: Vec<PlaybackClient> = PLAYBACK_CLIENTS
            .iter()
            .filter(|c| enabled_sources.is_none_or(|set| set.contains(c.name)))
            .cloned()
            .collect();
        let has_direct_client = clients.iter().any(|c| !c.requires_js_player);
        let enable_yt_dlp =
            allow_slow_fallback && enabled_sources.is_none_or(|set| set.contains("YTDLP"));

        let cancelled = Arc::new(AtomicBool::new(false));
        for client in clients {
            let resolver = self.clone();
            let vid = video_id.to_string();
            let tx_c = tx.clone();
            let cancel = Arc::clone(&cancelled);
            thread::spawn(move || {
                // Defer JS-ciphered clients briefly when direct (non-JS) clients are active so
                // fast direct winners prevent initializing the heavy `boa_engine` JS VM at all.
                if client.requires_js_player && has_direct_client {
                    const JS_CLIENT_START_DELAY_MS: u64 = 650;
                    let mut slept = 0_u64;
                    while slept < JS_CLIENT_START_DELAY_MS {
                        if cancel.load(Ordering::Acquire) {
                            return;
                        }
                        let step = (JS_CLIENT_START_DELAY_MS - slept).min(25);
                        thread::sleep(Duration::from_millis(step));
                        slept += step;
                    }
                }
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                if let Some(url) =
                    resolver.fetch_innertube_url_cancellable(&vid, &client, low_quality, &cancel)
                {
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    let playable =
                        can_start_stream_with_agent(&resolver.agent, &url, Some(client.user_agent))
                            || (!cancel.load(Ordering::Acquire) && {
                                thread::sleep(Duration::from_millis(120));
                                !cancel.load(Ordering::Acquire)
                                    && can_start_stream_with_agent(
                                        &resolver.agent,
                                        &url,
                                        Some(client.user_agent),
                                    )
                            });
                    if playable && !cancel.load(Ordering::Acquire) {
                        let _ = tx_c.send(CachedStream {
                            url,
                            user_agent: client.user_agent.to_string(),
                            valid_until_ms: now_ms() + 10 * 60_000,
                            source: format!("{}/{}", client.name, client.version),
                        });
                    }
                }
            });
        }

        if enable_yt_dlp {
            let vid = video_id.to_string();
            let tx_y = tx.clone();
            let cancel = Arc::clone(&cancelled);
            let agent = self.agent.clone();
            thread::spawn(move || {
                let mut slept = 0_u64;
                while slept < YT_DLP_START_DELAY_MS {
                    if cancel.load(Ordering::Acquire) {
                        return;
                    }
                    let step = (YT_DLP_START_DELAY_MS - slept).min(50);
                    thread::sleep(Duration::from_millis(step));
                    slept += step;
                }
                if cancel.load(Ordering::Acquire) {
                    return;
                }
                if let Some(url) = resolve_via_yt_dlp(&vid)
                    && !cancel.load(Ordering::Acquire)
                    && can_start_stream_with_agent(&agent, &url, Some(DEFAULT_STREAM_USER_AGENT))
                {
                    let _ = tx_y.send(CachedStream {
                        url,
                        user_agent: DEFAULT_STREAM_USER_AGENT.to_string(),
                        valid_until_ms: now_ms() + 10 * 60_000,
                        source: "yt-dlp".into(),
                    });
                }
            });
        }

        drop(tx);
        let winner = rx.recv().ok();
        cancelled.store(true, Ordering::Release);

        if let Some(ref w) = winner
            && let Ok(mut guard) = self.stream_cache.lock()
        {
            guard.insert(cache_key, w.clone());
        }
        winner
    }

    fn fetch_mv_player_pools(
        &self,
        video_id: &str,
    ) -> (
        Vec<MusicVideoFormat>,
        Vec<MusicVideoFormat>,
        Vec<MusicVideoCaptionTrack>,
    ) {
        let vision_client = PLAYBACK_CLIENTS.iter().find(|c| c.name == "VISIONOS");
        let avr_client = PLAYBACK_CLIENTS.iter().rfind(|c| c.name == "ANDROID_VR");

        let ((mut vision_formats, vision_captions), (mut ext_formats, mut captions)) =
            std::thread::scope(|s| {
                let h_vision = s.spawn(|| {
                    if let Some(vision) = vision_client
                        && let Some(root) = self.player_request(video_id, vision)
                    {
                        (
                            extract_music_video_formats(&root, vision.user_agent),
                            extract_caption_tracks(&root),
                        )
                    } else {
                        (Vec::new(), Vec::new())
                    }
                });
                let h_avr = s.spawn(|| {
                    if let Some(avr) = avr_client
                        && let Some(root) = self.player_request(video_id, avr)
                    {
                        (
                            extract_music_video_formats(&root, avr.user_agent),
                            extract_caption_tracks(&root),
                        )
                    } else {
                        (Vec::new(), Vec::new())
                    }
                });
                (
                    h_vision.join().unwrap_or_default(),
                    h_avr.join().unwrap_or_default(),
                )
            });

        if captions.is_empty() && !vision_captions.is_empty() {
            captions = vision_captions;
        }
        if vision_formats.is_empty() || captions.is_empty() {
            if let Some(ios) = PLAYBACK_CLIENTS.iter().find(|c| c.name == "IOS")
                && let Some(root) = self.player_request(video_id, ios)
            {
                if vision_formats.is_empty() && ext_formats.is_empty() {
                    ext_formats = extract_music_video_formats(&root, ios.user_agent);
                }
                if captions.is_empty() {
                    captions = extract_caption_tracks(&root);
                }
            }
        }
        if vision_formats.is_empty() {
            vision_formats = std::mem::take(&mut ext_formats);
        }
        (vision_formats, ext_formats, captions)
    }

    pub fn music_video_options(&self, video_id: &str) -> MusicVideoOptions {
        let (vision_formats, ext_formats, captions) = self.fetch_mv_player_pools(video_id);

        let mut heights: Vec<i32> = vision_formats
            .iter()
            .map(|f| f.quality)
            .filter(|&q| q <= STANDARD_MUSIC_VIDEO_HEIGHT)
            .chain(
                ext_formats
                    .iter()
                    .map(|f| f.quality)
                    .filter(|&q| q > STANDARD_MUSIC_VIDEO_HEIGHT),
            )
            .filter(|q| (MIN_MUSIC_VIDEO_HEIGHT..=MAX_MUSIC_VIDEO_HEIGHT).contains(q))
            .collect();
        heights.sort_unstable_by(|a, b| b.cmp(a));
        heights.dedup();
        MusicVideoOptions { heights, captions }
    }

    /// Fetches the smallest `audio/webm; codecs="opus"` direct URL + UA (`AudioAlignment.kt`)
    /// so song↔MV audio alignment downloads ~1 MB quickly in chunks, falling back to `resolve_stream`.
    pub fn resolve_alignment_opus_stream(&self, video_id: &str) -> Option<(String, String)> {
        if let Some(vision) = PLAYBACK_CLIENTS.iter().find(|c| c.name == "VISIONOS")
            && let Some(root) = self.player_request(video_id, vision)
            && let Some(best) = select_best_audio_format(&root, false, true)
            && let Some(url) = best.get("url").and_then(primitive_content)
        {
            return Some((url, vision.user_agent.to_string()));
        }
        self.resolve_stream(video_id, true, None)
            .map(|c| (c.url, c.user_agent))
    }

    pub fn resolve_music_video_stream(
        &self,
        video_id: &str,
        preferred_height: Option<i32>,
    ) -> Option<(MusicVideoFormat, Vec<i32>, Vec<MusicVideoCaptionTrack>)> {
        self.resolve_music_video_stream_with_codec_pref(video_id, preferred_height, false)
    }

    pub fn resolve_music_video_stream_with_codec_pref(
        &self,
        video_id: &str,
        preferred_height: Option<i32>,
        prefer_avc1_only: bool,
    ) -> Option<(MusicVideoFormat, Vec<i32>, Vec<MusicVideoCaptionTrack>)> {
        let (vision_formats, ext_formats, captions) = self.fetch_mv_player_pools(video_id);

        let standard_pool: Vec<MusicVideoFormat> = vision_formats
            .iter()
            .filter(|f| f.quality <= STANDARD_MUSIC_VIDEO_HEIGHT)
            .cloned()
            .collect();
        let fallback_standard_pool: Vec<MusicVideoFormat> = if standard_pool.is_empty() {
            ext_formats
                .iter()
                .filter(|f| f.quality <= STANDARD_MUSIC_VIDEO_HEIGHT)
                .cloned()
                .collect()
        } else {
            standard_pool
        };

        let mut all_formats: Vec<MusicVideoFormat> = fallback_standard_pool
            .iter()
            .cloned()
            .chain(
                ext_formats
                    .iter()
                    .filter(|f| f.quality > STANDARD_MUSIC_VIDEO_HEIGHT)
                    .cloned(),
            )
            .filter(|f| (MIN_MUSIC_VIDEO_HEIGHT..=MAX_MUSIC_VIDEO_HEIGHT).contains(&f.quality))
            .collect();
        if all_formats.is_empty() {
            all_formats = vision_formats
                .iter()
                .chain(ext_formats.iter())
                .filter(|f| (MIN_MUSIC_VIDEO_HEIGHT..=MAX_MUSIC_VIDEO_HEIGHT).contains(&f.quality))
                .cloned()
                .collect();
        }

        let mut heights: Vec<i32> = all_formats.iter().map(|f| f.quality).collect();
        heights.sort_unstable_by(|a, b| b.cmp(a));
        heights.dedup();

        let target = preferred_height.unwrap_or(1080);
        let picked = select_music_video_format_with_codec_pref(
            &fallback_standard_pool,
            &ext_formats,
            target,
            prefer_avc1_only,
        )
        .or_else(|| all_formats.iter().max_by_key(|f| f.quality))
        .cloned()?;
        Some((picked, heights, captions))
    }
}

fn resolve_via_yt_dlp(video_id: &str) -> Option<String> {
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = video_id;
        return None;
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let url = format!("https://music.youtube.com/watch?v={video_id}");
        let mut cmd = Command::new("yt-dlp");
        cmd.args(["-f", "bestaudio", "--get-url", "--no-playlist", &url]);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt as _;
            cmd.creation_flags(0x0800_0000);
        }
        let out = cmd.output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        text.lines()
            .map(str::trim)
            .find(|l| l.starts_with("http"))
            .map(ToString::to_string)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn audio_selection_prefers_webm_then_bitrate() {
        let resp = json!({
            "videoDetails": {"videoId": "vidA"},
            "playerConfig": {"audioConfig": {"loudnessDb": -7.5}},
            "streamingData": {
                "adaptiveFormats": [
                    {"mimeType": "audio/mp4; codecs=\"mp4a.40.2\"", "bitrate": 128000, "url": "https://aac"},
                    {"mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 64000, "url": "https://opus64"},
                    {"mimeType": "audio/webm; codecs=\"opus\"", "bitrate": 160000, "url": "https://opus160"}
                ]
            }
        });
        assert!(is_player_for(&resp, "vidA"));
        assert!(!is_player_for(&resp, "other"));
        assert_eq!(extract_loudness_db(&resp), Some(-7.5));

        let high = select_best_audio_format(&resp, false, false).expect("high");
        assert_eq!(high["url"], "https://opus160");
        let low = select_best_audio_format(&resp, false, true).expect("low");
        assert_eq!(low["url"], "https://opus64");
        let ios = select_best_audio_format(&resp, true, false).expect("ios");
        assert_eq!(ios["url"], "https://aac");
    }

    #[test]
    fn extracts_mv_formats_and_captions_filtering_hdr_and_asr() {
        let resp = json!({
            "streamingData": {
                "adaptiveFormats": [
                    {
                        "mimeType": "video/mp4; codecs=\"avc1.640028\"",
                        "width": 1920,
                        "height": 800,
                        "qualityLabel": "1080p",
                        "contentLength": "5000000",
                        "indexRange": {"start": "700", "end": "1400"},
                        "url": "https://v1080"
                    },
                    {
                        "mimeType": "video/mp4; codecs=\"av01.0.05M.08\"",
                        "width": 3840,
                        "height": 2160,
                        "qualityLabel": "2160p HDR",
                        "colorInfo": {"transferCharacteristics": "TRANSFER_CHARACTERISTICS_SMPTEST2084"},
                        "contentLength": "9000000",
                        "indexRange": {"start": "700", "end": "1400"},
                        "url": "https://vhdr"
                    }
                ]
            },
            "captions": {
                "playerCaptionsTracklistRenderer": {
                    "captionTracks": [
                        {"baseUrl": "https://c/asr", "languageCode": "en", "kind": "asr", "name": {"simpleText": "English (auto)"}},
                        {"baseUrl": "https://c/en", "languageCode": "en", "name": {"runs": [{"text": "English"}]}}
                    ]
                }
            }
        });
        let fmts = extract_music_video_formats(&resp, "UA");
        assert_eq!(fmts.len(), 1);
        assert_eq!(fmts[0].quality, 1080);
        assert_eq!(fmts[0].height, 800);

        let caps = extract_caption_tracks(&resp);
        assert_eq!(caps.len(), 1);
        assert_eq!(caps[0].language_code, "en");
        assert_eq!(caps[0].name, "English");
    }

    #[test]
    fn select_music_video_format_prefers_avc1_over_av01() {
        let fmt = |url: &str, codec: &str, quality: i32| MusicVideoFormat {
            url: url.into(),
            codec: codec.into(),
            width: 1280,
            height: quality,
            quality,
            content_length: 1_000_000,
            index_end: 1200,
            user_agent: "UA".into(),
        };
        let vision = vec![
            fmt("https://av01-720", "av01", 720),
            fmt("https://avc1-720", "avc1", 720),
            fmt("https://avc1-1080", "avc1", 1080),
        ];
        let picked = select_music_video_format(&vision, &[], 720).expect("picked");
        assert_eq!(picked.url, "https://avc1-720");

        let av01_only = vec![fmt("https://av01-720", "av01", 720)];
        let extended_1440 = vec![fmt("https://ext-avc1-1440", "avc1", 1440)];
        let picked_std = select_music_video_format(&av01_only, &extended_1440, 720).expect("std");
        assert_eq!(picked_std.url, "https://av01-720");
        let picked_uhd = select_music_video_format(&av01_only, &extended_1440, 1440).expect("uhd");
        assert_eq!(picked_uhd.url, "https://ext-avc1-1440");

        let avc_720 = vec![fmt("https://avc1-720", "avc1", 720)];
        let ext_av01_1080 = vec![fmt("https://ext-av01-1080", "av01", 1080)];
        let picked_mf =
            select_music_video_format_with_codec_pref(&avc_720, &ext_av01_1080, 1080, true)
                .expect("prefer_avc1_only");
        assert_eq!(picked_mf.url, "https://avc1-720");
    }

    #[test]
    fn select_music_video_format_prefer_avc1_prefers_visionos_over_extended_at_standard_heights() {
        let fmt = |url: &str, codec: &str, quality: i32| MusicVideoFormat {
            url: url.into(),
            codec: codec.into(),
            width: 1280,
            height: quality,
            quality,
            content_length: 1_000_000,
            index_end: 1200,
            user_agent: "UA".into(),
        };
        let vision = vec![
            fmt("https://vision-avc1-720", "avc1", 720),
            fmt("https://vision-avc1-1080", "avc1", 1080),
        ];
        let ios_ext = vec![
            fmt("https://ios-avc1-720", "avc1", 720),
            fmt("https://ios-avc1-1080", "avc1", 1080),
        ];
        assert_eq!(
            select_music_video_format_with_codec_pref(&vision, &ios_ext, 1080, true)
                .expect("1080")
                .url,
            "https://vision-avc1-1080"
        );
        assert_eq!(
            select_music_video_format_with_codec_pref(&vision, &ios_ext, 720, true)
                .expect("720")
                .url,
            "https://vision-avc1-720"
        );
        // Without >1080p avc1 in extended pool, 1440 target still picks VISIONOS 1080p over IOS 1080p.
        assert_eq!(
            select_music_video_format_with_codec_pref(&vision, &ios_ext, 1440, true)
                .expect("1440-fallback")
                .url,
            "https://vision-avc1-1080"
        );
        // With genuine >1080p avc1 in extended pool, 1440 target uses the 1440p extended stream.
        let ext_1440 = vec![
            fmt("https://ios-avc1-1080", "avc1", 1080),
            fmt("https://avr-avc1-1440", "avc1", 1440),
        ];
        assert_eq!(
            select_music_video_format_with_codec_pref(&vision, &ext_1440, 1440, true)
                .expect("1440")
                .url,
            "https://avr-avc1-1440"
        );
        // Falls back to extended avc1 when vision only has av01.
        let vision_av01 = vec![fmt("https://vision-av01-1080", "av01", 1080)];
        assert_eq!(
            select_music_video_format_with_codec_pref(&vision_av01, &ios_ext, 1080, true)
                .expect("ext-fallback")
                .url,
            "https://ios-avc1-1080"
        );
    }

    #[test]
    fn playback_clients_match_kmp_send_visitor_data() {
        for client in PLAYBACK_CLIENTS {
            assert_eq!(
                client.send_visitor_data,
                client.name == "VISIONOS",
                "unexpected send_visitor_data for {}",
                client.name
            );
        }
    }

    #[test]
    #[ignore]
    fn resolve_live_tonight() {
        let resolver = StreamResolver::default();
        let vd = resolver.playback_visitor_data();
        eprintln!(
            "visitor_data present={} len={}",
            vd.is_some(),
            vd.as_ref().map_or(0, |s| s.len())
        );
        for client in PLAYBACK_CLIENTS {
            let url = resolver.fetch_innertube_url("AsJIueO_Q9E", client);
            let playable = url.as_deref().is_some_and(|u| {
                can_start_stream_with_agent(&resolver.agent, u, Some(client.user_agent))
            });
            eprintln!(
                "client={}/{} has_url={} playable={}",
                client.name,
                client.version,
                url.is_some(),
                playable
            );
        }
        let won = resolver.resolve_stream("AsJIueO_Q9E", true, None);
        eprintln!(
            "resolve_stream won={} source={:?}",
            won.is_some(),
            won.as_ref().map(|w| &w.source)
        );
        assert!(won.is_some(), "expected AsJIueO_Q9E stream to resolve");
    }
}
