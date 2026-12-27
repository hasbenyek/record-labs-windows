//! InnerTube HTTP client for browse, search, account validation, cookie rotation,
//! and Scotty resumable playlist cover uploads.
//!
//! Ported from `WindowsMusicRepository.kt`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use rl_core::models::Track;
use serde_json::{Value, json};
use ureq::Agent;

use crate::auth::{
    GoogleSession, has_volatile_session_cookies, is_account_menu_definitely_signed_out,
    is_account_menu_signed_in, merge_rotated_cookies, parse_account_profile_from_items,
    parse_account_profile_from_menu, refused_as_signed_out, sapisid_hash,
    strip_volatile_session_cookies,
};
use crate::models::{
    AccountPlaylistItem, AccountPlaylistsResult, CatalogItem, CatalogPageData,
    GoogleAccountProfile, HomeFeed, HomeItem, SearchResults,
};
use crate::parse::{
    all_run_text, augment_artist_video_shelves, augment_playlist_tracks, best_artwork_url,
    catalog_items, extract_next_continuation, find_objects, find_objects_in_obj, find_string,
    find_string_in_obj, flex_text, home_item_from_two_row, parse_catalog_page_offline,
    parse_home_feed, parse_home_shelf_items, parse_search_offline, top_result_from_card,
    track_from_search_item,
};

fn remote_count_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(\d[\d.,]*)\s+(?:songs?|tracks?|lagu)").expect("INFALLIBLE: static regex")
    })
}

pub fn parse_remote_count_from_subtitle(subtitle: &str) -> Option<i32> {
    let cap = remote_count_re().captures(subtitle)?.get(1)?.as_str();
    let digits: String = cap.chars().filter(char::is_ascii_digit).collect();
    if digits.is_empty() {
        None
    } else {
        digits.parse::<i32>().ok()
    }
}

fn visitor_data_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r#""(?:VISITOR_DATA|visitorData)"\s*:\s*"([^"]+)""#)
            .expect("INFALLIBLE: static regex")
    })
}

pub const API_KEY: &str = "AIzaSyC9XL3ZjWddXya6X74dJoCTL-WEYFDNX3";
pub const CLIENT_VERSION: &str = "1.20260806.01.00";
pub const DEFAULT_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131 Safari/537.36";
pub const FIREFOX_UPLOAD_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64; rv:140.0) Gecko/20100101 Firefox/140.0";

const MUSIC_ORIGIN: &str = "https://music.youtube.com";
const PLAYLIST_UPLOAD_URL: &str =
    "https://music.youtube.com/playlist_image_upload/playlist_custom_thumbnail";

fn clean_page_id(raw: &str) -> &str {
    rl_jvm::trim(raw.split("||").next().unwrap_or(""))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatedHistoryEntry {
    pub track: Track,
    pub approx_at_ms: i64,
    pub bucket_label: String,
}

fn unix_ms_to_ym(unix_ms: i64) -> (i32, u32) {
    let days = unix_ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = (y + if m <= 2 { 1 } else { 0 }) as i32;
    (year, m)
}

fn ymd_to_unix_ms_ytm(year: i32, month: u32, day: u32) -> i64 {
    let y = i64::from(year) - if month <= 2 { 1 } else { 0 };
    let m = i64::from(month);
    let d = i64::from(day);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    days * 86_400 * 1_000
}

fn month_number_from_name(token: &str) -> Option<u32> {
    match token.to_ascii_lowercase().as_str() {
        "january" | "januari" | "jan" => Some(1),
        "february" | "februari" | "feb" => Some(2),
        "march" | "maret" | "mar" => Some(3),
        "april" | "apr" => Some(4),
        "may" | "mei" => Some(5),
        "june" | "juni" | "jun" => Some(6),
        "july" | "juli" | "jul" => Some(7),
        "august" | "agustus" | "aug" | "agu" => Some(8),
        "september" | "sep" | "sept" => Some(9),
        "october" | "oktober" | "oct" | "okt" => Some(10),
        "november" | "nov" => Some(11),
        "december" | "desember" | "dec" | "des" => Some(12),
        _ => None,
    }
}

/// Maps a YouTube Music `FEmusic_history` shelf heading (`Today`, `Yesterday`, `November 2026`, etc.)
/// into an approximate UTC Unix timestamp in milliseconds.
pub fn parse_ytm_history_bucket_ms(label: &str, now_ms: i64) -> i64 {
    let lower = label.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "today" || lower == "hari ini" {
        return now_ms;
    }
    if lower == "yesterday" || lower == "kemarin" {
        return (now_ms - 86_400_000).max(0);
    }
    if lower == "this week" || lower == "minggu ini" {
        return (now_ms - 3 * 86_400_000).max(0);
    }
    if lower == "last week" || lower == "minggu lalu" {
        return (now_ms - 10 * 86_400_000).max(0);
    }
    let (cur_year, cur_month) = unix_ms_to_ym(now_ms);
    if lower == "this month" || lower == "bulan ini" {
        return ymd_to_unix_ms_ytm(cur_year, cur_month, 15).min(now_ms);
    }
    if lower == "last month" || lower == "bulan lalu" {
        let (y, m) = if cur_month == 1 {
            (cur_year - 1, 12)
        } else {
            (cur_year, cur_month - 1)
        };
        return ymd_to_unix_ms_ytm(y, m, 15);
    }

    let mut found_month: Option<u32> = None;
    let mut found_year: Option<i32> = None;
    for part in lower.split_whitespace() {
        let clean = part.trim_matches(|c: char| !c.is_ascii_alphanumeric());
        if found_month.is_none() {
            found_month = month_number_from_name(clean);
        }
        if found_year.is_none()
            && clean.len() == 4
            && let Ok(y) = clean.parse::<i32>()
            && (2005..=2100).contains(&y)
        {
            found_year = Some(y);
        }
    }
    if let Some(m) = found_month {
        let y = found_year.unwrap_or_else(|| {
            if m > cur_month {
                cur_year - 1
            } else {
                cur_year
            }
        });
        return ymd_to_unix_ms_ytm(y, m, 15);
    }
    now_ms
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybackTrackingUrls {
    pub playback_url: Option<String>,
    pub watchtime_url: Option<String>,
}

/// Generates a 16-character base64url CPN identical to `YouTube.kt:3066-3075`.
pub fn generate_cpn(seed: u64) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789-_";
    let mut x = if seed == 0 {
        0x9e37_79b9_7f4a_7c15
    } else {
        seed
    };
    let mut out = String::with_capacity(16);
    for _ in 0..16 {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let idx = (x as usize) % ALPHABET.len();
        out.push(ALPHABET[idx] as char);
    }
    out
}

fn minimal_percent_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Appends YouTube Music videostats playback/watchtime query parameters (`InnerTube.kt:264-281`).
pub fn build_playback_telemetry_url(
    base_url: &str,
    cpn: &str,
    playlist_id: Option<&str>,
    watchtime: Option<(f64, f64)>,
) -> String {
    let sep = if base_url.contains('?') { '&' } else { '?' };
    let mut out = format!(
        "{base_url}{sep}c=WEB_REMIX&cver={}&cpn={}&ver=2",
        minimal_percent_encode(CLIENT_VERSION),
        minimal_percent_encode(cpn),
    );
    if let Some(pid) = playlist_id.filter(|s| !rl_jvm::is_blank(s)) {
        let ep = minimal_percent_encode(pid);
        out.push_str(&format!(
            "&list={ep}&referrer={}",
            minimal_percent_encode(&format!("https://music.youtube.com/playlist?list={pid}"))
        ));
    }
    if let Some((watched_secs, duration_secs)) = watchtime {
        let et = watched_secs.max(1.0);
        let len = duration_secs.max(et);
        out.push_str(&format!(
            "&state=playing&st=0.000&et={et:.3}&cmt={et:.3}&rt={et:.3}&len={len:.3}&muted=0"
        ));
    }
    out
}

fn augment_shelf_page(root: &Value, page: &mut CatalogPageData) {
    if rl_jvm::is_blank(&page.title) || page.title == "Unknown " {
        if let Some(title) = find_objects(root, "musicHeaderRenderer")
            .into_iter()
            .next()
            .and_then(|h| h.get("title"))
            .map(all_run_text)
            .filter(|s| !rl_jvm::is_blank(s))
        {
            page.title = title;
        } else if let Some(title) = find_objects(root, "header")
            .into_iter()
            .next()
            .and_then(|h| find_string_in_obj(h, "text"))
            .filter(|s| !rl_jvm::is_blank(s))
        {
            page.title = title;
        }
    }
    let mut seen: HashSet<String> = page.albums.iter().map(|a| a.browse_id.clone()).collect();
    for grid in find_objects(root, "gridRenderer") {
        for card in find_objects_in_obj(grid, "musicTwoRowItemRenderer") {
            let Some(browse_id) = card
                .get("navigationEndpoint")
                .and_then(|v| find_string(v, "browseId"))
                .or_else(|| find_string_in_obj(card, "browseId"))
            else {
                continue;
            };
            let is_release = browse_id.starts_with("MPREb_")
                || browse_id.starts_with("OLAK5uy_")
                || browse_id.starts_with("VL")
                || browse_id.starts_with("FEmusic_");
            if !is_release || !seen.insert(browse_id.clone()) {
                continue;
            }
            let Some(title) = flex_text(card, 0).or_else(|| find_string_in_obj(card, "text"))
            else {
                continue;
            };
            let subtitle = flex_text(card, 1)
                .unwrap_or_else(|| card.get("subtitle").map(all_run_text).unwrap_or_default());
            page.albums.push(CatalogItem {
                browse_id,
                title,
                subtitle,
                artwork_url: best_artwork_url(card),
            });
        }
    }
}

/// Builds InnerTube `context` JSON matching `WindowsMusicRepository.clientContext`.
pub fn client_context(
    region: &str,
    visitor_data: Option<&str>,
    on_behalf_of_user: Option<&str>,
) -> Value {
    let gl = if rl_jvm::is_blank(region) {
        "US"
    } else {
        region
    };
    let mut client = serde_json::Map::new();
    client.insert("clientName".into(), Value::String("WEB_REMIX".into()));
    client.insert("clientVersion".into(), Value::String(CLIENT_VERSION.into()));
    client.insert("hl".into(), Value::String("en".into()));
    client.insert("gl".into(), Value::String(gl.into()));
    if let Some(vd) = visitor_data
        && !rl_jvm::is_blank(vd)
    {
        client.insert("visitorData".into(), Value::String(vd.into()));
    }

    let mut root = serde_json::Map::new();
    if let Some(user_id) = on_behalf_of_user {
        let mut user = serde_json::Map::new();
        user.insert("onBehalfOfUser".into(), Value::String(user_id.into()));
        root.insert("user".into(), Value::Object(user));
    }
    root.insert("client".into(), Value::Object(client));
    Value::Object(root)
}

/// Builds an InnerTube `/browse` JSON body string.
pub fn browse_body(
    context: Value,
    browse_id: Option<&str>,
    continuation: Option<&str>,
    params: Option<&str>,
) -> String {
    let mut root = serde_json::Map::new();
    root.insert("context".into(), context);
    if let Some(id) = browse_id {
        root.insert("browseId".into(), Value::String(id.into()));
    }
    if let Some(cont) = continuation {
        root.insert("continuation".into(), Value::String(cont.into()));
    }
    if let Some(p) = params {
        root.insert("params".into(), Value::String(p.into()));
    }
    Value::Object(root).to_string()
}

/// Returns InnerTube `params` filter token for search filter label, if known.
pub fn search_filter_param(filter: Option<&str>) -> Option<&'static str> {
    let f = filter?;
    match f.to_ascii_lowercase().as_str() {
        "songs" => Some("EgWKAQIIAWoKEAkQBRAKEAMQBA=="),
        "videos" => Some("EgWKAQIQAWoKEAkQChAFEAMQBA=="),
        "albums" => Some("EgWKAQIYAWoKEAkQChAFEAMQBA=="),
        "artists" => Some("EgWKAQIgAWoKEAkQChAFEAMQBA=="),
        "playlists" => Some("EgeKAQQoADgBagwQDhAKEAMQBRAJEAQ="),
        _ => None,
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionValidationStatus {
    Valid,
    Invalid,
    TransientError,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CookieRotationStatus {
    Rotated,
    Unchanged,
    NetworkError,
}

struct InnerTubeState {
    session: Option<GoogleSession>,
    use_page_id: bool,
    account_write_form: usize,
    last_cookie_rotation_ms: u64,
    rotation_retry_after_ms: u64,
    content_region: String,
    debug_dump_dir: Option<PathBuf>,
    anonymous_visitor_data: Option<String>,
    visitor_retry_after_ms: u64,
}

impl Default for InnerTubeState {
    fn default() -> Self {
        Self {
            session: None,
            use_page_id: true,
            account_write_form: 1,
            last_cookie_rotation_ms: 0,
            rotation_retry_after_ms: 0,
            content_region: "US".into(),
            debug_dump_dir: None,
            anonymous_visitor_data: None,
            visitor_retry_after_ms: 0,
        }
    }
}

/// Stateful YouTube Music InnerTube HTTP client.
pub struct InnerTubeClient {
    agent: Agent,
    state: Mutex<InnerTubeState>,
}

impl Default for InnerTubeClient {
    fn default() -> Self {
        Self::new()
    }
}

impl InnerTubeClient {
    pub fn new() -> Self {
        let agent: Agent = Agent::config_builder()
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .timeout_connect(Some(Duration::from_secs(8)))
            .timeout_recv_body(Some(Duration::from_secs(12)))
            .http_status_as_error(false)
            .build()
            .into();
        Self {
            agent,
            state: Mutex::new(InnerTubeState::default()),
        }
    }

    pub fn set_session(&self, session: Option<GoogleSession>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.session = session;
        }
    }

    pub fn use_page_id(&self) -> bool {
        self.state.lock().map(|g| g.use_page_id).unwrap_or(true)
    }

    pub fn set_use_page_id(&self, value: bool) {
        if let Ok(mut guard) = self.state.lock() {
            guard.use_page_id = value;
        }
    }

    pub fn current_cookie(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|g| g.session.as_ref().map(|s| s.cookie.clone()))
    }

    pub fn session(&self) -> Option<GoogleSession> {
        self.state.lock().ok().and_then(|g| g.session.clone())
    }

    pub fn set_content_region(&self, region: &str) {
        if let Ok(mut guard) = self.state.lock() {
            guard.content_region = if rl_jvm::is_blank(region) {
                "US".into()
            } else {
                region.into()
            };
        }
    }

    pub fn set_debug_dump_dir(&self, dir: Option<PathBuf>) {
        if let Ok(mut guard) = self.state.lock() {
            guard.debug_dump_dir = dir;
        }
    }

    pub fn current_context(&self, on_behalf_of_user: Option<&str>) -> Value {
        let Ok(guard) = self.state.lock() else {
            return client_context("US", None, on_behalf_of_user);
        };
        let vd = if let Some(ref sess) = guard.session {
            // KMP `WindowsMusicRepository.kt:3967`: when signed in, NEVER fall back to
            // logged-out anonymous visitorData (that breaks personalized/private playlists).
            (!rl_jvm::is_blank(&sess.visitor_data)).then_some(sess.visitor_data.as_str())
        } else {
            guard
                .anonymous_visitor_data
                .as_deref()
                .filter(|s| !rl_jvm::is_blank(s))
        };
        client_context(&guard.content_region, vd, on_behalf_of_user)
    }

    pub fn ensure_visitor_data(&self) -> Option<String> {
        let now = now_ms();
        if let Ok(guard) = self.state.lock() {
            if let Some(vd) = guard
                .session
                .as_ref()
                .map(|s| s.visitor_data.as_str())
                .filter(|s| !rl_jvm::is_blank(s))
            {
                return Some(vd.to_string());
            }
            if let Some(ref vd) = guard.anonymous_visitor_data {
                return Some(vd.clone());
            }
            if now < guard.visitor_retry_after_ms {
                return None;
            }
        }
        let fetched = self
            .agent
            .get("https://music.youtube.com/")
            .header("User-Agent", DEFAULT_USER_AGENT)
            .header("Accept-Language", "en-US,en;q=0.9")
            .call()
            .ok()
            .and_then(|mut resp| resp.body_mut().read_to_string().ok())
            .and_then(|html| {
                visitor_data_re()
                    .captures(&html)
                    .and_then(|c| c.get(1))
                    .map(|m| m.as_str().to_string())
                    .filter(|s| !rl_jvm::is_blank(s))
            });
        if let Ok(mut guard) = self.state.lock() {
            if let Some(ref vd) = fetched {
                guard.anonymous_visitor_data = Some(vd.clone());
            } else {
                guard.visitor_retry_after_ms = now_ms() + 10_000;
            }
        }
        fetched
    }

    fn maybe_dump_debug(&self, filename: &str, content: &str) {
        let dir = self
            .state
            .lock()
            .ok()
            .and_then(|g| g.debug_dump_dir.clone());
        if let Some(root) = dir {
            let _ = std::fs::create_dir_all(&root);
            let _ = std::fs::write(root.join(filename), content);
        }
    }

    pub fn post_json(
        &self,
        url: &str,
        body: &str,
        with_account: bool,
        page_id_override: Option<bool>,
        plain_auth: bool,
    ) -> Result<Value, String> {
        let (session, use_page_id, anon_vd) = match self.state.lock() {
            Ok(g) => (
                g.session.clone(),
                g.use_page_id,
                g.anonymous_visitor_data.clone(),
            ),
            Err(_) => (None, true, None),
        };
        let send_page_id = page_id_override.unwrap_or(use_page_id);
        let mut last_err = String::from("YouTube Music request failed");

        for attempt in 0..2 {
            let mut req = self
                .agent
                .post(url)
                .header("Content-Type", "application/json")
                .header("Accept", "application/json")
                .header("Accept-Language", "en-US,en;q=0.9")
                .header("Cache-Control", "no-cache")
                .header("Origin", MUSIC_ORIGIN)
                .header("X-Origin", MUSIC_ORIGIN)
                .header("Referer", "https://music.youtube.com/")
                .header("User-Agent", DEFAULT_USER_AGENT)
                .header("X-Goog-Api-Format-Version", "1")
                .header("X-YouTube-Client-Name", "67")
                .header("X-YouTube-Client-Version", CLIENT_VERSION);

            if with_account && let Some(sess) = session.as_ref() {
                let auth = sapisid_hash(&sess.cookie, MUSIC_ORIGIN, now_secs(), plain_auth);
                req = req
                    .header("Cookie", &sess.cookie)
                    .header("Authorization", &auth)
                    .header("X-Goog-AuthUser", "0");
                if !rl_jvm::is_blank(&sess.visitor_data) {
                    req = req.header("X-Goog-Visitor-Id", &sess.visitor_data);
                }
                let page_id = clean_page_id(&sess.data_sync_id);
                if send_page_id && !rl_jvm::is_blank(page_id) {
                    req = req.header("X-Goog-PageId", page_id);
                }
            } else if let Some(ref vd) = anon_vd
                && !rl_jvm::is_blank(vd)
            {
                req = req.header("X-Goog-Visitor-Id", vd);
            }

            match req.send(body) {
                Ok(mut resp) => match resp.body_mut().read_to_string() {
                    Ok(text) => match serde_json::from_str::<Value>(&text) {
                        Ok(val) => {
                            if (!with_account || session.is_none())
                                && let Some(vd) = val
                                    .pointer("/responseContext/visitorData")
                                    .and_then(|v| v.as_str())
                                    .filter(|s| !rl_jvm::is_blank(s))
                                && let Ok(mut guard) = self.state.lock()
                                && guard.anonymous_visitor_data.is_none()
                            {
                                guard.anonymous_visitor_data = Some(vd.to_string());
                            }
                            return Ok(val);
                        }
                        Err(e) => last_err = format!("JSON parse error: {e}"),
                    },
                    Err(e) => last_err = format!("response body error: {e}"),
                },
                Err(e) => last_err = format!("request error: {e}"),
            }
            if attempt == 0 {
                std::thread::sleep(Duration::from_millis(220));
            }
        }
        Err(last_err)
    }

    pub fn account_post_json<F, A>(
        &self,
        url: &str,
        accept: A,
        build_body: F,
    ) -> Result<Value, String>
    where
        F: Fn(Value) -> String,
        A: Fn(&Value) -> bool,
    {
        let (session, start_form) = match self.state.lock() {
            Ok(g) => (g.session.clone(), g.account_write_form),
            Err(_) => (None, 0),
        };
        let account_id = session.as_ref().and_then(|s| {
            let clean = clean_page_id(&s.data_sync_id);
            let candidate = if rl_jvm::is_blank(clean) {
                rl_jvm::trim(&s.data_sync_id)
            } else {
                clean
            };
            if candidate.len() >= 6 {
                Some(candidate.to_string())
            } else {
                None
            }
        });

        let mut last: Option<Value> = None;
        let mut last_err: Option<String> = None;
        let mut form_order = Vec::with_capacity(4);
        for f in [start_form % 4, 1, 2, 3, 0] {
            if !form_order.contains(&f) {
                form_order.push(f);
            }
        }
        for form in form_order {
            if form == 1 && account_id.is_none() {
                continue;
            }
            let response_res = match form {
                0 => {
                    let body = build_body(self.current_context(None));
                    self.post_json(url, &body, true, None, false)
                }
                1 => {
                    let body = build_body(self.current_context(account_id.as_deref()));
                    self.post_json(url, &body, true, Some(false), true)
                }
                2 => {
                    let body = build_body(self.current_context(None));
                    self.post_json(url, &body, true, Some(false), false)
                }
                _ => {
                    let body = build_body(self.current_context(None));
                    self.post_json(url, &body, true, Some(true), false)
                }
            };
            let response = match response_res {
                Ok(v) => v,
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };
            if !refused_as_signed_out(&response) && accept(&response) {
                if let Ok(mut g) = self.state.lock() {
                    g.account_write_form = form;
                }
                return Ok(response);
            }
            let replace_last = match last.as_ref() {
                None => true,
                Some(prev) => refused_as_signed_out(prev) || !refused_as_signed_out(&response),
            };
            if replace_last {
                last = Some(response);
            }
        }
        if let Some(v) = last {
            Ok(v)
        } else if let Some(err) = last_err {
            Err(err)
        } else {
            Ok(json!({}))
        }
    }

    pub fn validate_google_session_status(&self) -> SessionValidationStatus {
        let Some(session) = self.session() else {
            return SessionValidationStatus::Invalid;
        };
        let url =
            format!("https://music.youtube.com/youtubei/v1/account/account_menu?key={API_KEY}");
        let check_once = |page_id_override: Option<bool>, plain_auth: bool| {
            let body = json!({ "context": self.current_context(None) }).to_string();
            let Ok(resp) = self.post_json(&url, &body, true, page_id_override, plain_auth) else {
                return SessionValidationStatus::TransientError;
            };
            if is_account_menu_signed_in(&resp) {
                SessionValidationStatus::Valid
            } else if is_account_menu_definitely_signed_out(&resp) {
                SessionValidationStatus::Invalid
            } else {
                SessionValidationStatus::TransientError
            }
        };

        let check_with_fallbacks = || {
            let first = check_once(None, false);
            if first != SessionValidationStatus::Invalid {
                return first;
            }
            let use_page_id = self.state.lock().map(|g| g.use_page_id).unwrap_or(true);
            if !rl_jvm::is_blank(&session.data_sync_id) && use_page_id {
                if let Ok(mut g) = self.state.lock() {
                    g.use_page_id = false;
                }
                let toggled = check_once(None, false);
                match toggled {
                    SessionValidationStatus::Valid => return SessionValidationStatus::Valid,
                    SessionValidationStatus::TransientError => {
                        if let Ok(mut g) = self.state.lock() {
                            g.use_page_id = true;
                        }
                        return SessionValidationStatus::TransientError;
                    }
                    SessionValidationStatus::Invalid => {
                        if let Ok(mut g) = self.state.lock() {
                            g.use_page_id = true;
                        }
                    }
                }
            }
            let plain = check_once(None, true);
            if plain != SessionValidationStatus::Invalid {
                return plain;
            }
            SessionValidationStatus::Invalid
        };

        let initial = check_with_fallbacks();
        if initial != SessionValidationStatus::Invalid {
            return initial;
        }

        // If a volatile `*PSIDTS` / `*PSIDCC` token was revoked elsewhere (e.g. another paired
        // device rotated it), try validating once with durable auth cookies only before falling
        // back to `RotateCookies`.
        if has_volatile_session_cookies(&session.cookie) {
            let cleaned = strip_volatile_session_cookies(&session.cookie);
            if !cleaned.is_empty() {
                let prev_cookie = self.state.lock().ok().and_then(|mut g| {
                    g.session
                        .as_mut()
                        .map(|s| std::mem::replace(&mut s.cookie, cleaned.clone()))
                });
                let cleaned_status = check_with_fallbacks();
                if cleaned_status == SessionValidationStatus::Valid {
                    return SessionValidationStatus::Valid;
                }
                if let Some(orig) = prev_cookie
                    && let Ok(mut g) = self.state.lock()
                    && let Some(s) = g.session.as_mut()
                {
                    s.cookie = orig;
                }
                if cleaned_status == SessionValidationStatus::TransientError {
                    return SessionValidationStatus::TransientError;
                }
            }
        }

        // Before declaring a session expired, attempt a forced RotateCookies refresh.
        // Short-lived *PSIDTS cookies expire after sleep/restart even when SAPISID/SID are valid.
        match self.rotate_google_cookies_status(true) {
            CookieRotationStatus::NetworkError => SessionValidationStatus::TransientError,
            CookieRotationStatus::Rotated => check_with_fallbacks(),
            CookieRotationStatus::Unchanged => SessionValidationStatus::Invalid,
        }
    }

    pub fn validate_google_session(&self) -> bool {
        self.validate_google_session_status() == SessionValidationStatus::Valid
    }

    pub fn google_account_profile(&self) -> Option<GoogleAccountProfile> {
        let session = self.session()?;
        let merge_profile =
            |acc: &mut Option<GoogleAccountProfile>, candidate: GoogleAccountProfile| match acc {
                None => *acc = Some(candidate),
                Some(existing) => {
                    if rl_jvm::is_blank(&existing.name) && !rl_jvm::is_blank(&candidate.name) {
                        existing.name = candidate.name;
                    }
                    if existing.photo_url.is_none() {
                        existing.photo_url = candidate.photo_url;
                    }
                    if existing.email.is_none() {
                        existing.email = candidate.email;
                    }
                    if existing.channel_handle.is_none() {
                        existing.channel_handle = candidate.channel_handle;
                    }
                }
            };

        let mut merged: Option<GoogleAccountProfile> = None;
        let body = json!({ "context": self.current_context(None) }).to_string();
        if let Ok(menu) = self.post_json(
            &format!("https://music.youtube.com/youtubei/v1/account/account_menu?key={API_KEY}"),
            &body,
            true,
            None,
            false,
        ) && let Some(profile) = parse_account_profile_from_menu(&menu)
        {
            merge_profile(&mut merged, profile);
            if merged.as_ref().is_some_and(|p| p.photo_url.is_some()) {
                return merged;
            }
        }
        if let Ok(accounts) = self.post_json(
            &format!("https://music.youtube.com/youtubei/v1/account/accounts_list?key={API_KEY}"),
            &body,
            true,
            None,
            false,
        ) && let Some(profile) = parse_account_profile_from_items(&accounts)
        {
            merge_profile(&mut merged, profile);
            if merged.as_ref().is_some_and(|p| p.photo_url.is_some()) {
                return merged;
            }
        }
        let web_body = json!({
            "context": {
                "client": {
                    "clientName": "WEB",
                    "clientVersion": "2.20250101.00.00",
                    "hl": "en",
                    "gl": "US"
                }
            }
        })
        .to_string();
        let web_auth = sapisid_hash(
            &session.cookie,
            "https://www.youtube.com",
            now_secs(),
            false,
        );
        if let Ok(mut resp) = self
            .agent
            .post(&format!(
                "https://www.youtube.com/youtubei/v1/account/account_menu?key={API_KEY}"
            ))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("User-Agent", DEFAULT_USER_AGENT)
            .header("Origin", "https://www.youtube.com")
            .header("X-Origin", "https://www.youtube.com")
            .header("Referer", "https://www.youtube.com/")
            .header("Cookie", &session.cookie)
            .header("Authorization", &web_auth)
            .header("X-Goog-AuthUser", "0")
            .send(&web_body)
            && resp.status().is_success()
            && let Ok(text) = resp.body_mut().read_to_string()
            && let Ok(val) = serde_json::from_str::<Value>(&text)
            && let Some(profile) = parse_account_profile_from_menu(&val)
        {
            merge_profile(&mut merged, profile);
            if merged.as_ref().is_some_and(|p| p.photo_url.is_some()) {
                return merged;
            }
        }
        if let Some(profile) = self
            .account_switcher()
            .as_ref()
            .and_then(parse_account_profile_from_items)
        {
            merge_profile(&mut merged, profile);
        }
        merged
    }

    /// Recovers `DATASYNC_ID` from YouTube Music HTML when a restored session has a cookie without one.
    pub fn recover_data_sync_id(&self) -> Option<String> {
        let sess = self.session()?;
        if !rl_jvm::is_blank(&sess.data_sync_id) {
            return Some(sess.data_sync_id);
        }
        let mut resp = self
            .agent
            .get("https://music.youtube.com")
            .header("Accept", "text/html,application/xhtml+xml")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("User-Agent", DEFAULT_USER_AGENT)
            .header("Cookie", &sess.cookie)
            .call()
            .ok()?;
        let html = resp.body_mut().read_to_string().ok()?;
        let recovered = crate::auth::extract_datasync_id_from_html(&html)?;
        if let Ok(mut guard) = self.state.lock()
            && let Some(active) = guard.session.as_mut()
        {
            active.data_sync_id = recovered.clone();
        }
        Some(recovered)
    }

    fn account_switcher(&self) -> Option<Value> {
        let session = self.session()?;
        let auth = sapisid_hash(
            &session.cookie,
            "https://www.youtube.com",
            now_secs(),
            false,
        );
        let mut resp = self
            .agent
            .get("https://www.youtube.com/getAccountSwitcherEndpoint")
            .header("Accept", "application/json")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("User-Agent", DEFAULT_USER_AGENT)
            .header("Origin", "https://www.youtube.com")
            .header("X-Origin", "https://www.youtube.com")
            .header("Referer", "https://www.youtube.com/")
            .header("Cookie", &session.cookie)
            .header("Authorization", &auth)
            .header("X-Goog-AuthUser", "0")
            .call()
            .ok()?;
        let text = resp.body_mut().read_to_string().ok()?;
        let json_str = text
            .split_once(")]}'")
            .map_or(text.as_str(), |(_, r)| r)
            .trim();
        serde_json::from_str::<Value>(json_str).ok()
    }

    fn try_rotate_with_cookie(&self, cookie_header: &str) -> Result<Vec<String>, bool> {
        let Ok(resp) = self
            .agent
            .post("https://accounts.youtube.com/RotateCookies")
            .header("Origin", "https://accounts.youtube.com")
            .header("Content-Type", "application/json")
            .header("User-Agent", DEFAULT_USER_AGENT)
            .header("Cookie", cookie_header)
            .send("[000,\"-0000000000000000000\"]")
        else {
            return Err(true);
        };
        let status_code = resp.status().as_u16();
        if status_code >= 500 || status_code == 429 || status_code == 408 {
            return Err(true);
        }
        let set_cookies: Vec<String> = resp
            .headers()
            .get_all("Set-Cookie")
            .iter()
            .filter_map(|v| v.to_str().ok().map(ToString::to_string))
            .collect();
        Ok(set_cookies)
    }

    pub fn rotate_google_cookies_status(&self, force: bool) -> CookieRotationStatus {
        let session = {
            let Ok(guard) = self.state.lock() else {
                return CookieRotationStatus::NetworkError;
            };
            let Some(sess) = guard.session.clone() else {
                return CookieRotationStatus::Unchanged;
            };
            let now = now_ms();
            if !force
                && (now.saturating_sub(guard.last_cookie_rotation_ms) < 9 * 60_000
                    || now < guard.rotation_retry_after_ms)
            {
                return CookieRotationStatus::Unchanged;
            }
            sess
        };

        let mut base_cookie = session.cookie.clone();
        let mut set_cookies = match self.try_rotate_with_cookie(&session.cookie) {
            Ok(sc) => sc,
            Err(_) => {
                if let Ok(mut guard) = self.state.lock() {
                    guard.rotation_retry_after_ms = now_ms() + 60_000;
                }
                return CookieRotationStatus::NetworkError;
            }
        };

        // If volatile `*PSIDTS` / `*PSIDCC` was invalidated on Google's side (for example by a
        // paired device rotating it), retry once with durable auth cookies only so Google mints
        // fresh independent rotating tokens.
        if set_cookies.is_empty() && has_volatile_session_cookies(&session.cookie) {
            let stripped = strip_volatile_session_cookies(&session.cookie);
            if !stripped.is_empty() {
                if let Ok(retry_sc) = self.try_rotate_with_cookie(&stripped)
                    && !retry_sc.is_empty()
                {
                    base_cookie = stripped;
                    set_cookies = retry_sc;
                } else if let Ok(resp) = self
                    .agent
                    .get("https://music.youtube.com/")
                    .header("User-Agent", DEFAULT_USER_AGENT)
                    .header("Accept", "text/html,application/xhtml+xml")
                    .header("Cookie", &stripped)
                    .call()
                {
                    let web_sc: Vec<String> = resp
                        .headers()
                        .get_all("Set-Cookie")
                        .iter()
                        .filter_map(|v| v.to_str().ok().map(ToString::to_string))
                        .collect();
                    if !web_sc.is_empty() {
                        base_cookie = stripped;
                        set_cookies = web_sc;
                    }
                }
            }
        }

        let now = now_ms();
        if set_cookies.is_empty() {
            if let Ok(mut guard) = self.state.lock() {
                guard.last_cookie_rotation_ms = now;
                guard.rotation_retry_after_ms = 0;
            }
            return CookieRotationStatus::Unchanged;
        }
        let merged = merge_rotated_cookies(&base_cookie, &set_cookies);
        if let Ok(mut guard) = self.state.lock() {
            if let Some(sess) = guard.session.as_mut() {
                sess.cookie = merged;
            }
            guard.last_cookie_rotation_ms = now;
            guard.rotation_retry_after_ms = 0;
        }
        CookieRotationStatus::Rotated
    }

    pub fn rotate_google_cookies(&self, force: bool) -> bool {
        self.rotate_google_cookies_status(force) == CookieRotationStatus::Rotated
    }

    pub fn browse_home(&self, params: Option<&str>) -> Result<HomeFeed, String> {
        self.browse_home_with_account(params, true)
    }

    pub fn browse_home_with_account(
        &self,
        params: Option<&str>,
        with_account: bool,
    ) -> Result<HomeFeed, String> {
        let url = format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}");
        let resp = if with_account && self.session().is_some() {
            let owned_params = params.map(ToOwned::to_owned);
            self.account_post_json(
                &url,
                |v| !parse_home_feed(v).shelves.is_empty(),
                move |ctx| browse_body(ctx, Some("FEmusic_home"), None, owned_params.as_deref()),
            )?
        } else {
            let body = browse_body(
                self.current_context(None),
                Some("FEmusic_home"),
                None,
                params,
            );
            self.post_json(&url, &body, false, None, false)?
        };
        self.maybe_dump_debug("home-feed-debug.json", &resp.to_string());
        Ok(parse_home_feed(&resp))
    }

    pub fn browse_continuation(&self, token: &str) -> Result<HomeFeed, String> {
        self.browse_continuation_with_account(token, true)
    }

    pub fn browse_continuation_with_account(
        &self,
        token: &str,
        with_account: bool,
    ) -> Result<HomeFeed, String> {
        let url = format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}");
        let resp = if with_account && self.session().is_some() {
            let owned_tok = token.to_string();
            self.account_post_json(
                &url,
                |v| !parse_home_feed(v).shelves.is_empty(),
                move |ctx| browse_body(ctx, None, Some(&owned_tok), None),
            )?
        } else {
            let body = browse_body(self.current_context(None), None, Some(token), None);
            self.post_json(&url, &body, false, None, false)?
        };
        Ok(parse_home_feed(&resp))
    }

    pub fn browse_explore(&self) -> Result<HomeFeed, String> {
        let url = format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}");
        let resp = if self.session().is_some() {
            self.account_post_json(
                &url,
                |v| !parse_home_feed(v).shelves.is_empty(),
                |ctx| browse_body(ctx, Some("FEmusic_explore"), None, None),
            )?
        } else {
            let body = browse_body(
                self.current_context(None),
                Some("FEmusic_explore"),
                None,
                None,
            );
            self.post_json(&url, &body, false, None, false)?
        };
        Ok(parse_home_feed(&resp))
    }

    /// Fetches personalized/global new album releases from `FEmusic_new_releases_albums`.
    pub fn browse_new_releases_albums(&self) -> Result<Vec<HomeItem>, String> {
        let url = format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}");
        let resp = if self.session().is_some() {
            self.account_post_json(
                &url,
                |v| {
                    !find_objects(v, "musicTwoRowItemRenderer").is_empty()
                        || !parse_home_feed(v).shelves.is_empty()
                },
                |ctx| browse_body(ctx, Some("FEmusic_new_releases_albums"), None, None),
            )?
        } else {
            let body = browse_body(
                self.current_context(None),
                Some("FEmusic_new_releases_albums"),
                None,
                None,
            );
            self.post_json(&url, &body, false, None, false)?
        };
        let mut out = Vec::new();
        let mut seen = HashSet::new();
        let feed = parse_home_feed(&resp);
        let push_album =
            |mut item: HomeItem, out: &mut Vec<HomeItem>, seen: &mut HashSet<String>| {
                if item.kind.as_deref().is_none_or(rl_jvm::is_blank)
                    && item
                        .browse_id
                        .as_deref()
                        .is_some_and(|b| !rl_jvm::is_blank(b))
                {
                    item.kind = Some("Album".to_string());
                }
                if !item.kind.as_deref().is_some_and(|k| {
                    k.eq_ignore_ascii_case("Album") || k.eq_ignore_ascii_case("EP")
                }) && !item
                    .browse_id
                    .as_deref()
                    .is_some_and(|b| b.starts_with("MPREb_") || b.starts_with("OLAK"))
                {
                    return;
                }
                let key = item
                    .browse_id
                    .clone()
                    .filter(|b| !rl_jvm::is_blank(b))
                    .unwrap_or_else(|| {
                        format!(
                            "{}|{}",
                            item.title.to_ascii_lowercase(),
                            item.subtitle.to_ascii_lowercase()
                        )
                    });
                if seen.insert(key) {
                    out.push(item);
                }
            };
        for shelf in feed.shelves {
            for item in shelf.items {
                push_album(item, &mut out, &mut seen);
            }
        }
        for two_row in find_objects(&resp, "musicTwoRowItemRenderer") {
            if let Some(item) = home_item_from_two_row(two_row) {
                push_album(item, &mut out, &mut seen);
            }
        }
        Ok(out)
    }

    pub fn browse_account_history(&self) -> Vec<Track> {
        if self.session().is_none() {
            return Vec::new();
        }
        let url = format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}");
        let Ok(resp) = self.account_post_json(
            &url,
            |v| {
                !find_objects(v, "musicResponsiveListItemRenderer").is_empty()
                    || !find_objects(v, "musicShelfRenderer").is_empty()
            },
            |ctx| browse_body(ctx, Some("FEmusic_history"), None, None),
        ) else {
            return Vec::new();
        };
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for renderer in find_objects(&resp, "musicResponsiveListItemRenderer") {
            if let Some(track) = track_from_search_item(renderer, "")
                && seen.insert(track.id.clone())
            {
                out.push(track);
            }
        }
        out
    }

    /// Parses a single `FEmusic_history` browse response page into dated history entries,
    /// handling both standard `musicShelfRenderer` date buckets and fallback playlist/list renderers.
    pub fn parse_dated_history_response(resp: &Value, now_ms: i64) -> Vec<DatedHistoryEntry> {
        let mut out = Vec::new();
        let mut page_added = 0usize;
        for shelf in find_objects(resp, "musicShelfRenderer") {
            let label = shelf
                .get("title")
                .map(all_run_text)
                .filter(|s| !rl_jvm::is_blank(s))
                .or_else(|| {
                    shelf
                        .get("header")
                        .map(all_run_text)
                        .filter(|s| !rl_jvm::is_blank(s))
                })
                .unwrap_or_else(|| "Today".to_string());
            let base_ms = parse_ytm_history_bucket_ms(&label, now_ms);
            let mut per_shelf_seen = HashSet::new();
            for renderer in find_objects_in_obj(shelf, "musicResponsiveListItemRenderer") {
                if let Some(track) = track_from_search_item(renderer, "")
                    && per_shelf_seen.insert(track.id.clone())
                {
                    let offset = (page_added as i64) * 60_000;
                    out.push(DatedHistoryEntry {
                        track,
                        approx_at_ms: (base_ms - offset).max(1),
                        bucket_label: label.clone(),
                    });
                    page_added += 1;
                }
            }
        }
        if out.is_empty() {
            let label = "Recent".to_string();
            let base_ms = parse_ytm_history_bucket_ms("Today", now_ms);
            let mut seen = HashSet::new();
            for renderer in find_objects(resp, "musicPlaylistShelfRenderer")
                .into_iter()
                .flat_map(|s| find_objects_in_obj(s, "musicResponsiveListItemRenderer"))
            {
                if let Some(track) = track_from_search_item(renderer, "")
                    && seen.insert(track.id.clone())
                {
                    let offset = (page_added as i64) * 60_000;
                    out.push(DatedHistoryEntry {
                        track,
                        approx_at_ms: (base_ms - offset).max(1),
                        bucket_label: label.clone(),
                    });
                    page_added += 1;
                }
            }
            if out.is_empty() {
                for renderer in find_objects(resp, "musicResponsiveListItemRenderer") {
                    if let Some(track) = track_from_search_item(renderer, "")
                        && seen.insert(track.id.clone())
                    {
                        let offset = (page_added as i64) * 60_000;
                        out.push(DatedHistoryEntry {
                            track,
                            approx_at_ms: (base_ms - offset).max(1),
                            bucket_label: label.clone(),
                        });
                        page_added += 1;
                    }
                }
            }
        }
        out
    }

    /// Paginates `FEmusic_history` (up to `max_pages`) and captures each shelf's date bucket heading.
    pub fn browse_account_history_dated(&self, max_pages: usize) -> Vec<DatedHistoryEntry> {
        if self.session().is_none() || max_pages == 0 {
            return Vec::new();
        }
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let url = format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}");
        let mut out = Vec::new();
        let mut cont: Option<String> = None;

        for page_idx in 0..max_pages {
            let resp_res = if page_idx == 0 {
                self.account_post_json(
                    &url,
                    |v| {
                        !find_objects(v, "musicShelfRenderer").is_empty()
                            || !find_objects(v, "musicPlaylistShelfRenderer").is_empty()
                            || !find_objects(v, "musicResponsiveListItemRenderer").is_empty()
                    },
                    |ctx| browse_body(ctx, Some("FEmusic_history"), None, None),
                )
            } else {
                let Some(tok) = cont.take() else {
                    break;
                };
                self.account_post_json(
                    &url,
                    |v| {
                        !find_objects(v, "musicShelfRenderer").is_empty()
                            || !find_objects(v, "musicPlaylistShelfRenderer").is_empty()
                            || !find_objects(v, "musicResponsiveListItemRenderer").is_empty()
                    },
                    move |ctx| browse_body(ctx, None, Some(&tok), None),
                )
            };
            let Ok(resp) = resp_res else {
                break;
            };
            let page_entries = Self::parse_dated_history_response(&resp, now_ms);
            if page_entries.is_empty() {
                break;
            }
            out.extend(page_entries);
            cont = extract_next_continuation(&resp);
            if cont.is_none() {
                break;
            }
        }
        out
    }

    pub fn search(&self, query: &str, filter: Option<&str>) -> Result<SearchResults, String> {
        let mut root = serde_json::Map::new();
        root.insert("context".into(), self.current_context(None));
        root.insert("query".into(), Value::String(query.into()));
        if let Some(p) = search_filter_param(filter) {
            root.insert("params".into(), Value::String(p.into()));
        }
        let body = Value::Object(root).to_string();
        let url = format!("https://music.youtube.com/youtubei/v1/search?key={API_KEY}");
        let resp = self.post_json(&url, &body, true, None, false)?;
        let mut res = parse_search_offline(&resp, query, filter);
        if filter.is_none() && res.top_result.is_none() {
            res.top_result = find_objects(&resp, "musicCardShelfRenderer")
                .into_iter()
                .find_map(top_result_from_card);
        }
        Ok(res)
    }

    pub fn expand_home_shelf(
        &self,
        browse_id: &str,
        params: Option<&str>,
        limit: usize,
    ) -> Option<Vec<HomeItem>> {
        let clean_id = rl_jvm::trim(browse_id);
        if rl_jvm::is_blank(clean_id) || limit == 0 {
            return None;
        }
        self.ensure_visitor_data();
        let url = format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}");
        let body = browse_body(self.current_context(None), Some(clean_id), None, params);
        let resp = self.post_json(&url, &body, true, None, false).ok()?;
        let mut seen: HashSet<String> = HashSet::new();
        let mut items: Vec<HomeItem> = Vec::new();
        for item in parse_home_shelf_items(&resp) {
            if items.len() >= limit {
                break;
            }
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
        let mut cont = extract_next_continuation(&resp);
        for _ in 0..3 {
            if items.len() >= limit {
                break;
            }
            let Some(tok) = cont.take() else {
                break;
            };
            let cbody = browse_body(self.current_context(None), None, Some(&tok), None);
            let Ok(cresp) = self.post_json(&url, &cbody, true, None, false) else {
                break;
            };
            for item in parse_home_shelf_items(&cresp) {
                if items.len() >= limit {
                    break;
                }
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
            cont = extract_next_continuation(&cresp);
        }
        if items.is_empty() { None } else { Some(items) }
    }

    pub fn browse_catalog_page(
        &self,
        browse_id: &str,
        kind: &str,
    ) -> Result<CatalogPageData, String> {
        self.browse_catalog_page_with_params(browse_id, kind, None)
    }

    pub fn browse_catalog_page_with_params(
        &self,
        browse_id: &str,
        kind: &str,
        params: Option<&str>,
    ) -> Result<CatalogPageData, String> {
        let trimmed = rl_jvm::trim(browse_id);
        let normalized_id = if kind.eq_ignore_ascii_case("Playlist")
            && (trimmed.starts_with("PL")
                || trimmed.starts_with("RDCLAK")
                || trimmed.starts_with("OLAK"))
            && !trimmed.starts_with("VL")
        {
            format!("VL{trimmed}")
        } else {
            trimmed.to_string()
        };
        let is_playlist = kind.eq_ignore_ascii_case("Playlist");
        let is_artist = kind.eq_ignore_ascii_case("Artist");
        let has_session = self.session().is_some();
        if is_artist || !has_session {
            self.ensure_visitor_data();
        }
        let pinned_ctx = self.current_context(None);
        let body = browse_body(pinned_ctx.clone(), Some(&normalized_id), None, params);
        let url = format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}");
        let (resp, first_err): (Option<Value>, Option<String>) =
            match self.post_json(&url, &body, true, None, false) {
                Ok(v) => (Some(v), None),
                Err(e) if is_playlist && has_session => (None, Some(e)),
                Err(e) => return Err(e),
            };

        let mut page = match resp.as_ref() {
            Some(r) => parse_catalog_page_offline(r, kind),
            None => CatalogPageData::default(),
        };
        let is_album_or_playlist = kind.eq_ignore_ascii_case("Album") || is_playlist;
        let is_shelf_like =
            kind.eq_ignore_ascii_case("Shelf") || kind.eq_ignore_ascii_case("ArtistSongs");
        if let Some(r) = resp.as_ref() {
            if kind.eq_ignore_ascii_case("Artist") {
                augment_artist_video_shelves(r, &mut page);
            } else if is_playlist {
                augment_playlist_tracks(r, &mut page);
            } else if is_shelf_like {
                augment_shelf_page(r, &mut page);
            }
        }

        let max_cont = if resp.is_none() {
            0
        } else if is_album_or_playlist || kind.eq_ignore_ascii_case("Artist") {
            5
        } else if is_shelf_like {
            30
        } else {
            0
        };
        if max_cont > 0
            && let Some(r) = resp.as_ref()
        {
            let mut seen_tracks: HashSet<String> =
                page.tracks.iter().map(|t| t.id.clone()).collect();
            let mut seen_albums: HashSet<String> =
                page.albums.iter().map(|a| a.browse_id.clone()).collect();
            let mut seen_tokens: HashSet<String> = HashSet::new();
            let mut cont = extract_next_continuation(r);
            for _ in 0..max_cont {
                let Some(tok) = cont.take() else {
                    break;
                };
                if !seen_tokens.insert(tok.clone()) {
                    break;
                }
                let cbody = browse_body(pinned_ctx.clone(), None, Some(&tok), None);
                let Ok(cresp) = self.post_json(&url, &cbody, true, None, false) else {
                    break;
                };
                let mut more = parse_catalog_page_offline(&cresp, kind);
                if kind.eq_ignore_ascii_case("Artist") {
                    augment_artist_video_shelves(&cresp, &mut more);
                } else if is_playlist {
                    augment_playlist_tracks(&cresp, &mut more);
                } else if is_shelf_like {
                    augment_shelf_page(&cresp, &mut more);
                }
                let mut added_any = false;
                for ms in more.shelves {
                    if let Some(existing) = page
                        .shelves
                        .iter_mut()
                        .find(|s| s.title.eq_ignore_ascii_case(&ms.title))
                    {
                        for it in ms.items {
                            let dup = match &it {
                                crate::models::CatalogShelfItem::Track(tr) => {
                                    existing.items.iter().any(|e| {
                                        matches!(e, crate::models::CatalogShelfItem::Track(t) if t.id == tr.id)
                                    })
                                }
                                crate::models::CatalogShelfItem::Catalog(c) => {
                                    existing.items.iter().any(|e| {
                                        matches!(e, crate::models::CatalogShelfItem::Catalog(ec) if ec.browse_id == c.browse_id)
                                    })
                                }
                            };
                            if !dup {
                                existing.items.push(it);
                                added_any = true;
                            }
                        }
                    } else if !ms.items.is_empty() {
                        page.shelves.push(ms);
                        added_any = true;
                    }
                }
                for tr in more.tracks {
                    if seen_tracks.insert(tr.id.clone()) {
                        added_any = true;
                        let hydrated = if is_album_or_playlist {
                            Track {
                                album: if rl_jvm::is_blank(&tr.album) {
                                    page.title.clone()
                                } else {
                                    tr.album
                                },
                                artwork_url: tr.artwork_url.or_else(|| page.artwork_url.clone()),
                                ..tr
                            }
                        } else {
                            tr
                        };
                        page.tracks.push(hydrated);
                    }
                }
                for al in more.albums {
                    if seen_albums.insert(al.browse_id.clone()) {
                        added_any = true;
                        page.albums.push(al);
                    }
                }
                if !added_any {
                    break;
                }
                cont = extract_next_continuation(&cresp);
            }
        }

        fn is_placeholder_catalog_title(title: &str) -> bool {
            let t = rl_jvm::trim(title);
            rl_jvm::is_blank(t)
                || t.eq_ignore_ascii_case("Music")
                || t.to_ascii_lowercase().starts_with("unknown")
        }

        if is_playlist
            && (page.tracks.is_empty() || normalized_id == "VLLM" || normalized_id == "LM")
            && has_session
        {
            let accept_playlist = |v: &Value| {
                let mut probe = parse_catalog_page_offline(v, "Playlist");
                augment_playlist_tracks(v, &mut probe);
                !probe.tracks.is_empty()
            };
            match self.account_post_json(&url, accept_playlist, |ctx| {
                browse_body(ctx, Some(&normalized_id), None, params)
            }) {
                Ok(priv_resp) => {
                    let mut priv_page = parse_catalog_page_offline(&priv_resp, kind);
                    augment_playlist_tracks(&priv_resp, &mut priv_page);
                    let mut seen_ids: HashSet<String> =
                        priv_page.tracks.iter().map(|t| t.id.clone()).collect();
                    let mut seen_toks = HashSet::new();
                    let mut pcont = extract_next_continuation(&priv_resp);
                    for _ in 0..10 {
                        let Some(tok) = pcont.take() else {
                            break;
                        };
                        if !seen_toks.insert(tok.clone()) {
                            break;
                        }
                        let Ok(cresp) = self.account_post_json(
                            &url,
                            |v| {
                                let mut probe = parse_catalog_page_offline(v, "Playlist");
                                augment_playlist_tracks(v, &mut probe);
                                !probe.tracks.is_empty()
                            },
                            |ctx| browse_body(ctx, None, Some(&tok), None),
                        ) else {
                            break;
                        };
                        let mut more = parse_catalog_page_offline(&cresp, kind);
                        augment_playlist_tracks(&cresp, &mut more);
                        let mut added = 0_usize;
                        for tr in more.tracks {
                            if seen_ids.insert(tr.id.clone()) {
                                let hydrated = Track {
                                    album: if rl_jvm::is_blank(&tr.album) {
                                        priv_page.title.clone()
                                    } else {
                                        tr.album
                                    },
                                    artwork_url: tr
                                        .artwork_url
                                        .or_else(|| priv_page.artwork_url.clone()),
                                    ..tr
                                };
                                priv_page.tracks.push(hydrated);
                                added += 1;
                            }
                        }
                        if added == 0 {
                            break;
                        }
                        pcont = extract_next_continuation(&cresp);
                    }
                    if !priv_page.tracks.is_empty() {
                        page.tracks = priv_page
                            .tracks
                            .into_iter()
                            .map(|tr| Track {
                                album: if rl_jvm::is_blank(&tr.album) {
                                    if is_placeholder_catalog_title(&priv_page.title) {
                                        page.title.clone()
                                    } else {
                                        priv_page.title.clone()
                                    }
                                } else {
                                    tr.album
                                },
                                artwork_url: tr
                                    .artwork_url
                                    .or_else(|| priv_page.artwork_url.clone())
                                    .or_else(|| page.artwork_url.clone()),
                                ..tr
                            })
                            .collect();
                    }
                    if page.albums.is_empty() && !priv_page.albums.is_empty() {
                        page.albums = priv_page.albums;
                    }
                    if is_placeholder_catalog_title(&page.title)
                        && !is_placeholder_catalog_title(&priv_page.title)
                    {
                        page.title = priv_page.title;
                    }
                    if rl_jvm::is_blank(&page.subtitle) && !rl_jvm::is_blank(&priv_page.subtitle) {
                        page.subtitle = priv_page.subtitle;
                    }
                    if rl_jvm::is_blank(&page.description)
                        && !rl_jvm::is_blank(&priv_page.description)
                    {
                        page.description = priv_page.description;
                    }
                    if page.artwork_url.is_none() {
                        page.artwork_url = priv_page.artwork_url;
                    }
                }
                Err(priv_err) => {
                    if let Some(err) = first_err {
                        return Err(format!("{err}; fallback: {priv_err}"));
                    }
                }
            }
        } else if let Some(err) = first_err {
            return Err(err);
        }

        Ok(page)
    }

    pub fn browse_library_tracks(&self, browse_id: &str) -> Vec<Track> {
        if self.session().is_none() {
            return Vec::new();
        }
        let url = format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}");
        let Ok(mut resp) = self.account_post_json(
            &url,
            |v| !find_objects(v, "musicResponsiveListItemRenderer").is_empty(),
            |ctx| browse_body(ctx, Some(browse_id), None, None),
        ) else {
            return Vec::new();
        };
        let mut tracks = Vec::new();
        let mut seen = HashSet::new();
        let mut seen_toks = HashSet::new();
        for page_num in 0..=8 {
            for obj in find_objects(&resp, "musicResponsiveListItemRenderer") {
                if let Some(tr) = track_from_search_item(obj, "")
                    && seen.insert(tr.id.clone())
                {
                    tracks.push(tr);
                }
            }
            if page_num == 8 {
                break;
            }
            let Some(cont) = extract_next_continuation(&resp) else {
                break;
            };
            if !seen_toks.insert(cont.clone()) {
                break;
            }
            let Ok(next) = self.account_post_json(
                &url,
                |v| !find_objects(v, "musicResponsiveListItemRenderer").is_empty(),
                |ctx| browse_body(ctx, None, Some(&cont), None),
            ) else {
                break;
            };
            resp = next;
        }
        tracks
    }

    pub fn browse_account_liked_songs(&self) -> Vec<Track> {
        if self.session().is_none() {
            return Vec::new();
        }
        let lm_tracks = self
            .browse_catalog_page("LM", "Playlist")
            .ok()
            .map(|p| p.tracks)
            .unwrap_or_default();
        let lib_tracks = self.browse_library_tracks("FEmusic_liked_videos");
        let mut seen = HashSet::new();
        let mut out = Vec::with_capacity(lm_tracks.len() + lib_tracks.len());
        for t in lm_tracks.into_iter().chain(lib_tracks) {
            if seen.insert(t.id.clone()) {
                out.push(t);
            }
        }
        out
    }

    pub fn browse_account_liked_playlists(&self) -> AccountPlaylistsResult {
        if self.session().is_none() {
            return AccountPlaylistsResult::default();
        }
        let url = format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}");
        let Ok(first) = self.account_post_json(
            &url,
            |ans| {
                catalog_items(ans)
                    .iter()
                    .any(|it| it.browse_id.starts_with("VL"))
            },
            |ctx| browse_body(ctx, Some("FEmusic_liked_playlists"), None, None),
        ) else {
            return AccountPlaylistsResult::default();
        };

        fn grid_next_page(root: &Value) -> Option<String> {
            let grids = find_objects(root, "gridRenderer");
            let grid = grids
                .into_iter()
                .next()
                .or_else(|| find_objects(root, "gridContinuation").into_iter().next())?;
            let grid_val = Value::Object(grid.clone());
            find_objects(&grid_val, "nextContinuationData")
                .into_iter()
                .find_map(|o| find_string_in_obj(o, "continuation"))
                .or_else(|| {
                    find_objects(&grid_val, "continuationItemRenderer")
                        .into_iter()
                        .find_map(|o| find_string_in_obj(o, "token"))
                })
        }

        let mut items = catalog_items(&first);
        let account_view = items
            .iter()
            .any(|it| it.browse_id == "VLLM" || it.browse_id == "LM");
        let mut complete = items.iter().any(|it| it.browse_id.starts_with("VL"));
        let initial_vl_count = items
            .iter()
            .filter(|it| it.browse_id.starts_with("VL"))
            .count();
        let mut token = if initial_vl_count < 20 {
            None
        } else {
            grid_next_page(&first)
        };
        let mut seen_tokens = HashSet::new();
        let mut pages = 0_usize;
        while complete && let Some(tok) = token.take() {
            if pages >= 20 {
                complete = false;
                break;
            }
            pages += 1;
            if !seen_tokens.insert(tok.clone()) {
                break;
            }
            let Ok(next) = self.account_post_json(
                &url,
                |_| true,
                |ctx| browse_body(ctx, None, Some(&tok), None),
            ) else {
                complete = false;
                break;
            };
            if next.get("error").is_some() {
                complete = false;
                break;
            }
            let more = catalog_items(&next);
            if !more.iter().any(|it| it.browse_id.starts_with("VL")) {
                break;
            }
            items.extend(more);
            token = grid_next_page(&next);
        }

        let mut seen_ids = HashSet::new();
        let mut playlists = Vec::new();
        for it in items {
            let is_pl =
                it.browse_id.starts_with("VL") || it.subtitle.to_lowercase().contains("playlist");
            if !is_pl || it.browse_id == "VLSE" || it.browse_id == "VLLM" || it.browse_id == "LM" {
                continue;
            }
            if !seen_ids.insert(it.browse_id.clone()) {
                continue;
            }
            playlists.push(AccountPlaylistItem {
                browse_id: it.browse_id,
                title: it.title,
                cover_url: it.artwork_url.filter(|u| !rl_jvm::is_blank(u)),
                remote_count: parse_remote_count_from_subtitle(&it.subtitle),
            });
        }

        AccountPlaylistsResult {
            playlists,
            complete,
            account_view,
        }
    }

    pub fn account_playlist_exists(&self, browse_id: &str) -> Option<bool> {
        self.session()?;
        let id = if browse_id.starts_with("VL") {
            browse_id.to_string()
        } else {
            format!("VL{browse_id}")
        };
        let shows_playlist = |v: &Value| {
            [
                "musicResponsiveHeaderRenderer",
                "musicEditablePlaylistDetailHeaderRenderer",
                "musicDetailHeaderRenderer",
                "musicPlaylistShelfRenderer",
            ]
            .iter()
            .any(|k| !find_objects(v, k).is_empty())
        };
        let url = format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}");
        let answer = self
            .account_post_json(&url, shows_playlist, |ctx| {
                browse_body(ctx, Some(&id), None, None)
            })
            .ok()?;
        if shows_playlist(&answer) {
            return Some(true);
        }
        let code = answer
            .get("error")
            .and_then(|e| e.get("code"))
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            });
        let status = answer
            .get("error")
            .and_then(|e| e.get("status"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if code == Some(404) || status == "NOT_FOUND" {
            return Some(false);
        }
        let alerts = find_objects(&answer, "alertRenderer")
            .into_iter()
            .map(|a| Value::Object(a.clone()).to_string().to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        let gone = [
            "does not exist",
            "doesn't exist",
            "doesn\\u0027t exist",
            "tidak ada",
            "not found",
        ]
        .iter()
        .any(|needle| alerts.contains(needle));
        if gone { Some(false) } else { None }
    }

    pub fn delete_account_playlist(&self, browse_id: &str) -> Result<(), String> {
        if self.session().is_none() {
            return Err("Sign in with Google to delete account playlists".into());
        }
        let playlist_id = browse_id.strip_prefix("VL").unwrap_or(browse_id);
        let url = format!("https://music.youtube.com/youtubei/v1/playlist/delete?key={API_KEY}");
        let resp = self.account_post_json(
            &url,
            |_| true,
            |ctx| {
                json!({
                    "context": ctx,
                    "playlistId": playlist_id,
                })
                .to_string()
            },
        )?;
        if resp.get("error").is_none() {
            Ok(())
        } else {
            Err(resp
                .get("error")
                .and_then(|e| find_string(e, "message"))
                .unwrap_or_else(|| "Could not delete playlist on account".into()))
        }
    }

    pub fn stop_collaboration(&self, browse_id: &str) -> Result<(), String> {
        if self.session().is_none() {
            return Err("Sign in with Google to manage collaboration".into());
        }
        let playlist_id = browse_id.strip_prefix("VL").unwrap_or(browse_id);
        let url =
            format!("https://music.youtube.com/youtubei/v1/browse/edit_playlist?key={API_KEY}");
        let resp = self.account_post_json(
            &url,
            |_| true,
            |ctx| {
                json!({
                    "context": ctx,
                    "playlistId": playlist_id,
                    "actions": [{
                        "action": "ACTION_SET_ALLOW_COLLABORATION",
                        "allowCollaboration": false
                    }]
                })
                .to_string()
            },
        )?;
        if resp.get("error").is_none()
            && find_string(&resp, "status").as_deref() != Some("STATUS_FAILED")
        {
            Ok(())
        } else {
            Err(resp
                .get("error")
                .and_then(|e| find_string(e, "message"))
                .or_else(|| find_string(&resp, "message"))
                .unwrap_or_else(|| "Could not stop collaboration".into()))
        }
    }

    pub fn create_account_playlist(
        &self,
        title: &str,
        video_ids: &[String],
        description: &str,
        privacy: &str,
    ) -> Result<String, String> {
        if self.session().is_none() || rl_jvm::is_blank(title) {
            return Err("Sign in with Google and provide a title".into());
        }
        let url = format!("https://music.youtube.com/youtubei/v1/playlist/create?key={API_KEY}");
        let distinct_ids: Vec<String> = {
            let mut out = Vec::new();
            for id in video_ids {
                if !out.contains(id) {
                    out.push(id.clone());
                }
            }
            out
        };
        let resp = self.account_post_json(
            &url,
            |_| true,
            |ctx| {
                let mut root = serde_json::Map::new();
                root.insert("context".into(), ctx);
                root.insert("title".into(), Value::String(rl_jvm::trim(title).into()));
                root.insert(
                    "description".into(),
                    Value::String(rl_jvm::trim(description).into()),
                );
                root.insert("privacyStatus".into(), Value::String(privacy.into()));
                if !distinct_ids.is_empty() {
                    root.insert(
                        "videoIds".into(),
                        Value::Array(distinct_ids.iter().cloned().map(Value::String).collect()),
                    );
                }
                Value::Object(root).to_string()
            },
        )?;
        let id = resp
            .get("playlistId")
            .and_then(|v| v.as_str().map(ToString::to_string))
            .or_else(|| find_string(&resp, "playlistId"));
        match id {
            Some(pid) if !rl_jvm::is_blank(&pid) => Ok(format!("VL{pid}")),
            _ => Err(find_string(&resp, "message")
                .or_else(|| find_string(&resp, "status"))
                .unwrap_or_else(|| "no playlist id in the answer".into())),
        }
    }

    pub fn add_to_account_playlist(&self, browse_id: &str, video_ids: &[String]) -> bool {
        if self.session().is_none() || video_ids.is_empty() {
            return false;
        }
        let mut distinct_ids = Vec::new();
        for id in video_ids {
            if !distinct_ids.contains(id) {
                distinct_ids.push(id.clone());
            }
        }
        let playlist_id = browse_id.strip_prefix("VL").unwrap_or(browse_id);
        let url =
            format!("https://music.youtube.com/youtubei/v1/browse/edit_playlist?key={API_KEY}");
        let Ok(resp) = self.account_post_json(
            &url,
            |_| true,
            |ctx| {
                let actions: Vec<Value> = distinct_ids
                    .iter()
                    .map(|id| {
                        json!({
                            "action": "ACTION_ADD_VIDEO",
                            "addedVideoId": id,
                        })
                    })
                    .collect();
                json!({
                    "context": ctx,
                    "playlistId": playlist_id,
                    "actions": actions,
                })
                .to_string()
            },
        ) else {
            return false;
        };
        resp.get("error").is_none()
            && find_string(&resp, "status").as_deref() != Some("STATUS_FAILED")
    }

    pub fn edit_account_playlist(
        &self,
        browse_id: &str,
        title: Option<&str>,
        description: Option<&str>,
        privacy: Option<&str>,
    ) -> bool {
        if self.session().is_none() {
            return false;
        }
        let mut actions = Vec::new();
        if let Some(t) = title
            && !rl_jvm::is_blank(t)
        {
            actions.push(json!({
                "action": "ACTION_SET_PLAYLIST_NAME",
                "playlistName": rl_jvm::trim(t),
            }));
        }
        if let Some(d) = description {
            actions.push(json!({
                "action": "ACTION_SET_PLAYLIST_DESCRIPTION",
                "playlistDescription": rl_jvm::trim(d),
            }));
        }
        if let Some(p) = privacy {
            actions.push(json!({
                "action": "ACTION_SET_PLAYLIST_PRIVACY",
                "playlistPrivacy": p,
            }));
        }
        if actions.is_empty() {
            return true;
        }
        let playlist_id = browse_id.strip_prefix("VL").unwrap_or(browse_id);
        let url =
            format!("https://music.youtube.com/youtubei/v1/browse/edit_playlist?key={API_KEY}");
        let Ok(resp) = self.account_post_json(
            &url,
            |_| true,
            |ctx| {
                json!({
                    "context": ctx,
                    "playlistId": playlist_id,
                    "actions": actions,
                })
                .to_string()
            },
        ) else {
            return false;
        };
        resp.get("error").is_none()
            && find_string(&resp, "status").as_deref() != Some("STATUS_FAILED")
    }

    pub fn set_account_playlist_cover(&self, browse_id: &str, image: &[u8]) -> Option<String> {
        if self.session().is_none() {
            return Some("Sign in with Google to change the cover".into());
        }
        self.rotate_google_cookies(false);
        let first = self.upload_account_playlist_cover(browse_id, image);
        match &first {
            None => return None,
            Some(msg) if !msg.contains("refused the upload") => return first,
            _ => {}
        }
        if !self.rotate_google_cookies(true) {
            return first;
        }
        self.upload_account_playlist_cover(browse_id, image)
    }

    fn upload_account_playlist_cover(&self, browse_id: &str, image: &[u8]) -> Option<String> {
        let session = self.session()?;
        let mut uploaded_text: Option<String> = None;
        let mut last_status: u16 = 0;

        'styles: for style in 0..=2_u8 {
            let apply_signed = |mut req: ureq::RequestBuilder<ureq::typestate::WithBody>,
                                sess: &GoogleSession| {
                let ua = if style == 0 {
                    FIREFOX_UPLOAD_UA
                } else {
                    DEFAULT_USER_AGENT
                };
                req = req
                    .header("X-Origin", MUSIC_ORIGIN)
                    .header("Referer", "https://music.youtube.com/")
                    .header("User-Agent", ua)
                    .header("X-YouTube-Client-Name", "67")
                    .header("X-YouTube-Client-Version", CLIENT_VERSION)
                    .header("Cookie", &sess.cookie);
                if !rl_jvm::is_blank(&sess.visitor_data) {
                    req = req.header("X-Goog-Visitor-Id", &sess.visitor_data);
                }
                if style == 0 {
                    let auth = sapisid_hash(&sess.cookie, MUSIC_ORIGIN, now_secs(), true);
                    req = req
                        .header("X-Goog-Api-Format-Version", "1")
                        .header("Authorization", &auth);
                } else {
                    let auth = sapisid_hash(&sess.cookie, MUSIC_ORIGIN, now_secs(), false);
                    req = req
                        .header("Origin", MUSIC_ORIGIN)
                        .header("Authorization", &auth)
                        .header("X-Goog-AuthUser", "0");
                    let page_id = clean_page_id(&sess.data_sync_id);
                    if style == 2 && !rl_jvm::is_blank(page_id) {
                        req = req.header("X-Goog-PageId", page_id);
                    }
                }
                req
            };

            let start_ct = if style == 0 {
                "application/json"
            } else {
                "application/x-www-form-urlencoded; charset=utf-8"
            };
            let start_req = apply_signed(self.agent.post(PLAYLIST_UPLOAD_URL), &session)
                .header("Content-Type", start_ct)
                .header("X-Goog-Upload-Command", "start")
                .header("X-Goog-Upload-Protocol", "resumable")
                .header(
                    "X-Goog-Upload-Header-Content-Length",
                    &image.len().to_string(),
                );
            let Ok(started) = start_req.send("") else {
                return Some("the cover upload could not connect".into());
            };
            last_status = started.status().as_u16();
            if !(200..300).contains(&last_status) {
                if last_status == 401 || last_status == 403 {
                    continue 'styles;
                }
                break 'styles;
            }
            let target = started
                .headers()
                .get("X-Goog-Upload-URL")
                .and_then(|v| v.to_str().ok())
                .map(ToString::to_string)
                .or_else(|| {
                    started
                        .headers()
                        .get("X-GUploader-UploadID")
                        .and_then(|v| v.to_str().ok())
                        .map(|id| {
                            format!(
                                "{PLAYLIST_UPLOAD_URL}?upload_id={id}&upload_protocol=resumable"
                            )
                        })
                });
            let Some(target) = target else {
                return Some("the upload gave no address".into());
            };

            let labels: [&str; 2] = if style == 0 {
                ["application/json", ""]
            } else {
                ["", "application/octet-stream"]
            };
            for label in labels {
                let mut put_req = apply_signed(self.agent.post(&target), &session)
                    .header("X-Goog-Upload-Command", "upload, finalize")
                    .header("X-Goog-Upload-Offset", "0");
                if !label.is_empty() {
                    put_req = put_req.header("Content-Type", label);
                }
                let Ok(mut sent) = put_req.send(image) else {
                    return Some("the cover upload interrupted".into());
                };
                last_status = sent.status().as_u16();
                if (200..300).contains(&last_status) {
                    uploaded_text = sent.body_mut().read_to_string().ok();
                    break 'styles;
                }
                if last_status != 415 && last_status != 400 {
                    break;
                }
            }
        }

        let Some(text) = uploaded_text else {
            return Some(if last_status == 401 || last_status == 403 {
                format!("YouTube refused the upload ({last_status})")
            } else {
                format!("the picture was not taken ({last_status})")
            });
        };

        let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
            return Some("the upload gave no picture id".into());
        };
        let Some(blob) = parsed
            .get("encryptedBlobId")
            .and_then(|v| v.as_str())
            .filter(|s| !rl_jvm::is_blank(s))
        else {
            return Some("the upload gave no picture id".into());
        };

        let playlist_id = browse_id.strip_prefix("VL").unwrap_or(browse_id);
        let url =
            format!("https://music.youtube.com/youtubei/v1/browse/edit_playlist?key={API_KEY}");
        let answer = match self.account_post_json(
            &url,
            |_| true,
            |ctx| {
                json!({
                    "context": ctx,
                    "playlistId": playlist_id,
                    "actions": [{
                        "action": "ACTION_SET_CUSTOM_THUMBNAIL",
                        "addedCustomThumbnail": {
                            "imageKey": {
                                "name": "studio_square_thumbnail",
                                "type": "PLAYLIST_IMAGE_TYPE_CUSTOM_THUMBNAIL"
                            },
                            "playlistScottyEncryptedBlobId": blob
                        }
                    }]
                })
                .to_string()
            },
        ) {
            Ok(v) => v,
            Err(e) => return Some(e),
        };

        if answer.get("error").is_none()
            && find_string(&answer, "status").as_deref() == Some("STATUS_SUCCEEDED")
        {
            None
        } else {
            let reason = answer
                .get("error")
                .and_then(|e| find_string(e, "message"))
                .or_else(|| find_string(&answer, "message"))
                .or_else(|| find_string(&answer, "status"))
                .unwrap_or_else(|| "YouTube did not make the change".into());
            Some(format!(
                "{reason} (YouTube only takes your own covers from accounts with a verified phone number)"
            ))
        }
    }

    pub fn remove_account_playlist_cover(&self, browse_id: &str) -> Option<String> {
        if self.session().is_none() {
            return Some("Sign in with Google to change the cover".into());
        }
        let playlist_id = browse_id.strip_prefix("VL").unwrap_or(browse_id);
        let url =
            format!("https://music.youtube.com/youtubei/v1/browse/edit_playlist?key={API_KEY}");
        let answer = match self.account_post_json(
            &url,
            |_| true,
            |ctx| {
                json!({
                    "context": ctx,
                    "playlistId": playlist_id,
                    "actions": [{
                        "action": "ACTION_REMOVE_CUSTOM_THUMBNAIL",
                        "deletedCustomThumbnail": {
                            "name": "studio_square_thumbnail",
                            "type": "PLAYLIST_IMAGE_TYPE_CUSTOM_THUMBNAIL"
                        }
                    }]
                })
                .to_string()
            },
        ) {
            Ok(v) => v,
            Err(e) => return Some(e),
        };
        if answer.get("error").is_none()
            && find_string(&answer, "status").as_deref() == Some("STATUS_SUCCEEDED")
        {
            None
        } else {
            Some(
                answer
                    .get("error")
                    .and_then(|e| find_string(e, "message"))
                    .or_else(|| find_string(&answer, "message"))
                    .or_else(|| find_string(&answer, "status"))
                    .unwrap_or_else(|| "YouTube did not make the change".into()),
            )
        }
    }

    pub fn invite_collaborators(&self, browse_id: &str) -> Result<String, String> {
        if self.session().is_none() {
            return Err("Sign in with Google to collaborate".into());
        }
        let playlist_id = browse_id.strip_prefix("VL").unwrap_or(browse_id);
        let url =
            format!("https://music.youtube.com/youtubei/v1/browse/edit_playlist?key={API_KEY}");
        let answer = self.account_post_json(
            &url,
            |_| true,
            |ctx| {
                json!({
                    "context": ctx,
                    "playlistId": playlist_id,
                    "actions": [{
                        "action": "ACTION_CREATE_COLLABORATION_INVITE_LINK"
                    }]
                })
                .to_string()
            },
        )?;
        if let Some(link) = find_string(&answer, "collaborationInviteLink")
            && link.starts_with("https://")
        {
            return Ok(link);
        }
        Err(answer
            .get("error")
            .and_then(|e| find_string(e, "message"))
            .or_else(|| find_string(&answer, "message"))
            .or_else(|| find_string(&answer, "status"))
            .unwrap_or_else(|| "Could not create invite link".into()))
    }

    /// Sends an authenticated GET request (used for 204 YouTube Music stats telemetry endpoints).
    pub fn get_with_account(&self, url: &str) -> Result<u16, String> {
        let (session, use_page_id, anon_vd) = match self.state.lock() {
            Ok(g) => (
                g.session.clone(),
                g.use_page_id,
                g.anonymous_visitor_data.clone(),
            ),
            Err(_) => (None, true, None),
        };
        let mut req = self
            .agent
            .get(url)
            .header("Accept", "*/*")
            .header("Accept-Language", "en-US,en;q=0.9")
            .header("Origin", MUSIC_ORIGIN)
            .header("Referer", "https://music.youtube.com/")
            .header("User-Agent", DEFAULT_USER_AGENT)
            .header("X-YouTube-Client-Name", "67")
            .header("X-YouTube-Client-Version", CLIENT_VERSION);
        if let Some(ref sess) = session {
            let auth = sapisid_hash(&sess.cookie, MUSIC_ORIGIN, now_secs(), false);
            req = req
                .header("Cookie", &sess.cookie)
                .header("Authorization", &auth)
                .header("X-Goog-AuthUser", "0");
            if !rl_jvm::is_blank(&sess.visitor_data) {
                req = req.header("X-Goog-Visitor-Id", &sess.visitor_data);
            } else if let Some(ref vd) = anon_vd
                && !rl_jvm::is_blank(vd)
            {
                req = req.header("X-Goog-Visitor-Id", vd);
            }
            let page_id = clean_page_id(&sess.data_sync_id);
            if use_page_id && !rl_jvm::is_blank(page_id) {
                req = req.header("X-Goog-PageId", page_id);
            }
        }
        let resp = req
            .call()
            .map_err(|e| format!("telemetry request failed: {e}"))?;
        Ok(resp.status().as_u16())
    }

    pub fn fetch_playback_tracking(&self, video_id: &str) -> Option<PlaybackTrackingUrls> {
        if rl_jvm::is_blank(video_id) || self.session().is_none() {
            return None;
        }
        let extract_urls = |resp: &Value| -> Option<PlaybackTrackingUrls> {
            let playback_url = resp
                .pointer("/playbackTracking/videostatsPlaybackUrl/baseUrl")
                .and_then(|v| v.as_str())
                .filter(|s| s.starts_with("https://"))
                .map(ToOwned::to_owned);
            let watchtime_url = resp
                .pointer("/playbackTracking/videostatsWatchtimeUrl/baseUrl")
                .and_then(|v| v.as_str())
                .filter(|s| s.starts_with("https://"))
                .map(ToOwned::to_owned);
            if playback_url.is_none() && watchtime_url.is_none() {
                None
            } else {
                Some(PlaybackTrackingUrls {
                    playback_url,
                    watchtime_url,
                })
            }
        };
        let url =
            format!("https://music.youtube.com/youtubei/v1/player?key={API_KEY}&prettyPrint=false");
        let body = json!({
            "context": self.current_context(None),
            "videoId": video_id,
            "contentCheckOk": true,
            "racyCheckOk": true,
        })
        .to_string();
        if let Ok(resp) = self.post_json(&url, &body, true, None, false)
            && let Some(urls) = extract_urls(&resp)
        {
            return Some(urls);
        }
        if let Ok(resp) = self.account_post_json(
            &url,
            |v| {
                v.pointer("/playbackTracking/videostatsPlaybackUrl/baseUrl")
                    .and_then(|u| u.as_str())
                    .is_some()
            },
            |ctx| {
                json!({
                    "context": ctx,
                    "videoId": video_id,
                    "contentCheckOk": true,
                    "racyCheckOk": true,
                })
                .to_string()
            },
        ) {
            return extract_urls(&resp);
        }
        None
    }

    /// Reports track playback & watchtime to signed-in YouTube Music so plays count toward
    /// account history (`FEmusic_history`) and YouTube Music Recap.
    pub fn register_playback(
        &self,
        video_id: &str,
        playlist_id: Option<&str>,
        watched_secs: f64,
        duration_secs: f64,
    ) -> Result<(), String> {
        if self.session().is_none() {
            return Err("Not signed in".into());
        }
        let urls = self
            .fetch_playback_tracking(video_id)
            .ok_or_else(|| "No playbackTracking URLs in player response".to_string())?;
        let ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |d| d.as_nanos() as u64);
        let cpn = generate_cpn(ns);
        if let Some(ref pb) = urls.playback_url {
            let full = build_playback_telemetry_url(pb, &cpn, playlist_id, None);
            let _ = self.get_with_account(&full)?;
        }
        if watched_secs > 1.0
            && let Some(ref wt) = urls.watchtime_url
        {
            let full = build_playback_telemetry_url(
                wt,
                &cpn,
                playlist_id,
                Some((watched_secs, duration_secs)),
            );
            let _ = self.get_with_account(&full)?;
        }
        Ok(())
    }

    pub fn album_browse_id_for_track(&self, video_id: &str) -> Option<(String, String)> {
        let next_json = self.fetch_next_for_track(video_id)?;
        parse_track_browse_ids_from_next(&next_json, None).0
    }

    pub fn artist_browse_id_for_track(
        &self,
        video_id: &str,
        artist_name: &str,
    ) -> Option<(String, String)> {
        let next_json = self.fetch_next_for_track(video_id)?;
        let preferred = rl_jvm::trim(artist_name);
        parse_track_browse_ids_from_next(
            &next_json,
            (!rl_jvm::is_blank(preferred)).then_some(preferred),
        )
        .1
    }

    fn fetch_next_for_track(&self, video_id: &str) -> Option<Value> {
        let clean_id = rl_jvm::trim(video_id);
        if rl_jvm::is_blank(clean_id)
            || clean_id.starts_with("local:")
            || clean_id.starts_with("local-")
        {
            return None;
        }
        let url = format!("https://music.youtube.com/youtubei/v1/next?key={API_KEY}");
        let body = json!({
            "context": self.current_context(None),
            "videoId": clean_id,
            "isAudioOnly": true,
        })
        .to_string();
        self.post_json(&url, &body, false, None, false).ok()
    }
}

/// `(album_browse_id_and_title, artist_browse_id_and_title)` extracted from `youtubei/v1/next`.
pub type NextTrackBrowseIds = (Option<(String, String)>, Option<(String, String)>);

/// Extracts `(album_browse_id_and_title, artist_browse_id_and_title)` from a `youtubei/v1/next` response.
pub fn parse_track_browse_ids_from_next(
    next_json: &Value,
    prefer_artist: Option<&str>,
) -> NextTrackBrowseIds {
    let mut album: Option<(String, String)> = None;
    let mut artists: Vec<(String, String)> = Vec::new();

    let inspect_browse_endpoint = |endpoint: &Value| -> Option<(String, &'static str)> {
        let be = endpoint.get("browseEndpoint")?;
        let bid = be.get("browseId").and_then(Value::as_str)?.trim();
        if bid.is_empty() {
            return None;
        }
        let page_type = be
            .get("browseEndpointContextSupportedConfigs")
            .and_then(|c| c.get("browseEndpointContextMusicConfig"))
            .and_then(|m| m.get("pageType"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if page_type == "MUSIC_PAGE_TYPE_ALBUM" || bid.starts_with("MPRE") {
            Some((bid.to_string(), "album"))
        } else if page_type == "MUSIC_PAGE_TYPE_ARTIST" || bid.starts_with("UC") {
            Some((bid.to_string(), "artist"))
        } else {
            None
        }
    };

    for panel in find_objects(next_json, "playlistPanelVideoRenderer") {
        for field in ["longBylineText", "shortBylineText"] {
            let Some(runs) = panel
                .get(field)
                .and_then(|b| b.get("runs"))
                .and_then(Value::as_array)
            else {
                continue;
            };
            for run in runs {
                let Some(nav) = run.get("navigationEndpoint") else {
                    continue;
                };
                let Some((bid, kind)) = inspect_browse_endpoint(nav) else {
                    continue;
                };
                let label = run
                    .get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("")
                    .to_string();
                if kind == "album" {
                    if album.is_none() {
                        album = Some((bid, label));
                    }
                } else if !artists.iter().any(|(existing, _)| existing == &bid) {
                    artists.push((bid, label));
                }
            }
        }
    }

    if album.is_none() || artists.is_empty() {
        for item in find_objects(next_json, "menuNavigationItemRenderer") {
            let Some(nav) = item.get("navigationEndpoint") else {
                continue;
            };
            let Some((bid, kind)) = inspect_browse_endpoint(nav) else {
                continue;
            };
            if kind == "album" && album.is_none() {
                album = Some((bid, String::new()));
            } else if kind == "artist" && !artists.iter().any(|(existing, _)| existing == &bid) {
                artists.push((bid, String::new()));
            }
        }
    }

    let picked_artist = if let Some(pref) = prefer_artist {
        let lower_pref = pref.trim().to_ascii_lowercase();
        artists
            .iter()
            .find(|(_, label)| !label.is_empty() && label.trim().eq_ignore_ascii_case(&lower_pref))
            .or_else(|| {
                artists.iter().find(|(_, label)| {
                    !label.is_empty() && lower_pref.contains(&label.trim().to_ascii_lowercase())
                })
            })
            .cloned()
            .or_else(|| artists.into_iter().next())
    } else {
        artists.into_iter().next()
    };

    (album, picked_artist)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_context_defaults_blank_region_to_us() {
        let ctx = client_context("  ", Some("Cgt..."), Some("123456"));
        assert_eq!(ctx["client"]["gl"], "US");
        assert_eq!(ctx["client"]["visitorData"], "Cgt...");
        assert_eq!(ctx["user"]["onBehalfOfUser"], "123456");
    }

    #[test]
    fn browse_body_includes_present_fields_only() {
        let ctx = client_context("ID", None, None);
        let body = browse_body(ctx, Some("FEmusic_home"), None, Some("ggMPOg"));
        let parsed: Value = serde_json::from_str(&body).expect("valid json");
        assert_eq!(parsed["browseId"], "FEmusic_home");
        assert_eq!(parsed["params"], "ggMPOg");
        assert!(parsed.get("continuation").is_none());
    }

    #[test]
    fn visitor_data_re_matches_both_key_casings() {
        let caps_html = r#"ytcfg.set({"VISITOR_DATA":"CgtVQ1V2d3h5Wg=="});"#;
        let camel_html = r#"{"responseContext":{"visitorData":"CgtYWVo0NTY="}}"#;
        let c1 = visitor_data_re()
            .captures(caps_html)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str());
        let c2 = visitor_data_re()
            .captures(camel_html)
            .and_then(|c| c.get(1))
            .map(|m| m.as_str());
        assert_eq!(c1, Some("CgtVQ1V2d3h5Wg=="));
        assert_eq!(c2, Some("CgtYWVo0NTY="));
    }

    #[test]
    fn playback_telemetry_url_formats_cpn_and_watchtime_params() {
        let cpn = generate_cpn(42);
        assert_eq!(cpn.len(), 16);
        assert!(
            cpn.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        );

        let pb_url = build_playback_telemetry_url(
            "https://s.youtube.com/api/stats/playback?ns=yt&docid=abc",
            &cpn,
            Some("PL123"),
            None,
        );
        assert!(pb_url.contains("&c=WEB_REMIX"));
        assert!(pb_url.contains(&format!("&cpn={cpn}")));
        assert!(pb_url.contains("&ver=2"));
        assert!(pb_url.contains("&list=PL123"));

        let wt_url = build_playback_telemetry_url(
            "https://s.youtube.com/api/stats/watchtime?docid=abc",
            &cpn,
            None,
            Some((32.5, 210.0)),
        );
        assert!(wt_url.contains(
            "&state=playing&st=0.000&et=32.500&cmt=32.500&rt=32.500&len=210.000&muted=0"
        ));
    }

    #[test]
    fn parse_ytm_history_bucket_ms_parses_relative_and_month_labels() {
        let now_ms = ymd_to_unix_ms_ytm(2026, 12, 2) + 43_200_000;
        assert_eq!(parse_ytm_history_bucket_ms("Today", now_ms), now_ms);
        assert_eq!(
            parse_ytm_history_bucket_ms("Yesterday", now_ms),
            now_ms - 86_400_000
        );
        assert_eq!(
            parse_ytm_history_bucket_ms("November 2026", now_ms),
            ymd_to_unix_ms_ytm(2026, 11, 15)
        );
        assert_eq!(
            parse_ytm_history_bucket_ms("Oktober 2025", now_ms),
            ymd_to_unix_ms_ytm(2025, 10, 15)
        );
    }

    #[test]
    fn clean_page_id_strips_datasync_suffix() {
        assert_eq!(clean_page_id("12345||67890"), "12345");
        assert_eq!(clean_page_id(" 9876543210|| "), "9876543210");
        assert_eq!(clean_page_id("||67890"), "");
        assert_eq!(clean_page_id("  11223344  "), "11223344");
    }

    #[test]
    fn parse_track_browse_ids_from_next_extracts_album_and_artist() {
        let payload = json!({
            "contents": {
                "singleColumnMusicWatchNextResultsRenderer": {
                    "tabbedRenderer": {
                        "watchNextTabbedResultsRenderer": {
                            "tabs": [{
                                "tabRenderer": {
                                    "content": {
                                        "musicQueueRenderer": {
                                            "content": {
                                                "playlistPanelRenderer": {
                                                    "contents": [{
                                                        "playlistPanelVideoRenderer": {
                                                            "longBylineText": {
                                                                "runs": [
                                                                    {
                                                                        "text": "Sabrina Carpenter",
                                                                        "navigationEndpoint": {
                                                                            "browseEndpoint": {
                                                                                "browseId": "UCArtist123",
                                                                                "browseEndpointContextSupportedConfigs": {
                                                                                    "browseEndpointContextMusicConfig": {
                                                                                        "pageType": "MUSIC_PAGE_TYPE_ARTIST"
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                    },
                                                                    { "text": " • " },
                                                                    {
                                                                        "text": "Short n' Sweet",
                                                                        "navigationEndpoint": {
                                                                            "browseEndpoint": {
                                                                                "browseId": "MPREb_Album99",
                                                                                "browseEndpointContextSupportedConfigs": {
                                                                                    "browseEndpointContextMusicConfig": {
                                                                                        "pageType": "MUSIC_PAGE_TYPE_ALBUM"
                                                                                    }
                                                                                }
                                                                            }
                                                                        }
                                                                    }
                                                                ]
                                                            }
                                                        }
                                                    }]
                                                }
                                            }
                                        }
                                    }
                                }
                            }]
                        }
                    }
                }
            }
        });
        let (album, artist) = parse_track_browse_ids_from_next(&payload, Some("Sabrina Carpenter"));
        assert_eq!(
            album,
            Some(("MPREb_Album99".to_string(), "Short n' Sweet".to_string()))
        );
        assert_eq!(
            artist,
            Some(("UCArtist123".to_string(), "Sabrina Carpenter".to_string()))
        );
    }

    #[test]
    fn signed_in_current_context_never_injects_anonymous_visitor_data() {
        let client = InnerTubeClient::new();
        {
            let mut g = client.state.lock().expect("lock");
            g.anonymous_visitor_data = Some("anon-vd-xyz".to_string());
            g.session = Some(GoogleSession {
                cookie: "SAPISID=abc".to_string(),
                visitor_data: String::new(),
                data_sync_id: "12345678".to_string(),
            });
        }
        let ctx = client.current_context(None);
        assert!(
            ctx.pointer("/client/visitorData").is_none(),
            "signed-in context with blank session visitor_data must not leak anonymous visitorData"
        );
    }

    #[test]
    fn parse_dated_history_response_extracts_shelf_buckets_and_playlist_fallback() {
        let now_ms = 1_796_500_000_000_i64;
        let mk_row = |vid: &str, title: &str, artist: &str| {
            json!({
                "musicResponsiveListItemRenderer": {
                    "playlistItemData": { "videoId": vid },
                    "flexColumns": [
                        {
                            "musicResponsiveListItemFlexColumnRenderer": {
                                "text": { "runs": [{ "text": title, "navigationEndpoint": { "watchEndpoint": { "videoId": vid } } }] }
                            }
                        },
                        {
                            "musicResponsiveListItemFlexColumnRenderer": {
                                "text": { "runs": [{ "text": format!("Song • {artist} • 3:20") }] }
                            }
                        }
                    ]
                }
            })
        };

        let shelf_resp = json!({
            "contents": {
                "singleColumnBrowseResultsRenderer": {
                    "tabs": [{
                        "tabRenderer": {
                            "content": {
                                "sectionListRenderer": {
                                    "contents": [
                                        {
                                            "musicShelfRenderer": {
                                                "title": { "runs": [{ "text": "Today" }] },
                                                "contents": [mk_row("vid_t1", "Espresso", "Sabrina Carpenter")]
                                            }
                                        },
                                        {
                                            "musicShelfRenderer": {
                                                "title": { "runs": [{ "text": "Yesterday" }] },
                                                "contents": [mk_row("vid_y1", "Birds of a Feather", "Billie Eilish")]
                                            }
                                        }
                                    ]
                                }
                            }
                        }
                    }]
                }
            }
        });
        let entries = InnerTubeClient::parse_dated_history_response(&shelf_resp, now_ms);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].track.id, "vid_t1");
        assert_eq!(entries[0].bucket_label, "Today");
        assert_eq!(entries[1].track.id, "vid_y1");
        assert_eq!(entries[1].bucket_label, "Yesterday");
        assert!(entries[1].approx_at_ms < entries[0].approx_at_ms);

        // Fallback when InnerTube wraps history rows in musicPlaylistShelfRenderer
        let fallback_resp = json!({
            "contents": {
                "musicPlaylistShelfRenderer": {
                    "contents": [mk_row("vid_fb1", "Midnight Rain", "Taylor Swift")]
                }
            }
        });
        let fb_entries = InnerTubeClient::parse_dated_history_response(&fallback_resp, now_ms);
        assert_eq!(fb_entries.len(), 1);
        assert_eq!(fb_entries[0].track.id, "vid_fb1");
        assert_eq!(fb_entries[0].bucket_label, "Recent");
    }
}
