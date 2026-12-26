//! Fetches and caches YouTube's `player.js` script and resolves its 8-hex hash.
//!
//! Ported from `WindowsPlayerJsFetcher.kt`.

use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use regex::Regex;
use ureq::Agent;

use crate::cipher::extractor::extract_player_hash;

const WATCH_URL: &str = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
const DESKTOP_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const CACHE_TTL_MS: u64 = 6 * 60 * 60 * 1000;

#[derive(Debug, Clone)]
pub struct PlayerJsAsset {
    pub script: String,
    pub hash: String,
    pub fetched_at_ms: u64,
}

fn ias_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching WindowsPlayerJsFetcher.
        Regex::new(r#""[^"]+?/(player_ias[^"/]+?\.js)""#).expect("INFALLIBLE: static regex")
    })
}

fn s_player_url_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        // INFALLIBLE: constant regex matching WindowsPlayerJsFetcher.
        Regex::new(r#"/s/player/[^"]+?\.js"#).expect("INFALLIBLE: static regex")
    })
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Extracts the player.js URL from a YouTube watch page HTML snippet.
pub fn extract_player_js_url(watch_html: &str) -> Option<String> {
    let raw = if let Some(m) = s_player_url_re().find(watch_html) {
        // Prefer full `/s/player/...js` path when present so host prefixing works reliably.
        let val = m.as_str();
        if val.starts_with("http") {
            return Some(val.to_string());
        }
        format!("https://www.youtube.com{val}")
    } else {
        let m = ias_url_re().find(watch_html)?;
        let cleaned = m.as_str().replace('"', "");
        if cleaned.starts_with("http") {
            cleaned
        } else {
            format!("https://www.youtube.com{cleaned}")
        }
    };
    Some(raw)
}

/// In-memory 6-hour cache + HTTP fetcher for YouTube `player.js`.
pub struct PlayerJsFetcher {
    agent: Agent,
    cached: Mutex<Option<PlayerJsAsset>>,
}

impl Default for PlayerJsFetcher {
    fn default() -> Self {
        Self::new()
    }
}

impl PlayerJsFetcher {
    pub fn new() -> Self {
        let agent: Agent = Agent::config_builder()
            .ip_family(ureq::config::IpFamily::Ipv4Only)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_recv_body(Some(Duration::from_secs(20)))
            .http_status_as_error(false)
            .build()
            .into();
        Self {
            agent,
            cached: Mutex::new(None),
        }
    }

    pub fn invalidate(&self) {
        if let Ok(mut guard) = self.cached.lock() {
            *guard = None;
        }
    }

    pub fn get_player_js(&self, force_refresh: bool) -> Option<PlayerJsAsset> {
        let now = now_ms();
        if !force_refresh
            && let Ok(guard) = self.cached.lock()
            && let Some(asset) = guard.as_ref()
            && now.saturating_sub(asset.fetched_at_ms) < CACHE_TTL_MS
        {
            return Some(asset.clone());
        }

        let watch_html = self
            .agent
            .get(WATCH_URL)
            .header("User-Agent", DESKTOP_UA)
            .call()
            .ok()?
            .body_mut()
            .read_to_string()
            .ok()?;
        let full_url = extract_player_js_url(&watch_html)?;
        let script = self
            .agent
            .get(&full_url)
            .header("User-Agent", DESKTOP_UA)
            .call()
            .ok()?
            .body_mut()
            .read_to_string()
            .ok()?;
        let hash = extract_player_hash(&full_url)
            .or_else(|| extract_player_hash(&script))
            .unwrap_or_default();
        let asset = PlayerJsAsset {
            script,
            hash,
            fetched_at_ms: now_ms(),
        };
        if let Ok(mut guard) = self.cached.lock() {
            *guard = Some(asset.clone());
        }
        Some(asset)
    }
}
