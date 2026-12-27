//! Preferences & settings store (`WindowsPreferences.kt` + `AppSettings.kt`)
//! plus one-time automatic migration from Java `Preferences`
//! (Windows Registry `HKCU\Software\JavaSoft\Prefs\com\recordlabs\desktop\*`
//! and Unix `~/.java/.userPrefs/com/recordlabs/desktop/*/prefs.xml`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

use roxmltree::Document;
use serde::{Deserialize, Serialize};

use crate::storage::atomic_write;

pub const ALL_STREAM_SOURCES: &[&str] = &[
    "VISIONOS",
    "WEB_REMIX",
    "TVHTML5_SIMPLY_EMBEDDED_PLAYER",
    "ANDROID_VR",
    "IOS",
    "NEWPIPE",
    "YTDLP",
];

pub const ALL_LYRICS_PROVIDERS: &[&str] = &[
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
pub struct LastPlayback {
    pub track: rl_core::models::Track,
    pub position_ms: i64,
}

pub const PIP_DEFAULT_WIDTH: f32 = 720.0;
pub const PIP_DEFAULT_HEIGHT: f32 = 175.0;
pub const PIP_MIN_WIDTH: f32 = 360.0;
pub const PIP_MIN_HEIGHT: f32 = 120.0;

#[derive(Debug, Clone, PartialEq)]
pub struct WindowSession {
    pub placement: String,
    pub width: f32,
    pub height: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleSession {
    pub cookie: String,
    pub visitor_data: String,
    pub data_sync_id: String,
}

pub type StoredGoogleProfile = (String, Option<String>, Option<String>, Option<String>);

/// Decodes Java `WindowsPreferences` Registry name escaping:
/// `/A` -> `'A'`, `//` -> `'/'`, `/uXXXX` -> Unicode char.
pub fn decode_java_prefs_name(encoded: &str) -> String {
    let chars: Vec<char> = encoded.chars().collect();
    let mut out = String::with_capacity(encoded.len());
    let mut i = 0_usize;
    while i < chars.len() {
        if chars[i] == '/' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '/' {
                out.push('/');
                i += 2;
                continue;
            }
            if next == 'u'
                && i + 5 < chars.len()
                && let Ok(code) =
                    u32::from_str_radix(&chars[i + 2..i + 6].iter().collect::<String>(), 16)
                && let Some(decoded) = char::from_u32(code)
            {
                out.push(decoded);
                i += 6;
                continue;
            }
            out.push(next);
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Decodes Java `WindowsPreferences` Registry value escaping:
/// `\` -> `'/'`, `//` -> `'\\'`, `/uXXXX` -> Unicode char, `/A` -> `'A'`.
pub fn decode_java_prefs_value(encoded: &str) -> String {
    let chars: Vec<char> = encoded.chars().collect();
    let mut out = String::with_capacity(encoded.len());
    let mut i = 0_usize;
    while i < chars.len() {
        if chars[i] == '\\' {
            out.push('/');
            i += 1;
            continue;
        }
        if chars[i] == '/' && i + 1 < chars.len() {
            let next = chars[i + 1];
            if next == '/' {
                out.push('\\');
                i += 2;
                continue;
            }
            if next == 'u'
                && i + 5 < chars.len()
                && let Ok(code) =
                    u32::from_str_radix(&chars[i + 2..i + 6].iter().collect::<String>(), 16)
                && let Some(decoded) = char::from_u32(code)
            {
                out.push(decoded);
                i += 6;
                continue;
            }
            out.push(next);
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

/// Repairs malformed URLs produced by legacy Registry migration where `'/'` remained `'\\'`.
pub fn sanitize_migrated_url(raw: &str) -> String {
    let trimmed = rl_jvm::trim(raw);
    if trimmed.is_empty() {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("https:\\") || lower.starts_with("http:\\") {
        let mut normalized = trimmed.replace('\\', "/");
        if normalized.to_ascii_lowercase().starts_with("https:/")
            && !normalized.to_ascii_lowercase().starts_with("https://")
        {
            normalized = format!("https://{}", &normalized["https:/".len()..]);
        } else if normalized.to_ascii_lowercase().starts_with("http:/")
            && !normalized.to_ascii_lowercase().starts_with("http://")
        {
            normalized = format!("http://{}", &normalized["http:/".len()..]);
        }
        return normalized;
    }
    if (lower.starts_with("https://") || lower.starts_with("http://")) && trimmed.contains('\\') {
        return trimmed.replace('\\', "/");
    }
    trimmed.to_string()
}

/// Parses a Java `~/.java/.userPrefs/.../prefs.xml` file into key/value entries.
pub fn parse_java_prefs_xml(xml: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Ok(doc) = Document::parse(xml) else {
        return out;
    };
    for node in doc.descendants() {
        if node.is_element()
            && node.tag_name().name() == "entry"
            && let (Some(k), Some(v)) = (node.attribute("key"), node.attribute("value"))
        {
            out.insert(k.to_string(), v.to_string());
        }
    }
    out
}

/// Picks the best sibling node for `migrateTimestampScopedPreferences` (`WindowsPreferences.kt:30-42`):
/// must contain `SAPISID=` in `googleCookie`, prefers non-blank `googleAccountChannelHandle`,
/// then highest numeric timestamp suffix after `-`.
pub fn pick_best_migration_node(
    candidates: &[(String, BTreeMap<String, String>)],
    current_install_id: &str,
) -> Option<usize> {
    let mut best_idx: Option<usize> = None;
    let mut best_rank: (i32, i64) = (0, i64::MIN);
    for (idx, (name, entries)) in candidates.iter().enumerate() {
        if name == current_install_id {
            continue;
        }
        let cookie = entries.get("googleCookie").map_or("", String::as_str);
        if !cookie.contains("SAPISID=") {
            continue;
        }
        let has_handle = entries
            .get("googleAccountChannelHandle")
            .is_some_and(|h| !rl_jvm::is_blank(h));
        let tier = if has_handle { 2 } else { 1 };
        let suffix = name
            .rsplit_once('-')
            .and_then(|(_, s)| s.parse::<i64>().ok())
            .unwrap_or(0);
        let rank = (tier, suffix);
        if best_idx.is_none() || rank > best_rank {
            best_idx = Some(idx);
            best_rank = rank;
        }
    }
    best_idx
}

#[derive(Debug, Clone, Default)]
pub struct PreferencesStore {
    path: Option<PathBuf>,
    entries: BTreeMap<String, String>,
}

impl PreferencesStore {
    pub fn in_memory() -> Self {
        Self::default()
    }

    pub fn load(path: PathBuf) -> Self {
        let mut entries = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<BTreeMap<String, String>>(&raw).ok())
            .unwrap_or_default();
        let mut dirty = false;
        if let Some(photo) = entries.get_mut("googleAccountPhoto") {
            let cleaned = sanitize_migrated_url(photo);
            if cleaned != *photo {
                *photo = cleaned;
                dirty = true;
            }
        }
        if let Some(cookie) = entries.get_mut("googleCookie")
            && cookie.contains('\\')
            && cookie.contains("SAPISID=")
        {
            *cookie = cookie.replace('\\', "/");
            dirty = true;
        }
        let store = Self {
            path: Some(path),
            entries,
        };
        if dirty {
            let _ = store.flush();
        }
        store
    }

    pub fn flush(&self) -> std::io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(&self.entries)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        atomic_write(path, &bytes)
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries.get(key).map(String::as_str)
    }

    pub fn get_string(&self, key: &str, default: &str) -> String {
        self.entries
            .get(key)
            .cloned()
            .unwrap_or_else(|| default.to_string())
    }

    pub fn put_string(&mut self, key: &str, value: impl Into<String>) {
        self.entries.insert(key.to_string(), value.into());
    }

    pub fn remove(&mut self, key: &str) {
        self.entries.remove(key);
    }

    pub fn get_bool(&self, key: &str, default: bool) -> bool {
        self.entries
            .get(key)
            .and_then(|v| match v.trim().to_ascii_lowercase().as_str() {
                "true" => Some(true),
                "false" => Some(false),
                _ => None,
            })
            .unwrap_or(default)
    }

    pub fn put_bool(&mut self, key: &str, value: bool) {
        self.entries.insert(key.to_string(), value.to_string());
    }

    pub fn get_int(&self, key: &str, default: i32) -> i32 {
        self.entries
            .get(key)
            .and_then(|v| v.trim().parse::<i32>().ok())
            .unwrap_or(default)
    }

    pub fn put_int(&mut self, key: &str, value: i32) {
        self.entries.insert(key.to_string(), value.to_string());
    }

    pub fn get_long(&self, key: &str, default: i64) -> i64 {
        self.entries
            .get(key)
            .and_then(|v| v.trim().parse::<i64>().ok())
            .unwrap_or(default)
    }

    pub fn put_long(&mut self, key: &str, value: i64) {
        self.entries.insert(key.to_string(), value.to_string());
    }

    pub fn get_float(&self, key: &str, default: f32) -> f32 {
        self.entries
            .get(key)
            .and_then(|v| v.trim().parse::<f32>().ok())
            .unwrap_or(default)
    }

    pub fn put_float(&mut self, key: &str, value: f32) {
        self.entries.insert(key.to_string(), value.to_string());
    }

    pub fn all_entries(&self) -> &BTreeMap<String, String> {
        &self.entries
    }

    pub fn restore_entries(&mut self, entries: BTreeMap<String, String>) {
        for (k, v) in entries {
            self.entries.insert(k, v);
        }
        let _ = self.flush();
    }

    // ---- Domain accessors matching WindowsPreferences.kt & AppSettings.kt ----

    pub fn google_session(&self) -> Option<GoogleSession> {
        let cookie = self.get_string("googleCookie", "");
        if !cookie.contains("SAPISID=") {
            return None;
        }
        Some(GoogleSession {
            cookie,
            visitor_data: self.get_string("googleVisitorData", ""),
            data_sync_id: self.get_string("googleDataSyncId", ""),
        })
    }

    pub fn google_use_page_id(&self) -> bool {
        self.get_bool("googleUsePageId", true)
    }

    pub fn set_google_use_page_id(&mut self, value: bool) {
        self.put_bool("googleUsePageId", value);
    }

    pub fn save_google_session(&mut self, cookie: &str, visitor_data: &str, data_sync_id: &str) {
        self.remove("googleSignedOut");
        self.put_string("googleCookie", cookie);
        self.put_string("googleVisitorData", visitor_data);
        self.put_string("googleDataSyncId", data_sync_id);
        self.remove("googleUsePageId");
        self.put_bool("moreContent", true);
        self.put_bool("autoSync", true);
        let _ = self.flush();
    }

    pub fn google_account_email(&self) -> String {
        self.get_string("googleAccountEmail", "")
    }

    pub fn google_account_channel_handle(&self) -> String {
        self.get_string("googleAccountChannelHandle", "")
    }

    pub fn load_google_profile(&self) -> Option<StoredGoogleProfile> {
        let name = self.get_string("googleAccountName", "");
        let email = self.get_string("googleAccountEmail", "");
        let handle = self.get_string("googleAccountChannelHandle", "");
        let photo = sanitize_migrated_url(&self.get_string("googleAccountPhoto", ""));
        if rl_jvm::is_blank(&name)
            && rl_jvm::is_blank(&email)
            && rl_jvm::is_blank(&handle)
            && rl_jvm::is_blank(&photo)
        {
            return None;
        }
        let clean = |s: String| {
            let t = rl_jvm::trim(&s);
            if t.is_empty() {
                None
            } else {
                Some(t.to_string())
            }
        };
        let resolved_name = clean(name)
            .or_else(|| clean(handle.clone()))
            .or_else(|| clean(email.clone()))?;
        Some((resolved_name, clean(email), clean(handle), clean(photo)))
    }

    pub fn save_google_profile(
        &mut self,
        name: &str,
        email: &str,
        channel_handle: &str,
        photo_url: Option<&str>,
    ) {
        if !rl_jvm::is_blank(name) {
            self.put_string("googleAccountName", rl_jvm::trim(name));
        }
        if !rl_jvm::is_blank(email) {
            self.put_string("googleAccountEmail", rl_jvm::trim(email));
        }
        if !rl_jvm::is_blank(channel_handle) {
            self.put_string("googleAccountChannelHandle", rl_jvm::trim(channel_handle));
        }
        if let Some(photo) = photo_url {
            let sanitized = sanitize_migrated_url(photo);
            if !rl_jvm::is_blank(&sanitized) {
                self.put_string("googleAccountPhoto", sanitized);
            }
        }
        let _ = self.flush();
    }

    pub fn clear_google_profile(&mut self) {
        for key in [
            "googleAccountName",
            "googleAccountEmail",
            "googleAccountChannelHandle",
            "googleAccountPhoto",
        ] {
            self.remove(key);
        }
    }

    pub fn sign_out_google(&mut self) {
        for key in ["googleCookie", "googleVisitorData", "googleDataSyncId"] {
            self.remove(key);
        }
        self.clear_google_profile();
        self.put_bool("googleSignedOut", true);
        let _ = self.flush();
    }

    pub fn connect_device_id(&mut self) -> String {
        let existing = self.get_string("connectDeviceIdRust", "");
        if !rl_jvm::is_blank(&existing) {
            return existing;
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.put_string("connectDeviceIdRust", id.clone());
        let _ = self.flush();
        id
    }

    pub fn discord_device_vendor_id(&mut self) -> String {
        let existing = self.get_string("discordDeviceVendorId", "");
        if !rl_jvm::is_blank(&existing) {
            return existing;
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.put_string("discordDeviceVendorId", id.clone());
        let _ = self.flush();
        id
    }

    pub fn discord_client_uuid(&mut self) -> String {
        let existing = self.get_string("discordClientUuid", "");
        if !rl_jvm::is_blank(&existing) {
            return existing;
        }
        let id = uuid::Uuid::new_v4().to_string();
        self.put_string("discordClientUuid", id.clone());
        let _ = self.flush();
        id
    }

    pub fn discord_oauth_tokens(&self) -> Option<(String, String, i64)> {
        let access = self.get_string("discordOAuthAccessToken", "");
        if rl_jvm::is_blank(&access) {
            return None;
        }
        let refresh = self.get_string("discordOAuthRefreshToken", "");
        let expires_at = self.get_long("discordOAuthExpiresAt", 0);
        Some((access, refresh, expires_at))
    }

    pub fn save_discord_oauth_tokens(
        &mut self,
        access_token: &str,
        refresh_token: &str,
        expires_at_sec: i64,
    ) {
        self.put_string("discordOAuthAccessToken", access_token);
        if !rl_jvm::is_blank(refresh_token) {
            self.put_string("discordOAuthRefreshToken", refresh_token);
        }
        if expires_at_sec > 0 {
            self.put_long("discordOAuthExpiresAt", expires_at_sec);
        }
        let _ = self.flush();
    }

    pub fn clear_discord_oauth_tokens(&mut self) {
        for key in [
            "discordOAuthAccessToken",
            "discordOAuthRefreshToken",
            "discordOAuthExpiresAt",
        ] {
            self.remove(key);
        }
        let _ = self.flush();
    }

    pub fn window_session(&self) -> Option<WindowSession> {
        if !self.get_bool("windowSessionSaved", false) {
            return None;
        }
        Some(WindowSession {
            placement: self.get_string("windowPlacement", "Maximized"),
            width: self.get_float("windowWidth", 1180.0).max(720.0),
            height: self.get_float("windowHeight", 760.0).max(520.0),
        })
    }

    pub fn save_window_session(&mut self, placement: &str, width: f32, height: f32) {
        if placement == "Fullscreen" {
            return;
        }
        self.put_bool("windowSessionSaved", true);
        self.put_string("windowPlacement", placement);
        if placement == "Floating" {
            self.put_float("windowWidth", width.max(720.0));
            self.put_float("windowHeight", height.max(520.0));
        }
    }

    pub fn floating_lyrics_size(&self) -> (f32, f32) {
        if !self.get_bool("floatingLyricsSizeSaved", false) {
            return (PIP_DEFAULT_WIDTH, PIP_DEFAULT_HEIGHT);
        }
        let w = self.get_float("floatingLyricsWidth", PIP_DEFAULT_WIDTH);
        let h = self.get_float("floatingLyricsHeight", PIP_DEFAULT_HEIGHT);
        if w < PIP_MIN_WIDTH || h < PIP_MIN_HEIGHT {
            (PIP_DEFAULT_WIDTH, PIP_DEFAULT_HEIGHT)
        } else {
            (w, h)
        }
    }

    pub fn save_floating_lyrics_size(&mut self, width: f32, height: f32) {
        if width < PIP_MIN_WIDTH || height < PIP_MIN_HEIGHT {
            return;
        }
        self.put_bool("floatingLyricsSizeSaved", true);
        self.put_float("floatingLyricsWidth", width);
        self.put_float("floatingLyricsHeight", height);
    }

    pub fn floating_lyrics_pos(&self) -> Option<(f32, f32)> {
        if !self.get_bool("floatingLyricsPosSaved", false) {
            return None;
        }
        let x = self.get_float("floatingLyricsPosX", f32::NAN);
        let y = self.get_float("floatingLyricsPosY", f32::NAN);
        if x.is_finite() && y.is_finite() {
            Some((x, y))
        } else {
            None
        }
    }

    pub fn save_floating_lyrics_pos(&mut self, x: f32, y: f32) {
        if !x.is_finite() || !y.is_finite() {
            return;
        }
        self.put_bool("floatingLyricsPosSaved", true);
        self.put_float("floatingLyricsPosX", x);
        self.put_float("floatingLyricsPosY", y);
    }

    pub fn last_playback(&self) -> Option<LastPlayback> {
        self.get("lastPlayback")
            .and_then(|raw| serde_json::from_str::<LastPlayback>(raw).ok())
    }

    pub fn save_last_playback(&mut self, track: rl_core::models::Track, position_ms: i64) {
        let payload = LastPlayback {
            track,
            position_ms: position_ms.max(0),
        };
        if let Ok(json) = serde_json::to_string(&payload) {
            self.put_string("lastPlayback", json);
        }
    }

    pub fn is_stream_source_enabled(&self, name: &str) -> bool {
        let disabled: BTreeSet<String> = self
            .get_string("disabledStreamSources", "")
            .split(',')
            .map(rl_jvm::trim)
            .filter(|s| !rl_jvm::is_blank(s))
            .map(str::to_string)
            .collect();
        if ALL_STREAM_SOURCES.iter().all(|src| disabled.contains(*src)) {
            return true;
        }
        !disabled.contains(name)
    }

    pub fn set_stream_source_enabled(&mut self, name: &str, enabled: bool) {
        let mut disabled: BTreeSet<String> = self
            .get_string("disabledStreamSources", "")
            .split(',')
            .map(rl_jvm::trim)
            .filter(|s| !rl_jvm::is_blank(s))
            .map(str::to_string)
            .collect();
        if enabled {
            disabled.remove(name);
        } else {
            disabled.insert(name.to_string());
        }
        if ALL_STREAM_SOURCES.iter().all(|src| disabled.contains(*src)) {
            return;
        }
        let joined = disabled.into_iter().collect::<Vec<_>>().join(",");
        self.put_string("disabledStreamSources", joined);
    }

    pub fn is_lyrics_provider_enabled(&self, name: &str) -> bool {
        !self
            .get_string("disabledLyricsProviders", "")
            .split(',')
            .map(rl_jvm::trim)
            .any(|s| s == name)
    }

    pub fn set_lyrics_provider_enabled(&mut self, name: &str, enabled: bool) {
        let mut disabled: BTreeSet<String> = self
            .get_string("disabledLyricsProviders", "")
            .split(',')
            .map(rl_jvm::trim)
            .filter(|s| !rl_jvm::is_blank(s))
            .map(str::to_string)
            .collect();
        if enabled {
            disabled.remove(name);
        } else {
            disabled.insert(name.to_string());
        }
        if ALL_LYRICS_PROVIDERS.iter().all(|p| disabled.contains(*p)) {
            return;
        }
        let joined = disabled.into_iter().collect::<Vec<_>>().join(",");
        self.put_string("disabledLyricsProviders", joined);
    }
}

/// Imports preferences from Java's store (Windows Registry `HKCU\Software\JavaSoft\Prefs\com\recordlabs\desktop`
/// or Unix `~/.java/.userPrefs/com/recordlabs/desktop`) into `store` on first launch.
pub fn migrate_legacy_java_prefs(current_install_id: &str, store: &mut PreferencesStore) -> bool {
    if store.get_bool("preferencesMigrated", false) {
        return false;
    }
    let nodes = read_legacy_java_nodes();
    merge_legacy_java_nodes(current_install_id, store, &nodes)
}

/// Non-destructively backfills missing preferences from scanned Java `Preferences` nodes.
pub fn merge_legacy_java_nodes(
    current_install_id: &str,
    store: &mut PreferencesStore,
    nodes: &[(String, BTreeMap<String, String>)],
) -> bool {
    if store.get_bool("preferencesMigrated", false) {
        return false;
    }

    // Prefer exact install_id match first if present and non-empty, else best SAPISID sibling,
    // else the non-empty sibling with the most entries so non-signed-in users keep settings too.
    let chosen = nodes
        .iter()
        .find(|(name, entries)| name == current_install_id && !entries.is_empty())
        .or_else(|| pick_best_migration_node(nodes, current_install_id).and_then(|i| nodes.get(i)))
        .or_else(|| {
            nodes
                .iter()
                .filter(|(_, entries)| !entries.is_empty())
                .max_by_key(|(_, entries)| entries.len())
        });

    let Some((_, entries)) = chosen else {
        return false;
    };
    let signed_out = store.get_bool("googleSignedOut", false);
    for (k, v) in entries {
        if signed_out
            && matches!(
                k.as_str(),
                "googleCookie"
                    | "googleVisitorData"
                    | "googleDataSyncId"
                    | "googleAccountName"
                    | "googleAccountEmail"
                    | "googleAccountChannelHandle"
                    | "googleAccountPhoto"
            )
        {
            continue;
        }
        if store.get(k).is_none() {
            store.put_string(k, v.clone());
        }
    }
    store.put_bool("preferencesMigrated", true);
    let _ = store.flush();
    true
}

#[cfg(target_os = "windows")]
fn read_legacy_java_nodes() -> Vec<(String, BTreeMap<String, String>)> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};

    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let Ok(root) = hkcu.open_subkey_with_flags(
        "Software\\JavaSoft\\Prefs\\com\\recordlabs\\desktop",
        KEY_READ,
    ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for sub_name in root.enum_keys().flatten() {
        let Ok(sub_key) = root.open_subkey_with_flags(&sub_name, KEY_READ) else {
            continue;
        };
        let mut map = BTreeMap::new();
        for (raw_name, raw_val) in sub_key.enum_values().flatten() {
            let key = decode_java_prefs_name(&raw_name);
            let val = decode_java_prefs_value(&raw_val.to_string());
            map.insert(key, val);
        }
        out.push((decode_java_prefs_name(&sub_name), map));
    }
    out
}

#[cfg(not(target_os = "windows"))]
fn read_legacy_java_nodes() -> Vec<(String, BTreeMap<String, String>)> {
    let Some(home) = std::env::var_os("HOME").map(PathBuf::from) else {
        return Vec::new();
    };
    let root = home.join(".java/.userPrefs/com/recordlabs/desktop");
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let xml_path = dir.join("prefs.xml");
        let Ok(xml) = fs::read_to_string(&xml_path) else {
            continue;
        };
        let name = dir
            .file_name()
            .and_then(|n| n.to_str())
            .map(decode_java_prefs_name)
            .unwrap_or_default();
        out.push((name, parse_java_prefs_xml(&xml)));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_java_registry_names() {
        assert_eq!(decode_java_prefs_name("google/Cookie"), "googleCookie");
        assert_eq!(decode_java_prefs_name("/S/A/P/I/S/I/D"), "SAPISID");
        assert_eq!(decode_java_prefs_name("a//b/u0041"), "a/bA");
    }

    #[test]
    fn parses_java_user_prefs_xml() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <map MAP_XML_VERSION="1.0">
          <entry key="googleCookie" value="SAPISID=abc"/>
          <entry key="themeStyle" value="flat"/>
        </map>"#;
        let map = parse_java_prefs_xml(xml);
        assert_eq!(
            map.get("googleCookie").map(String::as_str),
            Some("SAPISID=abc")
        );
        assert_eq!(map.get("themeStyle").map(String::as_str), Some("flat"));
    }

    #[test]
    fn picks_best_migration_sibling() {
        let mut a = BTreeMap::new();
        a.insert("googleCookie".into(), "SAPISID=1".into());
        let mut b = BTreeMap::new();
        b.insert("googleCookie".into(), "SAPISID=2".into());
        b.insert("googleAccountChannelHandle".into(), "@me".into());
        let candidates = vec![
            ("cur".into(), b.clone()),
            ("old-200".into(), a),
            ("old-100".into(), b),
        ];
        assert_eq!(pick_best_migration_node(&candidates, "cur"), Some(2));
    }

    #[test]
    fn merge_legacy_java_nodes_backfills_non_destructively_and_respects_sign_out() {
        let mut settings_only = BTreeMap::new();
        settings_only.insert("themeStyle".into(), "flat".into());
        settings_only.insert("lyricsTargetLanguage".into(), "id".into());
        settings_only.insert("googleCookie".into(), "SAPISID=old-cookie".into());

        let nodes = vec![("old-install".to_string(), settings_only)];

        let mut store = PreferencesStore::in_memory();
        store.put_string("themeStyle", "accent");
        store.put_bool("googleSignedOut", true);

        assert!(merge_legacy_java_nodes("cur", &mut store, &nodes));
        assert!(store.get_bool("preferencesMigrated", false));
        assert_eq!(store.get("themeStyle"), Some("accent"));
        assert_eq!(store.get("lyricsTargetLanguage"), Some("id"));
        assert!(
            store.get("googleCookie").is_none(),
            "signed-out user must not have googleCookie restored"
        );
    }

    #[test]
    fn decodes_java_registry_values_and_repairs_legacy_photo_urls() {
        assert_eq!(
            decode_java_prefs_value(r"https:\\yt3.ggpht.com\/R_/Y"),
            "https://yt3.ggpht.com/R_Y"
        );
        assert_eq!(decode_java_prefs_value("a//b/u0041"), r"a\bA");
        assert_eq!(
            sanitize_migrated_url(r"https:\\yt3.ggpht.com\R_YRW-abc=s108-c"),
            "https://yt3.ggpht.com/R_YRW-abc=s108-c"
        );

        let dir = std::env::temp_dir().join(format!("rl-prefs-repair-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let path = dir.join("preferences.json");
        let mut initial = BTreeMap::new();
        initial.insert("googleAccountName".to_string(), "Tester".to_string());
        initial.insert(
            "googleAccountPhoto".to_string(),
            r"https:\\yt3.ggpht.com\avatar_abc=s108-c".to_string(),
        );
        initial.insert(
            "googleCookie".to_string(),
            r"SAPISID=123\456; SID=abc\def".to_string(),
        );
        fs::write(&path, serde_json::to_vec(&initial).unwrap()).unwrap();

        let store = PreferencesStore::load(path.clone());
        assert_eq!(
            store.get("googleAccountPhoto"),
            Some("https://yt3.ggpht.com/avatar_abc=s108-c")
        );
        assert_eq!(
            store.get("googleCookie"),
            Some("SAPISID=123/456; SID=abc/def")
        );
        let reloaded = fs::read_to_string(&path).unwrap();
        assert!(reloaded.contains("https://yt3.ggpht.com/avatar_abc=s108-c"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lrc_red_is_first_lyrics_provider_priority() {
        assert_eq!(ALL_LYRICS_PROVIDERS[0], "LRC.RED");
        assert_eq!(ALL_LYRICS_PROVIDERS[1], "Paxsenix");
    }
}
