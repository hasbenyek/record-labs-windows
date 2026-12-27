//! Core state, KMP routes, Speed Dial logic, all 14 modal sheets/menus,
//! playback queue, persisted preferences, and `Message` dispatcher for `RecordLabsApp`.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

#[cfg(target_os = "linux")]
static LINUX_PIP_TOPMOST_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
static LINUX_PIP_BACKDROP_IN_FLIGHT: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
static LINUX_PIP_BACKDROP_RESULT: AtomicU8 = AtomicU8::new(0);

#[cfg(target_os = "linux")]
fn spawn_linux_pip_topmost(xid: u32) {
    if xid == 0 {
        return;
    }
    if LINUX_PIP_TOPMOST_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    if std::thread::Builder::new()
        .name("rl-pip-topmost".into())
        .spawn(move || {
            let _ = rl_platform::linux_os::enforce_x11_pip_always_on_top(xid);
            LINUX_PIP_TOPMOST_IN_FLIGHT.store(false, Ordering::Release);
        })
        .is_err()
    {
        LINUX_PIP_TOPMOST_IN_FLIGHT.store(false, Ordering::Release);
    }
}

#[cfg(target_os = "linux")]
fn spawn_linux_pip_backdrop_sample(xid: Option<u32>, rect: (i32, i32, i32, i32), cur_light: bool) {
    if LINUX_PIP_BACKDROP_IN_FLIGHT
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    if std::thread::Builder::new()
        .name("rl-pip-backdrop".into())
        .spawn(move || {
            let is_light =
                rl_platform::linux_os::sample_linux_pip_backdrop_light(xid, rect, cur_light);
            LINUX_PIP_BACKDROP_RESULT.store(if is_light { 2 } else { 1 }, Ordering::Release);
            LINUX_PIP_BACKDROP_IN_FLIGHT.store(false, Ordering::Release);
        })
        .is_err()
    {
        LINUX_PIP_BACKDROP_IN_FLIGHT.store(false, Ordering::Release);
    }
}

use iced::widget::image::Handle as ImageHandle;
use iced::{Color, Point, Task, window};
use rl_connect::cast::{CastDevice, CastSessionState};
use rl_connect::lan::{ConnectDevice, ConnectDiscoveryStatus, ConnectPlaybackState};
use rl_connect::listen_together::ListenTogetherSnapshot;
use rl_core::color::{mix_ambient_palettes, neutral_ambient_palette};
use rl_core::models::{Track, TrackCounterpart};
use rl_lyrics::providers::{LyricsCandidate, LyricsResult};
use rl_lyrics::romanize::{RomanWord, romanize, romanize_words};
use rl_lyrics::{RichLyricLine, parse as parse_rich_lyrics, parse_plain_lrc};
use rl_media::captions::MusicVideoCaptionCue;
use rl_media::player::{PlaybackSnapshot, PlaybackStatus};
use rl_platform::MediaCommand;
use rl_social::discord::{DiscordReadyUser, DiscordSettings};
use rl_social::lastfm::{LastFmState, ScrobbleAction, ScrobbleConfig, ScrobbleTrack};
use rl_store::library::{
    LibraryStore, RecognitionEntry, SearchHistoryStore, WindowsListenEvent, WindowsPlaylist,
    WindowsSavedCollection,
};
use rl_store::prefs::{ALL_LYRICS_PROVIDERS, ALL_STREAM_SOURCES, PreferencesStore};
use rl_store::recap::{
    RecapPeriod, RecapSourceFilter, RecapSummary, RecapSyncTrack, build_recap_sync_chunks,
    build_single_event_recap_sync, compute_recap, parse_recap_sync_packet, unix_ms_to_ymd_hms,
};
use rl_update::DesktopRelease;
use rl_ytm::models::{
    CatalogItem, CatalogPageData, CatalogShelfItem, GoogleAccountProfile, HomeFeed, HomeItem,
    HomeShelf, HomeShelfLayout, SearchResults, SearchTopResult,
};

use super::lyrics_canvas::{
    DisplayLyricRow, LyricsMotionState, build_lyrics_rows, build_lyrics_rows_uncached,
    estimated_lyrics_pane_width, fast_out_slow_in, lyrics_provider_label,
    step_lyrics_motion_with_opts,
};
use super::runtime::{
    DesktopRuntime, MigrationMatchItem, MvPollOutcome, RecognizedSongMatch, RuntimeCmd,
    RuntimeEvent, artist_hero_banner_url, lyrics_search_cache_key,
};
use super::views_player::{kmp_lyrics_artwork_size, kmp_player_artwork_edge, music_video_edge};
use super::views_recap::{
    RECAP_STORY_SLIDE_COUNT, RECAP_STORY_SLIDE_SECS, RecapCardFormat, RecapExportTarget,
    story_morph_ease,
};
use crate::shaders::CosmicStorySlideParams;

pub fn catalog_cache_key(browse_id: &str, params: Option<&str>) -> String {
    match params.map(rl_jvm::trim).filter(|p| !p.is_empty()) {
        Some(p) => format!("{browse_id}::{p}"),
        None => browse_id.to_string(),
    }
}

// ---------------------------------------------------------------------------
// Navigation Routes & Overlays
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryTab {
    Liked,
    Downloaded,
    Cached,
    Top50,
    Monthly,
    Weekly,
    Local,
}

impl LibraryTab {
    pub const ALL: &'static [LibraryTab] = &[
        Self::Liked,
        Self::Downloaded,
        Self::Cached,
        Self::Top50,
        Self::Monthly,
        Self::Weekly,
        Self::Local,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Liked => "Liked",
            Self::Downloaded => "Downloaded",
            Self::Cached => "Cached",
            Self::Top50 => "My Top 50",
            Self::Monthly => "Monthly Most",
            Self::Weekly => "Weekly Most",
            Self::Local => "Local Music",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryFilter {
    Playlists,
    Songs,
    Albums,
    Artists,
    Podcasts,
}

impl LibraryFilter {
    pub const ALL: &'static [LibraryFilter] = &[
        Self::Playlists,
        Self::Songs,
        Self::Albums,
        Self::Artists,
        Self::Podcasts,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Playlists => "Playlists",
            Self::Songs => "Songs",
            Self::Albums => "Albums",
            Self::Artists => "Artists",
            Self::Podcasts => "Podcasts",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsSection {
    Appearance,
    Playback,
    StreamSources,
    Content,
    Lyrics,
    Privacy,
    Storage,
    Backup,
    Integrations,
    About,
}

impl SettingsSection {
    pub const ALL: &'static [SettingsSection] = &[
        Self::Appearance,
        Self::Playback,
        Self::StreamSources,
        Self::Content,
        Self::Lyrics,
        Self::Privacy,
        Self::Storage,
        Self::Backup,
        Self::Integrations,
        Self::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Playback => "Player and audio",
            Self::StreamSources => "Stream sources",
            Self::Content => "Content",
            Self::Lyrics => "Lyrics translation",
            Self::Privacy => "Privacy",
            Self::Storage => "Storage",
            Self::Backup => "Backup & restore",
            Self::Integrations => "Integrations",
            Self::About => "About",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Self::Appearance => "Mini player shape, theme, animated artwork, and text styling",
            Self::Playback => "Audio quality, volume normalization, crossfade, and sleep timer",
            Self::StreamSources => "Choose which InnerTube and extractor clients resolve audio",
            Self::Content => "Region, explicit filter, lyrics providers, and pronunciation",
            Self::Lyrics => "Preferred providers, romanization, and translation language",
            Self::Privacy => "Pause listen and search history recording",
            Self::Storage => "Clear cached audio chunks and manage offline downloads",
            Self::Backup => "Export or restore your library snapshot, history, and settings",
            Self::Integrations => "Discord Rich Presence templates and Last.fm scrobbling",
            Self::About => "Version info, runtime diagnostics, and desktop updates",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Home,
    Search,
    LibraryRoot,
    LibraryCategory(LibraryFilter),
    Library(LibraryTab),
    PlaylistDetail(String),
    Catalog {
        browse_id: String,
        kind: String,
        title: String,
        params: Option<String>,
    },
    Profile,
    GoogleLogin,
    RecognitionHistory,
    Recap,
    ProfileIntegrations,
    DiscordIntegration,
    LastFmIntegration,
    ListenTogether,
    ListenTogetherSettings,
    CarIntegration,
    SettingsMenu,
    Settings(SettingsSection),
}

#[derive(Debug, Clone)]
pub enum UpdateState {
    Idle {
        last_checked_at: Option<String>,
    },
    Checking,
    UpToDate {
        checked_at: Option<String>,
    },
    Available(DesktopRelease),
    Downloading {
        release: DesktopRelease,
        progress: f32,
    },
    Ready {
        release: DesktopRelease,
        installer_path: PathBuf,
    },
    Failed {
        message: String,
        release: Option<DesktopRelease>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overlay {
    None,
    Player,
    Lyrics,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatMode {
    Off,
    All,
    One,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageTransitionKind {
    None,
    Fade,
    Push,
    Pop,
    /// A cover's page (album, playlist, artist) grows in a little (`PageTransition.kt` `ZoomOpen`).
    ZoomOpen,
}

/// Settings confirm actions (`SettingConfirmAction` in `SettingsPages.kt`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmKind {
    ClearListenHistory,
    ClearSearchHistory,
    ClearRecognitionHistory,
    RemoveAllDownloads,
    ClearSongCache,
    ClearImageCache,
    ClearLyricsCache,
}

impl ConfirmKind {
    pub fn title(self) -> &'static str {
        match self {
            Self::ClearListenHistory => "Clear listening history?",
            Self::ClearSearchHistory => "Clear search history?",
            Self::ClearRecognitionHistory => "Clear recognition history?",
            Self::RemoveAllDownloads => "Remove all downloads?",
            Self::ClearSongCache => "Clear song cache?",
            Self::ClearImageCache => "Clear image cache?",
            Self::ClearLyricsCache => "Clear lyrics cache?",
        }
    }

    pub fn text(self) -> &'static str {
        match self {
            Self::ClearListenHistory => {
                "Recently played, My Top 50, Weekly Most and Monthly Most start over. This can't be undone."
            }
            Self::ClearSearchHistory => "All recent searches are removed. This can't be undone.",
            Self::ClearRecognitionHistory => {
                "All recognized songs are removed from your history. This can't be undone."
            }
            Self::RemoveAllDownloads => {
                "Every downloaded song is deleted from this device (the song playing now is kept). They can be downloaded again."
            }
            Self::ClearSongCache => {
                "Cached songs are deleted (the song playing now is kept). They are cached again when played."
            }
            Self::ClearImageCache => {
                "Artwork is downloaded again when it is shown. Artwork of downloaded songs is kept."
            }
            Self::ClearLyricsCache => {
                "Lyrics and translations are looked up again. Lyrics you picked by hand are reset to the automatic choice."
            }
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::RemoveAllDownloads => "Remove",
            _ => "Clear",
        }
    }
}

/// YouTube Music regions offered in Settings > Content (`ContentRegions` in `SettingsPages.kt`).
pub const CONTENT_REGIONS: [&str; 32] = [
    "US", "ID", "GB", "JP", "KR", "MY", "SG", "PH", "TH", "VN", "IN", "AU", "CA", "DE", "FR", "NL",
    "ES", "IT", "BR", "MX", "AR", "TR", "SA", "AE", "TW", "HK", "ZA", "NG", "SE", "NO", "PL", "RU",
];

/// English country name for a region code (`countryName` in `Compat.kt`).
pub fn country_name(code: &str) -> &'static str {
    match code.to_ascii_uppercase().as_str() {
        "US" => "United States",
        "ID" => "Indonesia",
        "GB" => "United Kingdom",
        "JP" => "Japan",
        "KR" => "South Korea",
        "MY" => "Malaysia",
        "SG" => "Singapore",
        "PH" => "Philippines",
        "TH" => "Thailand",
        "VN" => "Vietnam",
        "IN" => "India",
        "AU" => "Australia",
        "CA" => "Canada",
        "DE" => "Germany",
        "FR" => "France",
        "NL" => "Netherlands",
        "ES" => "Spain",
        "IT" => "Italy",
        "BR" => "Brazil",
        "MX" => "Mexico",
        "AR" => "Argentina",
        "TR" => "Turkey",
        "SA" => "Saudi Arabia",
        "AE" => "United Arab Emirates",
        "TW" => "Taiwan",
        "HK" => "Hong Kong SAR China",
        "ZA" => "South Africa",
        "NG" => "Nigeria",
        "SE" => "Sweden",
        "NO" => "Norway",
        "PL" => "Poland",
        "RU" => "Russia",
        _ => "Unknown region",
    }
}

/// Region options as `(code, "Name (CODE)")`, sorted by label like KMP.
pub fn content_region_options() -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = CONTENT_REGIONS
        .iter()
        .map(|c| (*c, format!("{} ({c})", country_name(c))))
        .collect();
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}

/// Lyrics translation languages (`LyricsTranslationSettings.languages`).
pub const LYRICS_TRANSLATION_LANGUAGES: [(&str, &str); 30] = [
    ("id", "Bahasa Indonesia"),
    ("en", "English"),
    ("ja", "日本語 (Japanese)"),
    ("ko", "한국어 (Korean)"),
    ("zh-CN", "简体中文 (Chinese, Simplified)"),
    ("zh-TW", "繁體中文 (Chinese, Traditional)"),
    ("ms", "Bahasa Melayu"),
    ("jw", "Basa Jawa"),
    ("su", "Basa Sunda"),
    ("tl", "Filipino"),
    ("th", "ไทย (Thai)"),
    ("vi", "Tiếng Việt"),
    ("hi", "हिन्दी (Hindi)"),
    ("ar", "العربية (Arabic)"),
    ("es", "Español"),
    ("pt", "Português"),
    ("fr", "Français"),
    ("de", "Deutsch"),
    ("it", "Italiano"),
    ("nl", "Nederlands"),
    ("ru", "Русский (Russian)"),
    ("uk", "Українська (Ukrainian)"),
    ("pl", "Polski"),
    ("tr", "Türkçe"),
    ("sv", "Svenska"),
    ("el", "Ελληνικά (Greek)"),
    ("he", "עברית (Hebrew)"),
    ("fa", "فارسی (Persian)"),
    ("bn", "বাংলা (Bengali)"),
    ("ta", "தமிழ் (Tamil)"),
];

pub fn lyrics_language_name(code: &str) -> String {
    LYRICS_TRANSLATION_LANGUAGES
        .iter()
        .find(|(c, _)| c.eq_ignore_ascii_case(code))
        .map_or_else(|| code.to_string(), |(_, n)| (*n).to_string())
}

pub const LYRICS_TRANSLATION_PROVIDERS: [(&str, &str, &str); 2] = [
    (
        rl_lyrics::translate::PROVIDER_GOOGLE,
        "Google Translate (Default)",
        "Automatic line-by-line translation with MyMemory fallback",
    ),
    (
        rl_lyrics::translate::PROVIDER_GENIUS,
        "Genius",
        "Human translations from Genius, with Google Translate fallback",
    ),
];

pub fn lyrics_translation_provider_name(raw: &str) -> &'static str {
    match rl_lyrics::translate::normalize_provider(raw) {
        rl_lyrics::translate::PROVIDER_GOOGLE => "Google Translate",
        _ => "Genius",
    }
}

pub fn lyrics_translation_provider_desc(raw: &str) -> &'static str {
    match rl_lyrics::translate::normalize_provider(raw) {
        rl_lyrics::translate::PROVIDER_GOOGLE => {
            "Google Translate, with MyMemory fallback · default"
        }
        _ => "Genius translations, with Google Translate fallback",
    }
}

/// Settings > About > Open-source licenses (`OpenSourceLicenses.entries`).
pub const OPEN_SOURCE_LICENSES: [(&str, &str); 13] = [
    ("iced", "MIT"),
    ("symphonia", "MPL-2.0"),
    ("cpal", "Apache-2.0"),
    ("rubato", "MIT"),
    ("rustfft", "MIT / Apache-2.0"),
    ("ureq", "MIT / Apache-2.0"),
    ("rustls", "Apache-2.0 / ISC / MIT"),
    ("tungstenite", "MIT / Apache-2.0"),
    ("serde & serde_json", "MIT / Apache-2.0"),
    ("zip", "MIT"),
    ("tray-icon & muda", "MIT / Apache-2.0"),
    ("rfd & arboard", "MIT / Apache-2.0"),
    ("rusty_jsc & regex", "MIT / Apache-2.0"),
];

/// Whether toggling `name` is allowed: the last enabled entry cannot be turned off
/// (`StreamSourceSettings` guard in `SettingsPages.kt`).
pub fn toggle_allowed(currently_enabled: bool, enabled_count: usize) -> bool {
    !(currently_enabled && enabled_count <= 1)
}

impl Route {
    pub fn is_root_tab(&self) -> bool {
        matches!(
            self,
            Self::Home | Self::LibraryRoot | Self::Profile | Self::ListenTogether
        )
    }
}

// ---------------------------------------------------------------------------
// Speed Dial (`SpeedDial.kt`)
// ---------------------------------------------------------------------------

pub const SPEED_DIAL_SIZE: usize = 27;

#[derive(Debug, Clone)]
pub enum SpeedDialEntry {
    Track(Track),
    Catalog {
        browse_id: String,
        kind: String,
        title: String,
        subtitle: String,
        artwork_url: Option<String>,
    },
    Dice,
}

#[derive(Debug, Clone)]
pub struct SpeedDialCell {
    pub title: String,
    pub subtitle: String,
    pub artwork_url: Option<String>,
    pub entry: SpeedDialEntry,
}

fn speed_dial_artist_key(raw: &str) -> String {
    let lower = rl_jvm::trim(raw).to_ascii_lowercase();
    let mut end = lower.len();
    for sep in [",", "&", " feat", " ft.", " x ", " with "] {
        if let Some(idx) = lower.find(sep) {
            end = end.min(idx);
        }
    }
    rl_jvm::trim(&lower[..end]).to_string()
}

fn next_speed_dial_seed() -> u64 {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0x5EED_D1A1, |d| d.as_nanos() as u64);
    let c = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut z = nanos ^ c.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5EED_D1A1;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    (z ^ (z >> 31)).max(1)
}

fn splitmix64_next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn speed_dial_song_key(t: &Track) -> String {
    format!(
        "{}|{}",
        rl_jvm::trim(&t.title).to_lowercase(),
        rl_jvm::trim(&t.artist).to_lowercase()
    )
}

fn is_speed_dial_shelf(title: &str) -> bool {
    rl_jvm::trim(title).eq_ignore_ascii_case("speed dial")
}

fn is_quick_picks_shelf(title: &str) -> bool {
    rl_jvm::trim(title).to_lowercase().contains("quick picks")
}

fn push_track_cell_limited(
    items: &mut Vec<SpeedDialCell>,
    seen_ids: &mut HashSet<String>,
    seen_song_keys: &mut HashSet<String>,
    artist_counts: &mut HashMap<String, usize>,
    max_per_artist: usize,
    t: &Track,
) {
    if items.len() >= SPEED_DIAL_SIZE - 1 || rl_jvm::is_blank(&t.id) || t.id.starts_with("pending:")
    {
        return;
    }
    let sk = speed_dial_song_key(t);
    if seen_ids.contains(&t.id) || seen_song_keys.contains(&sk) {
        return;
    }
    let ak = speed_dial_artist_key(&t.artist);
    if !ak.is_empty() && max_per_artist < usize::MAX {
        let c = artist_counts.get(&ak).copied().unwrap_or(0);
        if c >= max_per_artist {
            return;
        }
        artist_counts.insert(ak, c + 1);
    }
    seen_ids.insert(t.id.clone());
    seen_song_keys.insert(sk);
    items.push(SpeedDialCell {
        title: t.title.clone(),
        subtitle: t.artist.clone(),
        artwork_url: t.artwork_url.clone(),
        entry: SpeedDialEntry::Track(t.clone()),
    });
}

pub fn build_speed_dial_items(
    home_feed: &HomeFeed,
    liked: &[Track],
    history: &[Track],
    most_played: &[Track],
) -> Vec<SpeedDialCell> {
    build_speed_dial_items_seeded(home_feed, &[], liked, history, most_played, 0x5EED_D1A1)
}

pub fn build_speed_dial_items_kmp(
    home_feed: &HomeFeed,
    pinned_tracks: &[Track],
    liked: &[Track],
    history: &[Track],
    most_played: &[Track],
) -> Vec<SpeedDialCell> {
    build_speed_dial_items_seeded(
        home_feed,
        pinned_tracks,
        liked,
        history,
        most_played,
        0x5EED_D1A1,
    )
}

pub fn build_speed_dial_items_seeded(
    home_feed: &HomeFeed,
    pinned_tracks: &[Track],
    liked: &[Track],
    history: &[Track],
    most_played: &[Track],
    seed: u64,
) -> Vec<SpeedDialCell> {
    let mut seen_ids = HashSet::new();
    let mut seen_song_keys = HashSet::new();
    let mut artist_counts: HashMap<String, usize> = HashMap::new();
    let mut items = Vec::with_capacity(SPEED_DIAL_SIZE);

    // Pinned tracks always keep top priority (KMP `SpeedDial.kt:69-71`)
    for t in pinned_tracks {
        push_track_cell_limited(
            &mut items,
            &mut seen_ids,
            &mut seen_song_keys,
            &mut artist_counts,
            usize::MAX,
            t,
        );
    }

    // Unified candidate pool combining YTM Home shelves + Local Library with non-additive max weight
    // mirroring KMP `SpeedDial.kt:79-91` so YTM Speed Dial & Quick Picks aren't starved by local plays.
    let mut pool: HashMap<String, (Track, f64)> = HashMap::new();
    let consider = |pool: &mut HashMap<String, (Track, f64)>, t: &Track, weight: f64| {
        if rl_jvm::is_blank(&t.id) || t.id.starts_with("pending:") {
            return;
        }
        let sk = speed_dial_song_key(t);
        if seen_ids.contains(&t.id) || seen_song_keys.contains(&sk) {
            return;
        }
        pool.entry(t.id.clone())
            .and_modify(|(_, w)| {
                if weight > *w {
                    *w = weight;
                }
            })
            .or_insert_with(|| (t.clone(), weight));
    };

    for (index, t) in most_played.iter().take(60).enumerate() {
        let w = (2.6 - (index as f64) * 0.025).max(1.1);
        consider(&mut pool, t, w);
    }
    for (index, t) in history.iter().take(40).enumerate() {
        let w = (1.8 - (index as f64) * 0.02).max(1.0);
        consider(&mut pool, t, w);
    }
    for t in liked.iter().take(150) {
        consider(&mut pool, t, 1.3);
    }
    for shelf in &home_feed.shelves {
        let weight = if is_speed_dial_shelf(&shelf.title) {
            3.0
        } else if is_quick_picks_shelf(&shelf.title) {
            2.4
        } else {
            0.9
        };
        for item in &shelf.items {
            if let Some(ref t) = item.track {
                consider(&mut pool, t, weight);
            }
        }
    }

    // Sort candidate IDs deterministically before drawing Efraimidis-Spirakis random keys so
    // `view_speed_dial` and `OpenSpeedDialCell` produce the exact same order for a given `seed`.
    let mut candidates: Vec<(Track, f64)> = pool.into_values().collect();
    candidates.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    let mut prng = seed ^ 0x5EED_D1A1;
    let mut keyed: Vec<(f64, Track)> = candidates
        .into_iter()
        .map(|(t, weight)| {
            let u =
                (((splitmix64_next(&mut prng) >> 11) as f64) / ((1_u64 << 53) as f64)).max(1e-12);
            (u.ln() / weight.max(0.05), t)
        })
        .collect();
    keyed.sort_by(|a, b| {
        b.0.partial_cmp(&a.0)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.1.id.cmp(&b.1.id))
    });

    // Pass 1: diversify with max 2 songs per artist
    for (_, t) in &keyed {
        push_track_cell_limited(
            &mut items,
            &mut seen_ids,
            &mut seen_song_keys,
            &mut artist_counts,
            2,
            t,
        );
    }
    // Pass 2: fill any remaining slots without per-artist cap if < 26 tracks
    if items.len() < SPEED_DIAL_SIZE - 1 {
        for (_, t) in &keyed {
            if items.len() >= SPEED_DIAL_SIZE - 1 {
                break;
            }
            push_track_cell_limited(
                &mut items,
                &mut seen_ids,
                &mut seen_song_keys,
                &mut artist_counts,
                usize::MAX,
                t,
            );
        }
    }
    // Fallback: only if still fewer than 26 tracks, backfill with non-track Catalog tiles
    if items.len() < SPEED_DIAL_SIZE - 1 {
        let mut seen_catalog = HashSet::new();
        for shelf in &home_feed.shelves {
            for item in &shelf.items {
                if items.len() >= SPEED_DIAL_SIZE - 1 {
                    break;
                }
                if item.track.is_none()
                    && let Some(ref bid) = item.browse_id
                    && seen_catalog.insert(bid.clone())
                {
                    items.push(SpeedDialCell {
                        title: item.title.clone(),
                        subtitle: item.subtitle.clone(),
                        artwork_url: item.artwork_url.clone(),
                        entry: SpeedDialEntry::Catalog {
                            browse_id: bid.clone(),
                            kind: item.kind.clone().unwrap_or_else(|| "playlist".into()),
                            title: item.title.clone(),
                            subtitle: item.subtitle.clone(),
                            artwork_url: item.artwork_url.clone(),
                        },
                    });
                }
            }
        }
    }

    if !items.is_empty() {
        let dice_pos = items.len().min(2);
        items.insert(
            dice_pos,
            SpeedDialCell {
                title: "Surprise mix".into(),
                subtitle: "Roll the dice".into(),
                artwork_url: None,
                entry: SpeedDialEntry::Dice,
            },
        );
    }
    items
}

pub fn pick_speed_dial_dice_track(
    home_feed: &HomeFeed,
    liked: &[Track],
    history: &[Track],
    most_played: &[Track],
    exclude_id: Option<&str>,
) -> Option<Track> {
    let recent_excluded: HashSet<&str> = history
        .iter()
        .take(5)
        .map(|t| t.id.as_str())
        .chain(exclude_id)
        .collect();
    let mut weights: HashMap<String, (Track, f64)> = HashMap::new();
    let mut add_weight = |t: &Track, bonus: f64| {
        if rl_jvm::is_blank(&t.id)
            || t.id.starts_with("pending:")
            || recent_excluded.contains(t.id.as_str())
        {
            return;
        }
        weights
            .entry(t.id.clone())
            .and_modify(|(_, w)| *w += bonus)
            .or_insert_with(|| (t.clone(), bonus));
    };
    for (idx, t) in most_played.iter().enumerate() {
        let rank_bonus = (2.2 - (idx as f64) * 0.03).max(0.4);
        add_weight(t, rank_bonus);
    }
    for t in liked {
        add_weight(t, 1.0);
    }
    for (idx, t) in history.iter().skip(5).take(40).enumerate() {
        add_weight(t, (0.9 - (idx as f64) * 0.015).max(0.25));
    }
    for shelf in &home_feed.shelves {
        let bonus = if is_speed_dial_shelf(&shelf.title) {
            2.0
        } else if is_quick_picks_shelf(&shelf.title) {
            1.5
        } else {
            0.35
        };
        for item in &shelf.items {
            if let Some(ref t) = item.track {
                add_weight(t, bonus);
            }
        }
    }
    if weights.is_empty() {
        for t in most_played.iter().chain(liked.iter()).chain(history.iter()) {
            if !rl_jvm::is_blank(&t.id)
                && !t.id.starts_with("pending:")
                && Some(t.id.as_str()) != exclude_id
            {
                weights
                    .entry(t.id.clone())
                    .or_insert_with(|| (t.clone(), 1.0));
            }
        }
    }
    if weights.is_empty() {
        return None;
    }
    let mut pool: Vec<(Track, f64)> = weights.into_values().collect();
    pool.sort_by(|a, b| a.0.id.cmp(&b.0.id));
    let total: f64 = pool.iter().map(|(_, w)| w.max(0.05)).sum();
    let mut rng = next_speed_dial_seed();
    let u = ((splitmix64_next(&mut rng) >> 11) as f64) / ((1_u64 << 53) as f64);
    let mut target = u * total;
    for (tr, w) in &pool {
        target -= w.max(0.05);
        if target <= 0.0 {
            return Some(tr.clone());
        }
    }
    pool.into_iter().next().map(|(tr, _)| tr)
}

// ---------------------------------------------------------------------------
// All 14 KMP Modal Dialogs & Context Menus
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub enum ActiveModal {
    ConnectDevices,
    SongRecognition,
    TrackMenu(Track),
    PlayerMenu,
    LyricsPageMenu,
    TranslateProviderMenu,
    PlaylistPicker(Track),
    PlaylistEditor {
        original_name: Option<String>,
        name: String,
        description: String,
        privacy: String,
        error: Option<String>,
    },
    DeletePlaylistConfirm(String),
    PlaylistMenu(String),
    CollectionPageMenu {
        browse_id: String,
        title: String,
        subtitle: String,
        kind: String,
        artwork_url: Option<String>,
        tracks: std::sync::Arc<[Track]>,
    },
    PlaylistMigration {
        tab: u8,
        input: String,
        resolving: bool,
        progress_done: usize,
        progress_total: usize,
        progress_status: String,
        service: String,
        parsed_name: String,
        matches: Vec<MigrationMatchItem>,
        status: Option<String>,
    },
    TrackDetails(Track),
    TempoPitch,
    SleepTimer,
    LyricsOffset,
    LyricsSearch {
        title: String,
        artist: String,
        show_results: bool,
        loading: bool,
        candidates: Vec<LyricsCandidate>,
        expanded_idx: Option<usize>,
    },
    LyricsEdit {
        draft: String,
    },
    LyricsLanguage,
    LyricsTranslationProvider,
    LyricsProviderMenu,
    RegionPicker,
    Confirm(ConfirmKind),
    OpenSourceLicenses,
    LastFmLogin {
        api_key: String,
        api_secret: String,
        username: String,
        password: String,
        submitting: bool,
        error: Option<String>,
    },
    DiscordTemplateEditor {
        is_details: bool,
        draft: String,
    },
    ListenBlockedUsers,
    RecapExportPicker {
        target: RecapExportTarget,
        format: RecapCardFormat,
        theme_idx: usize,
    },
}

impl ActiveModal {
    pub fn is_context_menu(&self) -> bool {
        matches!(
            self,
            Self::TrackMenu(_)
                | Self::PlayerMenu
                | Self::LyricsPageMenu
                | Self::TranslateProviderMenu
                | Self::LyricsProviderMenu
                | Self::PlaylistMenu(_)
                | Self::CollectionPageMenu { .. }
        )
    }
}

// ---------------------------------------------------------------------------
// Cached Artwork & Messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct CachedArtwork {
    pub handle: ImageHandle,
    pub palette: [f32; 64],
    pub accent_color: Color,
    pub width: u32,
    pub height: u32,
    pub high_res: bool,
    pub last_used_seq: u64,
}

pub(crate) fn is_top_songs_shelf_title(title: &str) -> bool {
    let t = title.trim();
    t.eq_ignore_ascii_case("Top songs") || t.eq_ignore_ascii_case("Lagu teratas")
}

#[derive(Debug, Clone)]
pub enum Message {
    Tick,
    WindowResized(iced::Size),
    // Navigation
    Navigate(Route),
    SwitchRootTab(Route),
    PressHomeButton,
    NavigateBack,
    NavigateForward,
    OpenOverlay(Overlay),
    ReopenLastOverlay,
    CloseOverlay,
    OverlayDragBegin {
        start_y: f32,
        from_pill: bool,
    },
    MiniPlayerDragBegin {
        start_y: f32,
        current_y: f32,
    },
    GlobalCursorMoved(f32, f32),
    PlayerInteractionWake,
    GlobalMouseLeftReleased,
    OverlayDragDelta(f32),
    OverlayDragRelease,
    EscapePressed,
    ShortcutPlayPause,
    ShortcutToggleMute,
    FocusSearchShortcut,
    SeekRelativeMs(i64),
    MediaStop,
    SummonPlayerSearch,
    HidePlayerHeader,
    ToggleFullscreen,
    ToggleQueuePanel,
    ResizeQueuePanel(f32),
    QueueItemSwipe {
        idx: usize,
        dx: f32,
    },
    QueueItemSwipeEnd {
        idx: usize,
        dx: f32,
    },
    QueueItemDragStart {
        idx: usize,
        row_win_y: f32,
        press_win_y: f32,
    },
    QueueItemDragMove {
        cur_win_y: f32,
        list_top_y: f32,
    },
    QueueItemDragEnd,
    QueueScrolled {
        on_right: bool,
        y: f32,
        viewport_h: f32,
    },
    PortraitQueueScrolled {
        y: f32,
        viewport_h: f32,
    },
    SetToast(Option<String>),
    OpenModal(ActiveModal),
    OpenContextMenuAtPointer(ActiveModal),
    OpenContextMenuAt(Point, ActiveModal),
    CloseModal,

    // Home & Speed Dial
    SelectHomeChip(Option<String>),
    RefreshHome,
    LoadMoreHome,
    SetSpeedDialPage(usize),
    RollSpeedDialDice,
    OpenHomeItem(HomeItem),
    OpenSpeedDialCell(usize),

    // Search
    SearchBoxClicked,
    FocusSearchIfUnfocused(bool),
    OpenSearchDropdown,
    CloseSearchDropdown,
    HeaderHoverChanged(bool),
    SetLibrarySearchScope(bool),
    SearchEverywhereFromLibrary,
    SearchQueryChanged(String),
    ClearSearchQuery,
    SubmitSearch,
    SelectSearchSuggestion(String),
    PlayTrackAndCloseSearch(Track),
    OpenCatalogAndCloseSearch {
        browse_id: String,
        kind: String,
        title: String,
    },
    SelectSearchFilter(Option<String>),
    RemoveSearchHistory(String),

    // Library & Playlists
    OpenLibraryPlaylists,
    SelectLibraryFilter(LibraryFilter),
    OpenPlaylistItem(WindowsPlaylist),
    TogglePlaylistSort,
    TogglePlaylistPin(String),
    RequestDeletePlaylist(String),
    ConfirmDeletePlaylist(String),
    DeletePlaylist(String),
    AddTrackToPlaylist(String, Track),
    RemoveTrackFromPlaylist(String, usize),
    PickPlaylistCover(String),
    RemovePlaylistCover(String),
    SharePlaylistLink(String),
    InvitePlaylistCollaborators(String),
    StopPlaylistCollaboration(String),
    SetQueueDrawerHistoryTab(bool),
    ClearRecentlyPlayed,
    ScanLocalFolderInputChanged(String),
    TriggerLocalMusicScan,

    // Playback & Queue
    PlayTrack(Track),
    PlayQueueList(Vec<Track>, usize),
    PlaySharedQueueList(std::sync::Arc<[Track]>, usize),
    PlayHomeShelf(usize),
    StartRadio(Track),
    PlayQueueIndex(usize),
    MoveQueueItem(usize, isize),
    EnqueueNext(Track),
    EnqueueEnd(Track),
    RemoveQueueIndex(usize),
    ClearQueue,
    TogglePlayPause,
    NextTrack,
    PreviousTrack,
    SeekTo(f32),
    VolumeChanged(f32),
    ToggleMute,
    ToggleShuffle,
    CycleRepeat,
    TempoChanged(f32),
    PitchChanged(i32),
    ResetTempoPitch,
    ToggleNormalizeVolume(bool),
    CrossfadeChanged(i32),
    SetSleepTimerMinutes(Option<i64>),
    SetSleepTimerEndOfTrack,

    // Track actions
    PlayButtonPressDown,
    PlayButtonRelease,
    PlayButtonCancel,
    ToggleLike(Track),
    TogglePinTrack(Track),
    CopyTrackLink(Track),
    OpenTrackArtist(Track),
    OpenTrackAlbum(Track),
    DownloadTrack(Track),
    DeleteDownloadedTrack(Track),
    OpenListenTogetherFromMenu,
    ToggleSleepTimerSubmenu,
    ToggleSaveCollection {
        browse_id: String,
        title: String,
        subtitle: String,
        kind: String,
        artwork_url: Option<String>,
    },
    EnqueueCollectionNext(Vec<Track>),
    EnqueueCollectionEnd(Vec<Track>),
    ShufflePlayTracks(Vec<Track>),
    ShuffleSharedTracks(std::sync::Arc<[Track]>),
    CopyCollectionLink {
        browse_id: String,
        kind: String,
    },

    // Lyrics & Translation
    SeekToLyric(i64),
    ToggleRomanize(bool),
    ToggleTranslateLyrics(bool),
    ToggleIntervalIndicator(bool),
    CycleLyricsFontStyle,
    RefetchLyrics,
    CopyLyrics,
    SetLyricsFontStyle(String),
    SetLyricsTextSize(String),
    SetLyricsFontSize(f32),
    SetLyricsWaitStyle(String),
    SetThemeStyle(String),
    SetSeekBarStyle(String),
    SetVolumeBarStyle(String),
    TogglePipLyrics,
    LyricsWheelScroll(f32),
    LyricsDragScroll(f32),
    LyricsBottomRevealTap,
    SyncLyricsScroll,
    LyricsHoverLine(Option<usize>),
    SetLyricsTargetLanguage(String),
    SetLyricsTranslationProvider(String),
    SelectLandscapeLyricsTranslation(Option<String>),
    AdjustLyricsOffsetMs(i64),
    SetLyricsOffsetMs(i64),
    ResetLyricsOffset,
    LyricsOffsetInputChanged(String),
    CommitLyricsOffsetInput,
    LyricsSearchTitleChanged(String),
    LyricsSearchArtistChanged(String),
    SubmitLyricsSearch,
    RefreshLyricsSearch,
    LyricsSearchBackToForm,
    ToggleLyricsCandidateExpand(usize),
    SelectLyricsCandidate(LyricsCandidate),
    LyricsEditDraftChanged(String),
    SaveCustomLyrics,
    RevertAutoLyrics,

    // Music Video / Counterpart
    ToggleTrackVersion(bool),
    ToggleMvFullscreen(bool),
    MvFullscreenPointerMoved,
    ToggleMvCaptions(bool),
    SelectMvQuality(i32),
    ArtworkHoverChanged(bool),
    ArtworkPointerMoved,

    // Profile, Accounts & Integrations
    StartBrowserLogin(usize),
    StartDefaultBrowserLogin,
    ToggleManualCookieInput,
    CancelBrowserLogin,
    ClearSavedLoginProfiles,
    StartPairingLogin,
    CancelPairingLogin,
    CopyPairingCode,
    PairingCodeInputChanged(String),
    ApproveDevicePairing,
    OpenQrScanner,
    SignOutGoogle,
    SyncAccountLibrary,
    PasteCookieChanged(String),
    ApplyPastedCookie,
    SetRegion(String),
    ToggleLowQuality(bool),
    ToggleFlatTheme(bool),
    SetCustomBgColor(Option<Color>),
    SetCustomBgHsv(f32, f32, f32),
    SetCustomAccentColor(Option<Color>),
    SetCustomAccentHsv(f32, f32, f32),
    ToggleLiquidGlass(bool),
    TogglePauseVisualsInBackground(bool),
    ToggleMiniPlayerShape(bool),
    ToggleMiniPlayerSize(bool),
    SetMiniPlayerMinimalistScale(f32),
    ResetMiniPlayerMinimalistScale,
    ToggleAnimatedArtwork(bool),
    SetLyricsFontSizeNarrow(f32),
    ResetLyricsFontSize(bool),
    SetGlobalLyricsOffsetMs(i32),
    ResetGlobalLyricsOffsetMs,
    ToggleCrossfadeEnabled(bool),
    ResetCrossfade,
    ToggleAutoplay(bool),
    ToggleAutoLoadMore(bool),
    ToggleAutoSkipNextOnError(bool),
    ToggleRememberVolume(bool),
    ToggleRememberShuffleAndRepeat(bool),
    ToggleRememberSpeedAndPitch(bool),
    SetHistoryMinSeconds(i32),
    ResetHistoryMinSeconds,
    ToggleShowMoreContent(bool),
    ToggleExplicitFilter(bool),
    ToggleAutoSync(bool),
    TogglePauseListenHistory(bool),
    TogglePauseSearchHistory(bool),
    ToggleStreamSource(String),
    ToggleLyricsProvider(String),
    FetchLyricsFromProvider(String),
    ResetTrackLyricsProvider,

    // Discord & Last.fm
    ToggleDiscord(bool),
    ToggleDiscordAdvanced(bool),
    DiscordDetailsChanged(String),
    DiscordStateChanged(String),
    OpenDiscordTemplateEditor(bool),
    DiscordTemplateDraftChanged(String),
    InsertDiscordPlaceholder(&'static str),
    ResetDiscordTemplate,
    SaveDiscordTemplate,
    DiscordButtonEnabledChanged(bool),
    DiscordButtonLabelChanged(String),
    DiscordButtonUrlChanged(String),
    DiscordStatusDisplayChanged(String),
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    DiscordOAuthLogin,
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    DiscordOAuthLogout,
    UpdateLastFmLoginField {
        api_key: Option<String>,
        api_secret: Option<String>,
        username: Option<String>,
        password: Option<String>,
    },
    SubmitLastFmSignIn,
    SignOutLastFm,
    ToggleLastFmScrobbling(bool),
    ToggleLastFmNowPlaying(bool),
    ToggleLastFmSendLikes(bool),
    SetLastFmMinSongSec(i32),
    ResetLastFmMinSongSec,
    SetLastFmScrobblePercent(i32),
    ResetLastFmScrobblePercent,
    SetLastFmMaxWaitSec(i32),
    ResetLastFmMaxWaitSec,
    OpenExternalUrl(String),

    // Listen Together & Connect & Recognition
    ListenUsernameChanged(String),
    ListenRoomCodeChanged(String),
    CreateListenRoom,
    JoinListenRoom,
    LeaveListenRoom,
    ToggleListenGuestControls(bool),
    ToggleListenAutoApproveJoin(bool),
    ToggleListenAutoApproveSuggestions(bool),
    ListenApproveJoin(String),
    ListenRejectJoin(String),
    ListenApproveSuggestion(String),
    ListenRejectSuggestion(String),
    ListenSuggestTrack(Track),
    ListenKickUser(String),
    ListenBlockUser(String),
    ListenUnblockUser(String),
    ListenTransferHost(String),
    ListenRequestSync,
    CopyText(String, &'static str),
    RefreshConnect,
    TransferConnectTo(String),
    ToggleConnectStandaloneMode(bool),
    SelectCastDevice(String),
    DisconnectCast,
    OpenAirPlayPicker,
    ToggleCarModeEnabled(bool),
    ToggleCarAutoPlay(bool),
    ToggleCarShowDownloads(bool),
    ToggleCarShowPlaylists(bool),
    ToggleCarShowQueue(bool),
    ToggleCarShowArtwork(bool),
    SyncCarLibraryNow,
    TriggerMicRecognition,
    CancelMicRecognition,
    SelectRecognitionDevice(Option<String>),
    RemoveRecognitionEntry(String),
    ClearRecognitionHistory,
    SearchRecognitionTrack(String),

    // Modals: Playlist Editor & Migration
    UpdatePlaylistEditor {
        name: Option<String>,
        description: Option<String>,
        privacy: Option<String>,
    },
    SavePlaylistEditor,
    MigrationTabChanged(u8),
    MigrationNameChanged(String),
    MigrationInputChanged(String),
    ParseAndResolveMigration,
    SaveMigratedPlaylist,
    ExportPlaylistCopy(String),
    ExportPlaylistCsvSave(String),

    // Storage & Backup & Updates
    ClearAudioCache,
    ClearArtworkCache,
    ClearLyricsCache,
    SetSongCacheLimit(i32),
    RefreshStorageSizes,
    PickLocalMusicFolder,
    RemoveLocalMusicFolder(String),
    OpenDataFolder,
    ClearListenHistory,
    ClearSearchHistory,
    ConfirmAction(ConfirmKind),
    DeleteAllDownloads,
    ToggleBackupIncludeAccounts(bool),
    ExportBackup,
    PickAndRestoreBackup,
    RestoreBackupPathChanged(String),
    RunRestoreBackup,
    CheckUpdates,
    DownloadUpdate(DesktopRelease),
    CancelUpdateDownload,
    InstallUpdate,

    // Multi-window daemon & Floating Lyrics (PiP)
    WindowOpened(window::Id),
    WindowClosed(window::Id),
    WindowResizedFor(window::Id, iced::Size),
    WindowEventFor(window::Id, window::Event),
    WindowFocused(window::Id),
    WindowUnfocused(window::Id),
    WindowMovedFor(window::Id, iced::Point),
    PageTransitionFinished(u64),
    ClosePipWindow,
    PipHoverChanged(bool),
    DragPipWindow,
    ResizePipWindow(window::Direction),
    RestoreMainWindowFromPip,
    PipWheelScroll(f32),
    PipDragScroll(f32),
    PipSyncLyrics,
    LinuxPipWindowHandle(Option<u32>),
    LinuxPipBackdropSampled(bool),
    WindowsMainWindowHandle(isize),

    // Portrait compact dock & global drag-scroll / pull-to-refresh
    SetCompactDockCollapsed(bool),
    DockTabDragStart(f32),
    DockTabDragMove(f32),
    DockTabDragEnd(usize),
    DockTabDragCancel,
    DockTabTap(usize),
    PageScrolled(f32),
    PullRefreshDragDelta(f32),
    PullRefreshRelease,

    // Record Labs Recap
    OpenRecap,
    SetRecapPeriod(RecapPeriod),
    SetRecapSource(RecapSourceFilter),
    OpenRecapStory,
    CloseRecapStory,
    RecapStoryNext,
    RecapStoryPrev,
    RecapStoryGoto(usize),
    RecapStorySwallowClick,
    ToggleRecapStoryPause,
    ToggleRecapStoryMute,
    SetRecapCardTheme(usize),
    OpenRecapExportPicker {
        format: RecapCardFormat,
        default_target: RecapExportTarget,
    },
    SetRecapExportTarget(RecapExportTarget),
    SetRecapExportFormat(RecapCardFormat),
    SetRecapExportTheme(usize),
    ConfirmExportRecapCard,
    ExportRecapCard(RecapCardFormat),
    SaveRecapPlaylist,
    SyncRecapYtmHistory,
    PickAndMergeKmpBackup,
    PickAndImportTakeout,
    DismissHomeRecapBanner,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QueueDragState {
    pub idx: usize,
    pub grab_offset_y: f32,
    pub cur_win_y: f32,
    pub ghost_top: f32,
    pub list_top_y: Option<f32>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct QueueRowSlide {
    pub offset_y: f32,
    pub from_y: f32,
    pub elapsed_s: f32,
}

pub fn queue_row_key_at(queue: &[Track], idx: usize) -> Option<(String, usize)> {
    let trk = queue.get(idx)?;
    let occ = queue[..idx].iter().filter(|t| t.id == trk.id).count();
    Some((trk.id.clone(), occ))
}

// ---------------------------------------------------------------------------
// RecordLabsApp State Struct
// ---------------------------------------------------------------------------

/// KMP `BouncyIconButton` (`Main.kt:13719-13787`, `BUTTON_PRESSED_SCALE = 0.80f`):
/// compresses to `0.80f` with `spring(dampingRatio = 1.0, stiffness = 1400)` and
/// releases back to `1.0` with underdamped `spring(dampingRatio = 0.38, stiffness = 520)`.
#[derive(Debug, Clone, Copy)]
pub struct PlayBounceState {
    pub scale: f32,
    pub vel: f32,
    pub pressed: bool,
    pub pulse_timer: f32,
}

impl Default for PlayBounceState {
    fn default() -> Self {
        Self {
            scale: 1.0,
            vel: 0.0,
            pressed: false,
            pulse_timer: 0.0,
        }
    }
}

impl PlayBounceState {
    pub fn press_down(&mut self) {
        self.pressed = true;
    }

    pub fn release(&mut self) {
        self.pressed = false;
        if self.scale > 0.86 {
            self.pulse_timer = self.pulse_timer.max(0.075);
        }
    }

    pub fn cancel(&mut self) {
        self.pressed = false;
    }

    pub fn trigger_pulse(&mut self) {
        self.pulse_timer = 0.090;
    }

    pub fn step(&mut self, dt: f32) {
        if !self.pressed
            && self.pulse_timer <= 0.0
            && (self.scale - 1.0).abs() < 0.0004
            && self.vel.abs() < 0.004
        {
            self.scale = 1.0;
            self.vel = 0.0;
            return;
        }
        let clamped_dt = dt.clamp(0.001, 0.050);
        let sub_dt = clamped_dt * 0.5;
        for _ in 0..2 {
            let compressed = if self.pressed {
                true
            } else if self.pulse_timer > 0.0 {
                self.pulse_timer = (self.pulse_timer - sub_dt).max(0.0);
                true
            } else {
                false
            };
            let (target, stiffness, damping_ratio) = if compressed {
                (0.80_f32, 1_400.0_f32, 1.0_f32)
            } else {
                (1.0_f32, 520.0_f32, 0.38_f32)
            };
            let damping = 2.0 * damping_ratio * stiffness.sqrt();
            let accel = -stiffness * (self.scale - target) - damping * self.vel;
            self.vel += accel * sub_dt;
            self.scale = (self.scale + self.vel * sub_dt).clamp(0.72, 1.18);
        }
        if !self.pressed
            && self.pulse_timer <= 0.0
            && (self.scale - 1.0).abs() < 0.0004
            && self.vel.abs() < 0.004
        {
            self.scale = 1.0;
            self.vel = 0.0;
        }
    }
}

/// KMP `TimedLyricText` translation `AnimatedVisibility` (`Main.kt:13628-13652`):
/// - Enter: `expandVertically(tween(380))` + `fadeIn(tween(420, delayMillis = 80))`
/// - Exit: `fadeOut(tween(260))` + `shrinkVertically(tween(380, delayMillis = 60))`
#[derive(Debug, Clone, Copy)]
pub struct LyricsTranslateAnimState {
    pub visible: bool,
    pub elapsed_s: f32,
    pub expand: f32,
    pub alpha: f32,
    pub expand_from: f32,
    pub alpha_from: f32,
}

impl Default for LyricsTranslateAnimState {
    fn default() -> Self {
        Self {
            visible: false,
            elapsed_s: 1.0,
            expand: 0.0,
            alpha: 0.0,
            expand_from: 0.0,
            alpha_from: 0.0,
        }
    }
}

impl LyricsTranslateAnimState {
    pub fn set_visible(&mut self, next: bool) {
        if next != self.visible {
            self.expand_from = self.expand;
            self.alpha_from = self.alpha;
            self.visible = next;
            self.elapsed_s = 0.0;
        }
    }

    pub fn reset_hidden(&mut self) {
        *self = Self::default();
    }

    pub fn step(&mut self, dt: f32) {
        let step_dt = dt.clamp(0.001, 0.050);
        self.elapsed_s = (self.elapsed_s + step_dt).min(2.0);
        let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
        if self.visible {
            let t_exp = (self.elapsed_s / 0.380).clamp(0.0, 1.0);
            let t_alp = ((self.elapsed_s - 0.080).max(0.0) / 0.420).clamp(0.0, 1.0);
            self.expand = lerp(self.expand_from, 1.0, fast_out_slow_in(t_exp));
            self.alpha = lerp(self.alpha_from, 1.0, fast_out_slow_in(t_alp));
        } else {
            let t_alp = (self.elapsed_s / 0.260).clamp(0.0, 1.0);
            let t_exp = ((self.elapsed_s - 0.060).max(0.0) / 0.380).clamp(0.0, 1.0);
            self.alpha = lerp(self.alpha_from, 0.0, fast_out_slow_in(t_alp));
            self.expand = lerp(self.expand_from, 0.0, fast_out_slow_in(t_exp));
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct LyricsRowsCacheKey {
    rich_ptr: usize,
    rich_len: usize,
    plain_ptr: usize,
    plain_len: usize,
    roman_ptr: usize,
    roman_len: usize,
    trans_ptr: usize,
    trans_len: usize,
    show_trans: bool,
    romanize_enabled: bool,
}

/// KMP `animateFloatAsState` / `animateDpAsState` (`tween(durationMs, FastOutSlowInEasing)`).
#[derive(Debug, Clone, Copy)]
pub struct TweenFloat {
    pub value: f32,
    pub from: f32,
    pub target: f32,
    pub elapsed_s: f32,
    pub duration_s: f32,
}

impl TweenFloat {
    pub const fn settled(value: f32) -> Self {
        Self {
            value,
            from: value,
            target: value,
            elapsed_s: 1.0,
            duration_s: 0.32,
        }
    }

    pub fn is_animating(&self) -> bool {
        (self.value - self.target).abs() >= 0.001 || self.elapsed_s < self.duration_s
    }

    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.from = value;
        self.target = value;
        self.elapsed_s = self.duration_s;
    }

    pub fn set_target(&mut self, next: f32, duration_s: f32) {
        if (next - self.target).abs() > 0.001 {
            self.from = self.value;
            self.target = next;
            self.elapsed_s = 0.0;
            self.duration_s = duration_s.max(0.01);
        }
    }

    pub fn step(&mut self, dt: f32) -> f32 {
        if (self.value - self.target).abs() < 0.001 && self.elapsed_s >= self.duration_s {
            self.value = self.target;
            return self.value;
        }
        self.elapsed_s = (self.elapsed_s + dt.clamp(0.001, 0.050)).min(self.duration_s);
        let t = (self.elapsed_s / self.duration_s).clamp(0.0, 1.0);
        let eased = fast_out_slow_in(t);
        self.value = self.from + (self.target - self.from) * eased;
        if t >= 1.0 {
            self.value = self.target;
        }
        self.value
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingPostCloseNav {
    Route(Route),
    Search(String),
}

pub struct RecordLabsApp {
    pub runtime: DesktopRuntime,
    pub prefs: PreferencesStore,
    pub library: LibraryStore,
    pub search_history: Vec<String>,

    // Navigation & Shell
    pub route: Route,
    pub back_stack: Vec<Route>,
    pub forward_stack: Vec<Route>,
    pub(crate) back_scroll_stack: Vec<f32>,
    pub(crate) forward_scroll_stack: Vec<f32>,
    pub(crate) pending_page_scroll_restore: Option<(u64, f32, u8)>,
    pub overlay: Overlay,
    pub last_active_overlay: Overlay,
    pub closing_overlay: Option<Overlay>,
    pub pending_nav_after_overlay_close: Option<PendingPostCloseNav>,
    pub overlay_swap_from: Option<Overlay>,
    pub overlay_swap_anim: f32,
    pub overlay_drag_y: f32,
    pub overlay_dragging: bool,
    pub overlay_drag_vel: f32,
    pub(crate) measured_landscape_art:
        std::sync::Arc<std::sync::Mutex<Option<super::MeasuredArtworkTarget>>>,
    pub overlay_drag_last_at: Option<Instant>,
    pub overlay_drag_start_y: Option<f32>,
    pub overlay_drag_from_pill: bool,
    pub overlay_drag_max_y: f32,
    pub mini_drag_opening: bool,
    pub last_media_key: Option<(MediaCommand, Instant)>,
    pub player_header_visible: bool,
    pub header_slide_anim: f32,
    pub header_start_pad: f32,
    pub header_left_queue_inset: f32,
    pub header_right_queue_inset: f32,
    pub header_slide_tween: TweenFloat,
    pub header_start_pad_tween: TweenFloat,
    pub header_left_queue_tween: TweenFloat,
    pub header_right_queue_tween: TweenFloat,
    pub header_hovered: bool,
    pub player_header_idle_secs: f32,
    pub player_corners_idle_secs: f32,
    pub player_corners_alpha: f32,
    pub lyrics_controls_visible: bool,
    pub lyrics_controls_anim: f32,
    pub lyrics_idle_secs: f32,
    pub last_cursor: Point,
    pub menu_anchor: Point,
    pub menu_at_pointer: bool,
    pub menu_anim_pos: f32,
    pub menu_anim_vel: f32,
    pub menu_closing: bool,
    pub menu_close_t: f32,
    pub closing_modal: Option<ActiveModal>,
    pub sleep_timer_menu_expanded: bool,
    pub global_queue_open: bool,
    pub player_queue_open: bool,
    pub queue_panel_width: f32,
    pub queue_swipe_row: Option<(usize, f32)>,
    pub queue_drag: Option<QueueDragState>,
    pub queue_row_offsets: HashMap<(String, usize), QueueRowSlide>,
    pub queue_drag_on_right: bool,
    pub queue_drag_anchor_scroll_y: f32,
    pub browse_queue_scroll_y: f32,
    pub player_queue_scroll_y: f32,
    pub browse_queue_viewport_h: f32,
    pub player_queue_viewport_h: f32,
    pub pending_browse_queue_pin: bool,
    pub pending_player_queue_pin: bool,
    pub pending_portrait_queue_pin: bool,
    pub portrait_queue_pin_attempts: u8,
    pub player_queue_pin_attempts: u8,
    pub browse_queue_pin_attempts: u8,
    pub portrait_queue_scroll_y: f32,
    pub portrait_queue_viewport_h: f32,
    pub active_modal: Option<ActiveModal>,
    pub status_toast: Option<String>,
    pub last_status_toast: Option<String>,
    pub status_toast_shown_at: Option<Instant>,
    pub status_toast_alpha: f32,
    pub library_sync_banner: Option<(String, Instant)>,
    pub is_fullscreen: bool,
    pub main_window_id: Option<window::Id>,
    pub main_window_focused: bool,
    pub main_window_minimized: bool,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub main_window_minimized_at: Option<Instant>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub main_window_unfocused_at: Option<Instant>,
    pub interaction_high_fps_until: Option<Instant>,
    pub pip_window_id: Option<window::Id>,
    pub pip_native_open: bool,
    pip_native_cam_y: Option<f32>,
    pip_native_hits: crate::app::views_player::PipHitTargets,
    pip_native_drag: Option<(f32, f32, bool)>,
    pip_native_last_render_key: Option<u64>,
    pub pip_native_animating: bool,
    pub pip_window_size: iced::Size,
    pub pip_window_pos: Option<iced::Point>,
    pub pip_minimized: bool,
    pub pip_hovered: bool,
    pub pip_hover_alpha: f32,
    pub pip_backdrop_light: bool,
    pub pip_dark_ink_blend: f32,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub pip_x11_window_id: Option<u32>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub pip_last_linux_backdrop_poll: Option<Instant>,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub pip_last_linux_topmost_reassert: Option<Instant>,
    pub pip_geom_dirty_at: Option<Instant>,
    pub pip_manual_browse: bool,
    pub pip_manual_offset: f32,
    pub pip_manual_last_scroll: Option<Instant>,
    pub search_pill_drag_offset: crate::shaders::SharedDragOffset,
    pub mini_player_drag_offset: crate::shaders::SharedDragOffset,
    pub dock_tabs_drag_offset: crate::shaders::SharedDragOffset,

    // Real-time 60 FPS animations (`PageTransition`, `AmbientClock`, Smooth Lyrics)
    pub last_frame: Instant,
    pub last_mem_trim_at: Instant,
    pub last_ws_trim_at: Instant,
    pub window_size: iced::Size,
    pub compact_dock_collapsed: bool,
    pub compact_past_header: bool,
    pub compact_header_hide_anim: f32,
    pub compact_header_hide_vel: f32,
    pub compact_dock_collapse_anim: f32,
    pub compact_dock_collapse_vel: f32,
    pub route_scroll_seq: u64,
    pub current_route_scroll_id: u64,
    pub previous_route_scroll_id: u64,
    pub smooth_pos_ms: f64,
    pub last_reported_pos_ms: i64,
    pub page_transition: PageTransitionKind,
    pub page_transition_id: u64,
    pub page_transition_started_at: Option<Instant>,
    pub previous_page_scroll_y: f32,
    pub page_anim: f32,
    pub previous_route: Option<Route>,
    pub page_zoom_origin: Option<iced::Rectangle>,
    pub overlay_anim: f32,
    pub overlay_spring_vel: f32,
    pub global_queue_anim: f32,
    pub player_queue_anim: f32,
    pub dock_pill_pos: f32,
    pub dock_pill_vel: f32,
    pub dock_pill_dragging: bool,
    pub dock_pill_held: f32,
    pub dock_pill_held_vel: f32,
    pub dock_pill_drag_pos: f32,
    pub portrait_queue_pin_ready: bool,
    pub portrait_queue_pin_wait_ticks: u8,
    pub pull_refresh_offset: f32,
    pub pull_refresh_releasing: bool,
    pub page_scroll_y: f32,
    pub(crate) home_scroll_to_top: Option<(f32, f32, f32)>,
    pub modal_anim: f32,
    pub play_bounce: PlayBounceState,
    pub lyrics_motion: LyricsMotionState,
    pub lyrics_manual_offset: f32,
    pub lyrics_hovered_line: Option<usize>,

    // Home & Speed Dial
    pub home_feed: HomeFeed,
    pub home_server_shelves: Vec<HomeShelf>,
    pub home_personalized_shelves: Vec<HomeShelf>,
    pub home_supplemental_shelves: Vec<HomeShelf>,
    pub home_loading: bool,
    pub home_refresh_morph: f32,
    pub home_refresh_spin: f32,
    pub home_auto_pages: usize,
    pub home_expanded_titles: HashSet<String>,
    pub active_home_chip: Option<String>,
    pub speed_dial_page: usize,
    pub speed_dial_seed: u64,
    pub speed_dial_cells: Vec<SpeedDialCell>,
    pub speed_dial_refresh_pending: bool,

    // Search
    pub search_query: String,
    pub search_dropdown_open: bool,
    pub pending_search_focus: bool,
    pub pending_search_select_all: bool,
    pub last_search_shortcut_at: Option<Instant>,
    pub search_suggestions_loading: bool,
    pub library_search_active: bool,
    pub other_search_query: String,
    pub last_library_page: Option<String>,
    pub search_filter: Option<String>,
    pub search_results: SearchResults,
    pub search_loading: bool,
    pub search_submitted: bool,
    pub search_generation: u64,
    pub search_active_query: String,
    pub search_suggestions: Vec<String>,
    pub search_suggestion_top: Option<SearchTopResult>,
    pub search_suggestion_tracks: Vec<Track>,
    pub search_suggestion_artists: Vec<CatalogItem>,
    pub search_suggestion_albums: Vec<CatalogItem>,
    pub search_debounce: Option<(String, Instant)>,

    // Library
    pub library_filter: LibraryFilter,
    pub library_playlists_only: bool,
    pub playlist_sort_recent: bool,
    pub cached_downloaded_tracks: Vec<Track>,
    pub cached_cached_tracks: Vec<Track>,
    pub cached_audio_cache_bytes: u64,
    pub queue_drawer_history_tab: bool,
    pub last_library_refresh_at: Option<Instant>,
    pub last_scroll_prefill_at: Option<Instant>,
    pub library_sync_in_flight: bool,
    pub playlist_action_busy: Option<String>,
    pub catalog_pages: BTreeMap<String, CatalogPageData>,
    pub catalog_page_order: VecDeque<String>,
    pub catalog_loading: Option<String>,
    pub artist_logos: HashMap<String, Option<(ImageHandle, u32, u32)>>,
    pub artist_logo_order: VecDeque<String>,
    pub artist_logo_inflight: HashSet<String>,
    pub local_tracks: Vec<Track>,
    pub local_folders: Vec<String>,
    /// `(song cache MB, image cache MB, lyrics cache MB)`; `None` while measuring.
    pub storage_sizes: Option<(f64, f64, f64)>,
    pub local_folder_input: String,

    // Playback & Queue
    pub playback: PlaybackSnapshot,
    pub last_auto_advance_count: u64,
    pub playback_loading: bool,
    pub await_stream_start: bool,
    pub prefetched_next_id: Option<String>,
    pub restored_resume_position_ms: Option<(String, i64)>,
    pub last_persisted_playback_key: Option<(String, i64)>,
    pub last_playback_persist_at: Instant,
    pub current_track: Option<Track>,
    pub current_source_label: String,
    pub queue: Vec<Track>,
    pub queue_index: usize,
    pub manual_queue_tail_index: Option<usize>,
    pub last_radio_by_seed: HashMap<String, Vec<String>>,
    pub recent_radio_suggestions: VecDeque<String>,
    pub radio_prefill_in_flight: bool,
    pub shuffle_enabled: bool,
    pub repeat_mode: RepeatMode,
    pub muted: bool,
    pub pre_mute_volume: f32,
    pub desired_volume: f32,
    pub connect_local_silenced: bool,
    pub scrub_override: Option<f32>,
    pub last_ended_handled_id: Option<String>,
    pub last_recorded_play_track: Option<String>,
    pub play_accum_ms: i64,
    pub sleep_timer_until_ms: Option<i64>,
    pub sleep_timer_end_of_track: bool,

    // Music Video & Audio-Aligned Lyrics-to-MV Sync
    pub active_counterpart: Option<TrackCounterpart>,
    pub counterpart_is_song_to_video: bool,
    pub video_mode: bool,
    pub lyrics_source_track: Option<Track>,
    pub mv_frame: Option<ImageHandle>,
    pub mv_prev_frame: Option<ImageHandle>,
    pub held_mv_frame: Option<ImageHandle>,
    pub mv_stream_url: Option<String>,
    pub mv_user_agent: Option<String>,
    pub mv_natural_dims: (u32, u32),
    pub mv_pending_start_ms: Option<i64>,
    pub mv_was_playing_before_switch: Option<bool>,
    pub pending_version_switch: Option<(bool, Instant)>,
    pub counterpart_aligning: bool,
    pub mv_aspect_ratio: f32,
    pub mv_aspect_tween: TweenFloat,
    pub portrait_video_shape_tween: TweenFloat,
    pub portrait_wide_shape_tween: TweenFloat,
    pub portrait_box_h_tween: TweenFloat,
    pub player_edge_tween: TweenFloat,
    pub lyrics_edge_tween: TweenFloat,
    pub lyrics_video_gap_tween: TweenFloat,
    pub lyrics_trailing_weight_tween: TweenFloat,
    pub mv_last_seek_restart_at: Option<Instant>,
    pub mv_pending_seek_ms: Option<i64>,
    pub mv_fullscreen: bool,
    pub mv_fullscreen_anim: f32,
    pub mv_fullscreen_origin: Option<iced::Rectangle>,
    pub mv_fullscreen_opened_window: bool,
    pub mv_fullscreen_controls_idle: f32,
    pub mv_captions: Vec<MusicVideoCaptionCue>,
    pub mv_captions_enabled: bool,
    pub mv_heights: Vec<i32>,
    pub mv_selected_height: Option<i32>,
    pub artwork_hovered: bool,
    pub artwork_hover_idle_secs: f32,
    pub version_pill_alpha: f32,
    pub artwork_reveal: f32,
    pub outgoing_artwork_handle: Option<ImageHandle>,
    pub outgoing_artwork_blur_handle: Option<ImageHandle>,
    pub outgoing_artwork_alpha: f32,
    pub outgoing_artwork_wait_secs: f32,
    pub outgoing_artwork_track_id: Option<String>,
    pub lyrics_search_cache: VecDeque<(String, Vec<LyricsCandidate>)>,

    // Artwork & Ambient OKLab Shader
    pub artwork_cache: HashMap<String, CachedArtwork>,
    pub artwork_lru_seq: u64,
    pub current_blur_url: Option<String>,
    pub current_queue_blur_handle: Option<ImageHandle>,
    pub current_reveal_blur_handle: Option<ImageHandle>,
    pub artwork_inflight: HashSet<String>,
    pub artwork_retries: HashMap<String, (u8, Instant)>,
    pub last_artwork_retry_check: Instant,
    pub recent_artwork_rgba: VecDeque<(String, u32, u32, std::sync::Arc<[u8]>)>,
    pub hero_artwork_rgba: VecDeque<(String, u32, u32, std::sync::Arc<[u8]>)>,
    pub current_artwork_rgba: Option<(String, u32, u32, std::sync::Arc<[u8]>)>,
    pub animated_cover_handle: Option<ImageHandle>,
    pub animated_cover_portrait_handle: Option<ImageHandle>,
    pub animated_stream_url: Option<(String, String)>,
    pub animated_fetch_dispatched_id: Option<String>,
    pub held_animated_frame: Option<ImageHandle>,
    pub animated_switching_off: bool,
    pub last_animated_restart_at: Option<Instant>,
    pub last_track_switch_at: Option<Instant>,
    pub palette_from: [f32; 64],
    pub palette_to: [f32; 64],
    pub palette_blend: f32,
    pub ambient_time_secs: f32,
    pub accent_color: Color,
    pub accent_target: Color,

    // Lyrics
    pub lyrics_result: Option<LyricsResult>,
    pub lyrics_songwriters: Vec<String>,
    pub lyrics_error: Option<String>,
    pub lyrics_loading: bool,
    pub lyrics_loading_fade: f32,
    pub lyrics_content_fade: f32,
    pub rich_lyrics: Vec<RichLyricLine>,
    pub plain_lyrics: Vec<rl_lyrics::LyricLine>,
    pub romanize_enabled: bool,
    pub romanized_lines: Vec<String>,
    pub romanized_word_spans: Vec<Option<Vec<RomanWord>>>,
    pub lyrics_translate_enabled: bool,
    pub lyrics_translated_lines: Vec<String>,
    pub shown_translated_lines: Vec<String>,
    pub cached_lyrics_rows: Arc<Vec<DisplayLyricRow>>,
    pub(crate) cached_lyrics_key: LyricsRowsCacheKey,
    pub lyrics_translate_anim: LyricsTranslateAnimState,
    pub lyrics_target_lang: String,
    pub lyrics_translation_provider: String,
    pub lyrics_font_style: String,
    pub lyrics_text_size: String,
    pub lyrics_offsets_ms: HashMap<String, i64>,
    pub lyrics_offset_input: String,
    pub custom_lyrics_by_track: HashMap<String, String>,
    pub custom_lyrics_providers_by_track: HashMap<String, String>,
    pub custom_lyrics_songwriters_by_track: HashMap<String, Vec<String>>,
    pub pending_manual_lyrics_provider: Option<(String, String)>,

    // Settings & Accounts
    pub low_quality: bool,
    pub flat_theme: bool,
    pub flat_theme_anim: f32,
    pub browse_queue_flat_anim: f32,
    pub theme_style: String,
    pub custom_bg_color: Option<Color>,
    pub custom_bg_hsv: (f32, f32, f32),
    pub custom_accent_color: Option<Color>,
    pub custom_accent_hsv: (f32, f32, f32),
    pub liquid_glass_material: bool,
    pub pause_visuals_in_background: bool,
    pub seek_bar_style: String,
    pub volume_bar_style: String,
    pub lyrics_wait_style: String,
    pub lyrics_font_size: f32,
    pub lyrics_font_size_narrow: f32,
    pub global_lyrics_offset_ms: i32,
    pub pip_lyrics_enabled: bool,
    pub mini_player_pill: bool,
    pub mini_player_pill_anim: f32,
    pub mini_player_minimalist: bool,
    pub mini_player_minimalist_anim: f32,
    pub mini_player_minimalist_scale: f32,
    pub animated_artwork: bool,
    pub show_more_content: bool,
    pub hide_explicit: bool,
    pub auto_sync_library: bool,
    pub pause_listen_history: bool,
    pub pause_search_history: bool,
    pub autoplay: bool,
    pub auto_load_more: bool,
    pub auto_skip_next_on_error: bool,
    pub remember_volume: bool,
    pub remember_shuffle_and_repeat: bool,
    pub remember_speed_and_pitch: bool,
    pub history_min_seconds: i32,
    pub song_cache_limit_mb: i32,
    pub content_region: String,
    pub account_signed_in: bool,
    pub account_profile: Option<GoogleAccountProfile>,
    pub last_cookie_rotation: Instant,
    pub(crate) account_invalid_strikes: u8,
    pub(crate) account_revalidate_after: Option<Instant>,
    pub pasted_cookie_input: String,
    pub login_busy: bool,
    pub login_status: Option<String>,
    pub login_manual_cookie_open: bool,

    // Integrations (Discord + Last.fm)
    pub discord_settings: DiscordSettings,
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    pub discord_logged_in: bool,
    pub discord_status: String,
    pub discord_user: Option<DiscordReadyUser>,
    pub discord_error: Option<String>,
    pub last_discord_sync: Option<Instant>,
    pub lastfm_api_key: String,
    pub lastfm_api_secret: String,
    pub lastfm_session_key: String,
    pub lastfm_username: String,
    pub lastfm_scrobbling: bool,
    pub lastfm_now_playing: bool,
    pub lastfm_send_likes: bool,
    pub lastfm_min_song_sec: i32,
    pub lastfm_scrobble_percent: i32,
    pub lastfm_max_wait_sec: i32,
    pub lastfm_last_result: Option<String>,
    pub lastfm_state: LastFmState,
    pub lastfm_last_tick_at: Instant,

    // Backup, Updates, Connect, Recognition, Listen Together
    pub backup_include_accounts: bool,
    pub restore_path_input: String,
    pub available_update: Option<DesktopRelease>,
    pub update_state: UpdateState,
    pub last_install_problem: Option<String>,
    pub last_update_checked_at: Option<String>,
    pub recognizing_busy: bool,
    pub recognition_status: Option<String>,
    pub recognition_level: f32,
    pub recognition_spectrum: [f32; rl_media::microphone::MIC_SPECTRUM_BARS],
    pub recognition_seconds: f32,
    pub recognition_device: Option<String>,
    pub recognition_detected_note: Option<String>,
    pub recognition_hum_confidence: f32,
    pub recognition_input_devices: Vec<rl_media::microphone::MicDeviceInfo>,
    pub recognition_selected_device: Option<String>,
    pub last_recognition: Option<RecognizedSongMatch>,
    pub recognition_history: Vec<RecognitionEntry>,
    pub connect_devices: Vec<ConnectDevice>,
    pub connect_remote_owner_id: Option<String>,
    pub connect_status: ConnectDiscoveryStatus,
    pub cast_devices: Vec<CastDevice>,
    pub cast_discovering: bool,
    pub cast_active_session: Option<CastSessionState>,
    pub cast_airplay_route: Option<String>,
    cast_last_poll_at: Option<Instant>,
    pub connect_applying_sync: bool,
    pub connect_last_pushed: Instant,
    pub connect_was_ready: bool,
    pub connect_pending_seek_ms: Option<i64>,
    pub connect_remote_is_playing: bool,
    pub connect_remote_pos_ms: i64,
    pub connect_remote_pos_at: Option<Instant>,
    pub connect_remote_duration_ms: i64,
    pub connect_volume_last_sent_at: Option<Instant>,
    pub connect_volume_dirty: bool,
    pub connect_last_local_volume_at: Option<Instant>,
    pub connect_standalone_mode: bool,
    pub car_mode_enabled: bool,
    pub car_auto_play: bool,
    pub car_show_downloads: bool,
    pub car_show_playlists: bool,
    pub car_show_queue: bool,
    pub car_show_artwork: bool,
    pub car_connected: bool,
    pub last_os_now_playing_key: Option<(Option<String>, bool)>,
    pub listen_username: String,
    pub listen_room_input: String,
    pub listen_active_room: Option<String>,
    pub listen_is_host: bool,
    pub listen_guest_controls: bool,
    pub listen_auto_approve_join: bool,
    pub listen_auto_approve_suggestions: bool,
    pub listen_blocked_users: Vec<String>,
    pub listen_state: ListenTogetherSnapshot,
    pub listen_suppress_broadcast: bool,

    // Record Labs Recap
    pub recap_period: RecapPeriod,
    pub recap_source: RecapSourceFilter,
    pub recap_story_open: bool,
    pub recap_story_overlay_anim: f32,
    pub recap_story_slide: usize,
    pub recap_story_prev_slide: usize,
    pub recap_story_transition: f32,
    pub recap_story_direction: i8,
    pub recap_story_bg_from: CosmicStorySlideParams,
    pub recap_story_preview_track_id: Option<String>,
    pub recap_story_preview_track: Option<Track>,
    pub recap_story_preview_loading: bool,
    pub recap_story_elapsed: f32,
    pub recap_story_paused: bool,
    pub recap_story_muted: bool,
    pub recap_card_theme: usize,
    pub recap_home_dismissed: bool,
    pub recap_syncing_ytm: bool,
    pub recap_auto_synced: bool,
    pub recap_peer_last_sync: HashMap<String, Instant>,
    pub recap_peer_last_reply: HashMap<String, Instant>,
    pub recap_periodic_sync_at: Instant,
    pub profile_synced_peers: HashSet<String>,
    pub pairing_active: bool,
    pub pairing_code: Option<String>,
    pub pairing_qr_matrix: Option<Vec<Vec<bool>>>,
    pub pairing_status: Option<String>,
    pub link_device_code_input: String,
    pub link_device_busy: bool,
    pub link_device_status: Option<String>,
    pub recap_artist_avatars: HashMap<String, String>,
    pub recap_artist_avatars_inflight: bool,
    pub recap_summary: RecapSummary,
    pub android_paused_by_transient_focus: bool,
}

impl RecordLabsApp {
    pub fn boot() -> (Self, Task<Message>) {
        (Self::boot_with_mode(false), Task::none())
    }

    fn initial_boot_window_size() -> iced::Size {
        #[cfg(target_os = "android")]
        {
            rl_platform::android_os::initial_window_size_dp()
                .map(|(w, h)| iced::Size::new(w, h))
                .unwrap_or_else(|| iced::Size::new(393.0, 852.0))
        }
        #[cfg(target_os = "ios")]
        {
            rl_platform::ios_os::initial_window_size_pt()
                .map(|(w, h)| iced::Size::new(w, h))
                .unwrap_or_else(|| iced::Size::new(393.0, 852.0))
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            iced::Size::new(1280.0, 800.0)
        }
    }

    pub fn boot_daemon() -> (Self, Task<Message>) {
        let mut app = Self::boot_with_mode(false);
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let (main_id, open_task) = window::open(window::Settings {
            size: app.window_size,
            fullscreen: cfg!(target_os = "ios"),
            exit_on_close_request: false,
            ..window::Settings::default()
        });
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        let (main_id, open_task) = window::open(window::Settings {
            size: iced::Size::new(1280.0, 800.0),
            min_size: Some(iced::Size::new(340.0, 520.0)),
            maximized: true,
            icon: crate::icon::window_icon(),
            exit_on_close_request: true,
            #[cfg(target_os = "linux")]
            platform_specific: window::settings::PlatformSpecific {
                application_id: rl_platform::APP_DESKTOP_ENTRY.to_string(),
                ..Default::default()
            },
            ..window::Settings::default()
        });
        app.main_window_id = Some(main_id);
        (app, open_task.map(Message::WindowOpened))
    }

    #[cfg(target_os = "android")]
    fn write_clipboard(text: String) -> Task<Message> {
        rl_platform::android_os::set_clipboard_text(&text);
        Task::none()
    }

    #[cfg(not(target_os = "android"))]
    fn write_clipboard(text: String) -> Task<Message> {
        iced::clipboard::write(text)
    }

    pub fn boot_with_mode(headless: bool) -> Self {
        let runtime = DesktopRuntime::boot(headless);
        let prefs = runtime.load_preferences();
        let mut library = LibraryStore::load(&runtime.paths.data_dir);
        if !headless {
            let _ = library
                .merge_sibling_kmp_snapshots(&runtime.paths.data_dir, &runtime.paths.legacy_dirs);
        }
        let search_history = SearchHistoryStore::load(&runtime.paths.data_dir);

        let last_install_problem = runtime.last_install_problem.clone();
        let last_pb = prefs.last_playback();
        let initial_track = last_pb.as_ref().map(|p| p.track.clone());
        let restored_pos_ms = last_pb.as_ref().map_or(0, |p| {
            Self::sanitize_saved_position_ms(p.position_ms, p.track.duration_ms.max(0))
        });
        let restored_resume_position_ms = initial_track
            .as_ref()
            .filter(|_| restored_pos_ms > 0)
            .map(|t| (t.id.clone(), restored_pos_ms));
        let initial_playback = PlaybackSnapshot {
            position_ms: restored_pos_ms,
            duration_ms: initial_track.as_ref().map_or(0, |t| t.duration_ms.max(0)),
            ..PlaybackSnapshot::default()
        };
        let initial_video_mode = initial_track.as_ref().is_some_and(Track::has_music_video);
        let initial_queue = initial_track
            .as_ref()
            .map(|t| vec![t.clone()])
            .unwrap_or_default();

        let discord_settings = DiscordSettings::default();
        let mini_player_pill = prefs.get_string("miniPlayerShape", "pill") != "rounded";
        let mini_player_minimalist = prefs.get_string("miniPlayerSize", "minimalist") != "full";
        let mini_player_minimalist_scale = prefs
            .get_float(
                "miniPlayerMinimalistScale",
                super::MINI_PLAYER_MINIMALIST_SCALE_DEFAULT,
            )
            .clamp(
                super::MINI_PLAYER_MINIMALIST_SCALE_MIN,
                super::MINI_PLAYER_MINIMALIST_SCALE_MAX,
            );
        let queue_panel_width = prefs
            .get_float("queuePanelWidth", 368.0)
            .clamp(260.0, 368.0);
        let recognition_history = library.snapshot().recognitions.clone();
        let (cur_year, _, _, _, _, _) = unix_ms_to_ymd_hms(now_ms(), 0);
        let initial_recap_period = RecapPeriod::Year(cur_year);
        let initial_recap_summary = compute_recap(
            library.snapshot(),
            initial_recap_period,
            RecapSourceFilter::Combined,
            0,
        );

        let initial_signed_in = prefs.google_session().is_some();
        let initial_account_profile =
            prefs
                .load_google_profile()
                .map(
                    |(name, email, channel_handle, photo_url)| GoogleAccountProfile {
                        name,
                        photo_url,
                        email,
                        channel_handle,
                    },
                );

        let initial_scroll_tok = super::views_browse::next_route_scroll_token();
        let mut app = Self {
            runtime,
            prefs,
            library,
            search_history,
            route: Route::Home,
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            back_scroll_stack: Vec::new(),
            forward_scroll_stack: Vec::new(),
            pending_page_scroll_restore: None,
            overlay: Overlay::None,
            last_active_overlay: Overlay::Player,
            closing_overlay: None,
            pending_nav_after_overlay_close: None,
            overlay_swap_from: None,
            overlay_swap_anim: 1.0,
            overlay_drag_y: 0.0,
            overlay_dragging: false,
            overlay_drag_vel: 0.0,
            measured_landscape_art: std::sync::Arc::new(std::sync::Mutex::new(None)),
            overlay_drag_last_at: None,
            overlay_drag_start_y: None,
            overlay_drag_from_pill: false,
            overlay_drag_max_y: 0.0,
            mini_drag_opening: false,
            last_media_key: None,
            last_cursor: Point::new(640.0, 320.0),
            menu_anchor: Point::new(640.0, 320.0),
            menu_at_pointer: false,
            menu_anim_pos: 1.0,
            menu_anim_vel: 0.0,
            menu_closing: false,
            menu_close_t: 0.0,
            closing_modal: None,
            sleep_timer_menu_expanded: false,
            player_header_visible: false,
            header_slide_anim: 1.0,
            header_start_pad: 76.0,
            header_left_queue_inset: 0.0,
            header_right_queue_inset: 0.0,
            header_slide_tween: TweenFloat::settled(1.0),
            header_start_pad_tween: TweenFloat::settled(76.0),
            header_left_queue_tween: TweenFloat::settled(0.0),
            header_right_queue_tween: TweenFloat::settled(0.0),
            header_hovered: false,
            player_header_idle_secs: 0.0,
            player_corners_idle_secs: 0.0,
            player_corners_alpha: 1.0,
            lyrics_controls_visible: true,
            lyrics_controls_anim: 1.0,
            lyrics_idle_secs: 0.0,
            global_queue_open: false,
            player_queue_open: false,
            queue_panel_width,
            queue_swipe_row: None,
            queue_drag: None,
            queue_row_offsets: HashMap::new(),
            queue_drag_on_right: true,
            queue_drag_anchor_scroll_y: 0.0,
            browse_queue_scroll_y: 0.0,
            player_queue_scroll_y: 0.0,
            browse_queue_viewport_h: 0.0,
            player_queue_viewport_h: 0.0,
            pending_browse_queue_pin: false,
            pending_player_queue_pin: false,
            pending_portrait_queue_pin: false,
            portrait_queue_pin_attempts: 0,
            player_queue_pin_attempts: 0,
            browse_queue_pin_attempts: 0,
            portrait_queue_scroll_y: 0.0,
            portrait_queue_viewport_h: 0.0,
            active_modal: None,
            status_toast: None,
            last_status_toast: None,
            status_toast_shown_at: None,
            status_toast_alpha: 0.0,
            library_sync_banner: None,
            is_fullscreen: false,
            main_window_id: None,
            main_window_focused: true,
            main_window_minimized: false,
            main_window_minimized_at: None,
            main_window_unfocused_at: None,
            interaction_high_fps_until: None,
            pip_window_id: None,
            pip_native_open: false,
            pip_native_cam_y: None,
            pip_native_hits: crate::app::views_player::PipHitTargets::default(),
            pip_native_drag: None,
            pip_native_last_render_key: None,
            pip_native_animating: false,
            pip_window_size: iced::Size::new(
                rl_store::prefs::PIP_DEFAULT_WIDTH,
                rl_store::prefs::PIP_DEFAULT_HEIGHT,
            ),
            pip_window_pos: None,
            pip_minimized: true,
            pip_hovered: false,
            pip_hover_alpha: 0.0,
            pip_backdrop_light: false,
            pip_dark_ink_blend: 0.0,
            pip_x11_window_id: None,
            pip_last_linux_backdrop_poll: None,
            pip_last_linux_topmost_reassert: None,
            pip_geom_dirty_at: None,
            pip_manual_browse: false,
            pip_manual_offset: 0.0,
            pip_manual_last_scroll: None,
            search_pill_drag_offset: crate::shaders::SharedDragOffset::new(),
            mini_player_drag_offset: crate::shaders::SharedDragOffset::new(),
            dock_tabs_drag_offset: crate::shaders::SharedDragOffset::new(),
            last_frame: Instant::now(),
            last_mem_trim_at: Instant::now(),
            last_ws_trim_at: Instant::now(),
            window_size: Self::initial_boot_window_size(),
            compact_dock_collapsed: false,
            compact_past_header: false,
            compact_header_hide_anim: 0.0,
            compact_header_hide_vel: 0.0,
            compact_dock_collapse_anim: 0.0,
            compact_dock_collapse_vel: 0.0,
            route_scroll_seq: initial_scroll_tok,
            current_route_scroll_id: initial_scroll_tok,
            previous_route_scroll_id: 0,
            smooth_pos_ms: restored_pos_ms as f64,
            last_reported_pos_ms: restored_pos_ms,
            page_transition: PageTransitionKind::None,
            page_transition_id: 0,
            page_transition_started_at: None,
            previous_page_scroll_y: 0.0,
            page_anim: 1.0,
            previous_route: None,
            page_zoom_origin: None,
            overlay_anim: 0.0,
            overlay_spring_vel: 0.0,
            global_queue_anim: 0.0,
            player_queue_anim: 0.0,
            dock_pill_pos: 0.0,
            dock_pill_vel: 0.0,
            dock_pill_dragging: false,
            dock_pill_held: 0.0,
            dock_pill_held_vel: 0.0,
            dock_pill_drag_pos: 0.0,
            portrait_queue_pin_ready: false,
            portrait_queue_pin_wait_ticks: 0,
            pull_refresh_offset: 0.0,
            pull_refresh_releasing: false,
            page_scroll_y: 0.0,
            home_scroll_to_top: None,
            modal_anim: 1.0,
            play_bounce: PlayBounceState::default(),
            lyrics_motion: LyricsMotionState::default(),
            lyrics_manual_offset: 0.0,
            lyrics_hovered_line: None,
            home_feed: HomeFeed::default(),
            home_server_shelves: Vec::new(),
            home_personalized_shelves: Vec::new(),
            home_supplemental_shelves: Vec::new(),
            home_loading: !headless,
            home_refresh_morph: 0.0,
            home_refresh_spin: 0.0,
            home_auto_pages: 0,
            home_expanded_titles: HashSet::new(),
            active_home_chip: None,
            speed_dial_page: 0,
            speed_dial_seed: next_speed_dial_seed(),
            speed_dial_cells: Vec::new(),
            speed_dial_refresh_pending: false,
            search_query: String::new(),
            search_dropdown_open: false,
            pending_search_focus: false,
            pending_search_select_all: false,
            last_search_shortcut_at: None,
            search_suggestions_loading: false,
            library_search_active: false,
            other_search_query: String::new(),
            last_library_page: None,
            search_filter: None,
            search_results: SearchResults::default(),
            search_loading: false,
            search_submitted: false,
            search_generation: 0,
            search_active_query: String::new(),
            search_suggestions: Vec::new(),
            search_suggestion_top: None,
            search_suggestion_tracks: Vec::new(),
            search_suggestion_artists: Vec::new(),
            search_suggestion_albums: Vec::new(),
            search_debounce: None,
            library_filter: LibraryFilter::Playlists,
            library_playlists_only: false,
            playlist_sort_recent: false,
            cached_downloaded_tracks: Vec::new(),
            cached_cached_tracks: Vec::new(),
            cached_audio_cache_bytes: 0,
            queue_drawer_history_tab: false,
            last_library_refresh_at: None,
            last_scroll_prefill_at: None,
            library_sync_in_flight: false,
            playlist_action_busy: None,
            catalog_pages: BTreeMap::new(),
            catalog_page_order: VecDeque::new(),
            catalog_loading: None,
            artist_logos: HashMap::new(),
            artist_logo_order: VecDeque::new(),
            artist_logo_inflight: HashSet::new(),
            local_tracks: Vec::new(),
            local_folders: Vec::new(),
            storage_sizes: None,
            local_folder_input: String::new(),
            playback: initial_playback,
            last_auto_advance_count: 0,
            playback_loading: false,
            await_stream_start: false,
            prefetched_next_id: None,
            restored_resume_position_ms,
            last_persisted_playback_key: initial_track
                .as_ref()
                .map(|t| (t.id.clone(), restored_pos_ms)),
            last_playback_persist_at: Instant::now(),
            current_track: initial_track,
            current_source_label: "Ready".into(),
            lyrics_source_track: initial_queue.first().cloned(),
            queue: initial_queue,
            queue_index: 0,
            manual_queue_tail_index: None,
            last_radio_by_seed: HashMap::new(),
            recent_radio_suggestions: VecDeque::new(),
            radio_prefill_in_flight: false,
            shuffle_enabled: false,
            repeat_mode: RepeatMode::Off,
            muted: false,
            pre_mute_volume: 1.0,
            desired_volume: 1.0,
            connect_local_silenced: false,
            scrub_override: None,
            last_ended_handled_id: None,
            last_recorded_play_track: None,
            play_accum_ms: 0,
            sleep_timer_until_ms: None,
            sleep_timer_end_of_track: false,
            active_counterpart: None,
            counterpart_is_song_to_video: !initial_video_mode,
            video_mode: initial_video_mode,
            mv_frame: None,
            mv_prev_frame: None,
            held_mv_frame: None,
            mv_stream_url: None,
            mv_user_agent: None,
            mv_natural_dims: (1280, 720),
            mv_pending_start_ms: None,
            mv_was_playing_before_switch: None,
            pending_version_switch: None,
            counterpart_aligning: false,
            mv_aspect_ratio: 1.0,
            mv_aspect_tween: TweenFloat::settled(1.0),
            portrait_video_shape_tween: TweenFloat::settled(0.0),
            portrait_wide_shape_tween: TweenFloat::settled(0.0),
            portrait_box_h_tween: TweenFloat::settled(400.0),
            player_edge_tween: TweenFloat::settled(kmp_player_artwork_edge(
                1280.0, 800.0, 0.0, 0.0,
            )),
            lyrics_edge_tween: TweenFloat::settled(kmp_lyrics_artwork_size(
                1280.0, 800.0, 0.0, 0.0,
            )),
            lyrics_video_gap_tween: TweenFloat::settled(8.0),
            lyrics_trailing_weight_tween: TweenFloat::settled(0.10),
            mv_last_seek_restart_at: None,
            mv_pending_seek_ms: None,
            mv_fullscreen: false,
            mv_fullscreen_anim: 0.0,
            mv_fullscreen_origin: None,
            mv_fullscreen_opened_window: false,
            mv_fullscreen_controls_idle: 0.0,
            mv_captions: Vec::new(),
            mv_captions_enabled: false,
            mv_heights: Vec::new(),
            mv_selected_height: Some(720),
            artwork_hovered: false,
            artwork_hover_idle_secs: 0.0,
            version_pill_alpha: 1.0,
            artwork_reveal: 0.0,
            outgoing_artwork_handle: None,
            outgoing_artwork_blur_handle: None,
            outgoing_artwork_alpha: 0.0,
            outgoing_artwork_wait_secs: 0.0,
            outgoing_artwork_track_id: None,
            lyrics_search_cache: VecDeque::new(),
            artwork_cache: HashMap::new(),
            artwork_lru_seq: 0,
            current_blur_url: None,
            current_queue_blur_handle: None,
            current_reveal_blur_handle: None,
            artwork_inflight: HashSet::new(),
            artwork_retries: HashMap::new(),
            last_artwork_retry_check: Instant::now(),
            recent_artwork_rgba: VecDeque::new(),
            hero_artwork_rgba: VecDeque::new(),
            current_artwork_rgba: None,
            animated_cover_handle: None,
            animated_cover_portrait_handle: None,
            animated_stream_url: None,
            animated_fetch_dispatched_id: None,
            held_animated_frame: None,
            animated_switching_off: false,
            last_animated_restart_at: None,
            last_track_switch_at: None,
            palette_from: neutral_ambient_palette(),
            palette_to: neutral_ambient_palette(),
            palette_blend: 1.0,
            ambient_time_secs: 0.0,
            accent_color: Color::WHITE,
            accent_target: Color::WHITE,
            lyrics_result: None,
            lyrics_songwriters: Vec::new(),
            lyrics_error: None,
            lyrics_loading: false,
            lyrics_loading_fade: 0.0,
            lyrics_content_fade: 1.0,
            rich_lyrics: Vec::new(),
            plain_lyrics: Vec::new(),
            romanize_enabled: false,
            romanized_lines: Vec::new(),
            romanized_word_spans: Vec::new(),
            lyrics_translate_enabled: false,
            lyrics_translated_lines: Vec::new(),
            shown_translated_lines: Vec::new(),
            cached_lyrics_rows: Arc::new(Vec::new()),
            cached_lyrics_key: LyricsRowsCacheKey::default(),
            lyrics_translate_anim: LyricsTranslateAnimState::default(),
            lyrics_target_lang: "en".into(),
            lyrics_translation_provider: rl_lyrics::translate::PROVIDER_GOOGLE.into(),
            lyrics_font_style: "Sans".into(),
            lyrics_text_size: "Medium".into(),
            lyrics_offsets_ms: HashMap::new(),
            lyrics_offset_input: "0".into(),
            custom_lyrics_by_track: HashMap::new(),
            custom_lyrics_providers_by_track: HashMap::new(),
            custom_lyrics_songwriters_by_track: HashMap::new(),
            pending_manual_lyrics_provider: None,
            low_quality: false,
            flat_theme: false,
            flat_theme_anim: 0.0,
            browse_queue_flat_anim: 0.0,
            theme_style: "accent".into(),
            custom_bg_color: None,
            custom_bg_hsv: (220.0, 0.45, 0.16),
            custom_accent_color: None,
            custom_accent_hsv: (215.0, 0.78, 0.96),
            liquid_glass_material: true,
            pause_visuals_in_background: false,
            seek_bar_style: "modern".into(),
            volume_bar_style: "modern".into(),
            lyrics_wait_style: "note".into(),
            lyrics_font_size: 36.0,
            lyrics_font_size_narrow: 28.0,
            global_lyrics_offset_ms: 0,
            pip_lyrics_enabled: false,
            mini_player_pill,
            mini_player_pill_anim: if mini_player_pill { 1.0 } else { 0.0 },
            mini_player_minimalist,
            mini_player_minimalist_anim: if mini_player_minimalist { 1.0 } else { 0.0 },
            mini_player_minimalist_scale,
            animated_artwork: false,
            show_more_content: false,
            hide_explicit: false,
            auto_sync_library: true,
            pause_listen_history: false,
            pause_search_history: false,
            autoplay: true,
            auto_load_more: true,
            auto_skip_next_on_error: false,
            remember_volume: false,
            remember_shuffle_and_repeat: false,
            remember_speed_and_pitch: false,
            history_min_seconds: 30,
            song_cache_limit_mb: 0,
            content_region: String::new(),
            account_signed_in: initial_signed_in,
            account_profile: initial_account_profile,
            last_cookie_rotation: Instant::now(),
            account_invalid_strikes: 0,
            account_revalidate_after: None,
            pasted_cookie_input: String::new(),
            login_busy: false,
            login_status: None,
            login_manual_cookie_open: false,
            discord_settings,
            discord_logged_in: false,
            discord_status: "off".into(),
            discord_user: None,
            discord_error: None,
            last_discord_sync: None,
            lastfm_api_key: String::new(),
            lastfm_api_secret: String::new(),
            lastfm_session_key: String::new(),
            lastfm_username: String::new(),
            lastfm_scrobbling: true,
            lastfm_now_playing: true,
            lastfm_send_likes: false,
            lastfm_min_song_sec: 30,
            lastfm_scrobble_percent: 50,
            lastfm_max_wait_sec: 180,
            lastfm_last_result: None,
            lastfm_state: LastFmState::default(),
            lastfm_last_tick_at: Instant::now(),
            backup_include_accounts: false,
            restore_path_input: String::new(),
            available_update: None,
            update_state: UpdateState::Idle {
                last_checked_at: None,
            },
            last_install_problem,
            last_update_checked_at: None,
            recognizing_busy: false,
            recognition_status: None,
            recognition_level: 0.0,
            recognition_spectrum: [0.0; rl_media::microphone::MIC_SPECTRUM_BARS],
            recognition_seconds: 0.0,
            recognition_device: None,
            recognition_detected_note: None,
            recognition_hum_confidence: 0.0,
            recognition_input_devices: Vec::new(),
            recognition_selected_device: None,
            last_recognition: None,
            recognition_history,
            connect_devices: Vec::new(),
            connect_remote_owner_id: None,
            connect_status: ConnectDiscoveryStatus::default(),
            cast_devices: Vec::new(),
            cast_discovering: false,
            cast_active_session: None,
            cast_airplay_route: None,
            cast_last_poll_at: None,
            connect_applying_sync: false,
            connect_last_pushed: Instant::now(),
            connect_was_ready: false,
            connect_pending_seek_ms: None,
            connect_remote_is_playing: false,
            connect_remote_pos_ms: 0,
            connect_remote_pos_at: None,
            connect_remote_duration_ms: 0,
            connect_volume_last_sent_at: None,
            connect_volume_dirty: false,
            connect_last_local_volume_at: None,
            connect_standalone_mode: false,
            car_mode_enabled: true,
            car_auto_play: false,
            car_show_downloads: true,
            car_show_playlists: true,
            car_show_queue: true,
            car_show_artwork: true,
            car_connected: false,
            last_os_now_playing_key: None,
            listen_username: String::new(),
            listen_room_input: String::new(),
            listen_active_room: None,
            listen_is_host: false,
            listen_guest_controls: true,
            listen_auto_approve_join: false,
            listen_auto_approve_suggestions: false,
            listen_blocked_users: Vec::new(),
            listen_state: ListenTogetherSnapshot::default(),
            listen_suppress_broadcast: false,
            recap_period: initial_recap_period,
            recap_source: RecapSourceFilter::Combined,
            recap_story_open: false,
            recap_story_overlay_anim: 0.0,
            recap_story_slide: 0,
            recap_story_prev_slide: 0,
            recap_story_transition: 1.0,
            recap_story_direction: 1,
            recap_story_bg_from: CosmicStorySlideParams::for_slide(0, "ENFP"),
            recap_story_preview_track_id: None,
            recap_story_preview_track: None,
            recap_story_preview_loading: false,
            recap_story_elapsed: 0.0,
            recap_story_paused: false,
            recap_story_muted: false,
            recap_card_theme: 0,
            recap_home_dismissed: false,
            recap_syncing_ytm: false,
            recap_auto_synced: false,
            recap_peer_last_sync: HashMap::new(),
            recap_peer_last_reply: HashMap::new(),
            recap_periodic_sync_at: Instant::now(),
            profile_synced_peers: HashSet::new(),
            pairing_active: false,
            pairing_code: None,
            pairing_qr_matrix: None,
            pairing_status: None,
            link_device_code_input: String::new(),
            link_device_busy: false,
            link_device_status: None,
            recap_artist_avatars: HashMap::new(),
            recap_artist_avatars_inflight: false,
            recap_summary: initial_recap_summary,
            android_paused_by_transient_focus: false,
        };

        app.reload_prefs_into_state();
        if app.recap_summary.total_plays == 0
            && let Some(&latest_year) = app.recap_summary.available_years.first()
        {
            app.recap_period = RecapPeriod::Year(latest_year);
        }
        app.refresh_recap_summary();
        if !headless {
            app.runtime.player.set_volume(app.desired_volume);
            app.runtime
                .player
                .set_tuning(app.playback.tempo, app.playback.pitch_semitones);
            app.runtime
                .player
                .set_normalize_volume(app.playback.normalize_volume);
            app.runtime
                .player
                .set_crossfade_seconds(app.playback.crossfade_seconds);
        }

        if !headless {
            if let Some(url) = app
                .account_profile
                .as_ref()
                .and_then(|p| p.photo_url.clone())
            {
                app.ensure_artwork_priority(&url);
            }
            app.dispatch_home_load(None);
            app.runtime.send(RuntimeCmd::ValidateAccount);
            app.runtime
                .send(RuntimeCmd::ScanLocalMusic { extra_folder: None });
            app.maybe_start_connect();
            app.restore_discord_oauth_on_boot();
            app.update_state = UpdateState::Checking;
            app.runtime.send(RuntimeCmd::CheckUpdates);
            if let Some(track) = app.current_track.clone() {
                let boot_gen = app.runtime.current_play_generation();
                if let Some(ref url) = track.artwork_url {
                    app.ensure_high_res_artwork(url);
                }
                app.fetch_lyrics_for(&track);
                app.runtime.send(RuntimeCmd::ResolveTrackCounterpart {
                    track: Box::new(track.clone()),
                    generation: Some(boot_gen),
                });
                if app.playback.is_playing || app.overlay != Overlay::None {
                    if app.video_mode {
                        app.runtime.send(RuntimeCmd::ResolveMusicVideo {
                            track_id: track.id.clone(),
                            preferred_height: app.mv_selected_height,
                            generation: Some(boot_gen),
                        });
                    } else if app.animated_artwork {
                        app.animated_fetch_dispatched_id = Some(track.id.clone());
                        app.runtime.send(RuntimeCmd::FetchAnimatedArtwork {
                            track: Box::new(track),
                            generation: Some(boot_gen),
                        });
                    }
                }
                app.prefill_restored_queue_radio();
            }
            app.ensure_queue_artworks();
            app.rebuild_speed_dial_cells();
            app.preload_speed_dial_artworks();
        } else {
            app.rebuild_speed_dial_cells();
        }
        app
    }

    fn pref_bool_compat(&self, kmp_key: &str, legacy_key: &str, default: bool) -> bool {
        if self.prefs.get(kmp_key).is_some() {
            self.prefs.get_bool(kmp_key, default)
        } else if !legacy_key.is_empty() && self.prefs.get(legacy_key).is_some() {
            self.prefs.get_bool(legacy_key, default)
        } else {
            default
        }
    }

    fn pref_string_compat(&self, kmp_key: &str, legacy_key: &str, default: &str) -> String {
        if self.prefs.get(kmp_key).is_some() {
            self.prefs.get_string(kmp_key, default)
        } else if !legacy_key.is_empty() && self.prefs.get(legacy_key).is_some() {
            self.prefs.get_string(legacy_key, default)
        } else {
            default.to_string()
        }
    }

    fn pref_int_compat(&self, kmp_key: &str, legacy_key: &str, default: i32) -> i32 {
        if self.prefs.get(kmp_key).is_some() {
            self.prefs.get_int(kmp_key, default)
        } else if !legacy_key.is_empty() && self.prefs.get(legacy_key).is_some() {
            self.prefs.get_int(legacy_key, default)
        } else {
            default
        }
    }

    fn pref_float_compat(&self, kmp_key: &str, legacy_key: &str, default: f32) -> f32 {
        if self.prefs.get(kmp_key).is_some() {
            self.prefs.get_float(kmp_key, default)
        } else if !legacy_key.is_empty() && self.prefs.get(legacy_key).is_some() {
            self.prefs.get_float(legacy_key, default)
        } else {
            default
        }
    }

    pub fn reload_prefs_into_state(&mut self) {
        let has_google_session = self.prefs.google_session().is_some();
        self.account_signed_in = has_google_session;
        if !has_google_session {
            self.account_profile = None;
        } else if self.account_profile.is_none() {
            self.account_profile =
                self.prefs
                    .load_google_profile()
                    .map(
                        |(name, email, channel_handle, photo_url)| GoogleAccountProfile {
                            name,
                            photo_url,
                            email,
                            channel_handle,
                        },
                    );
        }
        if let Some(url) = self
            .account_profile
            .as_ref()
            .and_then(|p| p.photo_url.clone())
        {
            self.ensure_artwork_priority(&url);
        }
        self.romanize_enabled =
            self.pref_bool_compat("lyricsPronunciationEnabled", "romanizeLyrics", true);
        self.lyrics_translate_enabled =
            self.pref_bool_compat("lyricsTranslationEnabled", "translateLyrics", false);
        self.lyrics_target_lang =
            self.pref_string_compat("lyricsTranslationLanguage", "lyricsTargetLanguage", "en");
        self.lyrics_translation_provider =
            rl_lyrics::translate::normalize_provider(&self.prefs.get_string(
                "lyricsTranslationProvider",
                rl_lyrics::translate::PROVIDER_GOOGLE,
            ))
            .to_string();
        self.lyrics_font_style = self.prefs.get_string("lyricsFontStyle", "display");
        self.lyrics_text_size = self.prefs.get_string("lyricsTextSizeLandscape", "Medium");

        let parsed_landscape = self
            .prefs
            .get("lyricsTextSizeLandscape")
            .and_then(|raw| raw.trim().parse::<f32>().ok());
        self.lyrics_font_size = parsed_landscape
            .unwrap_or_else(|| self.prefs.get_float("lyricsFontSizePx", 36.0))
            .clamp(20.0, 68.0);
        self.lyrics_font_size_narrow = self
            .prefs
            .get_float("lyricsTextSize", 28.0)
            .clamp(20.0, 68.0);
        self.global_lyrics_offset_ms = self.prefs.get_int("lyricsOffsetMs", 0).clamp(-5000, 5000);

        self.seek_bar_style = self.prefs.get_string("seekBarStyle", "modern");
        self.volume_bar_style = self.prefs.get_string("volumeBarStyle", "modern");
        self.lyrics_wait_style = self.prefs.get_string("lyricsWaitStyle", "note");
        self.mini_player_pill = self.prefs.get_string("miniPlayerShape", "pill") != "rounded";
        self.mini_player_pill_anim = if self.mini_player_pill { 1.0 } else { 0.0 };
        self.mini_player_minimalist =
            self.prefs.get_string("miniPlayerSize", "minimalist") != "full";
        self.mini_player_minimalist_anim = if self.mini_player_minimalist {
            1.0
        } else {
            0.0
        };
        self.mini_player_minimalist_scale = self
            .prefs
            .get_float(
                "miniPlayerMinimalistScale",
                super::MINI_PLAYER_MINIMALIST_SCALE_DEFAULT,
            )
            .clamp(
                super::MINI_PLAYER_MINIMALIST_SCALE_MIN,
                super::MINI_PLAYER_MINIMALIST_SCALE_MAX,
            );
        self.liquid_glass_material = self.prefs.get_bool("liquidGlassMaterial", true);
        self.pause_visuals_in_background = self.prefs.get_bool("pauseVisualsInBackground", false);

        self.flat_theme = self.prefs.get_bool("flatTheme", false);
        self.theme_style = self.prefs.get_string(
            "themeStyle",
            if self.flat_theme { "flat" } else { "accent" },
        );
        if self.theme_style == "flatMini"
            || !matches!(self.theme_style.as_str(), "accent" | "flatQueue" | "flat")
        {
            self.theme_style = "accent".into();
        }
        self.flat_theme = self.theme_style == "flat";
        self.flat_theme_anim = if self.flat_theme { 1.0 } else { 0.0 };
        self.browse_queue_flat_anim = if self.is_browse_queue_flat() {
            1.0
        } else {
            0.0
        };
        self.load_custom_theme_prefs();

        self.low_quality = if self.prefs.get("audioQuality").is_some() {
            self.prefs
                .get_string("audioQuality", "high")
                .eq_ignore_ascii_case("low")
        } else {
            self.prefs.get_bool("lowQualityAudio", false)
        };
        self.animated_artwork =
            self.pref_bool_compat("animatedArtworkEnabled", "animatedArtwork", true);
        self.show_more_content = self.prefs.get_bool("moreContent", has_google_session);
        self.hide_explicit = self.prefs.get_bool("hideExplicit", false);
        self.auto_sync_library = self.prefs.get_bool("autoSync", true);
        self.pause_listen_history = self.prefs.get_bool("pauseListenHistory", false);
        self.pause_search_history = self.prefs.get_bool("pauseSearchHistory", false);
        self.content_region = self.prefs.get_string("contentRegion", "US");

        self.autoplay = self.prefs.get_bool("autoplay", true);
        self.auto_load_more = self.prefs.get_bool("autoLoadMore", true);
        self.auto_skip_next_on_error = self.prefs.get_bool("autoSkipNextOnError", false);
        self.remember_volume = self.prefs.get_bool("rememberVolume", false);
        self.remember_shuffle_and_repeat = self.prefs.get_bool("rememberShuffleAndRepeat", false);
        self.remember_speed_and_pitch = self.prefs.get_bool("rememberSpeedAndPitch", false);
        self.history_min_seconds = self.prefs.get_int("historyMinSeconds", 30).clamp(1, 100);
        self.song_cache_limit_mb = self.prefs.get_int("songCacheLimitMb", 0).max(0);
        self.connect_standalone_mode = self.prefs.get_bool("connectStandaloneMode", false);
        self.car_mode_enabled = self.prefs.get_bool("carModeEnabled", true);
        self.car_auto_play = self.prefs.get_bool("carAutoPlay", false);
        self.car_show_downloads = self.prefs.get_bool("carShowDownloads", true);
        self.car_show_playlists = self.prefs.get_bool("carShowPlaylists", true);
        self.car_show_queue = self.prefs.get_bool("carShowQueue", true);
        self.car_show_artwork = self.prefs.get_bool("carShowArtwork", true);
        self.sync_car_bridge();

        self.playback.normalize_volume = self.prefs.get_bool("normalizeVolume", false);
        self.playback.crossfade_seconds = self.prefs.get_int("crossfadeSeconds", 0).clamp(0, 12);
        if self.remember_volume {
            let v = self
                .pref_float_compat("playerVolume", "volume", 1.0)
                .clamp(0.0, 1.0);
            self.desired_volume = v;
            self.playback.volume = v;
            self.muted = v <= 0.001;
            if v > 0.01 {
                self.pre_mute_volume = v;
            }
        } else {
            self.desired_volume = 1.0;
            self.playback.volume = 1.0;
            self.muted = false;
            self.pre_mute_volume = 1.0;
        }
        if self.remember_speed_and_pitch {
            self.playback.tempo = self
                .pref_float_compat("playerTempo", "tempo", 1.0)
                .clamp(0.5, 2.0);
            self.playback.pitch_semitones = self
                .pref_int_compat("playerPitch", "pitchSemitones", 0)
                .clamp(-12, 12);
        } else {
            self.playback.tempo = 1.0;
            self.playback.pitch_semitones = 0;
        }
        if self.remember_shuffle_and_repeat {
            self.shuffle_enabled = self.prefs.get_bool("shuffleEnabled", false);
            self.repeat_mode = match self.prefs.get_string("repeatMode", "off").as_str() {
                "all" => RepeatMode::All,
                "one" => RepeatMode::One,
                _ => RepeatMode::Off,
            };
        } else {
            self.shuffle_enabled = false;
            self.repeat_mode = RepeatMode::Off;
        }

        self.discord_settings = DiscordSettings {
            enabled: self.prefs.get_bool("discordRpcEnabled", false),
            advanced: self.pref_bool_compat("discordAdvancedMode", "discordRpcAdvanced", false),
            details_template: self.pref_string_compat(
                "discordDetailsTemplate",
                "discordRpcDetails",
                "{song.name}",
            ),
            state_template: self.pref_string_compat(
                "discordStateTemplate",
                "discordRpcState",
                "{artist.name}",
            ),
            button_enabled: self.pref_bool_compat(
                "discordButtonShown",
                "discordRpcButtonEnabled",
                false,
            ),
            button_label: self.pref_string_compat(
                "discordButton1Label",
                "discordRpcButtonLabel",
                "Listen to my music",
            ),
            button_url: self.pref_string_compat(
                "discordButton1Url",
                "discordRpcButtonUrl",
                "https://music.youtube.com/watch?v={song.id}",
            ),
            status_display: self.pref_string_compat(
                "discordStatusDisplay",
                "discordRpcStatusDisplay",
                "state",
            ),
        };
        self.discord_logged_in = if cfg!(any(target_os = "android", target_os = "ios")) {
            self.prefs.discord_oauth_tokens().is_some()
        } else {
            false
        };
        if !self.discord_settings.enabled {
            self.discord_status = "off".into();
        } else if cfg!(any(target_os = "android", target_os = "ios")) && !self.discord_logged_in {
            self.discord_status = "signed_out".into();
        }

        self.lastfm_api_key = self.prefs.get_string("lastFmApiKey", "");
        self.lastfm_api_secret = self.pref_string_compat("lastFmSecret", "lastFmApiSecret", "");
        self.lastfm_session_key = self.prefs.get_string("lastFmSessionKey", "");
        self.lastfm_username = self.prefs.get_string("lastFmUsername", "");
        self.lastfm_scrobbling = self.prefs.get_bool("lastFmScrobbling", true);
        self.lastfm_now_playing = self.prefs.get_bool("lastFmNowPlaying", true);
        self.lastfm_send_likes = self.prefs.get_bool("lastFmSendLikes", false);
        self.lastfm_min_song_sec = self.prefs.get_int("lastFmMinSongSeconds", 30).clamp(10, 60);
        self.lastfm_scrobble_percent = self
            .prefs
            .get_int("lastFmScrobblePercent", 50)
            .clamp(30, 95);
        self.lastfm_max_wait_sec = self
            .prefs
            .get_int("lastFmScrobbleSeconds", 180)
            .clamp(30, 360);

        self.listen_username = self.prefs.get_string("listenUsername", "Listener");
        self.listen_guest_controls = self.prefs.get_bool("listenGuestControls", true);
        self.listen_auto_approve_join = self.prefs.get_bool("listenTogetherAutoApprove", false);
        self.listen_auto_approve_suggestions = self
            .prefs
            .get_bool("listenTogetherAutoApproveSuggestions", false);
        let raw_blocked = self.prefs.get_string("listenTogetherBlocked", "");
        self.listen_blocked_users = serde_json::from_str::<Vec<String>>(&raw_blocked)
            .unwrap_or_else(|_| {
                raw_blocked
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            });

        let (pip_w, pip_h) = self.prefs.floating_lyrics_size();
        self.pip_window_size = iced::Size::new(pip_w, pip_h);
        self.pip_window_pos = self
            .prefs
            .floating_lyrics_pos()
            .map(|(x, y)| iced::Point::new(x, y));
        self.pip_lyrics_enabled = if cfg!(target_os = "android") {
            false
        } else {
            self.prefs.get_bool("floatingLyricsEnabled", false)
        };
        self.pip_minimized = true;
        self.recap_home_dismissed = self.prefs.get_bool("recapHomeBannerDismissed", false);
        self.load_synced_maps_from_prefs();
        self.sync_listen_together_identity_from_account();
    }

    fn load_synced_maps_from_prefs(&mut self) {
        if let Some(raw_custom) = self.prefs.get("customLyricsByTrack")
            && let Ok(map) = serde_json::from_str::<HashMap<String, String>>(raw_custom)
        {
            for (k, v) in map {
                if !rl_jvm::is_blank(&k) && !rl_jvm::is_blank(&v) {
                    self.custom_lyrics_by_track.insert(k, v);
                }
            }
        }
        if let Some(raw_provs) = self.prefs.get("customLyricsProvidersByTrack")
            && let Ok(map) = serde_json::from_str::<HashMap<String, String>>(raw_provs)
        {
            for (k, v) in map {
                let clean = rl_jvm::trim(&v);
                if !rl_jvm::is_blank(&k)
                    && !rl_jvm::is_blank(clean)
                    && !clean.eq_ignore_ascii_case("Custom")
                {
                    self.custom_lyrics_providers_by_track
                        .insert(k, clean.to_string());
                }
            }
        }
        if let Some(raw_writers) = self.prefs.get("customLyricsSongwritersByTrack")
            && let Ok(map) = serde_json::from_str::<HashMap<String, Vec<String>>>(raw_writers)
        {
            for (k, v) in map {
                if !rl_jvm::is_blank(&k) && !v.is_empty() {
                    self.custom_lyrics_songwriters_by_track.insert(k, v);
                }
            }
        }
        if let Some(raw_offsets) = self.prefs.get("lyricsOffsetsByTrack")
            && let Ok(map) = serde_json::from_str::<HashMap<String, i64>>(raw_offsets)
        {
            for (k, v) in map {
                if !rl_jvm::is_blank(&k) && v != 0 {
                    self.lyrics_offsets_ms.insert(k, v.clamp(-600_000, 600_000));
                }
            }
        }
    }

    fn persist_custom_lyrics_map(&mut self) {
        if let Ok(raw) = serde_json::to_string(&self.custom_lyrics_by_track) {
            self.prefs.put_string("customLyricsByTrack", raw);
        }
        if let Ok(raw) = serde_json::to_string(&self.custom_lyrics_providers_by_track) {
            self.prefs.put_string("customLyricsProvidersByTrack", raw);
        }
        if let Ok(raw) = serde_json::to_string(&self.custom_lyrics_songwriters_by_track) {
            self.prefs.put_string("customLyricsSongwritersByTrack", raw);
        }
        let _ = self.prefs.flush();
    }

    fn persist_lyrics_offsets_map(&mut self) {
        if let Ok(raw) = serde_json::to_string(&self.lyrics_offsets_ms) {
            self.prefs.put_string("lyricsOffsetsByTrack", raw);
            let _ = self.prefs.flush();
        }
    }

    /// Populates `listen_username` from the signed-in Google account name ONLY when
    /// the user has not customized their Listen Together nickname yet.
    pub(crate) fn sync_listen_together_identity_from_account(&mut self) {
        let Some(name) = self
            .account_profile
            .as_ref()
            .map(|p| rl_jvm::trim(&p.name).to_string())
            .filter(|n| !n.is_empty())
        else {
            return;
        };
        let cur = self.listen_username.trim();
        if cur.is_empty() || cur.eq_ignore_ascii_case("Listener") {
            self.listen_username = name.clone();
            self.prefs.put_string("listenUsername", name);
            let _ = self.prefs.flush();
        }
    }

    fn apply_synced_prefs_to_runtime_state(&mut self) {
        self.romanize_enabled =
            self.pref_bool_compat("lyricsPronunciationEnabled", "romanizeLyrics", true);
        self.lyrics_translate_enabled =
            self.pref_bool_compat("lyricsTranslationEnabled", "translateLyrics", false);
        self.lyrics_target_lang =
            self.pref_string_compat("lyricsTranslationLanguage", "lyricsTargetLanguage", "en");
        self.lyrics_translation_provider =
            rl_lyrics::translate::normalize_provider(&self.prefs.get_string(
                "lyricsTranslationProvider",
                rl_lyrics::translate::PROVIDER_GOOGLE,
            ))
            .to_string();
        self.lyrics_font_style = self.prefs.get_string("lyricsFontStyle", "display");
        self.global_lyrics_offset_ms = self.prefs.get_int("lyricsOffsetMs", 0).clamp(-5000, 5000);
        self.seek_bar_style = self.prefs.get_string("seekBarStyle", "modern");
        self.volume_bar_style = self.prefs.get_string("volumeBarStyle", "modern");
        self.lyrics_wait_style = self.prefs.get_string("lyricsWaitStyle", "note");
        self.mini_player_pill = self.prefs.get_string("miniPlayerShape", "pill") != "rounded";
        self.mini_player_pill_anim = if self.mini_player_pill { 1.0 } else { 0.0 };
        self.mini_player_minimalist =
            self.prefs.get_string("miniPlayerSize", "minimalist") != "full";
        self.mini_player_minimalist_anim = if self.mini_player_minimalist {
            1.0
        } else {
            0.0
        };
        self.mini_player_minimalist_scale = self
            .prefs
            .get_float(
                "miniPlayerMinimalistScale",
                super::MINI_PLAYER_MINIMALIST_SCALE_DEFAULT,
            )
            .clamp(
                super::MINI_PLAYER_MINIMALIST_SCALE_MIN,
                super::MINI_PLAYER_MINIMALIST_SCALE_MAX,
            );
        self.liquid_glass_material = self.prefs.get_bool("liquidGlassMaterial", true);
        self.flat_theme = self.prefs.get_bool("flatTheme", false);
        self.theme_style = self.prefs.get_string(
            "themeStyle",
            if self.flat_theme { "flat" } else { "accent" },
        );
        if self.theme_style == "flatMini"
            || !matches!(self.theme_style.as_str(), "accent" | "flatQueue" | "flat")
        {
            self.theme_style = "accent".into();
        }
        self.flat_theme = self.theme_style == "flat";
        self.flat_theme_anim = if self.flat_theme { 1.0 } else { 0.0 };
        self.browse_queue_flat_anim = if self.is_browse_queue_flat() {
            1.0
        } else {
            0.0
        };
        self.load_custom_theme_prefs();
        self.animated_artwork =
            self.pref_bool_compat("animatedArtworkEnabled", "animatedArtwork", true);
        self.show_more_content = self.prefs.get_bool("moreContent", self.account_signed_in);
        self.auto_sync_library = self.prefs.get_bool("autoSync", true);
        self.listen_username = self.prefs.get_string("listenUsername", "Listener");
        self.listen_guest_controls = self.prefs.get_bool("listenGuestControls", true);
        self.listen_auto_approve_join = self.prefs.get_bool("listenTogetherAutoApprove", false);
        self.listen_auto_approve_suggestions = self
            .prefs
            .get_bool("listenTogetherAutoApproveSuggestions", false);
        self.load_synced_maps_from_prefs();
    }

    pub(crate) fn build_profile_sync_payload(
        &self,
        request_reply: bool,
    ) -> rl_connect::pairing::ProfileSyncPayload {
        let mut prefs = std::collections::BTreeMap::new();
        for &key in rl_connect::pairing::SYNCABLE_PREF_KEYS {
            if let Some(val) = self.prefs.get(key) {
                if key == "listenUsername"
                    && (val.trim().is_empty() || val.trim().eq_ignore_ascii_case("Listener"))
                {
                    continue;
                }
                prefs.insert(key.to_string(), val.to_string());
            }
        }
        rl_connect::pairing::ProfileSyncPayload {
            updated_at_ms: now_ms().max(0) as u64,
            request_reply,
            prefs,
            pinned_tracks: self.library.snapshot().pinned.clone(),
        }
    }

    pub(crate) fn apply_profile_sync_payload(
        &mut self,
        payload: &rl_connect::pairing::ProfileSyncPayload,
    ) -> usize {
        let allow: HashSet<&str> = rl_connect::pairing::SYNCABLE_PREF_KEYS
            .iter()
            .copied()
            .collect();
        let mut changed = 0_usize;
        for (key, val) in &payload.prefs {
            if !allow.contains(key.as_str()) {
                continue;
            }
            if key == "listenUsername" {
                let local_nick = self.listen_username.trim();
                let incoming_nick = val.trim();
                if (!local_nick.is_empty() && !local_nick.eq_ignore_ascii_case("Listener"))
                    || incoming_nick.is_empty()
                    || incoming_nick.eq_ignore_ascii_case("Listener")
                {
                    continue;
                }
            }
            if self.prefs.get(key) != Some(val.as_str()) {
                self.prefs.put_string(key, val);
                changed += 1;
            }
        }
        if changed > 0 {
            let _ = self.prefs.flush();
            self.apply_synced_prefs_to_runtime_state();
        }
        let pins_added = self.library.merge_pinned_tracks(&payload.pinned_tracks);
        if pins_added > 0 {
            self.rebuild_speed_dial_cells();
            changed += pins_added;
        }
        changed
    }

    fn broadcast_profile_sync(&self) {
        if !self.account_signed_in || self.connect_devices.is_empty() {
            return;
        }
        let payload = self.build_profile_sync_payload(false);
        if let Ok(payload_json) = serde_json::to_string(&payload) {
            self.runtime.send(RuntimeCmd::SendConnectProfileSync {
                target: None,
                payload_json,
            });
        }
    }

    pub fn refresh_recap_summary(&mut self) {
        self.recap_summary = compute_recap(
            self.library.snapshot(),
            self.recap_period,
            self.recap_source,
            0,
        );
    }

    pub fn recap_artist_avatar_url<'a>(
        &'a self,
        artist_name: &str,
        fallback: Option<&'a str>,
    ) -> Option<&'a str> {
        let key = artist_name.trim().to_lowercase();
        self.recap_artist_avatars
            .get(&key)
            .map(String::as_str)
            .filter(|u| !rl_jvm::is_blank(u))
            .or(fallback)
    }

    fn dispatch_recap_card_export(
        &self,
        target: RecapExportTarget,
        format: RecapCardFormat,
        theme_idx: usize,
    ) {
        let slug: String = self
            .recap_summary
            .period
            .label()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();
        let default_name = format!(
            "record-labs-recap-{}-{}-{}.png",
            slug.trim_matches('-'),
            target.slug(),
            format.suffix()
        );
        self.runtime.send(RuntimeCmd::ExportRecapCardPng {
            summary: Box::new(self.recap_summary.clone()),
            target,
            format,
            theme_idx,
            artist_avatars: self.recap_artist_avatars.clone(),
            default_name,
        });
    }

    fn preload_recap_artworks(&mut self) {
        let mut urls: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut push_unique = |u: &str| {
            let sanitized = rl_store::prefs::sanitize_migrated_url(u);
            if !rl_jvm::is_blank(&sanitized) && seen.insert(sanitized.clone()) {
                urls.push(sanitized);
            }
        };
        for t in self.recap_summary.top_tracks.iter().take(20) {
            if let Some(ref u) = t.track.artwork_url {
                push_unique(u);
            }
        }
        for al in self.recap_summary.top_albums.iter().take(12) {
            if let Some(ref u) = al.artwork_url {
                push_unique(u);
            }
        }
        let mut missing_artists: Vec<String> = Vec::new();
        for a in self.recap_summary.top_artists.iter().take(10) {
            let key = a.name.trim().to_lowercase();
            if let Some(avatar_url) = self.recap_artist_avatars.get(&key) {
                push_unique(avatar_url);
            } else {
                missing_artists.push(a.name.clone());
                if let Some(ref u) = a.artwork_url {
                    push_unique(u);
                }
            }
        }
        if !missing_artists.is_empty() && !self.recap_artist_avatars_inflight {
            self.recap_artist_avatars_inflight = true;
            self.runtime.send(RuntimeCmd::FetchRecapArtistAvatars {
                names: missing_artists,
            });
        }
        if let Some(ref bt) = self.recap_summary.binge_track
            && let Some(ref u) = bt.track.artwork_url
        {
            push_unique(u);
        }
        for era in &self.recap_summary.eras {
            if let Some(ref u) = era.artwork_url {
                push_unique(u);
            }
        }
        for t in self.recap_summary.top_tracks.iter().skip(20).take(30) {
            if let Some(ref u) = t.track.artwork_url {
                push_unique(u);
            }
        }
        for url in urls {
            self.artwork_retries.remove(&url);
            self.ensure_artwork_priority(&url);
        }
    }

    pub fn title(&self) -> String {
        if let Some(track) = &self.current_track {
            if self.playback.is_playing {
                format!("{} · {} — Record Labs", track.title, track.artist)
            } else {
                format!("{} — Record Labs", track.title)
            }
        } else {
            "Record Labs".to_string()
        }
    }

    pub fn is_liked(&self, track_id: &str) -> bool {
        self.library
            .snapshot()
            .liked
            .iter()
            .any(|t| t.id == track_id)
    }

    pub fn is_pinned(&self, track_id: &str) -> bool {
        self.library
            .snapshot()
            .pinned
            .iter()
            .any(|t| t.id == track_id)
    }

    fn unfocus_inputs() -> Task<Message> {
        iced::advanced::widget::operate(iced::advanced::widget::operation::focusable::unfocus())
    }

    /// True while typing into the global search box or a dialog text input so
    /// Space / `m` / arrow shortcuts never trigger playback toggles mid-typing.
    pub fn is_typing_in_input(&self) -> bool {
        self.search_dropdown_open
            || matches!(
                self.active_modal,
                Some(
                    ActiveModal::PlaylistEditor { .. }
                        | ActiveModal::PlaylistMigration { .. }
                        | ActiveModal::LyricsSearch {
                            show_results: false,
                            ..
                        }
                        | ActiveModal::LyricsEdit { .. }
                        | ActiveModal::LyricsOffset
                        | ActiveModal::LastFmLogin { .. }
                )
            )
    }

    fn set_main_window_mode(&self, mode: window::Mode) -> Task<Message> {
        if let Some(id) = self.main_window_id {
            window::set_mode(id, mode)
        } else {
            window::oldest().and_then(move |id| window::set_mode(id, mode))
        }
    }

    fn trim_artwork_cache(&mut self) {
        const MAX_ARTWORK_CACHE: usize = if cfg!(target_os = "linux") { 48 } else { 64 };
        const RETAIN_TARGET: usize = if cfg!(target_os = "linux") { 32 } else { 40 };
        const MAX_ARTWORK_BYTES: usize = if cfg!(target_os = "linux") {
            6 * 1024 * 1024
        } else {
            8 * 1024 * 1024
        };
        const RETAIN_ARTWORK_BYTES: usize = if cfg!(target_os = "linux") {
            3_500 * 1024
        } else {
            5 * 1024 * 1024
        };
        let entry_bytes = |c: &CachedArtwork| -> usize {
            (c.width as usize)
                .saturating_mul(c.height as usize)
                .saturating_mul(4)
        };
        let mut total_bytes: usize = self.artwork_cache.values().map(entry_bytes).sum();
        if self.artwork_cache.len() <= MAX_ARTWORK_CACHE && total_bytes <= MAX_ARTWORK_BYTES {
            return;
        }
        let mut keep_urls: HashSet<String> = HashSet::new();
        let mut keep_url = |opt: Option<&str>| {
            if let Some(u) = opt.map(str::trim).filter(|u| !u.is_empty()) {
                keep_urls.insert(u.to_string());
                let sanitized = rl_store::prefs::sanitize_migrated_url(u);
                if !sanitized.is_empty() {
                    keep_urls.insert(sanitized);
                }
            }
        };

        keep_url(
            self.current_track
                .as_ref()
                .and_then(|t| t.artwork_url.as_deref()),
        );
        let q_start = self.queue_index.saturating_sub(4);
        let q_end = (self.queue_index + 20).min(self.queue.len());
        for t in self.queue.get(q_start..q_end).unwrap_or(&[]) {
            keep_url(t.artwork_url.as_deref());
        }
        for (scroll_y, vp_h) in [
            (self.browse_queue_scroll_y, self.browse_queue_viewport_h),
            (self.player_queue_scroll_y, self.player_queue_viewport_h),
        ] {
            if !self.queue.is_empty() {
                let first_vis = ((scroll_y / 72.0).floor().max(0.0) as usize).saturating_sub(2);
                let vis_rows = ((vp_h.max(400.0) / 72.0).ceil() as usize) + 6;
                let vis_end = (first_vis + vis_rows).min(self.queue.len());
                for t in self.queue.get(first_vis..vis_end).unwrap_or(&[]) {
                    keep_url(t.artwork_url.as_deref());
                }
            }
        }
        if self.is_compact_layout() || self.player_queue_open {
            for t in self.portrait_queue_history_items() {
                keep_url(t.artwork_url.as_deref());
            }
            let up_next_start = self.queue_index.saturating_add(1);
            if up_next_start < self.queue.len() {
                let vp_h = if self.portrait_queue_viewport_h > 40.0 {
                    self.portrait_queue_viewport_h
                } else {
                    (self.window_size.height - 320.0).clamp(220.0, 720.0)
                };
                let rel_y =
                    (self.portrait_queue_scroll_y - self.portrait_queue_upnext_base_y()).max(0.0);
                let first_vis = ((rel_y / 60.0).floor() as usize).saturating_sub(4);
                let vis_rows = ((vp_h / 60.0).ceil() as usize) + 8;
                let start = (up_next_start + first_vis).min(self.queue.len());
                let end = (start + vis_rows).min(self.queue.len());
                for t in self.queue.get(start..end).unwrap_or(&[]) {
                    keep_url(t.artwork_url.as_deref());
                }
            }
        }
        if let Some(ref top) = self.search_suggestion_top {
            keep_url(top.track.as_ref().and_then(|t| t.artwork_url.as_deref()));
            keep_url(top.item.as_ref().and_then(|i| i.artwork_url.as_deref()));
        }
        for t in &self.search_suggestion_tracks {
            keep_url(t.artwork_url.as_deref());
        }
        for c in self
            .search_suggestion_artists
            .iter()
            .chain(self.search_suggestion_albums.iter())
        {
            keep_url(c.artwork_url.as_deref());
        }
        keep_url(
            self.account_profile
                .as_ref()
                .and_then(|p| p.photo_url.as_deref()),
        );
        if matches!(self.route, Route::Home | Route::LibraryRoot) {
            for cell in &self.speed_dial_cells {
                keep_url(cell.artwork_url.as_deref());
            }
        }
        {
            let snap = self.library.snapshot();
            if matches!(self.route, Route::Home | Route::LibraryRoot) {
                for t in snap
                    .pinned
                    .iter()
                    .chain(snap.most_played(27, None).iter())
                    .take(36)
                {
                    keep_url(t.artwork_url.as_deref());
                }
            }
            for pl in snap.playlists.iter().take(12) {
                keep_url(pl.sidebar_artwork());
            }
            if let Route::PlaylistDetail(name) = &self.route
                && let Some(pl) = snap.playlists.iter().find(|p| &p.name == name)
            {
                keep_url(pl.sidebar_artwork());
                for t in &pl.tracks {
                    keep_url(t.artwork_url.as_deref());
                }
            }
        }
        match &self.route {
            Route::Home => {
                for shelf in &self.home_feed.shelves {
                    for item in &shelf.items {
                        keep_url(item.artwork_url.as_deref());
                        keep_url(item.track.as_ref().and_then(|t| t.artwork_url.as_deref()));
                    }
                }
            }
            Route::Library(tab) => {
                let tracks = self.library_tab_tracks_for_artwork(tab);
                let vis = library_visible_track_range(
                    self.page_scroll_y,
                    self.window_size.height,
                    tracks.len(),
                );
                for t in tracks.get(vis).unwrap_or(&[]) {
                    keep_url(t.artwork_url.as_deref());
                }
            }
            Route::LibraryRoot | Route::LibraryCategory(_) => {
                let snap = self.library.snapshot();
                for t in snap.liked.iter().take(24) {
                    keep_url(t.artwork_url.as_deref());
                }
                for c in snap.saved_collections.iter().take(24) {
                    keep_url(c.artwork_url.as_deref());
                }
            }
            Route::Catalog {
                browse_id,
                kind,
                params,
                ..
            } => {
                let key = catalog_cache_key(browse_id, params.as_deref());
                if let Some(page) = self.catalog_pages.get(&key) {
                    if let Some(ref u) = page.artwork_url {
                        keep_url(Some(u.as_str()));
                        if kind.eq_ignore_ascii_case("Artist") {
                            let wide = artist_hero_banner_url(u, self.window_size.width);
                            keep_url(Some(wide.as_str()));
                        }
                    }
                    for t in &page.tracks {
                        keep_url(t.artwork_url.as_deref());
                    }
                    for al in &page.albums {
                        keep_url(al.artwork_url.as_deref());
                    }
                    for sh in &page.shelves {
                        for item in &sh.items {
                            let url = match item {
                                CatalogShelfItem::Track(tr) => tr.artwork_url.as_deref(),
                                CatalogShelfItem::Catalog(cat) => cat.artwork_url.as_deref(),
                            };
                            keep_url(url);
                        }
                    }
                }
            }
            Route::Search => {
                for t in &self.search_results.tracks {
                    keep_url(t.artwork_url.as_deref());
                }
                for item in self
                    .search_results
                    .albums
                    .iter()
                    .chain(self.search_results.artists.iter())
                    .chain(self.search_results.playlists.iter())
                {
                    keep_url(item.artwork_url.as_deref());
                }
                for sh in &self.search_results.summaries {
                    for t in &sh.items {
                        keep_url(t.artwork_url.as_deref());
                    }
                }
            }
            Route::Recap => {
                for t in self.recap_summary.top_tracks.iter().take(50) {
                    keep_url(t.track.artwork_url.as_deref());
                }
                for al in &self.recap_summary.top_albums {
                    keep_url(al.artwork_url.as_deref());
                }
                for a in &self.recap_summary.top_artists {
                    keep_url(a.artwork_url.as_deref());
                }
                if let Some(ref bt) = self.recap_summary.binge_track {
                    keep_url(bt.track.artwork_url.as_deref());
                }
                for era in &self.recap_summary.eras {
                    keep_url(era.artwork_url.as_deref());
                }
            }
            _ => {}
        }
        if self.recap_story_open {
            for t in self.recap_summary.top_tracks.iter().take(50) {
                keep_url(t.track.artwork_url.as_deref());
            }
            for al in &self.recap_summary.top_albums {
                keep_url(al.artwork_url.as_deref());
            }
            for a in &self.recap_summary.top_artists {
                keep_url(a.artwork_url.as_deref());
            }
            if let Some(ref bt) = self.recap_summary.binge_track {
                keep_url(bt.track.artwork_url.as_deref());
            }
            for era in &self.recap_summary.eras {
                keep_url(era.artwork_url.as_deref());
            }
        }
        for url in self.recap_artist_avatars.values() {
            keep_url(Some(url.as_str()));
        }
        let retain = RETAIN_TARGET.max(keep_urls.len() + 32);
        let need_count_drop = self.artwork_cache.len() > retain;
        let need_byte_drop = total_bytes > RETAIN_ARTWORK_BYTES;
        if !need_count_drop && !need_byte_drop {
            return;
        }
        let mut candidates: Vec<(u64, String, usize)> = self
            .artwork_cache
            .iter()
            .filter(|(k, _)| !keep_urls.contains(*k))
            .map(|(k, v)| (v.last_used_seq, k.clone(), entry_bytes(v)))
            .collect();
        candidates.sort_by_key(|(seq, _, _)| *seq);
        for (_, k, bytes) in candidates {
            if self.artwork_cache.len() <= retain && total_bytes <= RETAIN_ARTWORK_BYTES {
                break;
            }
            self.artwork_cache.remove(&k);
            total_bytes = total_bytes.saturating_sub(bytes);
        }
    }

    fn insert_catalog_page(&mut self, key: String, page: CatalogPageData) {
        const MAX_CATALOG_PAGES: usize = 10;
        self.catalog_page_order.retain(|existing| existing != &key);
        self.catalog_page_order.push_back(key.clone());
        self.catalog_pages.insert(key, page);

        let active_key = match &self.route {
            Route::Catalog {
                browse_id, params, ..
            } => Some(catalog_cache_key(browse_id, params.as_deref())),
            _ => None,
        };
        let mut remaining_checks = self.catalog_page_order.len();
        while self.catalog_pages.len() > MAX_CATALOG_PAGES && remaining_checks > 0 {
            remaining_checks -= 1;
            let Some(oldest) = self.catalog_page_order.pop_front() else {
                break;
            };
            if active_key.as_deref() == Some(oldest.as_str()) {
                self.catalog_page_order.push_back(oldest);
                continue;
            }
            self.catalog_pages.remove(&oldest);
        }
    }

    pub fn library_page_label(&self) -> Option<String> {
        if self.overlay != Overlay::None {
            return None;
        }
        match &self.route {
            Route::LibraryRoot => Some("Library".to_string()),
            Route::LibraryCategory(f) => Some(f.label().to_string()),
            Route::Library(tab) => Some(tab.label().to_string()),
            Route::PlaylistDetail(name) => Some(name.clone()),
            _ => None,
        }
    }

    pub fn sync_library_search_page(&mut self) {
        let next_page = self.library_page_label();
        if self.last_library_page == next_page {
            return;
        }
        match (self.last_library_page.as_ref(), next_page.as_ref()) {
            (None, Some(_)) => {
                // Entering Library: preserve global YT query in `other_search_query`, start local filter empty
                self.other_search_query = std::mem::take(&mut self.search_query);
                self.library_search_active = true;
                self.search_suggestions.clear();
                self.search_suggestion_top = None;
                self.search_suggestion_tracks.clear();
                self.search_suggestion_artists.clear();
                self.search_suggestion_albums.clear();
                self.search_suggestions_loading = false;
                self.search_debounce = None;
            }
            (Some(_), Some(_)) => {
                // Switching between Library subpages: clear page filter cleanly, keep `other_search_query`
                self.search_query.clear();
                self.library_search_active = true;
                self.search_debounce = None;
            }
            (Some(_), None) => {
                // Leaving Library: restore global YT search text if filtering was active
                if self.library_search_active {
                    self.search_query = std::mem::take(&mut self.other_search_query);
                } else {
                    self.other_search_query.clear();
                }
                self.library_search_active = false;
            }
            (None, None) => {}
        }
        self.last_library_page = next_page;
    }

    pub fn active_library_filter_query(&self) -> Option<String> {
        if !self.library_search_active || self.library_page_label().is_none() {
            return None;
        }
        let q = rl_jvm::trim(&self.search_query);
        if rl_jvm::is_blank(q) {
            None
        } else {
            Some(q.to_string())
        }
    }

    pub fn is_downloaded(&self, track_id: &str) -> bool {
        self.runtime.audio_cache.is_downloaded(track_id)
    }

    pub fn enabled_stream_sources(&self) -> HashSet<String> {
        ALL_STREAM_SOURCES
            .iter()
            .filter(|s| self.prefs.is_stream_source_enabled(s))
            .map(|s| (*s).to_string())
            .collect()
    }

    pub fn enabled_lyrics_providers(&self) -> Vec<String> {
        ALL_LYRICS_PROVIDERS
            .iter()
            .filter(|p| self.prefs.is_lyrics_provider_enabled(p))
            .map(|p| (*p).to_string())
            .collect()
    }

    pub fn sanitize_saved_position_ms(pos_ms: i64, duration_ms: i64) -> i64 {
        let clamped = pos_ms.max(0);
        if duration_ms > 10_000 && clamped >= duration_ms.saturating_sub(2_000) {
            0
        } else if duration_ms > 0 {
            clamped.min(duration_ms.saturating_sub(500).max(0))
        } else {
            clamped
        }
    }

    pub(crate) fn restored_resume_ms_for_current(&self) -> Option<i64> {
        let track = self.current_track.as_ref()?;
        let (tid, ms) = self.restored_resume_position_ms.as_ref()?;
        if tid == &track.id && *ms > 0 {
            Some(*ms)
        } else {
            None
        }
    }

    pub(crate) fn persist_last_playback_to_prefs(&mut self, force_flush: bool) {
        let Some(track) = self.current_track.clone() else {
            return;
        };
        let raw_pos = if self.playback.status == PlaybackStatus::Idle && !self.playback_loading {
            self.restored_resume_ms_for_current()
                .unwrap_or_else(|| self.effective_position_ms())
                .max(0)
        } else {
            self.effective_position_ms().max(0)
        };
        let dur = self.effective_duration_ms().max(track.duration_ms.max(0));
        let pos = Self::sanitize_saved_position_ms(raw_pos, dur);
        self.prefs.save_last_playback(track.clone(), pos);
        if force_flush {
            let _ = self.prefs.flush();
        }
        self.last_persisted_playback_key = Some((track.id, pos));
        self.last_playback_persist_at = Instant::now();
    }

    fn persist_last_playback_if_live(&mut self, force_flush: bool) {
        if self.runtime.headless {
            return;
        }
        self.persist_last_playback_to_prefs(force_flush);
    }

    pub(crate) fn reset_account_state_for_switch(&mut self) {
        self.account_profile = None;
        self.prefs.clear_google_profile();
        self.recap_auto_synced = false;
        self.recap_peer_last_sync.clear();
        self.recap_peer_last_reply.clear();
        self.profile_synced_peers.clear();
        self.home_server_shelves.clear();
        self.home_personalized_shelves.clear();
        self.home_supplemental_shelves.clear();
        self.home_feed = HomeFeed::default();
        self.home_auto_pages = 0;
    }

    pub(crate) fn prefill_restored_queue_radio(&mut self) {
        if self.radio_prefill_in_flight || self.queue.len() != 1 {
            return;
        }
        if !(self.autoplay || self.auto_load_more) {
            return;
        }
        let Some(track) = self.current_track.clone() else {
            return;
        };
        if rl_jvm::is_blank(&track.id) || track.local_path.is_some() {
            return;
        }
        let excluded = self.radio_excluded_ids(&track.id);
        let recent = self.radio_recent_suggestions();
        self.radio_prefill_in_flight = true;
        self.runtime.send(RuntimeCmd::StartRadio {
            track: Box::new(track),
            append_mode: false,
            excluded_ids: excluded,
            recent_suggestions: recent,
        });
    }

    fn clear_connect_remote_mirror(&mut self) {
        self.connect_remote_is_playing = false;
        self.connect_remote_pos_ms = 0;
        self.connect_remote_pos_at = None;
        self.connect_remote_duration_ms = 0;
    }

    fn connect_mirrored_position_ms(&self) -> i64 {
        let base = self.connect_remote_pos_ms.max(0);
        let extra = if self.connect_remote_is_playing {
            self.connect_remote_pos_at
                .map_or(0, |t| i64::try_from(t.elapsed().as_millis()).unwrap_or(0))
        } else {
            0
        };
        let raw = base.saturating_add(extra).max(0);
        let dur = self
            .connect_remote_duration_ms
            .max(self.playback.duration_ms);
        if dur > 0 { raw.min(dur) } else { raw }
    }

    pub fn effective_position_ms(&self) -> i64 {
        if let Some(ref cs) = self.cast_active_session
            && self.scrub_override.is_none()
        {
            return cs.position_ms.max(0);
        }
        if self.connect_remote_owner_id.is_some()
            && !self.playback.is_ready
            && self.scrub_override.is_none()
        {
            return self.connect_mirrored_position_ms();
        }
        if self.playback_loading && self.scrub_override.is_none() {
            return self.restored_resume_ms_for_current().unwrap_or(0);
        }
        let dur = self.effective_duration_ms();
        if let Some(norm) = self.scrub_override {
            if dur > 0 {
                ((norm.clamp(0.0, 1.0)) * (dur as f32)) as i64
            } else {
                self.playback.position_ms.max(0)
            }
        } else if dur > 0 {
            self.playback.position_ms.clamp(0, dur)
        } else {
            self.playback.position_ms.max(0)
        }
    }

    pub fn effective_duration_ms(&self) -> i64 {
        if let Some(ref cs) = self.cast_active_session
            && cs.duration_ms > 0
        {
            return cs.duration_ms;
        }
        let remote_dur = if self.connect_remote_owner_id.is_some() {
            self.connect_remote_duration_ms
        } else {
            0
        };
        let dur = self.playback.duration_ms.max(remote_dur);
        if dur > 0 {
            dur
        } else {
            self.current_track.as_ref().map_or(0, |t| t.duration_ms)
        }
    }

    pub fn current_lyrics_offset_ms(&self) -> i64 {
        let per_track = self
            .lyrics_source_track
            .as_ref()
            .or(self.current_track.as_ref())
            .and_then(|t| self.lyrics_offsets_ms.get(&t.id).copied())
            .unwrap_or(0);
        per_track + i64::from(self.global_lyrics_offset_ms)
    }

    /// Matches KMP `PlatformUi.kt:129-130`: `width < 700 || (height > width && width < 1000)`.
    /// On iOS, orientation strictly drives portrait vs landscape across all iPhones (including SE `667×375`) and iPads.
    pub(crate) fn is_compact_layout_for(w: f32, h: f32, is_ios: bool) -> bool {
        if is_ios {
            (h >= w && w < 1000.0) || w < 560.0
        } else {
            w < 700.0 || (h > w && w < 1000.0)
        }
    }

    pub fn is_compact_layout(&self) -> bool {
        Self::is_compact_layout_for(
            self.window_size.width,
            self.window_size.height,
            cfg!(target_os = "ios"),
        )
    }

    pub fn is_short_portrait(&self) -> bool {
        self.is_compact_layout() && self.window_size.height < 640.0
    }

    pub(crate) fn safe_bar_insets(&self) -> (f32, f32, f32, f32) {
        #[cfg(target_os = "android")]
        {
            let ins = rl_platform::android_os::safe_insets();
            (
                ins.top.max(0.0),
                ins.right.max(0.0),
                ins.bottom.max(0.0),
                ins.left.max(0.0),
            )
        }
        #[cfg(target_os = "ios")]
        {
            let ins = rl_platform::ios_os::safe_insets();
            (
                ins.top.max(0.0),
                ins.right.max(0.0),
                ins.bottom.max(0.0),
                ins.left.max(0.0),
            )
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            (0.0, 0.0, 0.0, 0.0)
        }
    }

    pub(crate) fn safe_insets(&self) -> (f32, f32, f32, f32) {
        #[cfg(target_os = "android")]
        {
            let ins = rl_platform::android_os::safe_insets();
            (
                ins.top.max(0.0),
                ins.right.max(0.0),
                ins.bottom.max(ins.ime_bottom).max(0.0),
                ins.left.max(0.0),
            )
        }
        #[cfg(target_os = "ios")]
        {
            let ins = rl_platform::ios_os::safe_insets();
            (
                ins.top.max(0.0),
                ins.right.max(0.0),
                ins.bottom.max(ins.ime_bottom).max(0.0),
                ins.left.max(0.0),
            )
        }
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        {
            (0.0, 0.0, 0.0, 0.0)
        }
    }

    pub(crate) fn is_compact_sheet_moving(&self) -> bool {
        self.is_compact_layout()
            && (self.overlay != Overlay::None || self.closing_overlay.is_some())
            && (self.overlay_anim < 0.992
                || self.closing_overlay.is_some()
                || self.overlay_drag_y > 1.5)
    }

    pub(crate) fn is_compact_sheet_flight_active(&self) -> bool {
        self.is_compact_sheet_moving() && (self.overlay_anim > 0.002 || self.overlay_drag_y > 1.5)
    }

    pub(crate) fn compact_sheet_effective_progress(&self) -> f32 {
        super::SheetFlightMetrics::effective_progress(
            self.overlay_anim,
            self.overlay_drag_y,
            self.window_size.height.max(480.0),
        )
    }

    fn compact_drag_handoff_to_close(&mut self) {
        let drag_span = (self.window_size.height.max(480.0) * 0.56).max(260.0);
        let eff_p = (1.0 - (self.overlay_drag_y / drag_span).clamp(0.0, 1.0)).clamp(0.0, 1.0);
        self.overlay_anim = eff_p;
        self.overlay_drag_y = 0.0;
        self.overlay_spring_vel = -(self.overlay_drag_vel / drag_span).clamp(0.0, 6.0);
    }

    fn load_custom_theme_prefs(&mut self) {
        self.custom_bg_color =
            crate::theme::parse_hex_color(&self.prefs.get_string("customBgColor", ""));
        self.custom_bg_hsv = self
            .custom_bg_color
            .map(crate::theme::color_to_hsv)
            .unwrap_or((220.0, 0.45, 0.16));
        self.custom_accent_color =
            crate::theme::parse_hex_color(&self.prefs.get_string("customAccentColor", ""));
        self.custom_accent_hsv = self
            .custom_accent_color
            .map(crate::theme::color_to_hsv)
            .unwrap_or((215.0, 0.78, 0.96));
        if !self.runtime.headless {
            crate::theme::set_custom_app_bg(self.custom_bg_color);
        }
    }

    pub(crate) fn landscape_morph_metrics(&self, ov: Overlay) -> super::LandscapeSheetMorphMetrics {
        let win_w = self.window_size.width.max(320.0);
        let win_h = self.window_size.height.max(480.0);
        let q_width = self.queue_panel_width.clamp(260.0, 368.0)
            * super::lyrics_canvas::ease_out_cubic(self.player_queue_anim);
        let browse_q_width = self.queue_panel_width.clamp(260.0, 368.0)
            * super::lyrics_canvas::ease_out_cubic(self.global_queue_anim);
        let header_room = 64.0 * self.header_slide_anim.clamp(0.0, 1.0);
        let edge = if ov == Overlay::Lyrics {
            self.lyrics_edge_tween.value.max(180.0)
        } else {
            self.player_edge_tween.value.max(180.0)
        };
        let (art_w, art_h) =
            super::views_player::artwork_box_size(edge, self.mv_aspect_tween.value);
        super::LandscapeSheetMorphMetrics::compute(
            ov,
            self.overlay_anim,
            self.overlay_drag_y,
            self.overlay_dragging || self.mini_drag_opening,
            win_w,
            win_h,
            q_width,
            browse_q_width,
            header_room,
            art_w,
            art_h,
            super::lyrics_canvas::ease_out_cubic(self.mini_player_pill_anim.clamp(0.0, 1.0)),
            super::lyrics_canvas::ease_out_cubic(self.mini_player_minimalist_anim.clamp(0.0, 1.0)),
            self.mini_player_minimalist_scale,
        )
    }

    pub(crate) fn active_landscape_overlay(&self) -> Option<Overlay> {
        if self.overlay != Overlay::None {
            Some(self.overlay)
        } else {
            self.closing_overlay
        }
    }

    pub(crate) fn landscape_overlay_artwork_size(&self, ov: Overlay) -> (f32, f32) {
        let win_h = self.window_size.height.max(480.0);
        let header_room = 64.0 * self.header_slide_anim.clamp(0.0, 1.0);
        let (safe_top, _, safe_bar_bottom, _) = self.safe_bar_insets();
        let edge = if ov == Overlay::Lyrics {
            self.lyrics_edge_tween.value.max(180.0)
        } else {
            self.player_edge_tween.value.max(180.0)
        };
        let (raw_art_w, raw_art_h) =
            super::views_player::artwork_box_size(edge, self.mv_aspect_tween.value);
        if ov == Overlay::Lyrics {
            super::views_player::clamp_landscape_lyrics_artwork_size(
                raw_art_w,
                raw_art_h,
                win_h,
                header_room,
                safe_top,
                safe_bar_bottom,
            )
        } else {
            super::views_player::clamp_landscape_player_artwork_size(
                raw_art_w,
                raw_art_h,
                win_h,
                header_room,
                safe_top,
                safe_bar_bottom,
                cfg!(target_os = "android"),
            )
        }
    }

    pub(crate) fn landscape_artwork_target_key(&self, ov: Overlay) -> super::MeasuredArtworkKey {
        let win_w = self.window_size.width.max(320.0);
        let win_h = self.window_size.height.max(480.0);
        let q_width = self.queue_panel_width.clamp(260.0, 368.0)
            * super::lyrics_canvas::ease_out_cubic(self.player_queue_anim);
        let header_room = 64.0 * self.header_slide_anim.clamp(0.0, 1.0);
        let (art_w, art_h) = self.landscape_overlay_artwork_size(ov);
        super::MeasuredArtworkKey::new(
            ov,
            win_w,
            win_h,
            q_width,
            header_room,
            art_w,
            art_h,
            self.safe_bar_insets(),
        )
    }

    pub(crate) fn wrap_landscape_artwork_target_probe<'a>(
        &self,
        ov: Overlay,
        art_w: f32,
        art_h: f32,
        q_width: f32,
        child: iced::Element<'a, Message>,
    ) -> iced::Element<'a, Message> {
        let record_enabled = super::UNIFIED_LANDSCAPE_SHEET_MORPH
            && !self.is_compact_layout()
            && self.active_landscape_overlay() == Some(ov);
        if !record_enabled {
            return child;
        }
        let win_w = self.window_size.width.max(320.0);
        let win_h = self.window_size.height.max(480.0);
        let header_room = 64.0 * self.header_slide_anim.clamp(0.0, 1.0);
        let key = super::MeasuredArtworkKey::new(
            ov,
            win_w,
            win_h,
            q_width,
            header_room,
            art_w,
            art_h,
            self.safe_bar_insets(),
        );
        let y_offset_to_strip = self.landscape_unified_morph_metrics(ov).content_offset_y;
        iced::Element::new(super::ArtworkTargetProbe::new(
            child,
            self.measured_landscape_art.clone(),
            key,
            y_offset_to_strip,
            true,
        ))
    }

    pub(crate) fn landscape_unified_morph_metrics(
        &self,
        ov: Overlay,
    ) -> super::LandscapeUnifiedMorphMetrics {
        let win_w = self.window_size.width.max(320.0);
        let win_h = self.window_size.height.max(480.0);
        let q_width = self.queue_panel_width.clamp(260.0, 368.0)
            * super::lyrics_canvas::ease_out_cubic(self.player_queue_anim);
        let browse_q_width = self.queue_panel_width.clamp(260.0, 368.0)
            * super::lyrics_canvas::ease_out_cubic(self.global_queue_anim);
        let header_room = 64.0 * self.header_slide_anim.clamp(0.0, 1.0);
        let (art_w, art_h) = self.landscape_overlay_artwork_size(ov);
        let safe_insets = self.safe_bar_insets();
        let target_key = super::MeasuredArtworkKey::new(
            ov,
            win_w,
            win_h,
            q_width,
            header_room,
            art_w,
            art_h,
            safe_insets,
        );
        let measured_target = self
            .measured_landscape_art
            .lock()
            .ok()
            .and_then(|slot| *slot)
            .filter(|m| m.key == target_key)
            .map(|m| (m.x, m.y));
        super::LandscapeUnifiedMorphMetrics::compute(
            ov,
            self.overlay_anim,
            self.overlay_drag_y,
            self.closing_overlay.is_some(),
            self.overlay_dragging || self.mini_drag_opening,
            win_w,
            win_h,
            q_width,
            browse_q_width,
            header_room,
            art_w,
            art_h,
            super::lyrics_canvas::ease_out_cubic(self.mini_player_pill_anim.clamp(0.0, 1.0)),
            super::lyrics_canvas::ease_out_cubic(self.mini_player_minimalist_anim.clamp(0.0, 1.0)),
            self.mini_player_minimalist_scale,
            safe_insets,
            measured_target,
        )
    }

    pub(crate) fn overlay_drag_open_travel(&self, target: Overlay) -> f32 {
        if self.is_compact_layout() {
            let win_h = self.window_size.height.max(480.0);
            if self.compact_dock_collapsed {
                (win_h - 70.0).max(240.0)
            } else {
                (win_h - 134.0).max(240.0)
            }
        } else if super::UNIFIED_LANDSCAPE_SHEET_MORPH {
            self.landscape_unified_morph_metrics(target)
                .total_travel
                .max(240.0)
        } else {
            self.landscape_morph_metrics(target).total_travel.max(240.0)
        }
    }

    pub(crate) fn landscape_overlay_queue_width(&self, ov: Overlay) -> f32 {
        if super::UNIFIED_LANDSCAPE_SHEET_MORPH {
            self.landscape_unified_morph_metrics(ov).eff_q_width
        } else {
            self.landscape_morph_metrics(ov).eff_q_width
        }
    }

    pub(crate) fn is_landscape_artwork_morph_active(&self) -> bool {
        if self.is_compact_layout() || self.current_track.is_none() {
            return false;
        }
        let ov = if self.overlay != Overlay::None {
            self.overlay
        } else if let Some(closing) = self.closing_overlay {
            closing
        } else {
            return false;
        };
        if super::UNIFIED_LANDSCAPE_SHEET_MORPH {
            self.landscape_unified_morph_metrics(ov).morph_active
        } else {
            self.landscape_morph_metrics(ov).morph_active
        }
    }

    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub(crate) fn active_overlay_has_mini_header(&self) -> bool {
        let ov = if self.overlay != Overlay::None {
            self.overlay
        } else {
            self.closing_overlay.unwrap_or(Overlay::None)
        };
        ov == Overlay::Lyrics || self.player_queue_open
    }

    fn route_hero_artwork_url(&self, route: &Route) -> Option<String> {
        match route {
            Route::Catalog {
                browse_id, params, ..
            } => {
                let key = catalog_cache_key(browse_id, params.as_deref());
                self.catalog_pages
                    .get(&key)
                    .and_then(|p| p.artwork_url.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            }
            Route::PlaylistDetail(name) => {
                let snap = self.library.snapshot();
                snap.playlists
                    .iter()
                    .find(|p| p.name == *name)
                    .and_then(|p| p.sidebar_artwork())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string)
            }
            _ => None,
        }
    }

    fn is_active_hero_artwork_url(&self, url: &str) -> bool {
        let trimmed = url.trim();
        if trimmed.is_empty() {
            return false;
        }
        if self.route_hero_artwork_url(&self.route).as_deref() == Some(trimmed) {
            return true;
        }
        self.previous_route
            .as_ref()
            .and_then(|r| self.route_hero_artwork_url(r))
            .as_deref()
            == Some(trimmed)
    }

    fn downscale_rgba_max_dim(rgba: &[u8], w: u32, h: u32, max_dim: u32) -> (u32, u32, Vec<u8>) {
        if w <= max_dim && h <= max_dim {
            return (w, h, rgba.to_vec());
        }
        let scale = (max_dim as f32) / (w.max(h) as f32);
        let dst_w = ((w as f32) * scale).round().max(1.0) as u32;
        let dst_h = ((h as f32) * scale).round().max(1.0) as u32;
        let mut out = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
        let sw_max = w.saturating_sub(1);
        let sh_max = h.saturating_sub(1);
        for dy in 0..dst_h {
            let sy = ((((dy as f32) + 0.5) * (h as f32) / (dst_h as f32)) - 0.5)
                .clamp(0.0, sh_max as f32);
            let y0 = sy.floor() as u32;
            let y1 = (y0 + 1).min(sh_max);
            let fy = sy - y0 as f32;
            for dx in 0..dst_w {
                let sx = ((((dx as f32) + 0.5) * (w as f32) / (dst_w as f32)) - 0.5)
                    .clamp(0.0, sw_max as f32);
                let x0 = sx.floor() as u32;
                let x1 = (x0 + 1).min(sw_max);
                let fx = sx - x0 as f32;
                let i00 = ((y0 as usize) * (w as usize) + (x0 as usize)) * 4;
                let i10 = ((y0 as usize) * (w as usize) + (x1 as usize)) * 4;
                let i01 = ((y1 as usize) * (w as usize) + (x0 as usize)) * 4;
                let i11 = ((y1 as usize) * (w as usize) + (x1 as usize)) * 4;
                let d_off = ((dy as usize) * (dst_w as usize) + (dx as usize)) * 4;
                for c in 0..4 {
                    let top = f32::from(rgba[i00 + c]) * (1.0 - fx) + f32::from(rgba[i10 + c]) * fx;
                    let bot = f32::from(rgba[i01 + c]) * (1.0 - fx) + f32::from(rgba[i11 + c]) * fx;
                    out[d_off + c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        (dst_w, dst_h, out)
    }

    pub fn lookup_artwork_rgba(&self, url: &str) -> Option<(u32, u32, std::sync::Arc<[u8]>)> {
        let trimmed = url.trim();
        if let Some((u, w, h, buf)) = &self.current_artwork_rgba
            && u.trim() == trimmed
        {
            return Some((*w, *h, buf.clone()));
        }
        if let Some((_, w, h, buf)) = self
            .hero_artwork_rgba
            .iter()
            .rev()
            .find(|(u, ..)| u.trim() == trimmed)
        {
            return Some((*w, *h, buf.clone()));
        }
        self.recent_artwork_rgba
            .iter()
            .rev()
            .find(|(u, ..)| u.trim() == trimmed)
            .map(|(_, w, h, buf)| (*w, *h, buf.clone()))
    }

    /// KMP `Main.kt:10268-10278` `BlendMode.DstIn` bottom fade:
    /// opaque across `0.00..=0.40`, `1.0 -> 0.80` across `0.40..=0.70`, `0.80 -> 0.0` across `0.70..=1.00`.
    pub fn apply_kmp_bottom_fade_rgba(rgba: &mut [u8], w: u32, h: u32) {
        if w == 0 || h == 0 || rgba.len() < (w as usize) * (h as usize) * 4 {
            return;
        }
        let h_f = h.max(1) as f32;
        let row_bytes = (w as usize) * 4;
        for y in 0..h {
            let yn = (y as f32 + 0.5) / h_f;
            if yn <= 0.40 {
                continue;
            }
            let mul = if yn <= 0.70 {
                1.0 - 0.20 * ((yn - 0.40) / 0.30)
            } else {
                0.80 * (1.0 - ((yn - 0.70) / 0.30).clamp(0.0, 1.0))
            };
            let row_start = (y as usize) * row_bytes;
            let row = &mut rgba[row_start..row_start + row_bytes];
            for px in row.as_chunks_mut::<4>().0 {
                px[3] = (f32::from(px[3]) * mul).round().clamp(0.0, 255.0) as u8;
            }
        }
    }

    pub fn portrait_queue_history_items(&self) -> Vec<Track> {
        let cur_id = self.current_track.as_ref().map(|t| t.id.as_str());
        let mut played: Vec<Track> = self
            .library
            .snapshot()
            .history
            .iter()
            .filter(|t| Some(t.id.as_str()) != cur_id)
            .take(25)
            .cloned()
            .collect();
        played.reverse();
        played
    }

    pub fn portrait_queue_history_offset_y(&self) -> f32 {
        let count = self.portrait_queue_history_items().len();
        if count == 0 {
            0.0
        } else {
            38.0 + (count as f32) * 60.0 + 14.0
        }
    }

    pub fn portrait_queue_now_section_h(&self) -> f32 {
        64.0 + 16.0 + 42.0 + 18.0 + 24.0 + if self.autoplay { 20.0 } else { 0.0 } + 6.0
    }

    pub fn portrait_queue_upnext_base_y(&self) -> f32 {
        self.portrait_queue_history_offset_y() + self.portrait_queue_now_section_h()
    }

    pub fn compact_dock_tab_index(&self) -> Option<usize> {
        let profile_active = matches!(
            self.route,
            Route::Profile
                | Route::GoogleLogin
                | Route::RecognitionHistory
                | Route::Recap
                | Route::ProfileIntegrations
                | Route::DiscordIntegration
                | Route::LastFmIntegration
                | Route::ListenTogetherSettings
                | Route::SettingsMenu
                | Route::Settings(_)
        );
        if profile_active {
            None
        } else if matches!(
            self.route,
            Route::LibraryRoot
                | Route::Library(_)
                | Route::LibraryCategory(_)
                | Route::PlaylistDetail(_)
        ) {
            Some(1)
        } else if self.route == Route::ListenTogether {
            Some(2)
        } else {
            Some(0)
        }
    }

    pub fn page_refreshing(&self) -> bool {
        match &self.route {
            Route::Home => self.home_loading,
            Route::Catalog { .. } => self.catalog_loading.is_some(),
            Route::LibraryRoot
            | Route::Library(_)
            | Route::LibraryCategory(_)
            | Route::PlaylistDetail(_) => self.library_sync_in_flight,
            _ => false,
        }
    }

    pub fn trigger_current_page_refresh(&mut self) {
        self.artwork_retries
            .retain(|_, (attempts, _)| *attempts < 6);
        match &self.route {
            Route::Home => {
                let chip = self.active_home_chip.clone();
                self.dispatch_home_load(chip);
            }
            Route::Catalog {
                browse_id,
                kind,
                params,
                ..
            } => {
                let key = catalog_cache_key(browse_id, params.as_deref());
                let bid = browse_id.clone();
                let k = kind.clone();
                let p = params.clone();
                self.catalog_loading = Some(key.clone());
                self.runtime.send(RuntimeCmd::LoadCatalog {
                    browse_id: bid,
                    kind: k,
                    params: p,
                    cache_key: key,
                });
            }
            Route::LibraryRoot
            | Route::Library(_)
            | Route::LibraryCategory(_)
            | Route::PlaylistDetail(_) => {
                self.maybe_refresh_library(true);
            }
            Route::Recap => {
                self.preload_recap_artworks();
            }
            _ => {}
        }
    }

    pub fn effective_lyrics_font_size(&self) -> f32 {
        if self.is_compact_layout() || self.window_size.width < 980.0 {
            self.lyrics_font_size_narrow.clamp(20.0, 68.0)
        } else {
            self.lyrics_font_size.clamp(20.0, 68.0)
        }
    }

    pub fn collect_known_tracks(&self) -> Vec<Track> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let snap = self.library.snapshot();
        for t in self
            .current_track
            .iter()
            .chain(self.queue.iter())
            .chain(snap.liked.iter())
            .chain(snap.history.iter())
            .chain(snap.playlists.iter().flat_map(|p| p.tracks.iter()))
            .chain(self.local_tracks.iter())
        {
            if seen.insert(t.id.clone()) {
                out.push(t.clone());
            }
        }
        out
    }

    pub(crate) fn broadcast_listen_playback(&self, action: &str) {
        if self.listen_suppress_broadcast
            || self.listen_active_room.is_none()
            || !self.listen_is_host
        {
            return;
        }
        let pos = self.effective_position_ms().max(0);
        self.runtime.send(RuntimeCmd::ListenBroadcastPlayback {
            action: action.to_string(),
            track: Box::new(self.current_track.clone()),
            position_ms: pos,
            queue: self.queue.clone(),
            queue_title: None,
            guest_controls: self.listen_guest_controls,
        });
    }

    pub(crate) fn save_listen_blocked_users(&mut self) {
        let json = serde_json::to_string(&self.listen_blocked_users).unwrap_or_default();
        self.prefs.put_string("listenTogetherBlocked", json);
        let _ = self.prefs.flush();
    }

    fn filter_explicit_shelf(&self, shelf: &mut HomeShelf) {
        if !self.hide_explicit {
            return;
        }
        shelf
            .items
            .retain(|item| !item.track.as_ref().is_some_and(|t| t.explicit));
    }

    fn filter_explicit_catalog(&self, page: &mut CatalogPageData) {
        if !self.hide_explicit {
            return;
        }
        page.tracks.retain(|t| !t.explicit);
        for shelf in &mut page.shelves {
            shelf.items.retain(|it| match it {
                CatalogShelfItem::Track(t) => !t.explicit,
                CatalogShelfItem::Catalog(_) => true,
            });
        }
    }

    pub fn song_position_for_lyrics_ms(&self, raw_pos_ms: i64) -> i64 {
        if self.video_mode
            && let Some(ref cp) = self.active_counterpart
            && !cp.segments.is_empty()
        {
            return if self.counterpart_is_song_to_video {
                cp.reversed(Track::default()).map_position(raw_pos_ms)
            } else {
                cp.map_position(raw_pos_ms)
            };
        }
        raw_pos_ms
    }

    pub fn playback_position_for_lyric_ms(&self, lyric_ms: i64) -> i64 {
        if self.video_mode
            && let Some(ref cp) = self.active_counterpart
            && !cp.segments.is_empty()
        {
            return if self.counterpart_is_song_to_video {
                cp.map_position(lyric_ms)
            } else {
                cp.reversed(Track::default()).map_position(lyric_ms)
            };
        }
        lyric_ms
    }

    pub fn adjusted_lyrics_position_ms(&self) -> i64 {
        let pos = self.song_position_for_lyrics_ms(self.effective_position_ms());
        (pos + self.current_lyrics_offset_ms()).max(0)
    }

    pub fn smooth_lyrics_position_ms(&self) -> f64 {
        let base_raw = if self.playback.is_playing && self.scrub_override.is_none() {
            self.smooth_pos_ms
        } else {
            self.effective_position_ms() as f64
        };
        let mapped = self.song_position_for_lyrics_ms(base_raw.round() as i64) as f64;
        (mapped + (self.current_lyrics_offset_ms() as f64)).max(0.0)
    }

    pub fn is_browse_queue_flat(&self) -> bool {
        matches!(self.theme_style.as_str(), "flat" | "flatQueue")
    }

    pub(crate) fn flat_theme_t(&self) -> f32 {
        super::lyrics_canvas::ease_out_cubic(self.flat_theme_anim.clamp(0.0, 1.0))
    }

    pub(crate) fn browse_queue_flat_t(&self) -> f32 {
        super::lyrics_canvas::ease_out_cubic(self.browse_queue_flat_anim.clamp(0.0, 1.0))
    }

    pub fn effective_accent(&self) -> Color {
        let base_accent = self.custom_accent_color.unwrap_or(self.accent_color);
        let t = self.flat_theme_t();
        if t <= 0.001 {
            base_accent
        } else if t >= 0.999 {
            crate::theme::FLAT_ACCENT
        } else {
            let flat = crate::theme::FLAT_ACCENT;
            Color::from_rgba(
                base_accent.r + (flat.r - base_accent.r) * t,
                base_accent.g + (flat.g - base_accent.g) * t,
                base_accent.b + (flat.b - base_accent.b) * t,
                base_accent.a + (flat.a - base_accent.a) * t,
            )
        }
    }

    pub fn mini_player_tint(&self) -> Option<Color> {
        if self.theme_style != "flat" {
            Some(self.custom_accent_color.unwrap_or(self.accent_color))
        } else {
            None
        }
    }

    pub fn queue_tint(&self) -> Option<Color> {
        let base_accent = self.custom_accent_color.unwrap_or(self.accent_color);
        let t = self.browse_queue_flat_t();
        if t >= 0.999 {
            None
        } else {
            Some(Color {
                a: base_accent.a * (1.0 - t),
                ..base_accent
            })
        }
    }

    fn ensure_artwork_with_opts(&mut self, url: &str, high_res: bool, priority: bool) {
        let sanitized = rl_store::prefs::sanitize_migrated_url(url);
        let trimmed = sanitized.as_str();
        if rl_jvm::is_blank(trimmed)
            || trimmed == rl_ytm::parse::DEFAULT_ARTWORK_URL
            || trimmed.contains("avatar_single_500.png")
        {
            return;
        }
        self.artwork_lru_seq = self.artwork_lru_seq.wrapping_add(1);
        let seq = self.artwork_lru_seq;
        let is_current = self
            .current_track
            .as_ref()
            .and_then(|t| t.artwork_url.as_deref())
            .map(str::trim)
            == Some(trimmed);
        let needs_blur_refresh = is_current
            && (self.current_blur_url.as_deref() != Some(trimmed)
                || self.lookup_artwork_rgba(trimmed).is_none());
        let needs_hero_rgba = high_res
            && self.is_active_hero_artwork_url(trimmed)
            && self.lookup_artwork_rgba(trimmed).is_none();
        if let Some(existing) = self.artwork_cache.get_mut(trimmed) {
            existing.last_used_seq = seq;
            if (!high_res || existing.high_res) && !needs_blur_refresh && !needs_hero_rgba {
                return;
            }
        }
        if !self.artwork_inflight.insert(trimmed.to_string()) {
            return;
        }
        self.runtime.send(RuntimeCmd::FetchArtwork {
            url: trimmed.to_string(),
            high_res,
            priority: priority || high_res,
        });
    }

    pub fn ensure_artwork(&mut self, url: &str) {
        self.ensure_artwork_with_opts(url, false, false);
    }

    pub fn ensure_artwork_priority(&mut self, url: &str) {
        self.ensure_artwork_with_opts(url, false, true);
    }

    pub fn ensure_high_res_artwork(&mut self, url: &str) {
        self.ensure_artwork_with_opts(url, true, true);
    }

    pub fn ensure_queue_artworks(&mut self) {
        if let Some(url) = self
            .current_track
            .as_ref()
            .and_then(|t| t.artwork_url.clone())
        {
            self.ensure_high_res_artwork(&url);
        }
        let start = self.queue_index.saturating_sub(4);
        let end = (self.queue_index + 20).min(self.queue.len());
        let urls: Vec<String> = self
            .queue
            .get(start..end)
            .unwrap_or(&[])
            .iter()
            .filter_map(|t| t.artwork_url.clone())
            .collect();
        for url in urls {
            self.ensure_artwork_priority(&url);
        }
    }

    pub(crate) fn library_tab_tracks_for_artwork(&self, tab: &LibraryTab) -> Vec<Track> {
        let snap = self.library.snapshot();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        let mut tracks: Vec<Track> = match tab {
            LibraryTab::Liked => snap.liked.clone(),
            LibraryTab::Downloaded => self.cached_downloaded_tracks.clone(),
            LibraryTab::Cached => self.cached_cached_tracks.clone(),
            LibraryTab::Top50 => snap.most_played(50, None),
            LibraryTab::Monthly => snap.most_played(usize::MAX, Some(now - 30 * 86_400_000)),
            LibraryTab::Weekly => snap.most_played(usize::MAX, Some(now - 7 * 86_400_000)),
            LibraryTab::Local => self.local_tracks.clone(),
        };
        if let Some(q) = self.active_library_filter_query() {
            let q_low = q.to_lowercase();
            tracks.retain(|t| {
                t.title.to_lowercase().contains(&q_low)
                    || t.artist.to_lowercase().contains(&q_low)
                    || t.album.to_lowercase().contains(&q_low)
            });
        }
        tracks
    }

    pub fn ensure_visible_route_artworks(&mut self) {
        match self.route.clone() {
            Route::Home => {
                self.preload_speed_dial_artworks();
                let urls: Vec<String> = self
                    .home_feed
                    .shelves
                    .iter()
                    .take(2)
                    .flat_map(|s| s.items.iter().take(8))
                    .filter_map(|i| {
                        i.artwork_url
                            .clone()
                            .or_else(|| i.track.as_ref().and_then(|t| t.artwork_url.clone()))
                    })
                    .collect();
                for url in urls {
                    self.ensure_artwork_priority(&url);
                }
            }
            Route::Catalog {
                browse_id,
                kind,
                params,
                ..
            } => {
                let key = catalog_cache_key(&browse_id, params.as_deref());
                if let Some(page) = self.catalog_pages.get(&key).cloned() {
                    if let Some(ref url) = page.artwork_url {
                        self.ensure_high_res_artwork(url);
                        if kind.eq_ignore_ascii_case("Artist") {
                            let wide = artist_hero_banner_url(url, self.window_size.width);
                            self.ensure_high_res_artwork(&wide);
                        }
                    }
                    let header_off = if self.is_compact_layout() {
                        (self.window_size.height * 0.50).max(260.0) + 78.0
                    } else {
                        120.0
                    };
                    let vis = collection_visible_track_range(
                        self.page_scroll_y,
                        self.window_size.height,
                        header_off,
                        page.tracks.len(),
                    );
                    for t in page.tracks.get(vis).unwrap_or(&[]) {
                        if let Some(ref url) = t.artwork_url {
                            self.ensure_artwork_priority(url);
                        }
                    }
                    for al in page.albums.iter().take(8) {
                        if let Some(ref url) = al.artwork_url {
                            self.ensure_artwork_priority(url);
                        }
                    }
                    for sh in page.shelves.iter().take(2) {
                        for item in sh.items.iter().take(8) {
                            let url = match item {
                                CatalogShelfItem::Track(tr) => tr.artwork_url.as_deref(),
                                CatalogShelfItem::Catalog(cat) => cat.artwork_url.as_deref(),
                            };
                            if let Some(u) = url {
                                self.ensure_artwork_priority(u);
                            }
                        }
                    }
                }
            }
            Route::PlaylistDetail(name) => {
                let (cover_url, track_urls) = {
                    let snap = self.library.snapshot();
                    if let Some(pl) = snap.playlists.iter().find(|p| p.name == name) {
                        let header_off = if self.is_compact_layout() {
                            (self.window_size.height * 0.50).max(260.0) + 78.0
                        } else {
                            120.0
                        };
                        let vis = collection_visible_track_range(
                            self.page_scroll_y,
                            self.window_size.height,
                            header_off,
                            pl.tracks.len(),
                        );
                        (
                            pl.sidebar_artwork().map(ToString::to_string),
                            pl.tracks
                                .get(vis)
                                .unwrap_or(&[])
                                .iter()
                                .filter_map(|t| t.artwork_url.clone())
                                .collect::<Vec<_>>(),
                        )
                    } else {
                        (None, Vec::new())
                    }
                };
                if let Some(u) = cover_url {
                    self.ensure_high_res_artwork(&u);
                }
                for u in track_urls {
                    self.ensure_artwork_priority(&u);
                }
            }
            Route::Library(tab) => {
                let tracks = self.library_tab_tracks_for_artwork(&tab);
                let vis = library_visible_track_range(
                    self.page_scroll_y,
                    self.window_size.height,
                    tracks.len(),
                );
                let urls: Vec<String> = tracks
                    .get(vis)
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(|t| t.artwork_url.clone())
                    .collect();
                for u in urls {
                    self.ensure_artwork_priority(&u);
                }
            }
            Route::LibraryRoot | Route::LibraryCategory(_) => {
                self.preload_speed_dial_artworks();
                let urls: Vec<String> = {
                    let snap = self.library.snapshot();
                    snap.liked
                        .iter()
                        .take(12)
                        .filter_map(|t| t.artwork_url.clone())
                        .chain(
                            snap.saved_collections
                                .iter()
                                .take(12)
                                .filter_map(|c| c.artwork_url.clone()),
                        )
                        .collect()
                };
                for u in urls {
                    self.ensure_artwork_priority(&u);
                }
            }
            Route::Profile => {
                if let Some(url) = self
                    .account_profile
                    .as_ref()
                    .and_then(|p| p.photo_url.clone())
                {
                    self.ensure_high_res_artwork(&url);
                }
            }
            Route::Search => {
                let res = self.search_results.clone();
                for t in res.tracks.iter().take(30) {
                    if let Some(ref u) = t.artwork_url {
                        self.ensure_artwork_priority(u);
                    }
                }
                for c in res
                    .albums
                    .iter()
                    .chain(res.artists.iter())
                    .chain(res.playlists.iter())
                    .take(30)
                {
                    if let Some(ref u) = c.artwork_url {
                        self.ensure_artwork_priority(u);
                    }
                }
            }
            Route::Recap => {
                self.preload_recap_artworks();
            }
            _ => {}
        }
    }

    pub(crate) fn rebuild_speed_dial_cells(&mut self) {
        let snap = self.library.snapshot();
        let most_played = snap.most_played(60, None);
        self.speed_dial_cells = build_speed_dial_items_seeded(
            &self.home_feed,
            &snap.pinned,
            &snap.liked,
            &snap.history,
            &most_played,
            self.speed_dial_seed,
        );
    }

    pub fn preload_speed_dial_artworks(&mut self) {
        let mut urls: Vec<String> = Vec::new();
        {
            let snap = self.library.snapshot();
            if !self.speed_dial_cells.is_empty() {
                for cell in &self.speed_dial_cells {
                    if let Some(ref url) = cell.artwork_url {
                        urls.push(url.clone());
                    }
                }
            } else {
                let most_played = snap.most_played(60, None);
                for cell in build_speed_dial_items_seeded(
                    &self.home_feed,
                    &snap.pinned,
                    &snap.liked,
                    &snap.history,
                    &most_played,
                    self.speed_dial_seed,
                ) {
                    if let Some(url) = cell.artwork_url {
                        urls.push(url);
                    }
                }
            }
            for pl in snap.playlists.iter().take(12) {
                if let Some(url) = pl.sidebar_artwork() {
                    urls.push(url.to_string());
                }
            }
        }
        for url in urls {
            self.ensure_artwork_priority(&url);
        }
    }

    pub fn artwork_handle(&self, url: Option<&str>) -> Option<ImageHandle> {
        let trimmed = url.map(str::trim).filter(|u| !u.is_empty())?;
        self.artwork_cache
            .get(trimmed)
            .or_else(|| {
                let sanitized = rl_store::prefs::sanitize_migrated_url(trimmed);
                self.artwork_cache.get(&sanitized)
            })
            .map(|c| c.handle.clone())
    }

    pub fn refresh_current_blur_from_rgba(
        &mut self,
        url: &str,
        rgba: &[u8],
        width: u32,
        height: u32,
    ) {
        let trimmed = url.trim();
        if trimmed.is_empty() || rgba.is_empty() || width == 0 || height == 0 {
            return;
        }
        let blurred_rgba = crate::theme::blur_rgba_box3(rgba, width, height, 96, 96, 12);
        let reveal_blur_rgba = crate::theme::blur_rgba_box3(rgba, width, height, 160, 160, 22);
        self.current_blur_url = Some(trimmed.to_string());
        self.current_queue_blur_handle = Some(ImageHandle::from_rgba(96, 96, blurred_rgba));
        self.current_reveal_blur_handle = Some(ImageHandle::from_rgba(160, 160, reveal_blur_rgba));
    }

    pub fn current_queue_blur_handle(&self) -> Option<ImageHandle> {
        let cur_url = self
            .current_track
            .as_ref()
            .and_then(|t| t.artwork_url.as_deref())
            .map(str::trim)
            .filter(|u| !u.is_empty())?;
        if self.current_blur_url.as_deref() == Some(cur_url) {
            self.current_queue_blur_handle.clone()
        } else {
            // Never return an unblurred raw cover here; hold the previous smooth blurred
            // backdrop until the next track's blur completes to prevent sharp-cover glitches.
            self.current_queue_blur_handle.clone()
        }
    }

    pub fn current_artwork_blurred_handle(&self) -> Option<ImageHandle> {
        let cur_url = self
            .current_track
            .as_ref()
            .and_then(|t| t.artwork_url.as_deref())?;
        if self.current_blur_url.as_deref() == Some(cur_url) {
            self.current_reveal_blur_handle.clone()
        } else {
            None
        }
    }

    pub fn current_visible_artwork_handle(&self) -> Option<ImageHandle> {
        if self.video_mode
            && let Some(ref mv) = self.mv_frame
        {
            return Some(mv.clone());
        }
        if self.animated_artwork
            && !self.video_mode
            && let Some(anim) = self
                .animated_cover_handle
                .as_ref()
                .or(self.animated_cover_portrait_handle.as_ref())
        {
            return Some(anim.clone());
        }
        self.artwork_handle(
            self.current_track
                .as_ref()
                .and_then(|t| t.artwork_url.as_deref()),
        )
    }

    pub fn begin_artwork_track_crossfade(&mut self, next_track_id: &str) {
        if self.current_track.as_ref().map(|t| t.id.as_str()) != Some(next_track_id)
            && let Some(prev) = self.current_visible_artwork_handle()
        {
            self.outgoing_artwork_handle = Some(prev);
            self.outgoing_artwork_blur_handle = self.current_artwork_blurred_handle();
            self.outgoing_artwork_alpha = 1.0;
            self.outgoing_artwork_wait_secs = 0.0;
            self.outgoing_artwork_track_id = Some(next_track_id.to_string());
        }
        self.artwork_reveal = 0.0;
        self.artwork_hover_idle_secs = 0.0;
        self.version_pill_alpha = 1.0;
    }

    fn snap_browse_header_queue_inset(&mut self) {
        if self.overlay == Overlay::None && self.global_queue_open && self.header_slide_anim < 0.05
        {
            let q_panel_w = self.queue_panel_width.clamp(260.0, 368.0);
            self.header_right_queue_tween = TweenFloat::settled(q_panel_w);
            self.header_right_queue_inset = q_panel_w;
        }
    }

    fn render_and_present_win_pip(&mut self) {
        if !self.pip_native_open || !self.runtime.has_win_pip() {
            return;
        }
        let scale = self.runtime.win_pip_scale();
        let w_dip = self
            .pip_window_size
            .width
            .max(rl_store::prefs::PIP_MIN_WIDTH);
        let h_dip = self
            .pip_window_size
            .height
            .max(rl_store::prefs::PIP_MIN_HEIGHT);
        let (key, is_animating) = crate::app::views_player::compute_native_pip_render_key(
            self,
            w_dip,
            h_dip,
            scale,
            self.pip_native_cam_y,
        );
        self.pip_native_animating = is_animating;
        if cfg!(target_os = "linux") && self.pip_native_last_render_key == Some(key) {
            return;
        }
        self.pip_native_last_render_key = Some(key);
        let mut cam = self.pip_native_cam_y;
        let (w_px, h_px, rgba, hits) = crate::app::views_player::render_floating_lyrics_rgba(
            self, w_dip, h_dip, scale, &mut cam,
        );
        self.pip_native_cam_y = cam;
        self.pip_native_hits = hits;
        self.runtime.present_win_pip(w_px, h_px, rgba);
    }

    fn open_pip_window_task(&mut self) -> Task<Message> {
        #[cfg(target_os = "android")]
        {
            Task::none()
        }
        #[cfg(not(target_os = "android"))]
        {
            if self.pip_window_id.is_some()
                || self.pip_native_open
                || !self.pip_lyrics_enabled
                || self.pip_minimized
                || self.current_track.is_none()
            {
                return Task::none();
            }
            let w = self
                .pip_window_size
                .width
                .max(rl_store::prefs::PIP_MIN_WIDTH);
            let h = self
                .pip_window_size
                .height
                .max(rl_store::prefs::PIP_MIN_HEIGHT);
            let sanitized_pos = self
                .pip_window_pos
                .filter(|pt| pt.x > -4000.0 && pt.y > -4000.0);

            if self.runtime.has_win_pip() {
                self.pip_native_open = true;
                self.pip_hovered = false;
                self.pip_hover_alpha = 0.0;
                self.pip_backdrop_light = false;
                self.pip_dark_ink_blend = 0.0;
                self.pip_manual_browse = false;
                self.pip_manual_offset = 0.0;
                self.pip_manual_last_scroll = None;
                self.pip_native_cam_y = None;
                self.pip_native_drag = None;
                self.pip_native_last_render_key = None;
                self.pip_native_animating = true;
                self.runtime.show_win_pip(
                    sanitized_pos.map(|pt| pt.x.round() as i32),
                    sanitized_pos.map(|pt| pt.y.round() as i32),
                    w,
                    h,
                );
                self.render_and_present_win_pip();
                return Task::none();
            }

            let default_pos_fn = |win: iced::Size, mon: iced::Size| -> iced::Point {
                iced::Point::new(
                    ((mon.width - win.width) * 0.5).max(0.0),
                    (mon.height - win.height - 30.0).max(0.0),
                )
            };
            let position = match sanitized_pos {
                Some(pt) => window::Position::Specific(pt),
                None => window::Position::SpecificWith(default_pos_fn),
            };
            let (pip_id, open_task) = window::open(window::Settings {
                size: iced::Size::new(w, h),
                min_size: Some(iced::Size::new(
                    rl_store::prefs::PIP_MIN_WIDTH,
                    rl_store::prefs::PIP_MIN_HEIGHT,
                )),
                position,
                decorations: false,
                transparent: true,
                resizable: true,
                level: window::Level::AlwaysOnTop,
                icon: crate::icon::window_icon(),
                exit_on_close_request: false,
                ..window::Settings::default()
            });
            self.pip_window_id = Some(pip_id);
            self.pip_hovered = false;
            self.pip_hover_alpha = 0.0;
            self.pip_backdrop_light = false;
            self.pip_dark_ink_blend = 0.0;
            self.pip_x11_window_id = None;
            self.pip_last_linux_backdrop_poll = None;
            self.pip_last_linux_topmost_reassert = None;
            self.pip_manual_browse = false;
            self.pip_manual_offset = 0.0;
            self.pip_manual_last_scroll = None;
            #[cfg(target_os = "linux")]
            {
                open_task.then(move |id| {
                    let set_top = window::set_level(id, window::Level::AlwaysOnTop);
                    let grab_xid = window::run(id, |win| {
                        let xid = win.window_handle().ok().and_then(|h| {
                            use iced::window::raw_window_handle::RawWindowHandle;
                            match h.as_raw() {
                                RawWindowHandle::Xlib(x) => Some(x.window as u32),
                                RawWindowHandle::Xcb(x) => Some(x.window.get()),
                                _ => None,
                            }
                        });
                        Message::LinuxPipWindowHandle(xid)
                    });
                    Task::batch([set_top, grab_xid])
                })
            }
            #[cfg(not(target_os = "linux"))]
            {
                open_task.discard()
            }
        }
    }

    fn close_pip_window_task(&mut self) -> Task<Message> {
        self.pip_hovered = false;
        self.pip_hover_alpha = 0.0;
        self.pip_backdrop_light = false;
        self.pip_dark_ink_blend = 0.0;
        self.pip_x11_window_id = None;
        self.pip_last_linux_backdrop_poll = None;
        self.pip_last_linux_topmost_reassert = None;
        if self.pip_geom_dirty_at.take().is_some() {
            let _ = self.prefs.flush();
        }
        self.pip_native_drag = None;
        self.pip_native_last_render_key = None;
        self.pip_native_animating = false;
        if self.pip_native_open {
            self.pip_native_open = false;
            self.runtime.hide_win_pip();
        }
        #[cfg(target_os = "linux")]
        if !self.main_window_minimized {
            iced_wgpu::window::compositor::set_suppress_present(false);
        }
        if let Some(pip_id) = self.pip_window_id.take() {
            window::close(pip_id)
        } else {
            Task::none()
        }
    }

    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    fn linux_pip_window_rect_px(&self) -> (i32, i32, i32, i32) {
        let (x, y) = self
            .pip_window_pos
            .map_or((100, 100), |p| (p.x.round() as i32, p.y.round() as i32));
        let w = self.pip_window_size.width.round() as i32;
        let h = self.pip_window_size.height.round() as i32;
        (x, y, w, h)
    }

    pub fn target_mv_aspect_ratio(&self) -> f32 {
        if self.video_mode && self.mv_frame.is_some() {
            (self.mv_natural_dims.0 as f32 / self.mv_natural_dims.1.max(1) as f32).clamp(0.56, 2.4)
        } else {
            1.0
        }
    }

    pub fn artwork_reveal_curves(progress: f32) -> (f32, f32) {
        let p = progress.clamp(0.0, 1.0);
        let blur_t = (p / 0.60).clamp(0.0, 1.0);
        let blur_blend = (1.0 - (std::f32::consts::PI * blur_t).cos()) * 0.5;
        let fade_t = ((p - 0.15) / 0.85).clamp(0.0, 1.0);
        let fade_out = if fade_t < 0.5 {
            4.0 * fade_t.powi(3)
        } else {
            1.0 - (-2.0 * fade_t + 2.0).powi(3) / 2.0
        };
        (blur_blend, fade_out)
    }

    fn handle_home_button_press(&mut self) -> Task<Message> {
        if self.route != Route::Home || self.overlay != Overlay::None {
            self.home_scroll_to_top = None;
            self.switch_root_tab(Route::Home);
            return Task::none();
        }
        if self.home_scroll_to_top.is_some() {
            return Task::none();
        }
        if self.page_scroll_y > 8.0 {
            let start_y = self.page_scroll_y;
            self.home_scroll_to_top = Some((start_y, 0.0, start_y));
            return Task::none();
        }
        self.speed_dial_refresh_pending = true;
        let chip = self.active_home_chip.clone();
        self.dispatch_home_load(chip);
        Task::none()
    }

    pub fn has_compact_settings_header(&self) -> bool {
        self.compact_settings_header_meta().is_some()
    }

    pub fn compact_settings_header_meta(&self) -> Option<(&'static str, &'static str)> {
        match self.route {
            Route::SettingsMenu => Some(("Settings", "Make Record Labs look and play your way")),
            Route::Settings(sec) => Some((sec.title(), sec.subtitle())),
            Route::ProfileIntegrations => {
                Some(("Integrations", "Connect Record Labs with external services"))
            }
            Route::DiscordIntegration => Some(("Discord Integration", "Rich Presence & OAuth2")),
            Route::LastFmIntegration => Some(("Last.fm Integration", "Scrobble listening history")),
            Route::RecognitionHistory => Some((
                "Recognition History",
                "Songs identified by microphone or system audio",
            )),
            Route::Recap => Some(("Music Recap", "Your listening highlights & stats")),
            Route::ListenTogetherSettings => Some((
                "Listen Together Settings",
                "Server endpoint, room mode, and moderation",
            )),
            Route::CarIntegration => Some((
                if cfg!(target_os = "ios") {
                    "Apple CarPlay"
                } else {
                    "Android Auto"
                },
                "In-car library browsing & playback settings",
            )),
            _ => None,
        }
    }

    pub(crate) fn compact_header_hide_target(&self) -> f32 {
        let on_library_subpage = matches!(
            self.route,
            Route::Library(_) | Route::LibraryCategory(_) | Route::PlaylistDetail(_)
        );
        if self.is_compact_layout()
            && self.overlay == Overlay::None
            && self.compact_dock_collapsed
            && self.compact_past_header
            && !self.search_dropdown_open
            && !self.pending_search_focus
            && !on_library_subpage
            && !self.is_typing_in_input()
        {
            1.0
        } else {
            0.0
        }
    }

    pub(crate) fn compact_dock_collapse_target(&self) -> f32 {
        if self.is_compact_layout() && self.compact_dock_collapsed && self.current_track.is_some() {
            1.0
        } else {
            0.0
        }
    }

    fn bump_route_scroll_ids(&mut self) {
        self.previous_route_scroll_id = self.current_route_scroll_id;
        let next_tok = super::views_browse::next_route_scroll_token();
        self.route_scroll_seq = next_tok;
        self.current_route_scroll_id = next_tok;
        self.compact_dock_collapsed = false;
        self.compact_past_header = false;
        self.compact_header_hide_anim = 0.0;
        self.compact_header_hide_vel = 0.0;
        self.compact_dock_collapse_anim = 0.0;
        self.compact_dock_collapse_vel = 0.0;
    }

    fn current_live_page_scroll_y(&self) -> f32 {
        super::views_browse::live_page_scroll_y(self.current_route_scroll_id, self.page_scroll_y)
            .max(0.0)
    }

    fn arm_page_scroll_restore(&mut self, target_y: f32) -> Task<Message> {
        let y = target_y.max(0.0);
        self.page_scroll_y = y;
        let (safe_top, _, _, _) = self.safe_bar_insets();
        self.compact_past_header = y > (72.0 + safe_top);
        self.compact_dock_collapsed = false;
        self.compact_header_hide_anim = 0.0;
        self.compact_header_hide_vel = 0.0;
        self.compact_dock_collapse_anim = 0.0;
        self.compact_dock_collapse_vel = 0.0;
        super::views_browse::set_live_page_scroll_y(self.current_route_scroll_id, y);
        if y > 0.5 {
            self.pending_page_scroll_restore = Some((self.current_route_scroll_id, y, 8));
            iced::widget::operation::scroll_to(
                super::views_browse::home_scroll_id(),
                iced::widget::scrollable::AbsoluteOffset { x: 0.0, y },
            )
        } else {
            self.pending_page_scroll_restore = None;
            Task::none()
        }
    }

    fn begin_page_transition(&mut self, kind: PageTransitionKind, prev_route: Route) {
        self.previous_page_scroll_y = self.current_live_page_scroll_y();
        self.previous_route = Some(prev_route);
        self.page_transition = kind;
        self.page_anim = 0.0;
        self.page_transition_id = self.page_transition_id.wrapping_add(1);
        self.page_transition_started_at = Some(Instant::now());
    }

    fn navigate_back_to_parent(&mut self, parent: Route) {
        self.home_scroll_to_top = None;
        let prev = self.route.clone();
        let exiting_scroll_y = self.current_live_page_scroll_y();
        self.page_zoom_origin = None;
        self.begin_page_transition(PageTransitionKind::Pop, prev);
        self.forward_stack.push(self.route.clone());
        self.forward_scroll_stack.push(exiting_scroll_y);
        let saved_y = if self.back_stack.last() == Some(&parent) {
            self.back_stack.pop();
            self.back_scroll_stack.pop().unwrap_or(0.0)
        } else {
            0.0
        };
        self.route = parent.clone();
        self.bump_route_scroll_ids();
        let _ = self.arm_page_scroll_restore(saved_y);
        self.pull_refresh_offset = 0.0;
        self.pull_refresh_releasing = false;
        self.after_route_changed(&parent);
    }

    pub fn switch_root_tab(&mut self, next: Route) {
        self.home_scroll_to_top = None;
        if self.route != next {
            let prev = self.route.clone();
            let prev_scroll_y = self.current_live_page_scroll_y();
            self.page_zoom_origin = None;
            self.begin_page_transition(PageTransitionKind::Fade, prev);
            self.back_stack.push(self.route.clone());
            self.back_scroll_stack.push(prev_scroll_y);
            if self.back_stack.len() > 40 {
                self.back_stack.remove(0);
                if !self.back_scroll_stack.is_empty() {
                    self.back_scroll_stack.remove(0);
                }
            }
            self.forward_stack.clear();
            self.forward_scroll_stack.clear();
            self.route = next.clone();
            self.bump_route_scroll_ids();
            let _ = self.arm_page_scroll_restore(0.0);
            self.pull_refresh_offset = 0.0;
            self.pull_refresh_releasing = false;
            self.artwork_retries
                .retain(|_, (attempts, _)| *attempts < 6);
        }
        self.after_route_changed(&next);
    }

    pub fn navigate_to(&mut self, next: Route) {
        self.home_scroll_to_top = None;
        if self.route != next {
            let prev = self.route.clone();
            let prev_scroll_y = self.current_live_page_scroll_y();
            self.page_zoom_origin = if let Route::Catalog { browse_id, .. } = &next {
                super::views_browse::flight_rect_for(&format!("src:{browse_id}"))
            } else {
                None
            };
            let kind = if self.route.is_root_tab() && next.is_root_tab() {
                PageTransitionKind::Fade
            } else if !cfg!(target_os = "android") && matches!(next, Route::Catalog { .. }) {
                PageTransitionKind::ZoomOpen
            } else {
                PageTransitionKind::Push
            };
            self.begin_page_transition(kind, prev);
            self.back_stack.push(self.route.clone());
            self.back_scroll_stack.push(prev_scroll_y);
            if self.back_stack.len() > 40 {
                self.back_stack.remove(0);
                if !self.back_scroll_stack.is_empty() {
                    self.back_scroll_stack.remove(0);
                }
            }
            self.forward_stack.clear();
            self.forward_scroll_stack.clear();
            self.route = next.clone();
            self.bump_route_scroll_ids();
            let _ = self.arm_page_scroll_restore(0.0);
            self.pull_refresh_offset = 0.0;
            self.pull_refresh_releasing = false;
            self.artwork_retries
                .retain(|_, (attempts, _)| *attempts < 6);
        }
        self.after_route_changed(&next);
    }

    fn after_route_changed(&mut self, next: &Route) {
        if !matches!(next, Route::Catalog { .. }) {
            self.trim_artwork_cache();
        }
        self.search_dropdown_open = false;
        if self.overlay != Overlay::None {
            self.closing_overlay = Some(self.overlay);
            self.overlay = Overlay::None;
            self.overlay_drag_y = 0.0;
            self.overlay_dragging = false;
            self.overlay_drag_vel = 0.0;
            self.overlay_drag_last_at = None;
            self.overlay_drag_start_y = None;
            self.overlay_drag_from_pill = false;
            self.overlay_drag_max_y = 0.0;
            self.player_header_visible = false;
            self.snap_browse_header_queue_inset();
        }
        if let Route::Catalog {
            browse_id,
            kind,
            params,
            ..
        } = next
        {
            let key = catalog_cache_key(browse_id, params.as_deref());
            let should_load = match self.catalog_pages.get(&key) {
                None => true,
                Some(existing) => {
                    kind.eq_ignore_ascii_case("Playlist") && existing.tracks.is_empty()
                }
            };
            if should_load {
                self.catalog_loading = Some(key.clone());
                self.runtime.send(RuntimeCmd::LoadCatalog {
                    browse_id: browse_id.clone(),
                    kind: kind.clone(),
                    params: params.clone(),
                    cache_key: key,
                });
            }
        }
        if *next == Route::Settings(SettingsSection::Storage) {
            self.storage_sizes = None;
            self.runtime.send(RuntimeCmd::ComputeStorageSizes);
        }
        match next {
            Route::LibraryRoot => {
                self.maybe_refresh_library(false);
                self.request_library_audio_lists();
            }
            Route::LibraryCategory(_) => {
                self.maybe_refresh_library(false);
            }
            Route::Library(LibraryTab::Downloaded | LibraryTab::Cached) => {
                self.request_library_audio_lists();
            }
            Route::Library(LibraryTab::Local) if self.local_tracks.is_empty() => {
                self.runtime
                    .send(RuntimeCmd::ScanLocalMusic { extra_folder: None });
            }
            Route::Profile if self.account_signed_in => {
                if let Some(url) = self
                    .account_profile
                    .as_ref()
                    .and_then(|p| p.photo_url.clone())
                {
                    self.ensure_artwork_priority(&url);
                } else {
                    self.runtime.send(RuntimeCmd::ValidateAccount);
                }
            }
            _ => {}
        }
        self.ensure_visible_route_artworks();
        self.sync_library_search_page();
    }

    pub fn all_known_tracks_for_audio_lists(&self) -> Vec<Track> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut push_unique = |t: &Track| {
            if seen.insert(t.id.clone()) {
                out.push(t.clone());
            }
        };
        if let Some(ref cur) = self.current_track {
            push_unique(cur);
        }
        for t in &self.queue {
            push_unique(t);
        }
        let snap = self.library.snapshot();
        for t in &snap.liked {
            push_unique(t);
        }
        for t in &snap.history {
            push_unique(t);
        }
        for pl in &snap.playlists {
            for t in &pl.tracks {
                push_unique(t);
            }
        }
        for page in self.catalog_pages.values() {
            for t in &page.tracks {
                push_unique(t);
            }
        }
        for t in &self.search_results.tracks {
            push_unique(t);
        }
        out
    }

    pub fn request_library_audio_lists(&self) {
        self.runtime.send(RuntimeCmd::RefreshLibraryAudioLists {
            known_tracks: self.all_known_tracks_for_audio_lists(),
        });
    }

    pub fn maybe_refresh_library(&mut self, force: bool) {
        if !self.account_signed_in && self.prefs.google_session().is_none() {
            return;
        }
        if !force
            && (self.library_sync_in_flight
                || self
                    .last_library_refresh_at
                    .is_some_and(|t| t.elapsed() < Duration::from_secs(60)))
        {
            return;
        }
        self.last_library_refresh_at = Some(Instant::now());
        self.library_sync_in_flight = true;
        self.runtime.send(RuntimeCmd::SyncAccountLibrary);
        let candidates: Vec<(String, String)> = self
            .library
            .snapshot()
            .playlists
            .iter()
            .filter(|p| !p.is_liked_music())
            .filter_map(|p| Some((p.name.clone(), p.browse_id.clone()?)))
            .collect();
        if !candidates.is_empty() {
            self.runtime
                .send(RuntimeCmd::VerifyAccountPlaylists { candidates });
        }
        let local_only = self.library.local_only_playlists();
        if !local_only.is_empty() {
            self.runtime.send(RuntimeCmd::UploadLocalPlaylists {
                playlists: local_only,
            });
        }
    }

    pub fn sorted_playlists(&self) -> Vec<WindowsPlaylist> {
        let mut lists = self.library.snapshot().playlists.clone();
        lists.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| {
                    if self.playlist_sort_recent {
                        b.linked_at_ms.cmp(&a.linked_at_ms)
                    } else {
                        std::cmp::Ordering::Equal
                    }
                })
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        lists
    }

    pub(crate) fn finish_queue_swipe(&mut self, idx: usize, dx: f32) {
        self.queue_swipe_row = None;
        if dx.abs() >= 96.0
            && idx != self.queue_index
            && idx < self.queue.len()
            && self.queue.len() > 1
        {
            self.queue.remove(idx);
            if idx < self.queue_index {
                self.queue_index = self.queue_index.saturating_sub(1);
            } else if self.queue_index >= self.queue.len() {
                self.queue_index = self.queue.len() - 1;
            }
            if let Some(tail) = self.manual_queue_tail_index
                && idx <= tail
            {
                let next_tail = tail.saturating_sub(1);
                self.manual_queue_tail_index = if next_tail > self.queue_index {
                    Some(next_tail)
                } else {
                    None
                };
            }
            self.clear_prefetched_next();
        }
    }

    pub(crate) fn lyrics_rows_cache_key(&self) -> LyricsRowsCacheKey {
        let trans_slice = if !self.shown_translated_lines.is_empty() {
            &self.shown_translated_lines
        } else {
            &self.lyrics_translated_lines
        };
        let show_trans = !trans_slice.is_empty()
            && (self.lyrics_translate_anim.expand > 0.001
                || self.lyrics_translate_anim.alpha > 0.001
                || self.lyrics_translate_enabled);
        LyricsRowsCacheKey {
            rich_ptr: self.rich_lyrics.as_ptr() as usize,
            rich_len: self.rich_lyrics.len(),
            plain_ptr: self.plain_lyrics.as_ptr() as usize,
            plain_len: self.plain_lyrics.len(),
            roman_ptr: self.romanized_lines.as_ptr() as usize,
            roman_len: self.romanized_lines.len(),
            trans_ptr: trans_slice.as_ptr() as usize,
            trans_len: trans_slice.len(),
            show_trans,
            romanize_enabled: self.romanize_enabled,
        }
    }

    pub(crate) fn refresh_lyrics_rows_cache(&mut self) {
        let key = self.lyrics_rows_cache_key();
        if self.cached_lyrics_key != key {
            self.cached_lyrics_key = key;
            self.cached_lyrics_rows = Arc::new(build_lyrics_rows_uncached(self));
        }
    }

    pub(crate) fn lyrics_rows_cached(&self) -> Arc<Vec<DisplayLyricRow>> {
        if self.cached_lyrics_key == self.lyrics_rows_cache_key() {
            Arc::clone(&self.cached_lyrics_rows)
        } else {
            Arc::new(build_lyrics_rows_uncached(self))
        }
    }

    pub(crate) fn maybe_trim_process_memory(&mut self) {
        if self.last_ws_trim_at.elapsed() >= Duration::from_secs(20) {
            self.last_ws_trim_at = Instant::now();
            self.last_mem_trim_at = Instant::now();
            rl_platform::trim_process_working_set();
        } else if self.last_mem_trim_at.elapsed() >= Duration::from_secs(3) {
            self.last_mem_trim_at = Instant::now();
            rl_platform::trim_process_memory();
        }
    }

    pub(crate) fn has_active_mini_player_marquee(&self) -> bool {
        if !self.playback.is_playing || self.overlay != Overlay::None {
            return false;
        }
        self.current_track
            .as_ref()
            .is_some_and(|tr| tr.title.chars().count() > 24 || tr.artist.chars().count() > 28)
    }

    pub(crate) fn ensure_animated_artwork_running(&mut self, immediate: bool) {
        let visual_blocked = if immediate {
            self.main_window_minimized
        } else {
            self.main_window_minimized
                || (self.pause_visuals_in_background && !self.main_window_focused)
        };
        if visual_blocked
            || !self.animated_artwork
            || self.video_mode
            || !matches!(self.overlay, Overlay::Player | Overlay::Lyrics)
        {
            return;
        }
        let Some(cur) = self.current_track.clone() else {
            return;
        };
        let stream_matches = self
            .animated_stream_url
            .as_ref()
            .is_some_and(|(tid, _)| tid == &cur.id);
        if !stream_matches {
            if self.animated_fetch_dispatched_id.as_deref() != Some(cur.id.as_str()) {
                self.animated_fetch_dispatched_id = Some(cur.id.clone());
                let cur_gen = self.runtime.current_play_generation();
                self.runtime.send(RuntimeCmd::FetchAnimatedArtwork {
                    track: Box::new(cur),
                    generation: Some(cur_gen),
                });
            }
            return;
        }
        let Some((ref tid, ref url)) = self.animated_stream_url else {
            return;
        };
        if self.runtime.has_active_animated_decoder_for(tid) {
            return;
        }
        if !immediate
            && self
                .last_track_switch_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(180))
        {
            return;
        }
        if immediate
            || self
                .last_animated_restart_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(500))
        {
            self.last_animated_restart_at = Some(Instant::now());
            self.runtime.start_animated_decoder(tid, url);
        }
    }

    pub(crate) fn has_pip_open(&self) -> bool {
        self.pip_native_open || self.pip_window_id.is_some()
    }

    #[cfg_attr(target_os = "android", allow(dead_code))]
    pub(crate) fn needs_pip_high_fps(&self) -> bool {
        self.has_pip_open()
            && ((self.playback.is_playing && !self.playback_loading) || self.pip_manual_browse)
    }

    pub(crate) fn has_word_sync_lyrics(&self) -> bool {
        self.rich_lyrics.iter().any(|line| !line.words.is_empty())
    }

    pub(crate) fn has_active_word_sync_animation(&self) -> bool {
        if !self.has_word_sync_lyrics() {
            return false;
        }
        let pos_ms = self
            .effective_position_ms()
            .saturating_add(self.current_lyrics_offset_ms());
        self.rich_lyrics.iter().any(|line| {
            if line.words.is_empty() {
                return false;
            }
            let end_ms = line
                .end_ms
                .or_else(|| line.words.last().map(|w| w.end_ms))
                .unwrap_or(line.start_ms);
            pos_ms >= line.start_ms.saturating_sub(350) && pos_ms <= end_ms.saturating_add(750)
        })
    }

    pub(crate) fn needs_interactive_120hz_tick(&self) -> bool {
        if self.main_window_minimized {
            return false;
        }
        if cfg!(target_os = "linux")
            && !self.main_window_focused
            && (self.pause_visuals_in_background || self.has_pip_open())
        {
            return false;
        }
        let play_bounce_active = self.play_bounce.pressed
            || self.play_bounce.pulse_timer > 0.001
            || (self.play_bounce.scale - 1.0).abs() > 0.002
            || self.play_bounce.vel.abs() > 0.01;
        let sub_2k_interaction = (self.window_size.width * self.window_size.height) < 1_800_000.0
            && self
                .interaction_high_fps_until
                .is_some_and(|until| Instant::now() < until);
        sub_2k_interaction
            || self.overlay_dragging
            || self.closing_overlay.is_some()
            || self.overlay_swap_from.is_some()
            || (self.overlay != Overlay::None && self.overlay_anim < 0.999)
            || (self.overlay == Overlay::None && self.overlay_anim > 0.001)
            || (self.overlay != Overlay::None
                && (self.overlay_drag_y > 0.01 || self.overlay_drag_vel.abs() > 0.5))
            || (self.global_queue_anim > 0.001 && self.global_queue_anim < 0.999)
            || (self.player_queue_anim > 0.001 && self.player_queue_anim < 0.999)
            || self.queue_drag.is_some()
            || self.queue_swipe_row.is_some()
            || !self.queue_row_offsets.is_empty()
            || self.pull_refresh_offset > 0.1
            || self.pull_refresh_releasing
            || self.home_scroll_to_top.is_some()
            || self.dock_pill_dragging
            || self.dock_pill_held > 0.001
            || self.dock_pill_held_vel.abs() > 0.01
            || self.dock_pill_vel.abs() > 0.01
            || (self.compact_header_hide_anim - self.compact_header_hide_target()).abs() > 0.002
            || self.compact_header_hide_vel.abs() > 0.01
            || (self.compact_dock_collapse_anim - self.compact_dock_collapse_target()).abs() > 0.002
            || self.compact_dock_collapse_vel.abs() > 0.01
            || (self.active_modal.is_some() && self.modal_anim < 0.999)
            || self.menu_closing
            || play_bounce_active
            || self.header_slide_tween.is_animating()
            || self.header_start_pad_tween.is_animating()
            || self.header_left_queue_tween.is_animating()
            || self.header_right_queue_tween.is_animating()
            || (self.mini_player_pill_anim - if self.mini_player_pill { 1.0 } else { 0.0 }).abs()
                > 0.001
            || (self.mini_player_minimalist_anim
                - if self.mini_player_minimalist {
                    1.0
                } else {
                    0.0
                })
            .abs()
                > 0.001
            || (self.flat_theme_anim - if self.flat_theme { 1.0 } else { 0.0 }).abs() > 0.001
            || (self.browse_queue_flat_anim
                - if self.is_browse_queue_flat() {
                    1.0
                } else {
                    0.0
                })
            .abs()
                > 0.001
    }

    pub(crate) fn needs_slow_ambient_fps_tick(&self) -> bool {
        if self.main_window_minimized || self.needs_high_fps_tick() || self.needs_ambient_fps_tick()
        {
            return false;
        }
        if cfg!(target_os = "linux")
            && !self.main_window_focused
            && (self.pause_visuals_in_background || self.has_pip_open())
        {
            return false;
        }
        self.overlay != Overlay::None
    }

    pub(crate) fn needs_medium_fps_tick(&self) -> bool {
        if cfg!(target_os = "linux")
            && !self.main_window_focused
            && (self.pause_visuals_in_background || self.has_pip_open())
        {
            return false;
        }
        !self.main_window_minimized
            && self.playback.is_playing
            && !self.needs_high_fps_tick()
            && !self.needs_ambient_fps_tick()
            && !self.needs_slow_ambient_fps_tick()
    }

    pub(crate) fn needs_ambient_fps_tick(&self) -> bool {
        if self.main_window_minimized || self.needs_high_fps_tick() {
            return false;
        }
        if cfg!(target_os = "linux")
            && !self.main_window_focused
            && (self.pause_visuals_in_background || self.has_pip_open())
        {
            return false;
        }
        let active_video = self.overlay != Overlay::None
            && self.video_mode
            && self.playback.is_playing
            && !self.playback_loading;
        let active_animated_art = self.animated_artwork
            && !self.video_mode
            && matches!(self.overlay, Overlay::Player | Overlay::Lyrics)
            && (self.animated_stream_url.is_some()
                || self.animated_cover_handle.is_some()
                || self.animated_cover_portrait_handle.is_some());
        active_video
            || active_animated_art
            || (self.route == Route::Search && self.search_loading)
            || self.status_toast.is_some()
            || self.page_refreshing()
            || self.pip_window_id.is_some()
    }

    pub(crate) fn has_upcoming_line_sync_transition(&self) -> bool {
        if self.has_word_sync_lyrics() {
            return false;
        }
        let pos_ms = self
            .effective_position_ms()
            .saturating_add(self.current_lyrics_offset_ms());
        let in_window = |start_ms: i64| {
            start_ms > 0
                && pos_ms >= start_ms.saturating_sub(350)
                && pos_ms <= start_ms.saturating_add(750)
        };
        if !self.rich_lyrics.is_empty() {
            self.rich_lyrics.iter().any(|line| in_window(line.start_ms))
        } else {
            self.plain_lyrics
                .iter()
                .any(|line| in_window(line.start_ms))
        }
    }

    pub(crate) fn needs_high_fps_tick(&self) -> bool {
        if self.main_window_minimized {
            return false;
        }
        if cfg!(target_os = "linux")
            && !self.main_window_focused
            && (self.pause_visuals_in_background || self.has_pip_open())
        {
            return false;
        }
        let compact = self.is_compact_layout();
        let lyrics_visible = self.overlay == Overlay::Lyrics
            || (self.overlay == Overlay::Player
                && compact
                && (!self.rich_lyrics.is_empty() || !self.plain_lyrics.is_empty()));
        let lyrics_needs_high_fps = lyrics_visible
            && (self.has_active_word_sync_animation()
                || self.has_upcoming_line_sync_transition()
                || !self.lyrics_motion.settled
                || self.lyrics_motion.is_animating
                || self.lyrics_motion.active_wait.is_some()
                || self.lyrics_manual_offset.abs() > 0.5);
        let active_lyrics =
            self.playback.is_playing && !self.playback_loading && lyrics_needs_high_fps;
        let active_pip = self.pip_window_id.is_some()
            && ((self.playback.is_playing && !self.playback_loading) || self.pip_manual_browse);
        let lyrics_trans_animating = (self.lyrics_translate_anim.visible
            && (self.lyrics_translate_anim.expand < 0.999
                || self.lyrics_translate_anim.alpha < 0.999))
            || (!self.lyrics_translate_anim.visible
                && (self.lyrics_translate_anim.expand > 0.001
                    || self.lyrics_translate_anim.alpha > 0.001));
        let corners_target = if self.player_queue_open
            || self.active_modal.is_some()
            || self.player_header_visible
            || self.search_dropdown_open
            || self.mv_fullscreen
            || self.player_corners_idle_secs < 3.0
        {
            1.0_f32
        } else {
            0.0_f32
        };
        let corners_animating = matches!(self.overlay, Overlay::Player | Overlay::Lyrics)
            && (self.player_corners_alpha - corners_target).abs() > 0.002;
        let lyrics_ctrl_target = if self.lyrics_controls_visible {
            1.0
        } else {
            0.0
        };
        let lyrics_ctrl_animating = self.overlay == Overlay::Lyrics
            && (self.lyrics_controls_anim - lyrics_ctrl_target).abs() > 0.002;
        let play_bounce_active = self.play_bounce.pressed
            || self.play_bounce.pulse_timer > 0.001
            || (self.play_bounce.scale - 1.0).abs() > 0.002
            || self.play_bounce.vel.abs() > 0.01;
        let has_anim_frame =
            self.animated_cover_handle.is_some() || self.animated_cover_portrait_handle.is_some();
        let artwork_reveal_target = if !self.animated_switching_off
            && ((self.animated_artwork && !self.video_mode && has_anim_frame)
                || (self.video_mode && self.mv_frame.is_some()))
        {
            1.0_f32
        } else {
            0.0_f32
        };
        let artwork_reveal_animating = self.animated_switching_off
            || (self.artwork_reveal - artwork_reveal_target).abs() > 0.002;

        self.interaction_high_fps_until
            .is_some_and(|until| Instant::now() < until)
            || active_lyrics
            || active_pip
            || self.recognizing_busy
            || self.connect_volume_dirty
            || self.playback_loading
            || self.closing_overlay.is_some()
            || (self.overlay != Overlay::None && self.overlay_anim < 0.999)
            || (self.overlay == Overlay::None && self.overlay_anim > 0.001)
            || self.overlay_dragging
            || (self.overlay != Overlay::None
                && (self.overlay_drag_y > 0.01 || self.overlay_drag_vel.abs() > 0.5))
            || self.overlay_swap_from.is_some()
            || (self.global_queue_anim > 0.001 && self.global_queue_anim < 0.999)
            || (self.player_queue_anim > 0.001 && self.player_queue_anim < 0.999)
            || self.queue_drag.is_some()
            || self.queue_swipe_row.is_some()
            || !self.queue_row_offsets.is_empty()
            || self.pull_refresh_offset > 0.1
            || self.pull_refresh_releasing
            || self.home_scroll_to_top.is_some()
            || self.dock_pill_dragging
            || self.dock_pill_held > 0.001
            || self.dock_pill_held_vel.abs() > 0.01
            || self.dock_pill_vel.abs() > 0.01
            || (self.compact_header_hide_anim - self.compact_header_hide_target()).abs() > 0.002
            || self.compact_header_hide_vel.abs() > 0.01
            || (self.compact_dock_collapse_anim - self.compact_dock_collapse_target()).abs() > 0.002
            || self.compact_dock_collapse_vel.abs() > 0.01
            || (self.active_modal.is_some() && self.modal_anim < 0.999)
            || self.menu_closing
            || self.recap_story_open
            || self.recap_story_overlay_anim > 0.004
            || self.palette_blend < 0.999
            || (!compact && (self.home_loading || self.home_refresh_morph > 0.002))
            || artwork_reveal_animating
            || self.outgoing_artwork_alpha > 0.001
            || lyrics_trans_animating
            || corners_animating
            || lyrics_ctrl_animating
            || play_bounce_active
            || self.header_slide_tween.is_animating()
            || self.header_start_pad_tween.is_animating()
            || self.header_left_queue_tween.is_animating()
            || self.header_right_queue_tween.is_animating()
            || (self.mini_player_pill_anim - if self.mini_player_pill { 1.0 } else { 0.0 }).abs()
                > 0.001
            || (self.mini_player_minimalist_anim
                - if self.mini_player_minimalist {
                    1.0
                } else {
                    0.0
                })
            .abs()
                > 0.001
            || (self.flat_theme_anim - if self.flat_theme { 1.0 } else { 0.0 }).abs() > 0.001
            || (self.browse_queue_flat_anim
                - if self.is_browse_queue_flat() {
                    1.0
                } else {
                    0.0
                })
            .abs()
                > 0.001
    }

    pub(crate) fn can_use_linux_2k_settled_lyrics_tick(&self) -> bool {
        if !cfg!(target_os = "linux") {
            return false;
        }
        let high_res = (self.window_size.width * self.window_size.height) >= 1_800_000.0;
        if !high_res
            || self.overlay != Overlay::Lyrics
            || !self.lyrics_motion.settled
            || self.lyrics_motion.is_animating
            || self.has_upcoming_line_sync_transition()
            || self.lyrics_manual_offset.abs() > 0.5
            || self.needs_interactive_120hz_tick()
            || self.pip_window_id.is_some()
            || self.recognizing_busy
            || self.connect_volume_dirty
            || self.playback_loading
            || self.recap_story_open
            || self.recap_story_overlay_anim > 0.004
            || self.palette_blend < 0.999
            || self.outgoing_artwork_alpha > 0.001
        {
            return false;
        }
        let lyrics_trans_animating = (self.lyrics_translate_anim.visible
            && (self.lyrics_translate_anim.expand < 0.999
                || self.lyrics_translate_anim.alpha < 0.999))
            || (!self.lyrics_translate_anim.visible
                && (self.lyrics_translate_anim.expand > 0.001
                    || self.lyrics_translate_anim.alpha > 0.001));
        let corners_target = if self.player_queue_open
            || self.active_modal.is_some()
            || self.player_header_visible
            || self.search_dropdown_open
            || self.mv_fullscreen
            || self.player_corners_idle_secs < 3.0
        {
            1.0_f32
        } else {
            0.0_f32
        };
        let corners_animating = (self.player_corners_alpha - corners_target).abs() > 0.002;
        let lyrics_ctrl_target = if self.lyrics_controls_visible {
            1.0_f32
        } else {
            0.0_f32
        };
        let lyrics_ctrl_animating = (self.lyrics_controls_anim - lyrics_ctrl_target).abs() > 0.002;
        !(lyrics_trans_animating || corners_animating || lyrics_ctrl_animating)
    }

    fn sync_global_cursor_flags(&self) {
        let drag_active = self.overlay_drag_start_y.is_some() || self.overlay_dragging;
        let overlay_wake = matches!(self.overlay, Overlay::Player | Overlay::Lyrics);
        let cursor_hidden = overlay_wake
            && self.player_corners_idle_secs >= 3.0
            && self.player_corners_alpha <= 0.05;
        super::set_global_cursor_tracking(drag_active, overlay_wake, cursor_hidden);
        let release_notify = drag_active
            || self.pull_refresh_offset > 0.0
            || self.queue_drag.is_some()
            || self.queue_swipe_row.is_some();
        super::set_global_release_notify(release_notify);
    }

    pub fn update(&mut self, msg: Message) -> Task<Message> {
        let task = self.update_inner(msg);
        self.sync_global_cursor_flags();
        task
    }

    fn update_inner(&mut self, msg: Message) -> Task<Message> {
        let is_non_interactive_msg = matches!(
            msg,
            Message::Tick
                | Message::PageScrolled(_)
                | Message::PageTransitionFinished(_)
                | Message::GlobalMouseLeftReleased
                | Message::LyricsHoverLine(_)
                | Message::QueueScrolled { .. }
                | Message::PortraitQueueScrolled { .. }
                | Message::WindowResized(..)
                | Message::WindowResizedFor(..)
                | Message::WindowMovedFor(..)
                | Message::WindowClosed(..)
                | Message::WindowUnfocused(..)
                | Message::LinuxPipWindowHandle(..)
                | Message::LinuxPipBackdropSampled(..)
                | Message::WindowEventFor(
                    _,
                    window::Event::Unfocused
                        | window::Event::Moved(..)
                        | window::Event::Resized(..)
                        | window::Event::Closed
                )
        ) || (matches!(msg, Message::GlobalCursorMoved(..))
            && !self.overlay_dragging
            && self.overlay_drag_start_y.is_none());
        if !is_non_interactive_msg {
            self.interaction_high_fps_until = Some(Instant::now() + Duration::from_millis(260));
            if matches!(self.overlay, Overlay::Player | Overlay::Lyrics)
                && !matches!(msg, Message::GlobalMouseLeftReleased)
            {
                self.player_corners_idle_secs = 0.0;
            }
        }
        if !matches!(
            msg,
            Message::Tick
                | Message::WindowResized(_)
                | Message::GlobalCursorMoved(..)
                | Message::GlobalMouseLeftReleased
                | Message::LyricsWheelScroll(_)
                | Message::LyricsDragScroll(_)
                | Message::LyricsHoverLine(_)
                | Message::LinuxPipWindowHandle(..)
                | Message::LinuxPipBackdropSampled(..)
        ) && self.overlay == Overlay::Lyrics
            && self.lyrics_controls_visible
        {
            self.lyrics_idle_secs = 0.0;
        }
        match msg {
            Message::Tick => {
                return self.handle_tick();
            }
            Message::WindowResized(size) => {
                let was_compact = self.is_compact_layout();
                self.window_size = size;
                if !was_compact && self.is_compact_layout() && self.player_queue_open {
                    self.arm_portrait_queue_pin(true);
                }
            }
            Message::Navigate(route) => {
                if route == Route::LibraryRoot {
                    self.library_playlists_only = false;
                }
                self.navigate_to(route);
            }
            Message::SwitchRootTab(route) => {
                if route == Route::LibraryRoot {
                    self.library_playlists_only = false;
                }
                self.switch_root_tab(route);
            }
            Message::PressHomeButton => {
                return self.handle_home_button_press();
            }
            Message::NavigateBack => {
                if self.overlay != Overlay::None {
                    self.closing_overlay = Some(self.overlay);
                    self.overlay = Overlay::None;
                    self.overlay_drag_y = 0.0;
                    self.player_header_visible = false;
                    self.search_dropdown_open = false;
                    self.portrait_queue_pin_ready = false;
                    self.portrait_queue_pin_wait_ticks = 0;
                    self.sync_library_search_page();
                    self.snap_browse_header_queue_inset();
                    return Self::unfocus_inputs();
                } else if let Some(prev) = self.back_stack.pop() {
                    self.home_scroll_to_top = None;
                    let exiting = self.route.clone();
                    let exiting_scroll_y = self.current_live_page_scroll_y();
                    let saved_y = self.back_scroll_stack.pop().unwrap_or(0.0);
                    self.page_zoom_origin = None;
                    self.begin_page_transition(PageTransitionKind::Pop, exiting);
                    self.forward_stack.push(self.route.clone());
                    self.forward_scroll_stack.push(exiting_scroll_y);
                    self.route = prev;
                    self.bump_route_scroll_ids();
                    let scroll_task = self.arm_page_scroll_restore(saved_y);
                    self.pull_refresh_offset = 0.0;
                    self.pull_refresh_releasing = false;
                    if !matches!(self.route, Route::Catalog { .. }) {
                        self.trim_artwork_cache();
                    }
                    self.ensure_visible_route_artworks();
                    self.sync_library_search_page();
                    return Task::batch([Self::unfocus_inputs(), scroll_task]);
                }
            }
            Message::NavigateForward => {
                if let Some(next) = self.forward_stack.pop() {
                    self.home_scroll_to_top = None;
                    let exiting = self.route.clone();
                    let exiting_scroll_y = self.current_live_page_scroll_y();
                    let saved_y = self.forward_scroll_stack.pop().unwrap_or(0.0);
                    self.page_zoom_origin = None;
                    self.begin_page_transition(PageTransitionKind::Push, exiting);
                    self.back_stack.push(self.route.clone());
                    self.back_scroll_stack.push(exiting_scroll_y);
                    self.route = next;
                    self.bump_route_scroll_ids();
                    let scroll_task = self.arm_page_scroll_restore(saved_y);
                    self.pull_refresh_offset = 0.0;
                    self.pull_refresh_releasing = false;
                    if !matches!(self.route, Route::Catalog { .. }) {
                        self.trim_artwork_cache();
                    }
                    self.ensure_visible_route_artworks();
                    self.sync_library_search_page();
                    return scroll_task;
                }
            }
            Message::PageTransitionFinished(id) => {
                if id == self.page_transition_id {
                    self.page_anim = 1.0;
                    self.page_transition = PageTransitionKind::None;
                    self.previous_route = None;
                    self.page_zoom_origin = None;
                    self.page_transition_started_at = None;
                    if self.page_scroll_y > 0.5 {
                        let target_y = self.page_scroll_y;
                        self.pending_page_scroll_restore =
                            Some((self.current_route_scroll_id, target_y, 6));
                        return iced::widget::operation::scroll_to(
                            super::views_browse::home_scroll_id(),
                            iced::widget::scrollable::AbsoluteOffset {
                                x: 0.0,
                                y: target_y,
                            },
                        );
                    }
                }
            }
            Message::OpenOverlay(ov) => {
                self.open_overlay(ov);
                return Self::unfocus_inputs();
            }
            Message::ReopenLastOverlay => {
                let target = if self.last_active_overlay == Overlay::None {
                    Overlay::Player
                } else {
                    self.last_active_overlay
                };
                self.open_overlay(target);
                return Self::unfocus_inputs();
            }
            Message::CloseOverlay => {
                if self.overlay != Overlay::None {
                    self.pending_nav_after_overlay_close = None;
                    if cfg!(target_os = "android") && self.is_fullscreen {
                        self.is_fullscreen = false;
                        rl_platform::android_os::set_immersive_fullscreen(false);
                    }
                    self.close_overlay_animated();
                    return Self::unfocus_inputs();
                }
            }
            Message::OverlayDragBegin { start_y, from_pill } => {
                self.player_corners_idle_secs = 0.0;
                // Never steal clicks or unfocus the search box when clicking inside a visible overlay header.
                if self.overlay != Overlay::None
                    && self.player_header_visible
                    && !from_pill
                    && start_y <= 76.0
                {
                    return Task::none();
                }
                if self.player_header_visible && !self.search_dropdown_open && start_y > 72.0 {
                    self.player_header_visible = false;
                }
                self.overlay_drag_start_y = Some(start_y);
                self.overlay_drag_from_pill = from_pill;
                self.overlay_drag_max_y = 0.0;
                self.overlay_dragging = false;
                self.mini_drag_opening = false;
                self.overlay_drag_vel = 0.0;
                self.overlay_drag_last_at = Some(Instant::now());
                self.sync_global_cursor_flags();
                return Self::unfocus_inputs();
            }
            Message::MiniPlayerDragBegin { start_y, current_y } => {
                if self.overlay == Overlay::None && self.current_track.is_some() {
                    let target = if self.last_active_overlay != Overlay::None {
                        self.last_active_overlay
                    } else {
                        Overlay::Player
                    };
                    self.overlay = target;
                    self.closing_overlay = None;
                    self.overlay_swap_from = None;
                    self.overlay_swap_anim = 1.0;
                    self.pending_nav_after_overlay_close = None;
                    if self.player_queue_open && self.is_compact_layout() {
                        self.arm_portrait_queue_pin(true);
                    }
                    self.overlay_dragging = true;
                    self.mini_drag_opening = true;
                    self.overlay_drag_start_y = Some(start_y);
                    self.overlay_drag_from_pill = false;
                    self.overlay_drag_y = 0.0;
                    self.overlay_drag_vel = 0.0;
                    self.overlay_spring_vel = 0.0;
                    self.overlay_drag_last_at = Some(Instant::now());
                    self.last_cursor.y = current_y;
                    let total = self.overlay_drag_open_travel(target);
                    let pulled_up = (start_y - current_y).clamp(0.0, total);
                    self.overlay_drag_max_y = pulled_up;
                    self.overlay_anim = (pulled_up / total).clamp(0.0, 1.0);
                    self.ensure_animated_artwork_running(true);
                    if self.video_mode
                        && let Some(ref url) = self.mv_stream_url
                        && let Some(ref tr) = self.current_track
                        && !self.runtime.has_active_mv_decoder_for(&tr.id)
                    {
                        self.runtime.start_mv_decoder(
                            &tr.id,
                            url,
                            self.mv_user_agent.as_deref(),
                            self.mv_natural_dims,
                            self.effective_position_ms(),
                        );
                    }
                    self.sync_global_cursor_flags();
                    return Self::unfocus_inputs();
                }
            }
            Message::PlayerInteractionWake => {
                self.player_corners_idle_secs = 0.0;
                if self.lyrics_controls_visible || !self.is_compact_layout() {
                    self.lyrics_idle_secs = 0.0;
                }
            }
            Message::GlobalCursorMoved(win_x, win_y) => {
                self.last_cursor = Point::new(win_x, win_y);
                self.player_corners_idle_secs = 0.0;
                if self.lyrics_controls_visible || !self.is_compact_layout() {
                    self.lyrics_idle_secs = 0.0;
                }
                if let Some(start_y) = self.overlay_drag_start_y {
                    if self.mini_drag_opening && self.overlay != Overlay::None {
                        let total = self.overlay_drag_open_travel(self.overlay);
                        let pulled_up = (start_y - win_y).clamp(0.0, total);
                        let next_anim = (pulled_up / total).clamp(0.0, 1.0);
                        let prev_pulled = self.overlay_anim * total;
                        let now = Instant::now();
                        if let Some(prev_at) = self.overlay_drag_last_at {
                            let dt = now.duration_since(prev_at).as_secs_f32();
                            if dt > 0.001 {
                                let inst_vel = (prev_pulled - pulled_up) / dt;
                                self.overlay_drag_vel =
                                    self.overlay_drag_vel * 0.4 + inst_vel * 0.6;
                            }
                        } else {
                            self.overlay_drag_vel = 0.0;
                        }
                        self.overlay_drag_last_at = Some(now);
                        self.overlay_drag_max_y = self.overlay_drag_max_y.max(pulled_up);
                        self.overlay_anim = next_anim;
                    } else {
                        let max_h = self.window_size.height.max(320.0);
                        let next_y = (win_y - start_y).clamp(0.0, max_h);
                        self.overlay_drag_max_y = self.overlay_drag_max_y.max(next_y);
                        if next_y > 1.5 || self.overlay_dragging {
                            let now = Instant::now();
                            if let Some(prev_at) = self.overlay_drag_last_at {
                                let dt = now.duration_since(prev_at).as_secs_f32();
                                if dt > 0.001 {
                                    let inst_vel = (next_y - self.overlay_drag_y) / dt;
                                    self.overlay_drag_vel =
                                        self.overlay_drag_vel * 0.4 + inst_vel * 0.6;
                                }
                            } else {
                                self.overlay_drag_vel = 0.0;
                            }
                            self.overlay_drag_last_at = Some(now);
                            self.overlay_dragging = true;
                            self.overlay_drag_y = next_y;
                        }
                    }
                }
            }
            Message::GlobalMouseLeftReleased => {
                if self.overlay_drag_start_y.take().is_some() {
                    let was_mini_open = self.mini_drag_opening;
                    let was_dragging = self.overlay_drag_max_y > 3.0;
                    let from_pill = self.overlay_drag_from_pill;
                    self.mini_drag_opening = false;
                    self.overlay_drag_max_y = 0.0;
                    self.overlay_drag_from_pill = false;
                    self.overlay_dragging = false;
                    self.overlay_drag_last_at = None;
                    if was_mini_open {
                        if self.overlay != Overlay::None {
                            let total = self.overlay_drag_open_travel(self.overlay);
                            if self.overlay_anim > 0.16 || self.overlay_drag_vel < -420.0 {
                                self.last_active_overlay = self.overlay;
                                self.overlay_spring_vel =
                                    (-self.overlay_drag_vel / total).clamp(0.0, 4.5);
                                self.overlay_drag_vel = 0.0;
                                self.ensure_animated_artwork_running(true);
                            } else {
                                self.closing_overlay = Some(self.overlay);
                                self.overlay = Overlay::None;
                                self.overlay_spring_vel = 0.0;
                                self.overlay_drag_vel = 0.0;
                                self.sync_library_search_page();
                                self.snap_browse_header_queue_inset();
                            }
                        }
                    } else if was_dragging {
                        if (self.overlay_drag_y > 90.0
                            || (self.overlay_drag_y > 24.0 && self.overlay_drag_vel > 280.0))
                            && self.overlay != Overlay::None
                        {
                            let closing = self.overlay;
                            self.closing_overlay = Some(closing);
                            self.overlay = Overlay::None;
                            if self.is_compact_layout() {
                                self.compact_drag_handoff_to_close();
                            } else {
                                let total = if super::UNIFIED_LANDSCAPE_SHEET_MORPH {
                                    self.landscape_unified_morph_metrics(closing)
                                        .total_travel
                                        .max(240.0)
                                } else {
                                    self.landscape_morph_metrics(closing)
                                        .total_travel
                                        .max(240.0)
                                };
                                self.overlay_anim = (1.0
                                    - (self.overlay_drag_y / total).clamp(0.0, 1.0))
                                .clamp(0.0, 1.0);
                                self.overlay_drag_y = 0.0;
                                self.overlay_spring_vel =
                                    -(self.overlay_drag_vel / total).clamp(0.0, 4.5);
                            }
                            self.overlay_drag_vel = 0.0;
                            self.player_header_visible = false;
                            self.search_dropdown_open = false;
                            self.sync_library_search_page();
                            self.snap_browse_header_queue_inset();
                        }
                    } else if from_pill {
                        return self.update(Message::CloseOverlay);
                    } else {
                        self.player_header_visible = false;
                        self.search_dropdown_open = false;
                    }
                }
                if self.pull_refresh_offset > 0.0 && !self.pull_refresh_releasing {
                    if self.pull_refresh_offset >= 84.0 && !self.page_refreshing() {
                        self.trigger_current_page_refresh();
                    }
                    self.pull_refresh_releasing = true;
                }
                if self.queue_drag.is_some() {
                    self.queue_drag = None;
                }
                if let Some((idx, dx)) = self.queue_swipe_row.take() {
                    self.finish_queue_swipe(idx, dx);
                }
            }
            Message::OverlayDragDelta(dy) => {
                let next_y = dy.clamp(0.0, self.window_size.height.max(320.0));
                let now = Instant::now();
                if let Some(prev_at) = self.overlay_drag_last_at {
                    let dt = now.duration_since(prev_at).as_secs_f32();
                    if dt > 0.001 {
                        let inst_vel = (next_y - self.overlay_drag_y) / dt;
                        self.overlay_drag_vel = self.overlay_drag_vel * 0.4 + inst_vel * 0.6;
                    }
                } else {
                    self.overlay_drag_vel = 0.0;
                }
                self.overlay_drag_last_at = Some(now);
                self.overlay_dragging = true;
                self.overlay_drag_y = next_y;
            }
            Message::OverlayDragRelease => {
                self.mini_drag_opening = false;
                self.overlay_dragging = false;
                self.overlay_drag_last_at = None;
                self.overlay_drag_start_y = None;
                self.overlay_drag_max_y = 0.0;
                if (self.overlay_drag_y > 90.0
                    || (self.overlay_drag_y > 24.0 && self.overlay_drag_vel > 280.0))
                    && self.overlay != Overlay::None
                {
                    let closing = self.overlay;
                    self.closing_overlay = Some(closing);
                    self.overlay = Overlay::None;
                    if self.is_compact_layout() {
                        self.compact_drag_handoff_to_close();
                    } else {
                        let total = if super::UNIFIED_LANDSCAPE_SHEET_MORPH {
                            self.landscape_unified_morph_metrics(closing)
                                .total_travel
                                .max(240.0)
                        } else {
                            self.landscape_morph_metrics(closing)
                                .total_travel
                                .max(240.0)
                        };
                        self.overlay_anim =
                            (1.0 - (self.overlay_drag_y / total).clamp(0.0, 1.0)).clamp(0.0, 1.0);
                        self.overlay_drag_y = 0.0;
                        self.overlay_spring_vel = -(self.overlay_drag_vel / total).clamp(0.0, 4.5);
                    }
                    self.overlay_drag_vel = 0.0;
                    self.player_header_visible = false;
                    self.search_dropdown_open = false;
                    self.sync_library_search_page();
                    self.snap_browse_header_queue_inset();
                }
            }
            Message::EscapePressed => {
                if let Some(prev) = self.active_modal.take() {
                    if matches!(prev, ActiveModal::SongRecognition) {
                        self.cancel_mic_recognition();
                    }
                    return Self::unfocus_inputs();
                }
                if self.search_dropdown_open {
                    self.search_dropdown_open = false;
                    return Self::unfocus_inputs();
                }
                if self.recap_story_open {
                    self.close_recap_story();
                    return Self::unfocus_inputs();
                }
                if self.mv_fullscreen {
                    return self.update(Message::ToggleMvFullscreen(false));
                }
                if self.is_fullscreen {
                    self.is_fullscreen = false;
                    return Task::batch([
                        self.set_main_window_mode(window::Mode::Windowed),
                        Self::unfocus_inputs(),
                    ]);
                }
                if self.global_queue_open && self.overlay == Overlay::None {
                    self.global_queue_open = false;
                    return Self::unfocus_inputs();
                }
                let back_task = self.update(Message::NavigateBack);
                return Task::batch([back_task, Self::unfocus_inputs()]);
            }
            Message::ShortcutPlayPause => {
                if self.is_typing_in_input() {
                    return Task::none();
                }
                if self.recap_story_open {
                    return self.update(Message::ToggleRecapStoryPause);
                }
                if self.current_track.is_some()
                    || self.playback.is_playing
                    || self.playback.is_ready
                {
                    self.play_bounce.trigger_pulse();
                    return self.update(Message::TogglePlayPause);
                }
            }
            Message::ShortcutToggleMute => {
                if self.is_typing_in_input() {
                    return Task::none();
                }
                if self.recap_story_open {
                    return self.update(Message::ToggleRecapStoryMute);
                }
                return self.update(Message::ToggleMute);
            }
            Message::FocusSearchShortcut => {
                if matches!(
                    self.active_modal,
                    Some(
                        ActiveModal::PlaylistEditor { .. }
                            | ActiveModal::PlaylistMigration { .. }
                            | ActiveModal::LyricsSearch {
                                show_results: false,
                                ..
                            }
                            | ActiveModal::LyricsEdit { .. }
                            | ActiveModal::LastFmLogin { .. }
                    )
                ) {
                    return Task::none();
                }
                self.active_modal = None;
                self.closing_modal = None;
                self.menu_closing = false;
                if self.overlay != Overlay::None {
                    self.player_header_visible = true;
                    self.player_header_idle_secs = 0.0;
                    self.header_slide_anim = self.header_slide_anim.max(0.08);
                    self.header_slide_tween.set_target(1.0, 0.30);
                }
                self.search_dropdown_open = true;
                self.pending_search_focus = true;
                self.pending_search_select_all = true;
                self.last_search_shortcut_at = Some(Instant::now());
                let id = super::chrome::search_input_id();
                return Task::batch([
                    iced::widget::operation::focus(id.clone()),
                    iced::widget::operation::select_all(id),
                ]);
            }
            Message::SeekRelativeMs(delta_ms) => {
                if self.is_typing_in_input() {
                    return Task::none();
                }
                if self.recap_story_open {
                    return self.update(if delta_ms >= 0 {
                        Message::RecapStoryNext
                    } else {
                        Message::RecapStoryPrev
                    });
                }
                if self.current_track.is_some() && !self.playback_loading {
                    let dur = self.effective_duration_ms().max(0);
                    let cur = self.effective_position_ms();
                    let next = if dur > 0 {
                        (cur + delta_ms).clamp(0, dur)
                    } else {
                        (cur + delta_ms).max(0)
                    };
                    self.smooth_pos_ms = next as f64;
                    self.playback.position_ms = next;
                    self.runtime.player.seek_ms(next);
                    if self.video_mode
                        && let Some(ref url) = self.mv_stream_url
                        && let Some(ref tr) = self.current_track
                    {
                        self.runtime.start_mv_decoder(
                            &tr.id,
                            url,
                            self.mv_user_agent.as_deref(),
                            self.mv_natural_dims,
                            next,
                        );
                    }
                }
            }
            Message::MediaStop => {
                self.playback_loading = false;
                self.await_stream_start = false;
                self.runtime.player.pause();
            }
            Message::SummonPlayerSearch => {
                self.active_modal = None;
                self.player_header_visible = true;
                self.search_dropdown_open = true;
                return iced::widget::operation::focus(super::chrome::search_input_id());
            }
            Message::HidePlayerHeader => {
                self.player_header_visible = false;
                self.search_dropdown_open = false;
                return Self::unfocus_inputs();
            }
            Message::ToggleFullscreen => {
                if self.mv_fullscreen {
                    return self.update(Message::ToggleMvFullscreen(false));
                }
                self.is_fullscreen = !self.is_fullscreen;
                #[cfg(target_os = "android")]
                rl_platform::android_os::set_immersive_fullscreen(self.is_fullscreen);
                let mode = if self.is_fullscreen {
                    window::Mode::Fullscreen
                } else {
                    window::Mode::Windowed
                };
                return self.set_main_window_mode(mode);
            }
            Message::ToggleQueuePanel => {
                if self.overlay == Overlay::None {
                    self.global_queue_open = !self.global_queue_open;
                    if self.global_queue_open {
                        self.pending_browse_queue_pin = true;
                        self.browse_queue_pin_attempts = 3;
                        self.ensure_queue_artworks();
                    }
                } else {
                    self.player_queue_open = !self.player_queue_open;
                    if self.player_queue_open {
                        self.pending_player_queue_pin = true;
                        self.player_queue_pin_attempts = 3;
                        if self.is_compact_layout() {
                            self.arm_portrait_queue_pin(self.player_queue_anim <= 0.01);
                        } else {
                            self.pending_portrait_queue_pin = false;
                            self.portrait_queue_pin_attempts = 0;
                            self.portrait_queue_pin_ready = false;
                            self.portrait_queue_pin_wait_ticks = 0;
                        }
                        self.ensure_queue_artworks();
                    } else {
                        self.pending_portrait_queue_pin = false;
                        self.portrait_queue_pin_attempts = 0;
                        self.portrait_queue_pin_ready = false;
                        self.portrait_queue_pin_wait_ticks = 0;
                    }
                }
            }
            Message::ResizeQueuePanel(delta) => {
                self.queue_panel_width = (self.queue_panel_width + delta).clamp(260.0, 368.0);
                self.prefs
                    .put_float("queuePanelWidth", self.queue_panel_width);
                let _ = self.prefs.flush();
            }
            Message::QueueItemSwipe { idx, dx } => {
                if idx != self.queue_index && idx < self.queue.len() {
                    self.queue_drag = None;
                    self.queue_swipe_row = Some((idx, dx));
                }
            }
            Message::QueueItemSwipeEnd { idx, dx } => {
                self.finish_queue_swipe(idx, dx);
            }
            Message::QueueItemDragStart {
                idx,
                row_win_y,
                press_win_y,
            } => {
                if idx > self.queue_index && idx < self.queue.len() {
                    self.queue_drag_on_right = self.overlay == Overlay::None;
                    let is_portrait_q = !self.queue_drag_on_right && self.is_compact_layout();
                    let cur_scroll_y = if self.queue_drag_on_right {
                        self.browse_queue_scroll_y
                    } else if is_portrait_q {
                        self.portrait_queue_scroll_y
                    } else {
                        self.player_queue_scroll_y
                    };
                    self.queue_drag_anchor_scroll_y = cur_scroll_y;
                    let row_h = if is_portrait_q { 60.0 } else { 68.0 };
                    let grab_offset_y = (press_win_y - row_win_y).clamp(0.0, row_h);
                    let ghost_top = if is_portrait_q {
                        let up_idx = idx.saturating_sub(self.queue_index + 1);
                        (self.portrait_queue_upnext_base_y() + (up_idx as f32) * 60.0
                            - cur_scroll_y)
                            .max(0.0)
                    } else {
                        ((idx as f32) * 72.0 - cur_scroll_y).max(0.0)
                    };
                    self.queue_drag = Some(QueueDragState {
                        idx,
                        grab_offset_y,
                        cur_win_y: press_win_y,
                        ghost_top,
                        list_top_y: None,
                    });
                }
            }
            Message::QueueItemDragMove {
                cur_win_y,
                list_top_y,
            } => {
                if let Some(mut drag) = self.queue_drag {
                    let is_portrait_q = !self.queue_drag_on_right && self.is_compact_layout();
                    let (cur_scroll_y, raw_vp) = if self.queue_drag_on_right {
                        (self.browse_queue_scroll_y, self.browse_queue_viewport_h)
                    } else if is_portrait_q {
                        (self.portrait_queue_scroll_y, self.portrait_queue_viewport_h)
                    } else {
                        (self.player_queue_scroll_y, self.player_queue_viewport_h)
                    };
                    let viewport_h = if raw_vp > 20.0 {
                        raw_vp
                    } else {
                        (self.window_size.height - 180.0).max(200.0)
                    };
                    let min_top = if is_portrait_q {
                        (self.portrait_queue_upnext_base_y() - cur_scroll_y).max(0.0)
                    } else {
                        ((self.queue_index + 1) as f32 * 72.0 - cur_scroll_y).max(0.0)
                    };
                    let max_top = (viewport_h - 34.0).max(min_top);
                    drag.cur_win_y = cur_win_y;
                    drag.list_top_y = Some(list_top_y);
                    drag.ghost_top =
                        (cur_win_y - list_top_y - drag.grab_offset_y).clamp(min_top, max_top);
                    self.queue_drag = Some(drag);
                    self.step_queue_drag_swaps();
                }
            }
            Message::QueueItemDragEnd => {
                self.queue_drag = None;
            }
            Message::QueueScrolled {
                on_right,
                y,
                viewport_h,
            } => {
                crate::shaders::invalidate_liquid_glass_backdrop();
                let total_h = (self.queue.len() as f32) * 72.0 + 12.0;
                if on_right {
                    self.browse_queue_scroll_y = y.max(0.0);
                    if viewport_h > 1.0 {
                        self.browse_queue_viewport_h = viewport_h;
                    }
                    if self.pending_browse_queue_pin && viewport_h > 40.0 {
                        let max_y = (total_h - viewport_h).max(0.0);
                        let target_y = ((self.queue_index as f32) * 72.0).min(max_y);
                        if (y - target_y).abs() <= 2.5 {
                            self.pending_browse_queue_pin = false;
                            self.browse_queue_pin_attempts = 0;
                        }
                    }
                } else {
                    self.player_queue_scroll_y = y.max(0.0);
                    if viewport_h > 1.0 {
                        self.player_queue_viewport_h = viewport_h;
                    }
                    if self.pending_player_queue_pin
                        && !self.is_compact_layout()
                        && viewport_h > 40.0
                    {
                        let max_y = (total_h - viewport_h).max(0.0);
                        let target_y = ((self.queue_index as f32) * 72.0).min(max_y);
                        if (y - target_y).abs() <= 2.5 {
                            self.pending_player_queue_pin = false;
                            self.player_queue_pin_attempts = 0;
                        }
                    }
                }
                if viewport_h > 40.0 && y + viewport_h >= (total_h - 220.0).max(0.0) {
                    self.maybe_prefill_radio_near_bottom();
                }
            }
            Message::PortraitQueueScrolled { y, viewport_h } => {
                crate::shaders::invalidate_liquid_glass_backdrop();
                self.portrait_queue_scroll_y = y.max(0.0);
                if viewport_h > 1.0 {
                    self.portrait_queue_viewport_h = viewport_h;
                }
                if self.overlay != Overlay::None
                    && self.pending_portrait_queue_pin
                    && viewport_h > 40.0
                {
                    let target_y = self.portrait_queue_history_offset_y();
                    if (y - target_y).abs() <= 2.5 {
                        self.pending_portrait_queue_pin = false;
                        self.pending_player_queue_pin = false;
                        self.portrait_queue_pin_attempts = 0;
                        self.player_queue_pin_attempts = 0;
                        self.portrait_queue_pin_ready = true;
                        self.portrait_queue_pin_wait_ticks = 0;
                    }
                }
            }
            Message::SetToast(t) => self.status_toast = t,
            Message::OpenModal(modal) => {
                self.modal_anim = 0.0;
                if modal.is_context_menu()
                    && let Some(pos) = super::latest_global_cursor()
                {
                    self.last_cursor = pos;
                }
                self.menu_anchor = self.last_cursor;
                self.menu_at_pointer = false;
                self.sleep_timer_menu_expanded = false;
                let opening_recognition = matches!(modal, ActiveModal::SongRecognition);
                let opening_connect = matches!(modal, ActiveModal::ConnectDevices);
                if matches!(modal, ActiveModal::LyricsOffset) {
                    self.lyrics_offset_input = self.current_lyrics_offset_ms().to_string();
                }
                if modal.is_context_menu() {
                    self.menu_anim_pos = 0.0;
                    self.menu_anim_vel = 0.0;
                    self.menu_closing = false;
                    self.menu_close_t = 0.0;
                    self.closing_modal = None;
                }
                self.active_modal = Some(modal);
                if opening_connect {
                    self.cast_discovering = true;
                    self.cast_airplay_route = rl_platform::current_airplay_route_name();
                    self.cast_last_poll_at = Some(Instant::now());
                    self.runtime.send(RuntimeCmd::RefreshCastDevices);
                }
                if opening_recognition {
                    self.recognition_input_devices = if self.runtime.headless {
                        self.runtime.mic_devices.clone()
                    } else {
                        rl_media::microphone::list_input_devices()
                    };
                    self.start_mic_recognition();
                }
            }
            Message::OpenContextMenuAtPointer(modal) => {
                if let Some(pos) = super::latest_global_cursor() {
                    self.last_cursor = pos;
                }
                self.modal_anim = 0.0;
                self.menu_anchor = self.last_cursor;
                self.menu_at_pointer = true;
                self.sleep_timer_menu_expanded = false;
                if modal.is_context_menu() {
                    self.menu_anim_pos = 0.0;
                    self.menu_anim_vel = 0.0;
                    self.menu_closing = false;
                    self.menu_close_t = 0.0;
                    self.closing_modal = None;
                }
                self.active_modal = Some(modal);
            }
            Message::OpenContextMenuAt(pos, modal) => {
                self.last_cursor = pos;
                super::note_global_cursor(pos);
                self.modal_anim = 0.0;
                self.menu_anchor = pos;
                self.menu_at_pointer = true;
                self.sleep_timer_menu_expanded = false;
                if modal.is_context_menu() {
                    self.menu_anim_pos = 0.0;
                    self.menu_anim_vel = 0.0;
                    self.menu_closing = false;
                    self.menu_close_t = 0.0;
                    self.closing_modal = None;
                }
                self.active_modal = Some(modal);
            }
            Message::CloseModal => {
                self.sleep_timer_menu_expanded = false;
                if let Some(prev) = self.active_modal.take() {
                    if matches!(prev, ActiveModal::SongRecognition) {
                        self.cancel_mic_recognition();
                    }
                    if prev.is_context_menu() {
                        self.closing_modal = Some(prev);
                        self.menu_closing = true;
                        self.menu_close_t = 0.0;
                    } else {
                        self.closing_modal = None;
                        self.menu_closing = false;
                    }
                }
            }

            Message::SelectHomeChip(params) => {
                let next_chip = if self.active_home_chip == params {
                    None
                } else {
                    params
                };
                self.active_home_chip = next_chip.clone();
                self.dispatch_home_load(next_chip);
            }
            Message::RefreshHome => {
                self.speed_dial_refresh_pending = true;
                let chip = self.active_home_chip.clone();
                self.dispatch_home_load(chip);
            }
            Message::LoadMoreHome => {
                if let Some(cont) = self.home_feed.continuation.clone()
                    && !self.home_loading
                {
                    self.home_loading = true;
                    self.runtime.send(RuntimeCmd::LoadHome {
                        params: self.active_home_chip.clone(),
                        continuation: Some(cont),
                        with_account: self.account_home_enabled(),
                    });
                }
            }
            Message::SetSpeedDialPage(page) => self.speed_dial_page = page,
            Message::RollSpeedDialDice => {
                let most_played = self.library.snapshot().most_played(60, None);
                if let Some(t) = pick_speed_dial_dice_track(
                    &self.home_feed,
                    &self.library.snapshot().liked,
                    &self.library.snapshot().history,
                    &most_played,
                    self.current_track.as_ref().map(|c| c.id.as_str()),
                ) {
                    self.start_playback_queue(vec![t], 0);
                }
            }
            Message::OpenHomeItem(item) => {
                if let Some(track) = item.track {
                    self.start_playback_queue(vec![track], 0);
                } else if let Some(bid) = item.browse_id {
                    self.navigate_to(Route::Catalog {
                        browse_id: bid,
                        kind: item.kind.unwrap_or_else(|| "playlist".into()),
                        title: item.title,
                        params: None,
                    });
                }
            }
            Message::OpenSpeedDialCell(idx) => {
                let cell_opt = if !self.speed_dial_cells.is_empty() {
                    self.speed_dial_cells.get(idx).cloned()
                } else {
                    let snap = self.library.snapshot();
                    let most_played = snap.most_played(60, None);
                    build_speed_dial_items_seeded(
                        &self.home_feed,
                        &snap.pinned,
                        &snap.liked,
                        &snap.history,
                        &most_played,
                        self.speed_dial_seed,
                    )
                    .get(idx)
                    .cloned()
                };
                if let Some(cell) = cell_opt {
                    match cell.entry {
                        SpeedDialEntry::Dice => return self.update(Message::RollSpeedDialDice),
                        SpeedDialEntry::Track(t) => self.start_playback_queue(vec![t], 0),
                        SpeedDialEntry::Catalog {
                            browse_id,
                            kind,
                            title,
                            ..
                        } => self.navigate_to(Route::Catalog {
                            browse_id,
                            kind,
                            title,
                            params: None,
                        }),
                    }
                }
            }

            Message::SearchBoxClicked => {
                let was_open = self.search_dropdown_open;
                self.player_header_idle_secs = 0.0;
                self.search_dropdown_open = true;
                self.pending_search_select_all = false;
                if !was_open {
                    self.pending_search_focus = true;
                }
                if !(self.library_search_active && self.library_page_label().is_some())
                    && !rl_jvm::is_blank(&self.search_query)
                    && self.search_suggestions.is_empty()
                    && self.search_suggestion_tracks.is_empty()
                    && self.search_debounce.is_none()
                {
                    self.search_suggestions_loading = true;
                    self.search_debounce = Some((self.search_query.clone(), Instant::now()));
                }
                #[cfg(target_os = "android")]
                rl_platform::android_os::reset_ime_buffer();
                return iced::widget::operation::is_focused(super::chrome::search_input_id())
                    .map(Message::FocusSearchIfUnfocused);
            }
            Message::FocusSearchIfUnfocused(already_focused) => {
                if !already_focused && self.search_dropdown_open {
                    return iced::widget::operation::focus(super::chrome::search_input_id());
                }
            }
            Message::OpenSearchDropdown => {
                self.player_header_idle_secs = 0.0;
                self.search_dropdown_open = true;
                self.pending_search_focus = true;
                self.pending_search_select_all = false;
                if !(self.library_search_active && self.library_page_label().is_some())
                    && !rl_jvm::is_blank(&self.search_query)
                    && self.search_suggestions.is_empty()
                    && self.search_suggestion_tracks.is_empty()
                    && self.search_debounce.is_none()
                {
                    self.search_suggestions_loading = true;
                    self.search_debounce = Some((self.search_query.clone(), Instant::now()));
                }
                return iced::widget::operation::focus(super::chrome::search_input_id());
            }
            Message::CloseSearchDropdown => {
                self.search_dropdown_open = false;
                return Self::unfocus_inputs();
            }
            Message::HeaderHoverChanged(hovered) => {
                self.header_hovered = hovered;
                if hovered {
                    self.player_header_idle_secs = 0.0;
                    self.player_corners_idle_secs = 0.0;
                }
            }
            Message::SetLibrarySearchScope(in_lib) => {
                if self.library_page_label().is_some() && self.library_search_active != in_lib {
                    self.library_search_active = in_lib;
                    std::mem::swap(&mut self.search_query, &mut self.other_search_query);
                    self.search_suggestions.clear();
                    self.search_suggestion_top = None;
                    self.search_suggestion_tracks.clear();
                    self.search_suggestion_artists.clear();
                    self.search_suggestion_albums.clear();
                    self.search_debounce = None;
                    self.search_suggestions_loading = false;
                    if !in_lib && !rl_jvm::is_blank(&self.search_query) {
                        self.search_suggestions_loading = true;
                        self.search_debounce = Some((self.search_query.clone(), Instant::now()));
                    }
                }
            }
            Message::SearchEverywhereFromLibrary => {
                self.library_search_active = false;
                self.trigger_search();
                return Self::unfocus_inputs();
            }
            Message::SearchQueryChanged(mut q) => {
                if self
                    .last_search_shortcut_at
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(90))
                    && (q == "\\"
                        || q.ends_with('\\')
                            && q.strip_suffix('\\') == Some(self.search_query.as_str()))
                {
                    q.pop();
                    if q == self.search_query {
                        return Task::none();
                    }
                }
                let was_empty = self.search_query.is_empty();
                self.player_header_idle_secs = 0.0;
                self.search_query = q.clone();
                self.search_submitted = false;
                self.search_dropdown_open = true;
                if self.library_search_active && self.library_page_label().is_some() {
                    self.search_debounce = None;
                    self.search_suggestions_loading = false;
                } else if rl_jvm::is_blank(&q) {
                    self.search_suggestions.clear();
                    self.search_suggestion_top = None;
                    self.search_suggestion_tracks.clear();
                    self.search_suggestion_artists.clear();
                    self.search_suggestion_albums.clear();
                    self.search_suggestions_loading = false;
                    self.search_debounce = None;
                } else {
                    self.search_suggestions_loading = true;
                    self.search_debounce = Some((q, Instant::now()));
                }
                if was_empty && !self.search_query.is_empty() {
                    return iced::widget::operation::focus(super::chrome::search_input_id());
                }
            }
            Message::ClearSearchQuery => {
                self.search_query.clear();
                self.search_submitted = false;
                self.search_dropdown_open = true;
                self.search_suggestions.clear();
                self.search_suggestion_top = None;
                self.search_suggestion_tracks.clear();
                self.search_suggestion_artists.clear();
                self.search_suggestion_albums.clear();
                self.search_suggestions_loading = false;
                self.search_debounce = None;
                return iced::widget::operation::focus(super::chrome::search_input_id());
            }
            Message::SubmitSearch => {
                if self.library_search_active && self.library_page_label().is_some() {
                    self.search_dropdown_open = false;
                    return Self::unfocus_inputs();
                }
                self.trigger_search();
                return Self::unfocus_inputs();
            }
            Message::SelectSearchSuggestion(q) => {
                self.search_query = q;
                self.trigger_search();
                return Self::unfocus_inputs();
            }
            Message::PlayTrackAndCloseSearch(track) => {
                self.search_dropdown_open = false;
                let q = rl_jvm::trim(&self.search_query).to_string();
                if !rl_jvm::is_blank(&q) && !self.pause_search_history {
                    self.search_history.retain(|h| h != &q);
                    self.search_history.insert(0, q);
                    if self.search_history.len() > 20 {
                        self.search_history.truncate(20);
                    }
                    let _ = SearchHistoryStore::save(
                        &self.runtime.paths.data_dir,
                        &self.search_history,
                    );
                }
                self.start_playback_queue(vec![track], 0);
                return Self::unfocus_inputs();
            }
            Message::OpenCatalogAndCloseSearch {
                browse_id,
                kind,
                title,
            } => {
                self.search_dropdown_open = false;
                self.navigate_to(Route::Catalog {
                    browse_id,
                    kind,
                    title,
                    params: None,
                });
                return Self::unfocus_inputs();
            }
            Message::SelectSearchFilter(f) => {
                self.search_filter = f;
                if !rl_jvm::is_blank(&self.search_query) {
                    self.trigger_search();
                }
            }
            Message::RemoveSearchHistory(q) => {
                self.search_history.retain(|h| h != &q);
                let _ =
                    SearchHistoryStore::save(&self.runtime.paths.data_dir, &self.search_history);
            }

            Message::OpenLibraryPlaylists => {
                self.library_filter = LibraryFilter::Playlists;
                self.library_playlists_only = true;
                self.navigate_to(Route::LibraryCategory(LibraryFilter::Playlists));
            }
            Message::SelectLibraryFilter(f) => {
                self.library_playlists_only = false;
                if matches!(self.route, Route::LibraryCategory(cur) if cur == f) {
                    self.navigate_to(Route::LibraryRoot);
                } else {
                    self.library_filter = f;
                    self.navigate_to(Route::LibraryCategory(f));
                }
            }
            Message::OpenPlaylistItem(pl) => {
                if pl.is_liked_music() {
                    self.navigate_to(Route::Library(LibraryTab::Liked));
                } else if let Some(bid) = pl
                    .browse_id
                    .as_deref()
                    .map(rl_jvm::trim)
                    .filter(|s| !rl_jvm::is_blank(s))
                    && pl.tracks.is_empty()
                {
                    self.navigate_to(Route::Catalog {
                        browse_id: bid.to_string(),
                        kind: "Playlist".into(),
                        title: pl.name,
                        params: None,
                    });
                } else {
                    self.navigate_to(Route::PlaylistDetail(pl.name));
                }
            }
            Message::TogglePlaylistSort => self.playlist_sort_recent = !self.playlist_sort_recent,
            Message::TogglePlaylistPin(name) => {
                let pinned = self.library.toggle_playlist_pin(&name);
                if matches!(&self.active_modal, Some(ActiveModal::PlaylistMenu(n)) if n == &name) {
                    self.active_modal = None;
                    self.closing_modal = None;
                }
                self.status_toast = Some(if pinned {
                    format!("Pinned '{name}' to sidebar")
                } else {
                    format!("Unpinned '{name}' from sidebar")
                });
            }
            Message::RequestDeletePlaylist(name) => {
                self.closing_modal = None;
                self.active_modal = Some(ActiveModal::DeletePlaylistConfirm(name));
                self.modal_anim = 0.0;
            }
            Message::ConfirmDeletePlaylist(name) => {
                self.active_modal = None;
                self.closing_modal = None;
                return self.update(Message::DeletePlaylist(name));
            }
            Message::DeletePlaylist(name) => {
                if let Some(removed) = self.library.delete_playlist(&name)
                    && let Some(bid) = removed.browse_id
                    && (self.account_signed_in || self.prefs.google_session().is_some())
                {
                    self.runtime
                        .send(RuntimeCmd::DeleteAccountPlaylist { browse_id: bid });
                }
                if self.route == Route::PlaylistDetail(name.clone()) {
                    self.navigate_to(Route::LibraryRoot);
                }
                if matches!(
                    &self.active_modal,
                    Some(ActiveModal::PlaylistMenu(n) | ActiveModal::DeletePlaylistConfirm(n))
                        if n == &name
                ) {
                    self.active_modal = None;
                    self.closing_modal = None;
                }
                self.status_toast = Some(format!("Deleted playlist '{name}'"));
            }
            Message::AddTrackToPlaylist(pl_name, track) => {
                let added = self.library.add_track_to_playlist(&pl_name, track.clone());
                if added
                    && let Some(pl) = self
                        .library
                        .snapshot()
                        .playlists
                        .iter()
                        .find(|p| p.name == pl_name)
                        .cloned()
                    && (self.account_signed_in || self.prefs.google_session().is_some())
                {
                    let seed_ids: Vec<String> = pl.tracks.iter().map(|t| t.id.clone()).collect();
                    self.runtime.send(RuntimeCmd::AddTrackToAccountPlaylist {
                        browse_id: pl.browse_id,
                        playlist_name: pl.name,
                        description: pl.description,
                        privacy: pl.privacy,
                        seed_video_ids: seed_ids,
                        video_id: track.id,
                    });
                }
                self.active_modal = None;
                self.status_toast = Some(format!("Added to {pl_name}"));
            }
            Message::RemoveTrackFromPlaylist(pl_name, idx) => {
                if let Some(removed) = self.library.remove_track_from_playlist(&pl_name, idx) {
                    self.status_toast = Some(format!("Removed '{}' from {pl_name}", removed.title));
                }
            }
            Message::PickPlaylistCover(pl_name) => {
                self.active_modal = None;
                self.closing_modal = None;
                if let Some(pl) = self
                    .library
                    .snapshot()
                    .playlists
                    .iter()
                    .find(|p| p.name == pl_name)
                    .cloned()
                {
                    let video_ids: Vec<String> = pl.tracks.iter().map(|t| t.id.clone()).collect();
                    self.playlist_action_busy = Some("Uploading cover…".into());
                    self.runtime.send(RuntimeCmd::PickAndUploadPlaylistCover {
                        playlist_name: pl.name,
                        browse_id: pl.browse_id,
                        description: pl.description,
                        privacy: pl.privacy,
                        video_ids,
                    });
                }
            }
            Message::RemovePlaylistCover(pl_name) => {
                self.active_modal = None;
                self.closing_modal = None;
                if let Some(pl) = self
                    .library
                    .snapshot()
                    .playlists
                    .iter()
                    .find(|p| p.name == pl_name)
                    .cloned()
                {
                    if let Some(bid) = pl.browse_id {
                        self.playlist_action_busy = Some("Removing custom cover…".into());
                        self.runtime.send(RuntimeCmd::RemoveAccountPlaylistCover {
                            playlist_name: pl.name,
                            browse_id: bid,
                        });
                    } else {
                        self.library.set_playlist_cover(&pl_name, None, false);
                        self.status_toast = Some("Custom cover removed".into());
                    }
                }
            }
            Message::SharePlaylistLink(pl_name) => {
                self.active_modal = None;
                self.closing_modal = None;
                if let Some(pl) = self
                    .library
                    .snapshot()
                    .playlists
                    .iter()
                    .find(|p| p.name == pl_name)
                    .cloned()
                {
                    let video_ids: Vec<String> = pl.tracks.iter().map(|t| t.id.clone()).collect();
                    self.playlist_action_busy = Some("Creating share link…".into());
                    self.runtime.send(RuntimeCmd::SharePlaylistLink {
                        playlist_name: pl.name,
                        browse_id: pl.browse_id,
                        description: pl.description,
                        privacy: pl.privacy,
                        video_ids,
                    });
                }
            }
            Message::InvitePlaylistCollaborators(pl_name) => {
                self.active_modal = None;
                self.closing_modal = None;
                if let Some(pl) = self
                    .library
                    .snapshot()
                    .playlists
                    .iter()
                    .find(|p| p.name == pl_name)
                    .cloned()
                {
                    let video_ids: Vec<String> = pl.tracks.iter().map(|t| t.id.clone()).collect();
                    self.playlist_action_busy = Some("Creating collaborator invite…".into());
                    self.runtime.send(RuntimeCmd::InvitePlaylistCollaborators {
                        playlist_name: pl.name,
                        browse_id: pl.browse_id,
                        description: pl.description,
                        privacy: pl.privacy,
                        video_ids,
                    });
                }
            }
            Message::StopPlaylistCollaboration(pl_name) => {
                self.active_modal = None;
                self.closing_modal = None;
                if let Some(pl) = self
                    .library
                    .snapshot()
                    .playlists
                    .iter()
                    .find(|p| p.name == pl_name)
                    .cloned()
                    && let Some(bid) = pl.browse_id
                {
                    self.playlist_action_busy = Some("Stopping collaboration…".into());
                    self.runtime.send(RuntimeCmd::StopPlaylistCollaboration {
                        playlist_name: pl.name,
                        browse_id: bid,
                    });
                }
            }
            Message::SetQueueDrawerHistoryTab(is_hist) => {
                self.queue_drawer_history_tab = is_hist;
            }
            Message::ClearRecentlyPlayed => {
                self.library.clear_recently_played();
                self.status_toast = Some("Recently played cleared".into());
            }
            Message::ScanLocalFolderInputChanged(v) => self.local_folder_input = v,
            Message::TriggerLocalMusicScan => {
                let extra = if rl_jvm::is_blank(&self.local_folder_input) {
                    None
                } else {
                    Some(self.local_folder_input.trim().to_string())
                };
                self.local_folder_input.clear();
                self.runtime.send(RuntimeCmd::ScanLocalMusic {
                    extra_folder: extra,
                });
            }

            Message::PlayTrack(track) => {
                self.active_modal = None;
                if self.connect_remote_owner_id.is_some() && !self.connect_applying_sync {
                    self.runtime
                        .send(RuntimeCmd::SendConnectPlayTrack(Box::new(track)));
                } else {
                    self.start_playback_queue(vec![track], 0);
                }
                return Self::unfocus_inputs();
            }
            Message::PlayQueueList(tracks, start_idx) => {
                if tracks.len() == 1 && start_idx == 0 {
                    return self.update(Message::PlayTrack(
                        tracks.into_iter().next().expect("len == 1"),
                    ));
                }
                self.active_modal = None;
                self.start_playback_queue(tracks, start_idx);
                return Self::unfocus_inputs();
            }
            Message::PlaySharedQueueList(tracks, start_idx) => {
                return self.update_inner(Message::PlayQueueList(tracks.to_vec(), start_idx));
            }
            Message::PlayHomeShelf(idx) => {
                if let Some(shelf) = self.home_feed.shelves.get(idx) {
                    let tracks: Vec<Track> =
                        shelf.items.iter().filter_map(|i| i.track.clone()).collect();
                    if !tracks.is_empty() {
                        return self.update(Message::PlayQueueList(tracks, 0));
                    }
                }
            }
            Message::StartRadio(track) => {
                self.active_modal = None;
                if self.connect_remote_owner_id.is_some() && !self.connect_applying_sync {
                    self.runtime
                        .send(RuntimeCmd::SendConnectPlayTrack(Box::new(track)));
                } else {
                    self.status_toast = Some(format!("Starting {} radio…", track.title));
                    if self.current_track.as_ref().map(|t| t.id.as_str()) == Some(&track.id) {
                        let excluded = self.radio_excluded_ids(&track.id);
                        let recent = self.radio_recent_suggestions();
                        self.radio_prefill_in_flight = true;
                        self.runtime.send(RuntimeCmd::StartRadio {
                            track: Box::new(track),
                            append_mode: false,
                            excluded_ids: excluded,
                            recent_suggestions: recent,
                        });
                    } else {
                        self.start_playback_queue(vec![track], 0);
                    }
                }
            }
            Message::PlayQueueIndex(idx) => {
                if self.connect_remote_owner_id.is_some() && !self.connect_applying_sync {
                    self.runtime
                        .send(RuntimeCmd::SendConnectPlayQueueIndex(idx));
                } else if idx < self.queue.len() {
                    self.play_existing_queue_index(idx);
                }
            }
            Message::MoveQueueItem(idx, delta) => {
                let target = idx as isize + delta;
                if idx < self.queue.len() && target >= 0 && (target as usize) < self.queue.len() {
                    let t_idx = target as usize;
                    if self.connect_remote_owner_id.is_some() && !self.connect_applying_sync {
                        let track_id = self.queue[idx].id.clone();
                        self.runtime.send(RuntimeCmd::SendConnectQueueMove {
                            track_id,
                            to_index: t_idx,
                        });
                    } else {
                        self.queue.swap(idx, t_idx);
                        if self.queue_index == idx {
                            self.queue_index = t_idx;
                        } else if self.queue_index == t_idx {
                            self.queue_index = idx;
                        }
                        if let Some(tail) = self.manual_queue_tail_index {
                            if idx == tail {
                                self.manual_queue_tail_index = Some(t_idx);
                            } else if t_idx == tail {
                                self.manual_queue_tail_index = Some(idx);
                            }
                            if self
                                .manual_queue_tail_index
                                .is_some_and(|t| t <= self.queue_index)
                            {
                                self.manual_queue_tail_index = None;
                            }
                        }
                        self.clear_prefetched_next();
                    }
                }
            }
            Message::EnqueueNext(track) => {
                self.active_modal = None;
                if self.connect_remote_owner_id.is_some() && !self.connect_applying_sync {
                    self.runtime
                        .send(RuntimeCmd::SendConnectQueueNext(Box::new(track)));
                    self.status_toast = Some("Playing next on connected device".into());
                } else {
                    let was_empty = self.queue.is_empty();
                    self.enqueue_track_kmp(track, true);
                    if !was_empty {
                        self.status_toast = Some("Playing next".into());
                    }
                }
            }
            Message::EnqueueEnd(track) => {
                self.active_modal = None;
                if self.connect_remote_owner_id.is_some() && !self.connect_applying_sync {
                    self.runtime
                        .send(RuntimeCmd::SendConnectQueueNext(Box::new(track)));
                    self.status_toast = Some("Added to queue on connected device".into());
                } else {
                    let was_empty = self.queue.is_empty();
                    self.enqueue_track_kmp(track, false);
                    if !was_empty {
                        self.status_toast = Some("Added to queue".into());
                    }
                }
            }
            Message::RemoveQueueIndex(idx) => {
                if idx < self.queue.len() && self.queue.len() > 1 {
                    self.queue.remove(idx);
                    if idx < self.queue_index {
                        self.queue_index = self.queue_index.saturating_sub(1);
                    } else if self.queue_index >= self.queue.len() {
                        self.queue_index = self.queue.len() - 1;
                    }
                    if let Some(tail) = self.manual_queue_tail_index
                        && idx <= tail
                    {
                        let next_tail = tail.saturating_sub(1);
                        self.manual_queue_tail_index = if next_tail > self.queue_index {
                            Some(next_tail)
                        } else {
                            None
                        };
                    }
                    self.clear_prefetched_next();
                    self.maybe_prefill_radio();
                }
            }
            Message::ClearQueue => {
                if let Some(curr) = self.current_track.clone() {
                    self.queue = vec![curr];
                    self.queue_index = 0;
                } else {
                    self.queue.clear();
                    self.queue_index = 0;
                }
                self.manual_queue_tail_index = None;
                self.clear_prefetched_next();
            }
            Message::TogglePlayPause => {
                if self.pip_native_open {
                    self.pip_native_last_render_key = None;
                    self.pip_native_animating = true;
                }
                if self.cast_active_session.is_some() {
                    let next_playing = !self.playback.is_playing;
                    self.playback.is_playing = next_playing;
                    if let Some(ref mut cs) = self.cast_active_session {
                        cs.is_playing = next_playing;
                    }
                    self.runtime.send(RuntimeCmd::CastSetPlaying(next_playing));
                } else if self.connect_remote_owner_id.is_some() && !self.connect_applying_sync {
                    let cmd = if self.playback.is_playing {
                        "pause"
                    } else {
                        "play"
                    };
                    self.runtime.send(RuntimeCmd::SendConnectCommand {
                        command: cmd.into(),
                        position_ms: None,
                    });
                } else if self.listen_active_room.is_some()
                    && !self.listen_is_host
                    && self.listen_guest_controls
                    && !self.listen_suppress_broadcast
                {
                    let cmd = if self.playback.is_playing {
                        "pause"
                    } else {
                        "play"
                    };
                    self.runtime
                        .send(RuntimeCmd::ListenSendGuestCommand(cmd.into()));
                } else if self.playback.is_playing {
                    self.persist_last_playback_if_live(true);
                    self.playback_loading = false;
                    self.await_stream_start = false;
                    self.runtime.player.pause();
                    self.broadcast_listen_playback("pause");
                } else if self.playback.status == PlaybackStatus::Idle
                    && !self.playback_loading
                    && let Some(track) = self.current_track.clone()
                {
                    if !self.connect_applying_sync && !self.connect_standalone_mode {
                        self.runtime.send(RuntimeCmd::ConnectClaimLocalPlay);
                    }
                    let generation = self.runtime.bump_play_generation();
                    let resume_ms = self.restored_resume_ms_for_current().unwrap_or(0);
                    self.playback_loading = true;
                    self.await_stream_start = true;
                    self.playback.position_ms = resume_ms;
                    self.playback.duration_ms = track.duration_ms.max(0);
                    self.smooth_pos_ms = resume_ms as f64;
                    self.last_reported_pos_ms = resume_ms;
                    self.playback.status = PlaybackStatus::Buffering;
                    self.runtime.send(RuntimeCmd::ResolveAndPlay {
                        track: Box::new(track.clone()),
                        generation,
                        low_quality: self.low_quality,
                        enabled_sources: self.enabled_stream_sources(),
                        start_position_ms: resume_ms,
                    });
                    if self.video_mode {
                        if self.mv_stream_url.is_some() {
                            self.mv_pending_seek_ms = Some(resume_ms);
                        } else {
                            self.mv_pending_start_ms = Some(resume_ms);
                            self.runtime.send(RuntimeCmd::ResolveMusicVideo {
                                track_id: track.id,
                                preferred_height: self.mv_selected_height,
                                generation: Some(generation),
                            });
                        }
                    }
                    self.broadcast_listen_playback("play");
                } else if !self.playback_loading {
                    if !self.connect_applying_sync && !self.connect_standalone_mode {
                        self.runtime.send(RuntimeCmd::ConnectClaimLocalPlay);
                    }
                    self.runtime.player.play();
                    self.broadcast_listen_playback("play");
                }
            }
            Message::NextTrack => {
                if self.connect_remote_owner_id.is_some() && !self.connect_applying_sync {
                    self.runtime.send(RuntimeCmd::SendConnectCommand {
                        command: "next".into(),
                        position_ms: None,
                    });
                } else if self.listen_active_room.is_some()
                    && !self.listen_is_host
                    && self.listen_guest_controls
                    && !self.listen_suppress_broadcast
                {
                    self.runtime
                        .send(RuntimeCmd::ListenSendGuestCommand("next".into()));
                } else {
                    self.advance_queue(1);
                }
            }
            Message::PreviousTrack => {
                if self.connect_remote_owner_id.is_some() && !self.connect_applying_sync {
                    self.runtime.send(RuntimeCmd::SendConnectCommand {
                        command: "previous".into(),
                        position_ms: None,
                    });
                } else if self.listen_active_room.is_some()
                    && !self.listen_is_host
                    && self.listen_guest_controls
                    && !self.listen_suppress_broadcast
                {
                    self.runtime
                        .send(RuntimeCmd::ListenSendGuestCommand("previous".into()));
                } else if self.effective_position_ms() > 3_000 {
                    self.restored_resume_position_ms = None;
                    self.smooth_pos_ms = 0.0;
                    if self.playback.status == PlaybackStatus::Idle {
                        self.playback.position_ms = 0;
                        self.last_reported_pos_ms = 0;
                    }
                    self.runtime.player.seek_ms(0);
                    if self.video_mode && self.mv_stream_url.is_some() {
                        self.mv_pending_seek_ms = Some(0);
                        self.mv_last_seek_restart_at = None;
                    }
                    self.persist_last_playback_if_live(true);
                    self.broadcast_listen_playback("seek");
                } else {
                    self.advance_queue(-1);
                }
            }
            Message::SeekTo(norm) => {
                let dur = self.effective_duration_ms().max(1);
                let target_ms = ((norm.clamp(0.0, 1.0)) * (dur as f32)) as i64;
                if self.cast_active_session.is_some() {
                    self.scrub_override = None;
                    self.smooth_pos_ms = target_ms as f64;
                    self.playback.position_ms = target_ms;
                    if let Some(ref mut cs) = self.cast_active_session {
                        cs.position_ms = target_ms;
                    }
                    self.runtime.send(RuntimeCmd::CastSeek(target_ms));
                } else if self.connect_remote_owner_id.is_some() && !self.connect_applying_sync {
                    self.runtime.send(RuntimeCmd::SendConnectCommand {
                        command: "seek".into(),
                        position_ms: Some(target_ms),
                    });
                } else if self.playback.status == PlaybackStatus::Idle && !self.playback_loading {
                    if let Some(track) = self.current_track.clone() {
                        self.restored_resume_position_ms =
                            (target_ms > 0).then_some((track.id, target_ms));
                    }
                    self.scrub_override = None;
                    self.playback.position_ms = target_ms;
                    self.smooth_pos_ms = target_ms as f64;
                    self.last_reported_pos_ms = target_ms;
                    self.persist_last_playback_if_live(true);
                } else {
                    self.scrub_override = Some(norm);
                    self.smooth_pos_ms = target_ms as f64;
                    self.runtime.player.seek_ms(target_ms);
                    if self.video_mode && self.mv_stream_url.is_some() {
                        self.mv_pending_seek_ms = Some(target_ms);
                    }
                    self.persist_last_playback_if_live(true);
                    self.broadcast_listen_playback("seek");
                }
            }
            Message::VolumeChanged(v) => {
                let clamped = v.clamp(0.0, 1.0);
                self.muted = clamped <= 0.001;
                if clamped > 0.01 {
                    self.pre_mute_volume = clamped;
                }
                self.desired_volume = clamped;
                self.playback.volume = clamped;
                if self.cast_active_session.is_some() {
                    self.runtime.send(RuntimeCmd::CastSetVolume {
                        volume: clamped,
                        muted: self.muted,
                    });
                } else if !self.connect_local_silenced && self.connect_remote_owner_id.is_none() {
                    self.runtime.player.set_volume(clamped);
                }
                if self.remember_volume {
                    self.prefs.put_float("playerVolume", clamped);
                    let _ = self.prefs.flush();
                }
                self.connect_last_local_volume_at = Some(Instant::now());
                self.maybe_broadcast_connect_volume(false);
            }
            Message::ToggleMute => {
                if self.muted {
                    let restore = self.pre_mute_volume.max(0.25);
                    self.muted = false;
                    self.desired_volume = restore;
                    self.playback.volume = restore;
                    if self.cast_active_session.is_some() {
                        self.runtime.send(RuntimeCmd::CastSetVolume {
                            volume: restore,
                            muted: false,
                        });
                    } else if !self.connect_local_silenced && self.connect_remote_owner_id.is_none()
                    {
                        self.runtime.player.set_volume(restore);
                    }
                } else {
                    self.pre_mute_volume = self.desired_volume.max(0.25);
                    self.muted = true;
                    self.desired_volume = 0.0;
                    self.playback.volume = 0.0;
                    if self.cast_active_session.is_some() {
                        self.runtime.send(RuntimeCmd::CastSetVolume {
                            volume: 0.0,
                            muted: true,
                        });
                    } else if !self.connect_local_silenced && self.connect_remote_owner_id.is_none()
                    {
                        self.runtime.player.set_volume(0.0);
                    }
                }
                if self.remember_volume && !self.muted {
                    self.prefs.put_float("playerVolume", self.desired_volume);
                    let _ = self.prefs.flush();
                }
                self.connect_last_local_volume_at = Some(Instant::now());
                self.maybe_broadcast_connect_volume(true);
            }
            Message::ToggleShuffle => {
                self.shuffle_enabled = !self.shuffle_enabled;
                if self.shuffle_enabled && self.queue.len() > 1 {
                    if self.queue_index < self.queue.len() && self.queue_index != 0 {
                        self.queue.swap(0, self.queue_index);
                        self.queue_index = 0;
                    }
                    if self.queue.len() > 2 {
                        shuffle_slice_deterministic(&mut self.queue[1..], now_ms().unsigned_abs());
                    }
                    self.manual_queue_tail_index = None;
                }
                if self.remember_shuffle_and_repeat {
                    self.prefs.put_bool("shuffleEnabled", self.shuffle_enabled);
                    let _ = self.prefs.flush();
                }
                self.clear_prefetched_next();
            }
            Message::CycleRepeat => {
                self.repeat_mode = match self.repeat_mode {
                    RepeatMode::Off => RepeatMode::All,
                    RepeatMode::All => RepeatMode::One,
                    RepeatMode::One => RepeatMode::Off,
                };
                if self.remember_shuffle_and_repeat {
                    let rep = match self.repeat_mode {
                        RepeatMode::Off => "off",
                        RepeatMode::All => "all",
                        RepeatMode::One => "one",
                    };
                    self.prefs.put_string("repeatMode", rep);
                    let _ = self.prefs.flush();
                }
                self.clear_prefetched_next();
            }
            Message::TempoChanged(tempo) => {
                let t = tempo.clamp(0.5, 2.0);
                self.playback.tempo = t;
                self.runtime
                    .player
                    .set_tuning(t, self.playback.pitch_semitones);
                if self.remember_speed_and_pitch {
                    self.prefs.put_float("playerTempo", t);
                    let _ = self.prefs.flush();
                }
            }
            Message::PitchChanged(semitones) => {
                let p = semitones.clamp(-12, 12);
                self.playback.pitch_semitones = p;
                self.runtime.player.set_tuning(self.playback.tempo, p);
                if self.remember_speed_and_pitch {
                    self.prefs.put_int("playerPitch", p);
                    let _ = self.prefs.flush();
                }
            }
            Message::ResetTempoPitch => {
                self.playback.tempo = 1.0;
                self.playback.pitch_semitones = 0;
                self.runtime.player.set_tuning(1.0, 0);
                if self.remember_speed_and_pitch {
                    self.prefs.put_float("playerTempo", 1.0);
                    self.prefs.put_int("playerPitch", 0);
                    let _ = self.prefs.flush();
                }
            }
            Message::ToggleNormalizeVolume(enabled) => {
                self.playback.normalize_volume = enabled;
                self.runtime.player.set_normalize_volume(enabled);
                self.prefs.put_bool("normalizeVolume", enabled);
                let _ = self.prefs.flush();
            }
            Message::ToggleCrossfadeEnabled(enabled) => {
                let c = if enabled {
                    if self.playback.crossfade_seconds > 0 {
                        self.playback.crossfade_seconds
                    } else {
                        6
                    }
                } else {
                    0
                };
                self.playback.crossfade_seconds = c;
                self.runtime.player.set_crossfade_seconds(c);
                self.prefs.put_int("crossfadeSeconds", c);
                let _ = self.prefs.flush();
            }
            Message::CrossfadeChanged(sec) => {
                let c = sec.clamp(0, 12);
                self.playback.crossfade_seconds = c;
                self.runtime.player.set_crossfade_seconds(c);
                self.prefs.put_int("crossfadeSeconds", c);
                let _ = self.prefs.flush();
            }
            Message::ResetCrossfade => {
                self.playback.crossfade_seconds = 6;
                self.runtime.player.set_crossfade_seconds(6);
                self.prefs.put_int("crossfadeSeconds", 6);
                let _ = self.prefs.flush();
            }
            Message::SetSleepTimerMinutes(mins) => {
                self.sleep_timer_end_of_track = false;
                self.sleep_timer_until_ms = mins.map(|m| now_ms() + m * 60_000);
                self.active_modal = None;
                self.status_toast = Some(match mins {
                    Some(m) => format!("Sleep timer set for {m} min"),
                    None => "Sleep timer turned off".into(),
                });
            }
            Message::SetSleepTimerEndOfTrack => {
                self.sleep_timer_until_ms = None;
                self.sleep_timer_end_of_track = true;
                self.clear_prefetched_next();
                self.active_modal = None;
                self.status_toast = Some("Sleep timer: end of current track".into());
            }

            Message::PlayButtonPressDown => {
                self.play_bounce.press_down();
            }
            Message::PlayButtonRelease => {
                self.play_bounce.release();
                return self.update(Message::TogglePlayPause);
            }
            Message::PlayButtonCancel => {
                self.play_bounce.cancel();
            }
            Message::ToggleLike(track) => {
                if matches!(self.active_modal, Some(ActiveModal::TrackMenu(_))) {
                    self.active_modal = None;
                }
                let now_liked = self.library.toggle_liked(track.clone());
                if !track.id.starts_with("local:") && !rl_jvm::is_blank(&track.id) {
                    self.runtime.send(RuntimeCmd::SyncRemoteLike {
                        video_id: track.id.clone(),
                        liked: now_liked,
                    });
                }
                if self.lastfm_send_likes
                    && !self.lastfm_session_key.is_empty()
                    && !self.lastfm_api_key.is_empty()
                    && !self.lastfm_api_secret.is_empty()
                {
                    self.runtime.send(RuntimeCmd::LastFmLove {
                        title: track.title.clone(),
                        artist: track.artist.clone(),
                        loved: now_liked,
                        api_key: self.lastfm_api_key.clone(),
                        api_secret: self.lastfm_api_secret.clone(),
                        session_key: self.lastfm_session_key.clone(),
                    });
                }
                self.status_toast = Some(if now_liked {
                    format!("Added '{}' to Liked", track.title)
                } else {
                    format!("Removed '{}' from Liked", track.title)
                });
            }
            Message::TogglePinTrack(track) => {
                if matches!(self.active_modal, Some(ActiveModal::TrackMenu(_))) {
                    self.active_modal = None;
                }
                let now_pinned = self.library.toggle_pinned(track);
                self.rebuild_speed_dial_cells();
                self.preload_speed_dial_artworks();
                self.broadcast_profile_sync();
                self.status_toast = Some(if now_pinned {
                    "Pinned to speed dial".into()
                } else {
                    "Unpinned from speed dial".into()
                });
            }
            Message::CopyTrackLink(track) => {
                if matches!(
                    self.active_modal,
                    Some(
                        ActiveModal::TrackMenu(_)
                            | ActiveModal::PlayerMenu
                            | ActiveModal::LyricsPageMenu
                    )
                ) {
                    self.active_modal = None;
                }
                self.status_toast = Some("Link copied".into());
                return Self::write_clipboard(format!(
                    "https://music.youtube.com/watch?v={}",
                    track.id
                ));
            }
            Message::OpenTrackArtist(track) => {
                self.active_modal = None;
                self.search_dropdown_open = false;
                self.recap_story_open = false;
                self.pending_nav_after_overlay_close = None;
                if self.overlay != Overlay::None {
                    self.close_overlay_animated();
                } else {
                    self.snap_browse_header_queue_inset();
                }
                self.runtime.send(RuntimeCmd::ResolveTrackArtist {
                    track_id: track.id,
                    artist: track.artist,
                });
                return Self::unfocus_inputs();
            }
            Message::OpenTrackAlbum(track) => {
                self.active_modal = None;
                self.search_dropdown_open = false;
                self.recap_story_open = false;
                self.pending_nav_after_overlay_close = None;
                if self.overlay != Overlay::None {
                    self.close_overlay_animated();
                } else {
                    self.snap_browse_header_queue_inset();
                }
                self.runtime.send(RuntimeCmd::ResolveTrackAlbum {
                    track_id: track.id,
                    title: track.title,
                    artist: track.artist,
                    album: track.album,
                });
                return Self::unfocus_inputs();
            }
            Message::DownloadTrack(track) => {
                let mut dl_track = track;
                if let Some(cur) = self.current_track.as_ref()
                    && cur.id == dl_track.id
                    && let Some(cp) = self.active_counterpart.as_ref()
                    && (cp.track.is_official
                        || cp.track.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV"))
                    && !rl_jvm::is_blank(&cp.track.id)
                {
                    let mut chosen = cp.track.clone();
                    if rl_jvm::is_blank(&chosen.album) && !rl_jvm::is_blank(&dl_track.album) {
                        chosen.album = dl_track.album.clone();
                    }
                    dl_track = chosen;
                }
                self.active_modal = None;
                self.status_toast = Some(format!("Downloading '{}'…", dl_track.title));
                self.runtime.send(RuntimeCmd::DownloadTrack {
                    track: Box::new(dl_track),
                    low_quality: self.low_quality,
                    enabled_sources: self.enabled_stream_sources(),
                    enabled_lyrics_providers: self.enabled_lyrics_providers(),
                });
            }
            Message::DeleteDownloadedTrack(track) => {
                self.active_modal = None;
                self.status_toast = Some(format!("Removing download '{}'…", track.title));
                self.runtime.send(RuntimeCmd::DeleteDownloadedTrack {
                    track: Box::new(track),
                });
            }
            Message::OpenListenTogetherFromMenu => {
                self.active_modal = None;
                self.overlay = Overlay::None;
                self.snap_browse_header_queue_inset();
                self.navigate_to(Route::ListenTogether);
            }
            Message::ToggleSleepTimerSubmenu => {
                self.sleep_timer_menu_expanded = !self.sleep_timer_menu_expanded;
            }
            Message::ToggleSaveCollection {
                browse_id,
                title,
                subtitle,
                kind,
                artwork_url,
            } => {
                self.active_modal = None;
                let saved = self
                    .library
                    .toggle_saved_collection(WindowsSavedCollection {
                        title: title.clone(),
                        kind: kind.clone(),
                        browse_id,
                        subtitle,
                        artwork_url,
                        saved_at_ms: now_ms(),
                    });
                let verb = if kind.eq_ignore_ascii_case("Artist") {
                    if saved {
                        format!("Subscribed to {title}")
                    } else {
                        format!("Unsubscribed from {title}")
                    }
                } else if saved {
                    format!("Saved '{title}' to library")
                } else {
                    format!("Removed '{title}' from library")
                };
                self.status_toast = Some(verb);
            }
            Message::EnqueueCollectionNext(tracks) => {
                self.active_modal = None;
                let count = tracks.len();
                for t in tracks {
                    let _ = self.update(Message::EnqueueNext(t));
                }
                if count > 0 {
                    self.status_toast = Some(format!("Playing {count} track(s) next"));
                }
            }
            Message::EnqueueCollectionEnd(tracks) => {
                self.active_modal = None;
                let count = tracks.len();
                for t in tracks {
                    let _ = self.update(Message::EnqueueEnd(t));
                }
                if count > 0 {
                    self.status_toast = Some(format!("Added {count} track(s) to queue"));
                }
            }
            Message::ShufflePlayTracks(mut tracks) => {
                self.active_modal = None;
                if !tracks.is_empty() {
                    shuffle_slice_deterministic(&mut tracks, now_ms().unsigned_abs());
                    self.shuffle_enabled = true;
                    self.start_playback_queue(tracks, 0);
                }
            }
            Message::ShuffleSharedTracks(tracks) => {
                return self.update_inner(Message::ShufflePlayTracks(tracks.to_vec()));
            }
            Message::CopyCollectionLink { browse_id, kind } => {
                self.active_modal = None;
                let link = if kind.eq_ignore_ascii_case("Playlist") {
                    let clean = browse_id.strip_prefix("VL").unwrap_or(&browse_id);
                    format!("https://music.youtube.com/playlist?list={clean}")
                } else {
                    format!("https://music.youtube.com/browse/{browse_id}")
                };
                self.status_toast = Some("Copied link".into());
                return Self::write_clipboard(link);
            }

            Message::SeekToLyric(ms) => {
                self.lyrics_manual_offset = 0.0;
                self.pip_manual_browse = false;
                self.pip_manual_offset = 0.0;
                self.pip_manual_last_scroll = None;
                let lyric_target = (ms - self.current_lyrics_offset_ms()).max(0);
                let target = self.playback_position_for_lyric_ms(lyric_target).max(0);
                if self.playback.status == PlaybackStatus::Idle && !self.playback_loading {
                    if let Some(track) = self.current_track.clone() {
                        self.restored_resume_position_ms =
                            (target > 0).then_some((track.id, target));
                    }
                    self.playback.position_ms = target;
                    self.smooth_pos_ms = target as f64;
                    self.last_reported_pos_ms = target;
                    self.persist_last_playback_if_live(true);
                } else {
                    self.smooth_pos_ms = target as f64;
                    self.runtime.player.seek_ms(target);
                    if self.video_mode
                        && let Some(ref url) = self.mv_stream_url
                        && let Some(ref tr) = self.current_track
                    {
                        self.runtime.start_mv_decoder(
                            &tr.id,
                            url,
                            self.mv_user_agent.as_deref(),
                            self.mv_natural_dims,
                            target,
                        );
                    }
                    self.persist_last_playback_if_live(true);
                }
            }
            Message::ToggleRomanize(enabled) => {
                self.romanize_enabled = enabled;
                self.prefs.put_bool("lyricsPronunciationEnabled", enabled);
                let _ = self.prefs.flush();
                self.recompute_romanization();
            }
            Message::ToggleTranslateLyrics(enabled) => {
                self.lyrics_translate_enabled = enabled;
                self.prefs.put_bool("lyricsTranslationEnabled", enabled);
                let prefs_snap = self.prefs.clone();
                std::thread::spawn(move || {
                    let _ = prefs_snap.flush();
                });
                let has_translations = self
                    .lyrics_translated_lines
                    .iter()
                    .any(|s| !rl_jvm::is_blank(s));
                if enabled && !has_translations {
                    self.request_translation();
                } else {
                    self.lyrics_translate_anim
                        .set_visible(enabled && has_translations);
                }
            }
            Message::ToggleIntervalIndicator(enabled) => {
                let style = if enabled { "note" } else { "off" }.to_string();
                self.lyrics_wait_style = style.clone();
                self.prefs.put_string("lyricsWaitStyle", style);
                let _ = self.prefs.flush();
            }
            Message::CycleLyricsFontStyle => {
                let next = if self.lyrics_font_style.eq_ignore_ascii_case("Display")
                    || self.lyrics_font_style.eq_ignore_ascii_case("Sans")
                {
                    "Classic"
                } else if self.lyrics_font_style.eq_ignore_ascii_case("Classic")
                    || self.lyrics_font_style.eq_ignore_ascii_case("Serif")
                {
                    "Mono"
                } else {
                    "Display"
                }
                .to_string();
                self.lyrics_font_style = next.clone();
                self.prefs.put_string("lyricsFontStyle", next);
                let _ = self.prefs.flush();
            }
            Message::RefetchLyrics => {
                self.active_modal = None;
                if let Some(track) = self.current_track.clone() {
                    self.custom_lyrics_by_track.remove(&track.id);
                    self.custom_lyrics_providers_by_track.remove(&track.id);
                    self.custom_lyrics_songwriters_by_track.remove(&track.id);
                    self.persist_custom_lyrics_map();
                    self.fetch_lyrics_for(&track);
                    self.status_toast = Some("Refetching lyrics…".into());
                }
            }
            Message::CopyLyrics => {
                self.active_modal = None;
                let lines = self.lyric_line_texts();
                if lines.is_empty() {
                    self.status_toast = Some("No lyrics to copy".into());
                } else {
                    self.status_toast = Some("Lyrics copied".into());
                    return Self::write_clipboard(lines.join("\n"));
                }
            }
            Message::SetLyricsFontStyle(style) => {
                self.lyrics_font_style = style.clone();
                self.prefs.put_string("lyricsFontStyle", style);
                let _ = self.prefs.flush();
            }
            Message::SetLyricsTextSize(size) => {
                self.lyrics_text_size = size.clone();
                self.lyrics_font_size = match size.as_str() {
                    "Small" => 26.0,
                    "Large" => 44.0,
                    _ => 34.0,
                };
                self.prefs
                    .put_float("lyricsTextSizeLandscape", self.lyrics_font_size);
                self.prefs
                    .put_float("lyricsFontSizePx", self.lyrics_font_size);
                let _ = self.prefs.flush();
            }
            Message::SetLyricsFontSize(px) => {
                let clamped = px.clamp(20.0, 68.0);
                self.lyrics_font_size = clamped;
                self.prefs.put_float("lyricsTextSizeLandscape", clamped);
                self.prefs.put_float("lyricsFontSizePx", clamped);
                let _ = self.prefs.flush();
            }
            Message::SetLyricsFontSizeNarrow(px) => {
                let clamped = px.clamp(20.0, 68.0);
                self.lyrics_font_size_narrow = clamped;
                self.prefs.put_float("lyricsTextSize", clamped);
                let _ = self.prefs.flush();
            }
            Message::ResetLyricsFontSize(wide) => {
                if wide {
                    self.lyrics_font_size = 36.0;
                    self.prefs.put_float("lyricsTextSizeLandscape", 36.0);
                    self.prefs.put_float("lyricsFontSizePx", 36.0);
                } else {
                    self.lyrics_font_size_narrow = 28.0;
                    self.prefs.put_float("lyricsTextSize", 28.0);
                }
                let _ = self.prefs.flush();
            }
            Message::SetGlobalLyricsOffsetMs(ms) => {
                let clamped = ms.clamp(-5000, 5000);
                self.global_lyrics_offset_ms = clamped;
                self.prefs.put_int("lyricsOffsetMs", clamped);
                let _ = self.prefs.flush();
            }
            Message::ResetGlobalLyricsOffsetMs => {
                self.global_lyrics_offset_ms = 0;
                self.prefs.put_int("lyricsOffsetMs", 0);
                let _ = self.prefs.flush();
            }
            Message::SetLyricsWaitStyle(style) => {
                self.lyrics_wait_style = style.clone();
                self.prefs.put_string("lyricsWaitStyle", style);
                let _ = self.prefs.flush();
            }
            Message::SetThemeStyle(style) => {
                let normalized = match style.as_str() {
                    "flat" => "flat".to_string(),
                    "flatQueue" => "flatQueue".to_string(),
                    _ => "accent".to_string(),
                };
                self.theme_style = normalized.clone();
                self.flat_theme = normalized == "flat";
                self.prefs.put_string("themeStyle", normalized);
                self.prefs.put_bool("flatTheme", self.flat_theme);
                let _ = self.prefs.flush();
            }
            Message::SetCustomBgColor(color) => {
                self.custom_bg_color = color;
                self.custom_bg_hsv = color
                    .map(crate::theme::color_to_hsv)
                    .unwrap_or((220.0, 0.45, 0.16));
                if !self.runtime.headless {
                    crate::theme::set_custom_app_bg(color);
                }
                self.prefs.put_string(
                    "customBgColor",
                    color.map(crate::theme::color_to_hex).unwrap_or_default(),
                );
                let _ = self.prefs.flush();
                crate::shaders::invalidate_liquid_glass_backdrop();
            }
            Message::SetCustomBgHsv(h, s, v) => {
                let hc = h.rem_euclid(360.0);
                let sc = s.clamp(0.0, 1.0);
                let vc = v.clamp(0.0, 0.48);
                let color = crate::theme::hsv_to_color(hc, sc, vc);
                self.custom_bg_hsv = (hc, sc, vc);
                self.custom_bg_color = Some(color);
                if !self.runtime.headless {
                    crate::theme::set_custom_app_bg(Some(color));
                }
                self.prefs
                    .put_string("customBgColor", crate::theme::color_to_hex(color));
                let _ = self.prefs.flush();
                crate::shaders::invalidate_liquid_glass_backdrop();
            }
            Message::SetCustomAccentColor(color) => {
                self.custom_accent_color = color;
                self.custom_accent_hsv = color
                    .map(crate::theme::color_to_hsv)
                    .unwrap_or((215.0, 0.78, 0.96));
                if color.is_some() && self.theme_style == "flat" {
                    self.theme_style = "accent".into();
                    self.flat_theme = false;
                    self.prefs.put_string("themeStyle", "accent".to_string());
                    self.prefs.put_bool("flatTheme", false);
                }
                self.prefs.put_string(
                    "customAccentColor",
                    color.map(crate::theme::color_to_hex).unwrap_or_default(),
                );
                let _ = self.prefs.flush();
                crate::shaders::invalidate_liquid_glass_backdrop();
            }
            Message::SetCustomAccentHsv(h, s, v) => {
                let hc = h.rem_euclid(360.0);
                let sc = s.clamp(0.0, 1.0);
                let vc = v.clamp(0.35, 1.0);
                let color = crate::theme::hsv_to_color(hc, sc, vc);
                self.custom_accent_hsv = (hc, sc, vc);
                self.custom_accent_color = Some(color);
                if self.theme_style == "flat" {
                    self.theme_style = "accent".into();
                    self.flat_theme = false;
                    self.prefs.put_string("themeStyle", "accent".to_string());
                    self.prefs.put_bool("flatTheme", false);
                }
                self.prefs
                    .put_string("customAccentColor", crate::theme::color_to_hex(color));
                let _ = self.prefs.flush();
                crate::shaders::invalidate_liquid_glass_backdrop();
            }
            Message::ToggleLiquidGlass(v) => {
                self.liquid_glass_material = v;
                self.prefs.put_bool("liquidGlassMaterial", v);
                let _ = self.prefs.flush();
            }
            Message::TogglePauseVisualsInBackground(v) => {
                self.pause_visuals_in_background = v;
                self.prefs.put_bool("pauseVisualsInBackground", v);
                let _ = self.prefs.flush();
            }
            Message::SetSeekBarStyle(style) => {
                self.seek_bar_style = style.clone();
                self.prefs.put_string("seekBarStyle", style);
                let _ = self.prefs.flush();
            }
            Message::SetVolumeBarStyle(style) => {
                self.volume_bar_style = style.clone();
                self.prefs.put_string("volumeBarStyle", style);
                let _ = self.prefs.flush();
            }
            Message::TogglePipLyrics => {
                #[cfg(target_os = "android")]
                {
                    return Task::none();
                }
                #[cfg(not(target_os = "android"))]
                if self.pip_lyrics_enabled {
                    self.pip_lyrics_enabled = false;
                    self.pip_minimized = true;
                    self.prefs.put_bool("floatingLyricsEnabled", false);
                    let _ = self.prefs.flush();
                    self.status_toast = Some("Floating lyrics mode closed".into());
                    return self.close_pip_window_task();
                } else {
                    self.pip_lyrics_enabled = true;
                    self.pip_minimized = false;
                    self.prefs.put_bool("floatingLyricsEnabled", true);
                    let _ = self.prefs.flush();
                    self.status_toast = Some("Floating lyrics mode enabled".into());
                    let open_task = self.open_pip_window_task();
                    if let Some(main_id) = self.main_window_id {
                        self.main_window_minimized = true;
                        self.main_window_minimized_at = Some(Instant::now());
                        self.main_window_focused = false;
                        self.main_window_unfocused_at = Some(Instant::now());
                        return Task::batch([open_task, window::minimize(main_id, true)]);
                    }
                    return open_task;
                }
            }
            Message::ClosePipWindow => {
                self.pip_lyrics_enabled = false;
                self.pip_minimized = true;
                self.prefs.put_bool("floatingLyricsEnabled", false);
                let _ = self.prefs.flush();
                return self.close_pip_window_task();
            }
            Message::LyricsWheelScroll(delta_y) => {
                crate::shaders::invalidate_liquid_glass_backdrop();
                self.player_corners_idle_secs = 0.0;
                if self.lyrics_controls_visible {
                    self.lyrics_idle_secs = 0.0;
                }
                self.lyrics_manual_offset =
                    (self.lyrics_manual_offset + delta_y).clamp(-12000.0, 12000.0);
            }
            Message::LyricsDragScroll(delta_y) => {
                crate::shaders::invalidate_liquid_glass_backdrop();
                self.player_corners_idle_secs = 0.0;
                if self.lyrics_controls_visible {
                    self.lyrics_idle_secs = 0.0;
                }
                self.lyrics_manual_offset =
                    (self.lyrics_manual_offset + delta_y).clamp(-12000.0, 12000.0);
            }
            Message::LyricsBottomRevealTap => {
                self.player_corners_idle_secs = 0.0;
                self.lyrics_controls_visible = true;
                self.lyrics_idle_secs = 0.0;
            }
            Message::SyncLyricsScroll => {
                self.lyrics_manual_offset = 0.0;
            }
            Message::LyricsHoverLine(line_idx) => {
                self.lyrics_hovered_line = line_idx;
            }
            Message::SetLyricsTargetLanguage(lang) => {
                self.lyrics_target_lang = lang.clone();
                self.lyrics_translate_enabled = true;
                self.prefs.put_string("lyricsTranslationLanguage", lang);
                self.prefs.put_bool("lyricsTranslationEnabled", true);
                let prefs_snap = self.prefs.clone();
                std::thread::spawn(move || {
                    let _ = prefs_snap.flush();
                });
                self.lyrics_translated_lines.clear();
                self.shown_translated_lines.clear();
                self.lyrics_translate_anim.set_visible(false);
                self.active_modal = None;
                self.request_translation();
            }
            Message::SetLyricsTranslationProvider(provider) => {
                let norm = rl_lyrics::translate::normalize_provider(&provider).to_string();
                self.lyrics_translation_provider = norm.clone();
                self.prefs.put_string("lyricsTranslationProvider", norm);
                let prefs_snap = self.prefs.clone();
                std::thread::spawn(move || {
                    let _ = prefs_snap.flush();
                });
                self.lyrics_translated_lines.clear();
                self.shown_translated_lines.clear();
                self.lyrics_translate_anim.set_visible(false);
                self.active_modal = None;
                if self.lyrics_translate_enabled {
                    self.request_translation();
                }
            }
            Message::SelectLandscapeLyricsTranslation(selection) => {
                match selection {
                    Some(provider) => {
                        let norm = rl_lyrics::translate::normalize_provider(&provider).to_string();
                        let provider_changed =
                            !self.lyrics_translation_provider.eq_ignore_ascii_case(&norm);
                        if provider_changed {
                            self.lyrics_translation_provider = norm.clone();
                            self.prefs.put_string("lyricsTranslationProvider", norm);
                            self.lyrics_translated_lines.clear();
                            self.shown_translated_lines.clear();
                            self.lyrics_translate_anim.set_visible(false);
                        }
                        self.lyrics_translate_enabled = true;
                        self.prefs.put_bool("lyricsTranslationEnabled", true);
                        let prefs_snap = self.prefs.clone();
                        std::thread::spawn(move || {
                            let _ = prefs_snap.flush();
                        });
                        let has_translations = self
                            .lyrics_translated_lines
                            .iter()
                            .any(|s| !rl_jvm::is_blank(s));
                        if !has_translations {
                            self.request_translation();
                        } else {
                            self.lyrics_translate_anim.set_visible(true);
                        }
                    }
                    None => {
                        self.lyrics_translate_enabled = false;
                        self.prefs.put_bool("lyricsTranslationEnabled", false);
                        let prefs_snap = self.prefs.clone();
                        std::thread::spawn(move || {
                            let _ = prefs_snap.flush();
                        });
                        self.lyrics_translate_anim.set_visible(false);
                    }
                }
                self.active_modal = None;
            }
            Message::AdjustLyricsOffsetMs(delta) => {
                if let Some(id) = self
                    .lyrics_source_track
                    .as_ref()
                    .or(self.current_track.as_ref())
                    .map(|t| t.id.clone())
                {
                    let next = (self.lyrics_offsets_ms.get(&id).copied().unwrap_or(0) + delta)
                        .clamp(-600_000, 600_000);
                    self.lyrics_offsets_ms.insert(id, next);
                    self.lyrics_offset_input = next.to_string();
                }
            }
            Message::SetLyricsOffsetMs(val) => {
                if let Some(id) = self
                    .lyrics_source_track
                    .as_ref()
                    .or(self.current_track.as_ref())
                    .map(|t| t.id.clone())
                {
                    let clamped = val.clamp(-600_000, 600_000);
                    self.lyrics_offsets_ms.insert(id, clamped);
                    self.lyrics_offset_input = clamped.to_string();
                    self.persist_lyrics_offsets_map();
                    self.broadcast_profile_sync();
                }
            }
            Message::ResetLyricsOffset => {
                if let Some(id) = self
                    .lyrics_source_track
                    .as_ref()
                    .or(self.current_track.as_ref())
                    .map(|t| t.id.clone())
                {
                    self.lyrics_offsets_ms.remove(&id);
                }
                self.lyrics_offset_input = "0".into();
                self.persist_lyrics_offsets_map();
                self.broadcast_profile_sync();
            }
            Message::LyricsOffsetInputChanged(raw) => {
                let mut cleaned = String::with_capacity(raw.len().min(8));
                for (i, ch) in raw.trim().chars().enumerate() {
                    if ch.is_ascii_digit() || (i == 0 && (ch == '-' || ch == '+')) {
                        cleaned.push(ch);
                        if cleaned.len() >= 8 {
                            break;
                        }
                    }
                }
                self.lyrics_offset_input = cleaned.clone();
                if let Ok(parsed) = cleaned.parse::<i64>()
                    && let Some(id) = self
                        .lyrics_source_track
                        .as_ref()
                        .or(self.current_track.as_ref())
                        .map(|t| t.id.clone())
                {
                    self.lyrics_offsets_ms
                        .insert(id, parsed.clamp(-600_000, 600_000));
                }
            }
            Message::CommitLyricsOffsetInput => {
                let parsed = self
                    .lyrics_offset_input
                    .trim()
                    .parse::<i64>()
                    .map(|v| v.clamp(-600_000, 600_000));
                match parsed {
                    Ok(v) => {
                        if let Some(id) = self
                            .lyrics_source_track
                            .as_ref()
                            .or(self.current_track.as_ref())
                            .map(|t| t.id.clone())
                        {
                            if v == 0 {
                                self.lyrics_offsets_ms.remove(&id);
                            } else {
                                self.lyrics_offsets_ms.insert(id, v);
                            }
                        }
                        self.lyrics_offset_input = v.to_string();
                        self.persist_lyrics_offsets_map();
                        self.broadcast_profile_sync();
                    }
                    Err(_) => {
                        self.lyrics_offset_input = self.current_lyrics_offset_ms().to_string();
                    }
                }
            }
            Message::LyricsSearchTitleChanged(t) => {
                if let Some(ActiveModal::LyricsSearch { title, .. }) = &mut self.active_modal {
                    *title = t;
                }
            }
            Message::LyricsSearchArtistChanged(a) => {
                if let Some(ActiveModal::LyricsSearch { artist, .. }) = &mut self.active_modal {
                    *artist = a;
                }
            }
            Message::SubmitLyricsSearch => {
                if let Some(track) = self.current_track.clone()
                    && let Some(ActiveModal::LyricsSearch {
                        title,
                        artist,
                        show_results,
                        loading,
                        candidates,
                        expanded_idx,
                    }) = &mut self.active_modal
                {
                    let key = lyrics_search_cache_key(title, artist);
                    *show_results = true;
                    *expanded_idx = None;
                    if let Some((_, cached)) =
                        self.lyrics_search_cache.iter().find(|(k, _)| k == &key)
                    {
                        *loading = false;
                        *candidates = cached.clone();
                    } else {
                        *loading = true;
                        *candidates = Vec::new();
                        self.runtime.send(RuntimeCmd::SearchLyricsCandidates {
                            track: Box::new(self.lyrics_source_track.clone().unwrap_or(track)),
                            title: title.clone(),
                            artist: artist.clone(),
                        });
                    }
                }
            }
            Message::RefreshLyricsSearch => {
                if let Some(track) = self.current_track.clone()
                    && let Some(ActiveModal::LyricsSearch {
                        title,
                        artist,
                        show_results,
                        loading,
                        candidates,
                        expanded_idx,
                    }) = &mut self.active_modal
                {
                    let key = lyrics_search_cache_key(title, artist);
                    self.lyrics_search_cache.retain(|(k, _)| k != &key);
                    *show_results = true;
                    *loading = true;
                    *candidates = Vec::new();
                    *expanded_idx = None;
                    self.runtime.send(RuntimeCmd::SearchLyricsCandidates {
                        track: Box::new(self.lyrics_source_track.clone().unwrap_or(track)),
                        title: title.clone(),
                        artist: artist.clone(),
                    });
                }
            }
            Message::LyricsSearchBackToForm => {
                if let Some(ActiveModal::LyricsSearch {
                    show_results,
                    loading,
                    expanded_idx,
                    ..
                }) = &mut self.active_modal
                {
                    *show_results = false;
                    *loading = false;
                    *expanded_idx = None;
                }
            }
            Message::ToggleLyricsCandidateExpand(idx) => {
                if let Some(ActiveModal::LyricsSearch { expanded_idx, .. }) = &mut self.active_modal
                {
                    *expanded_idx = if *expanded_idx == Some(idx) {
                        None
                    } else {
                        Some(idx)
                    };
                }
            }
            Message::SelectLyricsCandidate(cand) => {
                let target_track = self
                    .lyrics_source_track
                    .clone()
                    .or_else(|| self.current_track.clone());
                let target_id = target_track.as_ref().map(|t| t.id.clone());
                let cur_id = self.current_track.as_ref().map(|t| t.id.clone());
                let clean_provider = if !rl_jvm::is_blank(&cand.provider)
                    && !cand.provider.eq_ignore_ascii_case("Custom")
                {
                    rl_jvm::trim(&cand.provider).to_string()
                } else {
                    String::new()
                };
                let writers = if !cand.songwriters.is_empty() {
                    cand.songwriters.clone()
                } else {
                    self.lyrics_songwriters.clone()
                };
                if let Some(id) = target_id.as_ref() {
                    self.custom_lyrics_by_track
                        .insert(id.clone(), cand.lyrics.clone());
                    if clean_provider.is_empty() {
                        self.custom_lyrics_providers_by_track.remove(id);
                    } else {
                        self.custom_lyrics_providers_by_track
                            .insert(id.clone(), clean_provider.clone());
                    }
                    if writers.is_empty() {
                        self.custom_lyrics_songwriters_by_track.remove(id);
                    } else {
                        self.custom_lyrics_songwriters_by_track
                            .insert(id.clone(), writers.clone());
                    }
                }
                if let Some(cid) = cur_id
                    && target_id.as_deref() != Some(cid.as_str())
                {
                    self.custom_lyrics_by_track
                        .insert(cid.clone(), cand.lyrics.clone());
                    if clean_provider.is_empty() {
                        self.custom_lyrics_providers_by_track.remove(&cid);
                    } else {
                        self.custom_lyrics_providers_by_track
                            .insert(cid.clone(), clean_provider.clone());
                    }
                    if writers.is_empty() {
                        self.custom_lyrics_songwriters_by_track.remove(&cid);
                    } else {
                        self.custom_lyrics_songwriters_by_track
                            .insert(cid, writers.clone());
                    }
                }
                self.persist_custom_lyrics_map();
                self.broadcast_profile_sync();
                self.apply_lyrics_result(Ok(LyricsResult {
                    lyrics: cand.lyrics,
                    provider: clean_provider,
                    manually_selected: true,
                    songwriters: writers.clone(),
                }));
                if writers.is_empty()
                    && let Some(t) = target_track
                {
                    self.runtime
                        .send(RuntimeCmd::ResolveLyricsSongwriters { track: Box::new(t) });
                }
                self.active_modal = None;
            }
            Message::ToggleTrackVersion(to_video) => {
                if self.video_mode == to_video {
                    return Task::none();
                }
                let Some(cp) = self.active_counterpart.clone() else {
                    return Task::none();
                };
                if cp.segments.is_empty()
                    && let Some(cur_id) = self.current_track.as_ref().map(|t| t.id.clone())
                {
                    if !self.counterpart_aligning {
                        let (song_id, video_id) = if self.counterpart_is_song_to_video {
                            (cur_id, cp.track.id)
                        } else {
                            (cp.track.id, cur_id)
                        };
                        self.counterpart_aligning = true;
                        self.runtime
                            .send(RuntimeCmd::AlignCounterpart { song_id, video_id });
                    }
                    let started = self
                        .pending_version_switch
                        .map_or_else(Instant::now, |(_, t)| t);
                    self.pending_version_switch = Some((to_video, started));
                    self.status_toast = Some("Matching the position…".into());
                    return Task::none();
                }
                self.execute_track_version_switch(to_video);
            }
            Message::ArtworkHoverChanged(hovered) => {
                self.artwork_hovered = hovered;
                if hovered {
                    self.artwork_hover_idle_secs = 0.0;
                }
            }
            Message::ArtworkPointerMoved => {
                self.artwork_hover_idle_secs = 0.0;
                self.player_corners_idle_secs = 0.0;
            }
            Message::ToggleMvFullscreen(fs) => {
                let next = fs && self.video_mode && self.mv_frame.is_some();
                if next && !self.mv_fullscreen {
                    self.mv_fullscreen = true;
                    self.mv_fullscreen_controls_idle = 0.0;
                    self.mv_fullscreen_origin =
                        super::views_browse::flight_rect_for("mv_video_box");
                    if !self.is_fullscreen {
                        self.is_fullscreen = true;
                        self.mv_fullscreen_opened_window = true;
                        #[cfg(target_os = "android")]
                        rl_platform::android_os::set_immersive_fullscreen(true);
                        #[cfg(target_os = "ios")]
                        rl_platform::ios_os::set_landscape_fullscreen(true);
                        return self.set_main_window_mode(window::Mode::Fullscreen);
                    }
                    #[cfg(target_os = "ios")]
                    rl_platform::ios_os::set_landscape_fullscreen(true);
                } else if !next && self.mv_fullscreen {
                    self.mv_fullscreen = false;
                    self.mv_fullscreen_controls_idle = 0.0;
                    if let Some(r) = super::views_browse::flight_rect_for("mv_video_box") {
                        self.mv_fullscreen_origin = Some(r);
                    }
                    #[cfg(target_os = "ios")]
                    rl_platform::ios_os::set_landscape_fullscreen(false);
                    if self.mv_fullscreen_opened_window {
                        self.mv_fullscreen_opened_window = false;
                        self.is_fullscreen = false;
                        #[cfg(target_os = "android")]
                        rl_platform::android_os::set_immersive_fullscreen(false);
                        return self.set_main_window_mode(window::Mode::Windowed);
                    }
                } else {
                    self.mv_fullscreen = next;
                }
            }
            Message::MvFullscreenPointerMoved => {
                self.mv_fullscreen_controls_idle = 0.0;
            }
            Message::ToggleMvCaptions(en) => {
                self.mv_captions_enabled = en;
            }
            Message::SelectMvQuality(h) => {
                self.mv_selected_height = Some(h);
                if self.video_mode
                    && let Some(ref tr) = self.current_track
                {
                    self.runtime.send(RuntimeCmd::ResolveMusicVideo {
                        track_id: tr.id.clone(),
                        preferred_height: Some(h),
                        generation: Some(self.runtime.current_play_generation()),
                    });
                }
            }
            Message::LyricsEditDraftChanged(text) => {
                if let Some(ActiveModal::LyricsEdit { draft }) = &mut self.active_modal {
                    *draft = text;
                }
            }
            Message::SaveCustomLyrics => {
                if let Some(ActiveModal::LyricsEdit { draft }) = self.active_modal.clone()
                    && let Some(track) = self.current_track.clone()
                {
                    let id = track.id.clone();
                    let preserved_provider = self
                        .lyrics_result
                        .as_ref()
                        .map(|r| rl_jvm::trim(&r.provider).to_string())
                        .filter(|p| !rl_jvm::is_blank(p) && !p.eq_ignore_ascii_case("Custom"))
                        .or_else(|| {
                            self.custom_lyrics_providers_by_track
                                .get(&id)
                                .cloned()
                                .filter(|p| {
                                    !rl_jvm::is_blank(p) && !p.eq_ignore_ascii_case("Custom")
                                })
                        })
                        .unwrap_or_default();
                    let writers = self.lyrics_songwriters.clone();
                    self.custom_lyrics_by_track
                        .insert(id.clone(), draft.clone());
                    if preserved_provider.is_empty() {
                        self.custom_lyrics_providers_by_track.remove(&id);
                    } else {
                        self.custom_lyrics_providers_by_track
                            .insert(id.clone(), preserved_provider.clone());
                    }
                    if writers.is_empty() {
                        self.custom_lyrics_songwriters_by_track.remove(&id);
                    } else {
                        self.custom_lyrics_songwriters_by_track
                            .insert(id, writers.clone());
                    }
                    self.persist_custom_lyrics_map();
                    self.apply_lyrics_result(Ok(LyricsResult {
                        lyrics: draft,
                        provider: preserved_provider,
                        manually_selected: true,
                        songwriters: writers.clone(),
                    }));
                    if writers.is_empty() {
                        self.runtime.send(RuntimeCmd::ResolveLyricsSongwriters {
                            track: Box::new(track),
                        });
                    }
                    self.active_modal = None;
                    self.broadcast_profile_sync();
                }
            }
            Message::RevertAutoLyrics => {
                if let Some(t) = self.current_track.clone() {
                    self.custom_lyrics_by_track.remove(&t.id);
                    self.custom_lyrics_providers_by_track.remove(&t.id);
                    self.custom_lyrics_songwriters_by_track.remove(&t.id);
                    self.persist_custom_lyrics_map();
                    self.active_modal = None;
                    self.fetch_lyrics_for(&t);
                    self.broadcast_profile_sync();
                }
            }

            Message::StartBrowserLogin(idx) => {
                if !self.login_busy {
                    let name = self
                        .runtime
                        .browsers
                        .get(idx)
                        .map(|b| b.name.clone())
                        .unwrap_or_else(|| "browser".to_string());
                    self.login_busy = true;
                    self.login_status = Some(format!("Opening {name}…"));
                    self.runtime
                        .send(RuntimeCmd::LaunchBrowserLogin { browser_index: idx });
                }
            }
            Message::StartDefaultBrowserLogin => {
                if !self.login_busy {
                    #[cfg(any(target_os = "android", target_os = "ios", target_os = "macos"))]
                    {
                        self.login_busy = true;
                        self.login_status = Some(if cfg!(target_os = "macos") {
                            "Opening Safari (WebKit) Google sign-in…".into()
                        } else {
                            "Opening Google sign-in…".into()
                        });
                        self.runtime
                            .send(RuntimeCmd::LaunchBrowserLogin { browser_index: 0 });
                    }
                    #[cfg(not(any(
                        target_os = "android",
                        target_os = "ios",
                        target_os = "macos"
                    )))]
                    {
                        if let Some(idx) = rl_platform::login::detect_preferred_browser_index(
                            &self.runtime.browsers,
                        ) {
                            let name = self.runtime.browsers[idx].name.clone();
                            self.login_busy = true;
                            self.login_status = Some(format!("Opening {name}…"));
                            self.runtime
                                .send(RuntimeCmd::LaunchBrowserLogin { browser_index: idx });
                        } else {
                            self.login_manual_cookie_open = true;
                            self.login_status = Some(
                                "No supported browser detected. Use QR sign-in or paste your cookie."
                                    .into(),
                            );
                        }
                    }
                }
            }
            Message::ToggleManualCookieInput => {
                self.login_manual_cookie_open = !self.login_manual_cookie_open;
            }
            Message::CancelBrowserLogin => {
                self.login_busy = false;
                self.login_status = Some("Login cancelled".into());
                self.runtime.send(RuntimeCmd::CancelBrowserLogin);
            }
            Message::ClearSavedLoginProfiles => {
                self.runtime.send(RuntimeCmd::ClearSavedLoginProfiles);
            }
            Message::StartPairingLogin => {
                let code = rl_connect::pairing::generate_pairing_code();
                let uri = rl_connect::pairing::pairing_qr_uri(&code);
                self.pairing_active = true;
                self.pairing_code = Some(code.clone());
                self.pairing_qr_matrix = rl_connect::pairing::encode_qr_matrix(&uri);
                self.pairing_status = Some("Connecting to pairing room…".into());
                self.runtime.send(RuntimeCmd::StartPairingLogin { code });
            }
            Message::CancelPairingLogin => {
                self.pairing_active = false;
                self.pairing_code = None;
                self.pairing_qr_matrix = None;
                self.pairing_status = None;
                self.runtime.send(RuntimeCmd::CancelPairingLogin);
            }
            Message::CopyPairingCode => {
                if let Some(ref code) = self.pairing_code {
                    self.status_toast = Some("Pairing code copied".into());
                    return Self::write_clipboard(code.clone());
                }
            }
            Message::PairingCodeInputChanged(raw) => {
                self.link_device_code_input = raw;
            }
            Message::ApproveDevicePairing => {
                if self.link_device_busy {
                    return Task::none();
                }
                let Some(code) =
                    rl_connect::pairing::normalize_pairing_code(&self.link_device_code_input)
                else {
                    self.link_device_status =
                        Some("Invalid pairing code. Use 12 characters (XXXX-XXXX-XXXX).".into());
                    return Task::none();
                };
                let cookie = self.prefs.get_string("googleCookie", "");
                if rl_jvm::is_blank(&cookie) {
                    self.link_device_status =
                        Some("Google session missing. Sign in again before linking.".into());
                    return Task::none();
                }
                self.link_device_busy = true;
                self.link_device_status = Some(format!("Sending encrypted session to {code}…"));
                let prof = self.account_profile.as_ref();
                let payload = rl_connect::pairing::PairingHandoffPayload {
                    cookie: rl_ytm::auth::strip_volatile_session_cookies(&cookie),
                    visitor_data: self.prefs.get_string("googleVisitorData", ""),
                    data_sync_id: self.prefs.get_string("googleDataSyncId", ""),
                    account_name: prof.map(|p| p.name.clone()).unwrap_or_default(),
                    account_email: prof.and_then(|p| p.email.clone()).unwrap_or_default(),
                    account_channel_handle: prof
                        .and_then(|p| p.channel_handle.clone())
                        .unwrap_or_default(),
                    account_photo_url: prof.and_then(|p| p.photo_url.clone()),
                    sender_device_name: rl_platform::env::device_name(),
                    profile_sync: Some(self.build_profile_sync_payload(false)),
                };
                self.runtime.send(RuntimeCmd::SendPairingHandoff {
                    code,
                    payload: Box::new(payload),
                });
            }
            Message::OpenQrScanner => {
                rl_platform::android_os::launch_qr_scanner();
            }
            Message::SignOutGoogle => {
                self.prefs.sign_out_google();
                let _ = self.prefs.flush();
                self.account_signed_in = false;
                self.reset_account_state_for_switch();
                self.link_device_code_input.clear();
                self.link_device_busy = false;
                self.link_device_status = None;
                self.runtime.ytm.set_session(None);
                self.runtime.send(RuntimeCmd::StopConnect);
                self.connect_devices.clear();
                self.connect_remote_owner_id = None;
                self.clear_connect_remote_mirror();
                self.connect_local_silenced = false;
                self.connect_status = ConnectDiscoveryStatus::default();
                let vol = if self.muted { 0.0 } else { self.desired_volume };
                self.playback.volume = vol;
                self.runtime.player.set_volume(vol);
                if !self.runtime.headless {
                    let chip = self.active_home_chip.clone();
                    self.dispatch_home_load(chip);
                }
                self.status_toast = Some("Signed out from Google".into());
            }
            Message::SyncAccountLibrary => {
                self.runtime.send(RuntimeCmd::SyncAccountLibrary);
                self.status_toast = Some("Syncing YouTube Music library…".into());
            }
            Message::PasteCookieChanged(c) => self.pasted_cookie_input = c,
            Message::ApplyPastedCookie => {
                let raw = self.pasted_cookie_input.trim().to_string();
                if raw.contains("SAPISID=") {
                    self.reset_account_state_for_switch();
                    self.show_more_content = true;
                    self.prefs.put_bool("moreContent", true);
                }
                self.prefs.save_google_session(&raw, "", "");
                let _ = self.prefs.flush();
                self.runtime.send(RuntimeCmd::ApplySession {
                    cookie: raw,
                    visitor_data: String::new(),
                    data_sync_id: String::new(),
                });
            }
            Message::SetRegion(reg) => {
                self.content_region = reg.clone();
                self.prefs.put_string("contentRegion", &reg);
                let _ = self.prefs.flush();
                self.runtime.ytm.set_content_region(&reg);
                self.active_modal = None;
                let chip = self.active_home_chip.clone();
                self.dispatch_home_load(chip);
            }
            Message::ToggleLowQuality(v) => {
                self.low_quality = v;
                self.prefs
                    .put_string("audioQuality", if v { "low" } else { "high" });
                self.prefs.remove("lowQualityAudio");
                let _ = self.prefs.flush();
            }
            Message::ToggleFlatTheme(v) => {
                self.flat_theme = v;
                self.theme_style = if v { "flat".into() } else { "accent".into() };
                self.prefs.put_bool("flatTheme", v);
                self.prefs.put_string("themeStyle", &self.theme_style);
                let _ = self.prefs.flush();
            }
            Message::ToggleMiniPlayerShape(pill) => {
                crate::shaders::invalidate_liquid_glass_backdrop();
                self.mini_player_pill = pill;
                self.prefs
                    .put_string("miniPlayerShape", if pill { "pill" } else { "rounded" });
                let _ = self.prefs.flush();
            }
            Message::ToggleMiniPlayerSize(minimalist) => {
                crate::shaders::invalidate_liquid_glass_backdrop();
                self.mini_player_minimalist = minimalist;
                self.prefs.put_string(
                    "miniPlayerSize",
                    if minimalist { "minimalist" } else { "full" },
                );
                let _ = self.prefs.flush();
            }
            Message::SetMiniPlayerMinimalistScale(scale) => {
                let clamped = scale.clamp(
                    super::MINI_PLAYER_MINIMALIST_SCALE_MIN,
                    super::MINI_PLAYER_MINIMALIST_SCALE_MAX,
                );
                if (self.mini_player_minimalist_scale - clamped).abs() > 1e-4 {
                    crate::shaders::invalidate_liquid_glass_backdrop();
                    self.mini_player_minimalist_scale = clamped;
                    self.prefs.put_float("miniPlayerMinimalistScale", clamped);
                    let prefs_snap = self.prefs.clone();
                    std::thread::spawn(move || {
                        let _ = prefs_snap.flush();
                    });
                }
            }
            Message::ResetMiniPlayerMinimalistScale => {
                crate::shaders::invalidate_liquid_glass_backdrop();
                let def = super::MINI_PLAYER_MINIMALIST_SCALE_DEFAULT;
                self.mini_player_minimalist_scale = def;
                self.prefs.put_float("miniPlayerMinimalistScale", def);
                let prefs_snap = self.prefs.clone();
                std::thread::spawn(move || {
                    let _ = prefs_snap.flush();
                });
            }
            Message::ToggleAnimatedArtwork(v) => {
                self.animated_artwork = v;
                self.prefs.put_bool("animatedArtworkEnabled", v);
                let _ = self.prefs.flush();
                if !v {
                    self.runtime.stop_animated_decoder();
                    self.animated_stream_url = None;
                    self.animated_fetch_dispatched_id = None;
                    if !self.video_mode
                        && self.artwork_reveal > 0.005
                        && let Some(prev) = self
                            .animated_cover_handle
                            .take()
                            .or_else(|| self.animated_cover_portrait_handle.take())
                    {
                        self.animated_cover_portrait_handle = None;
                        self.held_animated_frame = Some(prev);
                        self.animated_switching_off = true;
                    } else {
                        self.animated_cover_handle = None;
                        self.animated_cover_portrait_handle = None;
                        self.held_animated_frame = None;
                        self.animated_switching_off = false;
                    }
                    rl_platform::trim_process_working_set();
                    self.last_ws_trim_at = Instant::now();
                    self.last_mem_trim_at = Instant::now();
                } else {
                    self.animated_switching_off = false;
                    self.held_animated_frame = None;
                    self.runtime.clear_animated_artwork_misses();
                    if !self.video_mode
                        && let Some(track) = self.current_track.clone()
                    {
                        self.animated_fetch_dispatched_id = Some(track.id.clone());
                        self.runtime.send(RuntimeCmd::FetchAnimatedArtwork {
                            track: Box::new(track),
                            generation: Some(self.runtime.current_play_generation()),
                        });
                    }
                }
            }
            Message::ToggleShowMoreContent(v) => {
                self.show_more_content = v;
                self.prefs.put_bool("moreContent", v);
                let _ = self.prefs.flush();
                let chip = self.active_home_chip.clone();
                self.dispatch_home_load(chip);
            }
            Message::ToggleExplicitFilter(v) => {
                self.hide_explicit = v;
                self.prefs.put_bool("hideExplicit", v);
                let _ = self.prefs.flush();
                self.rebuild_arranged_home_shelves();
                let chip = self.active_home_chip.clone();
                self.dispatch_home_load(chip);
            }
            Message::ToggleAutoplay(v) => {
                self.autoplay = v;
                self.prefs.put_bool("autoplay", v);
                let _ = self.prefs.flush();
            }
            Message::ToggleAutoLoadMore(v) => {
                self.auto_load_more = v;
                self.prefs.put_bool("autoLoadMore", v);
                let _ = self.prefs.flush();
            }
            Message::ToggleAutoSkipNextOnError(v) => {
                self.auto_skip_next_on_error = v;
                self.prefs.put_bool("autoSkipNextOnError", v);
                let _ = self.prefs.flush();
            }
            Message::ToggleRememberVolume(v) => {
                self.remember_volume = v;
                self.prefs.put_bool("rememberVolume", v);
                if v {
                    self.prefs.put_float("playerVolume", self.desired_volume);
                }
                let _ = self.prefs.flush();
            }
            Message::ToggleRememberShuffleAndRepeat(v) => {
                self.remember_shuffle_and_repeat = v;
                self.prefs.put_bool("rememberShuffleAndRepeat", v);
                if v {
                    self.prefs.put_bool("shuffleEnabled", self.shuffle_enabled);
                    let rep = match self.repeat_mode {
                        RepeatMode::Off => "off",
                        RepeatMode::All => "all",
                        RepeatMode::One => "one",
                    };
                    self.prefs.put_string("repeatMode", rep);
                }
                let _ = self.prefs.flush();
            }
            Message::ToggleRememberSpeedAndPitch(v) => {
                self.remember_speed_and_pitch = v;
                self.prefs.put_bool("rememberSpeedAndPitch", v);
                if v {
                    self.prefs.put_float("playerTempo", self.playback.tempo);
                    self.prefs
                        .put_int("playerPitch", self.playback.pitch_semitones);
                }
                let _ = self.prefs.flush();
            }
            Message::SetHistoryMinSeconds(secs) => {
                let s = secs.clamp(1, 100);
                self.history_min_seconds = s;
                self.prefs.put_int("historyMinSeconds", s);
                let _ = self.prefs.flush();
            }
            Message::ResetHistoryMinSeconds => {
                self.history_min_seconds = 30;
                self.prefs.put_int("historyMinSeconds", 30);
                let _ = self.prefs.flush();
            }
            Message::ToggleAutoSync(v) => {
                self.auto_sync_library = v;
                self.prefs.put_bool("autoSync", v);
                let _ = self.prefs.flush();
            }
            Message::TogglePauseListenHistory(v) => {
                self.pause_listen_history = v;
                self.prefs.put_bool("pauseListenHistory", v);
                let _ = self.prefs.flush();
            }
            Message::TogglePauseSearchHistory(v) => {
                self.pause_search_history = v;
                self.prefs.put_bool("pauseSearchHistory", v);
                let _ = self.prefs.flush();
            }
            Message::ToggleStreamSource(src) => {
                let current = self.prefs.is_stream_source_enabled(&src);
                let enabled_count = ALL_STREAM_SOURCES
                    .iter()
                    .filter(|s| self.prefs.is_stream_source_enabled(s))
                    .count();
                // The last source left on cannot be turned off (KMP `StreamSourceSettings`).
                if toggle_allowed(current, enabled_count) {
                    self.prefs.set_stream_source_enabled(&src, !current);
                    let _ = self.prefs.flush();
                }
            }
            Message::ToggleLyricsProvider(prov) => {
                let current = self.prefs.is_lyrics_provider_enabled(&prov);
                let enabled_count = ALL_LYRICS_PROVIDERS
                    .iter()
                    .filter(|p| self.prefs.is_lyrics_provider_enabled(p))
                    .count();
                // Keep at least one lyrics provider enabled (`StreamSourceSettings` / `Lyrics` guard).
                if toggle_allowed(current, enabled_count) {
                    self.prefs.set_lyrics_provider_enabled(&prov, !current);
                    let _ = self.prefs.flush();
                }
            }
            Message::FetchLyricsFromProvider(provider) => {
                self.active_modal = None;
                let provider = provider.trim().to_string();
                if !provider.is_empty()
                    && let Some(track) = self.current_track.clone()
                {
                    if self.player_queue_open {
                        self.player_queue_open = false;
                    }
                    if self.overlay != Overlay::Lyrics {
                        self.open_overlay(Overlay::Lyrics);
                    }
                    self.pending_manual_lyrics_provider =
                        Some((track.id.clone(), provider.clone()));
                    self.custom_lyrics_by_track.remove(&track.id);
                    self.custom_lyrics_providers_by_track.remove(&track.id);
                    self.custom_lyrics_songwriters_by_track.remove(&track.id);
                    self.lyrics_source_track = Some(track.clone());
                    self.lyrics_loading = true;
                    self.lyrics_loading_fade = 0.0;
                    self.lyrics_content_fade = 0.0;
                    self.lyrics_error = None;
                    self.lyrics_result = None;
                    self.lyrics_songwriters.clear();
                    self.rich_lyrics.clear();
                    self.plain_lyrics.clear();
                    self.romanized_lines.clear();
                    self.romanized_word_spans.clear();
                    self.lyrics_translated_lines.clear();
                    self.shown_translated_lines.clear();
                    self.lyrics_translate_anim.reset_hidden();
                    self.runtime.send(RuntimeCmd::FetchLyrics {
                        track: Box::new(track),
                        enabled_providers: vec![provider.clone()],
                        generation: None,
                    });
                    self.status_toast = Some(format!("Fetching lyrics from {provider}…"));
                }
            }
            Message::ResetTrackLyricsProvider => {
                self.active_modal = None;
                self.pending_manual_lyrics_provider = None;
                if let Some(track) = self.current_track.clone() {
                    self.custom_lyrics_by_track.remove(&track.id);
                    self.custom_lyrics_providers_by_track.remove(&track.id);
                    self.custom_lyrics_songwriters_by_track.remove(&track.id);
                    self.persist_custom_lyrics_map();
                    self.fetch_lyrics_for(&track);
                    self.status_toast = Some("Using default lyrics order…".into());
                }
            }

            Message::ToggleDiscord(enabled) => {
                self.discord_settings.enabled = enabled;
                if !enabled {
                    self.discord_status = "off".into();
                    self.discord_user = None;
                    self.discord_error = None;
                } else if cfg!(any(target_os = "android", target_os = "ios"))
                    && !self.discord_logged_in
                {
                    self.discord_status = "signed_out".into();
                    self.discord_user = None;
                    self.discord_error = None;
                } else {
                    self.discord_status = "connecting".into();
                }
                self.prefs.put_bool("discordRpcEnabled", enabled);
                let _ = self.prefs.flush();
                self.send_discord_sync();
            }
            Message::DiscordOAuthLogin => {
                if !self.discord_settings.enabled {
                    self.discord_settings.enabled = true;
                    self.prefs.put_bool("discordRpcEnabled", true);
                    let _ = self.prefs.flush();
                }
                self.discord_status = "connecting".into();
                self.discord_error = None;
                self.runtime.send(RuntimeCmd::DiscordOAuthStart);
                self.send_discord_sync();
            }
            Message::DiscordOAuthLogout => {
                self.discord_logged_in = false;
                self.discord_user = None;
                self.discord_error = None;
                self.discord_status = if self.discord_settings.enabled {
                    "signed_out".into()
                } else {
                    "off".into()
                };
                self.prefs.clear_discord_oauth_tokens();
                self.runtime.send(RuntimeCmd::DiscordOAuthLogout);
            }
            Message::ToggleDiscordAdvanced(v) => {
                self.discord_settings.advanced = v;
                self.prefs.put_bool("discordAdvancedMode", v);
                self.prefs.remove("discordRpcAdvanced");
                let _ = self.prefs.flush();
                self.send_discord_sync();
            }
            Message::DiscordDetailsChanged(v) => {
                let clamped: String = v.chars().take(200).collect();
                self.discord_settings.details_template = clamped.clone();
                self.prefs.put_string("discordDetailsTemplate", clamped);
                self.prefs.remove("discordRpcDetails");
                let _ = self.prefs.flush();
                self.send_discord_sync();
            }
            Message::DiscordStateChanged(v) => {
                let clamped: String = v.chars().take(200).collect();
                self.discord_settings.state_template = clamped.clone();
                self.prefs.put_string("discordStateTemplate", clamped);
                self.prefs.remove("discordRpcState");
                let _ = self.prefs.flush();
                self.send_discord_sync();
            }
            Message::OpenDiscordTemplateEditor(is_details) => {
                let draft = if is_details {
                    self.discord_settings.details_template.clone()
                } else {
                    self.discord_settings.state_template.clone()
                };
                self.active_modal = Some(ActiveModal::DiscordTemplateEditor { is_details, draft });
            }
            Message::DiscordTemplateDraftChanged(val) => {
                if let Some(ActiveModal::DiscordTemplateEditor { draft, .. }) =
                    &mut self.active_modal
                {
                    *draft = val.chars().take(200).collect();
                }
            }
            Message::InsertDiscordPlaceholder(token) => {
                if let Some(ActiveModal::DiscordTemplateEditor { draft, .. }) =
                    &mut self.active_modal
                {
                    let next = format!("{draft}{token}");
                    *draft = next.chars().take(200).collect();
                }
            }
            Message::ResetDiscordTemplate => {
                if let Some(ActiveModal::DiscordTemplateEditor { is_details, draft }) =
                    &mut self.active_modal
                {
                    *draft = if *is_details {
                        "{song.name}".into()
                    } else {
                        "{artist.name}".into()
                    };
                }
            }
            Message::SaveDiscordTemplate => {
                if let Some(ActiveModal::DiscordTemplateEditor { is_details, draft }) =
                    self.active_modal.take()
                {
                    let clamped: String = draft.chars().take(200).collect();
                    if is_details {
                        self.discord_settings.details_template = clamped.clone();
                        self.prefs.put_string("discordDetailsTemplate", clamped);
                        self.prefs.remove("discordRpcDetails");
                    } else {
                        self.discord_settings.state_template = clamped.clone();
                        self.prefs.put_string("discordStateTemplate", clamped);
                        self.prefs.remove("discordRpcState");
                    }
                    let _ = self.prefs.flush();
                    self.send_discord_sync();
                }
            }
            Message::DiscordButtonEnabledChanged(v) => {
                self.discord_settings.button_enabled = v;
                self.prefs.put_bool("discordButtonShown", v);
                self.prefs.remove("discordRpcButtonEnabled");
                let _ = self.prefs.flush();
                self.send_discord_sync();
            }
            Message::DiscordButtonLabelChanged(v) => {
                let clamped: String = v.chars().take(32).collect();
                self.discord_settings.button_label = clamped.clone();
                self.prefs.put_string("discordButton1Label", clamped);
                self.prefs.remove("discordRpcButtonLabel");
                let _ = self.prefs.flush();
                self.send_discord_sync();
            }
            Message::DiscordButtonUrlChanged(v) => {
                let clamped: String = v.chars().take(512).collect();
                self.discord_settings.button_url = clamped.clone();
                self.prefs.put_string("discordButton1Url", clamped);
                self.prefs.remove("discordRpcButtonUrl");
                let _ = self.prefs.flush();
                self.send_discord_sync();
            }
            Message::DiscordStatusDisplayChanged(v) => {
                self.discord_settings.status_display = v.clone();
                self.prefs.put_string("discordStatusDisplay", v);
                self.prefs.remove("discordRpcStatusDisplay");
                let _ = self.prefs.flush();
                self.send_discord_sync();
            }
            Message::UpdateLastFmLoginField {
                api_key,
                api_secret,
                username,
                password,
            } => {
                if let Some(ActiveModal::LastFmLogin {
                    api_key: k,
                    api_secret: s,
                    username: u,
                    password: p,
                    ..
                }) = &mut self.active_modal
                {
                    if let Some(val) = api_key {
                        *k = val;
                    }
                    if let Some(val) = api_secret {
                        *s = val;
                    }
                    if let Some(val) = username {
                        *u = val;
                    }
                    if let Some(val) = password {
                        *p = val;
                    }
                }
            }
            Message::SubmitLastFmSignIn => {
                if let Some(ActiveModal::LastFmLogin {
                    api_key,
                    api_secret,
                    username,
                    password,
                    submitting,
                    error,
                }) = &mut self.active_modal
                    && !*submitting
                    && !rl_jvm::is_blank(api_key)
                    && !rl_jvm::is_blank(api_secret)
                    && !rl_jvm::is_blank(username)
                    && !rl_jvm::is_blank(password)
                {
                    *submitting = true;
                    *error = None;
                    self.lastfm_api_key = api_key.trim().to_string();
                    self.lastfm_api_secret = api_secret.trim().to_string();
                    self.prefs
                        .put_string("lastFmApiKey", self.lastfm_api_key.as_str());
                    self.prefs
                        .put_string("lastFmSecret", self.lastfm_api_secret.as_str());
                    self.prefs.remove("lastFmApiSecret");
                    let _ = self.prefs.flush();
                    self.runtime.send(RuntimeCmd::LastFmSignIn {
                        api_key: self.lastfm_api_key.clone(),
                        api_secret: self.lastfm_api_secret.clone(),
                        username: username.trim().to_string(),
                        password: password.clone(),
                    });
                }
            }
            Message::SignOutLastFm => {
                self.lastfm_session_key.clear();
                self.lastfm_username.clear();
                self.lastfm_last_result = None;
                self.lastfm_state = LastFmState::default();
                self.prefs.remove("lastFmSessionKey");
                self.prefs.remove("lastFmUsername");
                let _ = self.prefs.flush();
                self.status_toast = Some("Signed out of Last.fm".into());
            }
            Message::ToggleLastFmScrobbling(v) => {
                self.lastfm_scrobbling = v;
                self.prefs.put_bool("lastFmScrobbling", v);
                let _ = self.prefs.flush();
            }
            Message::ToggleLastFmNowPlaying(v) => {
                self.lastfm_now_playing = v;
                self.prefs.put_bool("lastFmNowPlaying", v);
                let _ = self.prefs.flush();
            }
            Message::ToggleLastFmSendLikes(v) => {
                self.lastfm_send_likes = v;
                self.prefs.put_bool("lastFmSendLikes", v);
                let _ = self.prefs.flush();
            }
            Message::SetLastFmMinSongSec(sec) => {
                let clamped = sec.clamp(10, 60);
                self.lastfm_min_song_sec = clamped;
                self.prefs.put_int("lastFmMinSongSeconds", clamped);
                let _ = self.prefs.flush();
            }
            Message::ResetLastFmMinSongSec => {
                self.lastfm_min_song_sec = 30;
                self.prefs.put_int("lastFmMinSongSeconds", 30);
                let _ = self.prefs.flush();
            }
            Message::SetLastFmScrobblePercent(pct) => {
                let clamped = pct.clamp(30, 95);
                self.lastfm_scrobble_percent = clamped;
                self.prefs.put_int("lastFmScrobblePercent", clamped);
                let _ = self.prefs.flush();
            }
            Message::ResetLastFmScrobblePercent => {
                self.lastfm_scrobble_percent = 50;
                self.prefs.put_int("lastFmScrobblePercent", 50);
                let _ = self.prefs.flush();
            }
            Message::SetLastFmMaxWaitSec(sec) => {
                let clamped = sec.clamp(30, 360);
                self.lastfm_max_wait_sec = clamped;
                self.prefs.put_int("lastFmScrobbleSeconds", clamped);
                let _ = self.prefs.flush();
            }
            Message::ResetLastFmMaxWaitSec => {
                self.lastfm_max_wait_sec = 180;
                self.prefs.put_int("lastFmScrobbleSeconds", 180);
                let _ = self.prefs.flush();
            }
            Message::OpenExternalUrl(url) => {
                self.runtime.send(RuntimeCmd::OpenExternalUrl(url));
            }

            Message::ListenUsernameChanged(name) => {
                let trimmed: String = name.chars().take(24).collect();
                self.listen_username = trimmed.clone();
                self.prefs.put_string("listenUsername", trimmed);
                let _ = self.prefs.flush();
            }
            Message::ListenRoomCodeChanged(code) => {
                self.listen_room_input = code
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .take(8)
                    .map(|c| c.to_ascii_uppercase())
                    .collect();
            }
            Message::CreateListenRoom => {
                let username = if rl_jvm::is_blank(&self.listen_username) {
                    "Listener".to_string()
                } else {
                    self.listen_username.trim().to_string()
                };
                self.runtime.send(RuntimeCmd::ListenCreateRoom { username });
            }
            Message::JoinListenRoom => {
                let clean = self.listen_room_input.trim().to_uppercase();
                if rl_jvm::is_blank(&clean) {
                    self.status_toast = Some("Enter a room code to join".into());
                } else {
                    let username = if rl_jvm::is_blank(&self.listen_username) {
                        "Listener".to_string()
                    } else {
                        self.listen_username.trim().to_string()
                    };
                    self.runtime.send(RuntimeCmd::ListenJoinRoom {
                        room_code: clean,
                        username,
                    });
                }
            }
            Message::LeaveListenRoom => {
                self.listen_active_room = None;
                self.listen_is_host = false;
                self.runtime.send(RuntimeCmd::ListenLeaveRoom);
                self.status_toast = Some("Left Listen Together room".into());
            }
            Message::ToggleListenGuestControls(v) => {
                self.listen_guest_controls = v;
                self.prefs.put_bool("listenGuestControls", v);
                let _ = self.prefs.flush();
                if self.listen_is_host && self.listen_active_room.is_some() {
                    self.broadcast_listen_playback("sync");
                }
            }
            Message::ToggleListenAutoApproveJoin(v) => {
                self.listen_auto_approve_join = v;
                self.prefs.put_bool("listenTogetherAutoApprove", v);
                let _ = self.prefs.flush();
            }
            Message::ToggleListenAutoApproveSuggestions(v) => {
                self.listen_auto_approve_suggestions = v;
                self.prefs
                    .put_bool("listenTogetherAutoApproveSuggestions", v);
                let _ = self.prefs.flush();
            }
            Message::ListenApproveJoin(user_id) => {
                self.runtime.send(RuntimeCmd::ListenApproveJoin(user_id));
            }
            Message::ListenRejectJoin(user_id) => {
                self.runtime.send(RuntimeCmd::ListenRejectJoin {
                    user_id,
                    reason: "Declined by host".into(),
                });
            }
            Message::ListenApproveSuggestion(id) => {
                self.runtime.send(RuntimeCmd::ListenApproveSuggestion(id));
            }
            Message::ListenRejectSuggestion(id) => {
                self.runtime.send(RuntimeCmd::ListenRejectSuggestion {
                    suggestion_id: id,
                    reason: "Declined by host".into(),
                });
            }
            Message::ListenSuggestTrack(track) => {
                self.runtime
                    .send(RuntimeCmd::ListenSuggestTrack(Box::new(track)));
                self.status_toast = Some("Suggested song to the host".into());
            }
            Message::ListenKickUser(user_id) => {
                self.runtime.send(RuntimeCmd::ListenKickUser(user_id));
            }
            Message::ListenBlockUser(username_or_id) => {
                if !username_or_id.trim().is_empty()
                    && !self
                        .listen_blocked_users
                        .iter()
                        .any(|u| u.eq_ignore_ascii_case(&username_or_id))
                {
                    self.listen_blocked_users.push(username_or_id.clone());
                    self.save_listen_blocked_users();
                }
                if let Some(u) = self
                    .listen_state
                    .users
                    .iter()
                    .find(|u| u.user_id == username_or_id || u.username == username_or_id)
                {
                    self.runtime
                        .send(RuntimeCmd::ListenKickUser(u.user_id.clone()));
                } else {
                    self.runtime.send(RuntimeCmd::ListenRejectJoin {
                        user_id: username_or_id,
                        reason: "Blocked by host".into(),
                    });
                }
            }
            Message::ListenUnblockUser(name) => {
                self.listen_blocked_users
                    .retain(|u| !u.eq_ignore_ascii_case(&name));
                self.save_listen_blocked_users();
            }
            Message::ListenTransferHost(user_id) => {
                self.runtime.send(RuntimeCmd::ListenTransferHost(user_id));
            }
            Message::ListenRequestSync => {
                self.runtime.send(RuntimeCmd::ListenRequestSync);
            }
            Message::CopyText(text, toast) => {
                self.status_toast = Some(toast.to_string());
                return Self::write_clipboard(text);
            }

            Message::RefreshConnect => {
                self.runtime.send(RuntimeCmd::RefreshConnect);
                self.cast_discovering = true;
                self.cast_airplay_route = rl_platform::current_airplay_route_name();
                self.cast_last_poll_at = Some(Instant::now());
                self.runtime.send(RuntimeCmd::RefreshCastDevices);
                self.sync_recap_with_all_peers(true, Some(5));
            }
            Message::SelectCastDevice(device_id) => {
                let name = self
                    .cast_devices
                    .iter()
                    .find(|d| d.id == device_id)
                    .map(|d| d.name.clone())
                    .unwrap_or_else(|| "device".to_string());
                let resume_ms = self.effective_position_ms().max(0);
                let track = self.current_track.clone().map(Box::new);
                let was_playing = self.playback.is_playing;
                self.connect_remote_owner_id = None;
                self.clear_connect_remote_mirror();
                self.runtime.player.stop();
                self.playback.is_ready = false;
                self.playback_loading = false;
                self.await_stream_start = false;
                self.cast_active_session = Some(CastSessionState {
                    device_id: device_id.clone(),
                    device_name: name.clone(),
                    protocol: self
                        .cast_devices
                        .iter()
                        .find(|d| d.id == device_id)
                        .map(|d| d.protocol)
                        .unwrap_or(rl_connect::cast::CastProtocol::GoogleCast),
                    connected: true,
                    is_playing: was_playing || track.is_some(),
                    is_buffering: track.is_some(),
                    position_ms: resume_ms,
                    duration_ms: self.effective_duration_ms().max(0),
                    volume: self.desired_volume,
                    muted: self.muted,
                    track_id: track.as_ref().map(|t| t.id.clone()),
                });
                self.runtime.send(RuntimeCmd::CastConnect {
                    device_id,
                    track,
                    position_ms: resume_ms,
                    low_quality: self.low_quality,
                    enabled_sources: self.enabled_stream_sources(),
                });
                self.status_toast = Some(format!("Casting to {name}…"));
                self.active_modal = None;
            }
            Message::DisconnectCast => {
                self.disconnect_cast_and_optionally_resume();
            }
            Message::OpenAirPlayPicker => {
                let opened = rl_platform::present_airplay_picker();
                self.cast_airplay_route = rl_platform::current_airplay_route_name();
                self.cast_last_poll_at = Some(Instant::now());
                if !opened {
                    self.status_toast = Some("AirPlay is only available on macOS and iOS.".into());
                }
            }
            Message::TransferConnectTo(device_id) => {
                let local_id = self.runtime.lan_connect.local_device_id().to_string();
                if device_id == local_id && self.cast_active_session.is_some() {
                    self.disconnect_cast_and_optionally_resume();
                    self.active_modal = None;
                    return Task::none();
                }
                if device_id != local_id && self.cast_active_session.is_some() {
                    self.cast_active_session = None;
                    self.runtime.send(RuntimeCmd::CastDisconnect);
                }
                if device_id != local_id && self.connect_standalone_mode {
                    self.connect_standalone_mode = false;
                    self.prefs.put_bool("connectStandaloneMode", false);
                    let _ = self.prefs.flush();
                    self.runtime
                        .send(RuntimeCmd::SetConnectStandaloneMode(false));
                }
                let toast = if device_id == local_id {
                    if self.connect_remote_owner_id.is_some() {
                        "Moving playback to this device…".to_string()
                    } else {
                        "Playing on this device".to_string()
                    }
                } else {
                    let name = self
                        .connect_devices
                        .iter()
                        .find(|d| d.id == device_id)
                        .map(|d| d.name.as_str())
                        .unwrap_or("device");
                    format!("Transferring playback to {name}…")
                };
                self.status_toast = Some(toast);
                self.runtime
                    .send(RuntimeCmd::SelectConnectDevice(device_id));
                self.active_modal = None;
            }
            Message::ToggleConnectStandaloneMode(enabled) => {
                self.connect_standalone_mode = enabled;
                self.prefs.put_bool("connectStandaloneMode", enabled);
                let _ = self.prefs.flush();
                self.runtime
                    .send(RuntimeCmd::SetConnectStandaloneMode(enabled));
                if enabled {
                    self.connect_remote_owner_id = None;
                    self.clear_connect_remote_mirror();
                    self.connect_volume_dirty = false;
                    if self.connect_local_silenced {
                        self.connect_local_silenced = false;
                        let vol = if self.muted { 0.0 } else { self.desired_volume };
                        self.playback.volume = vol;
                        self.runtime.player.set_volume(vol);
                    }
                    self.status_toast = Some(
                        "Standalone streaming on — playing independently on this device".into(),
                    );
                } else {
                    self.status_toast =
                        Some("Standalone streaming off — synced with Record Labs Connect".into());
                }
            }
            Message::TriggerMicRecognition => {
                self.start_mic_recognition();
            }
            Message::ToggleCarModeEnabled(v) => {
                self.car_mode_enabled = v;
                self.prefs.put_bool("carModeEnabled", v);
                let _ = self.prefs.flush();
                self.sync_car_bridge();
            }
            Message::ToggleCarAutoPlay(v) => {
                self.car_auto_play = v;
                self.prefs.put_bool("carAutoPlay", v);
                let _ = self.prefs.flush();
            }
            Message::ToggleCarShowDownloads(v) => {
                self.car_show_downloads = v;
                self.prefs.put_bool("carShowDownloads", v);
                let _ = self.prefs.flush();
                self.sync_car_bridge();
            }
            Message::ToggleCarShowPlaylists(v) => {
                self.car_show_playlists = v;
                self.prefs.put_bool("carShowPlaylists", v);
                let _ = self.prefs.flush();
                self.sync_car_bridge();
            }
            Message::ToggleCarShowQueue(v) => {
                self.car_show_queue = v;
                self.prefs.put_bool("carShowQueue", v);
                let _ = self.prefs.flush();
                self.sync_car_bridge();
            }
            Message::ToggleCarShowArtwork(v) => {
                self.car_show_artwork = v;
                self.prefs.put_bool("carShowArtwork", v);
                let _ = self.prefs.flush();
                self.sync_car_bridge();
            }
            Message::SyncCarLibraryNow => {
                self.sync_car_bridge();
                self.status_toast = Some("Car library synced".into());
            }
            Message::CancelMicRecognition => {
                self.cancel_mic_recognition();
                self.recognition_status = Some("Canceled. Click Listen again to retry.".into());
            }
            Message::SelectRecognitionDevice(dev) => {
                self.recognition_selected_device = dev;
                if self.recognizing_busy {
                    self.cancel_mic_recognition();
                    self.start_mic_recognition();
                }
            }
            Message::RemoveRecognitionEntry(id) => {
                let mut snap = self.library.snapshot().clone();
                snap.recognitions.retain(|e| e.id != id);
                self.recognition_history = snap.recognitions.clone();
                self.library.replace_with(snap);
            }
            Message::ClearRecognitionHistory => {
                let mut snap = self.library.snapshot().clone();
                snap.recognitions.clear();
                self.recognition_history.clear();
                self.library.replace_with(snap);
                self.status_toast = Some("Recognition history cleared".into());
            }
            Message::SearchRecognitionTrack(q) => {
                self.search_query = q;
                self.trigger_search();
            }

            Message::UpdatePlaylistEditor {
                name,
                description,
                privacy,
            } => {
                if let Some(ActiveModal::PlaylistEditor {
                    name: n,
                    description: d,
                    privacy: p,
                    error,
                    ..
                }) = &mut self.active_modal
                {
                    *error = None;
                    if let Some(val) = name {
                        *n = val.chars().take(150).collect();
                    }
                    if let Some(val) = description {
                        *d = val.chars().take(5000).collect();
                    }
                    if let Some(val) = privacy {
                        *p = val;
                    }
                }
            }
            Message::SavePlaylistEditor => {
                if let Some(ActiveModal::PlaylistEditor {
                    original_name,
                    name,
                    description,
                    privacy,
                    ..
                }) = self.active_modal.clone()
                {
                    let clean = rl_jvm::trim(&name).to_string();
                    if rl_jvm::is_blank(&clean) {
                        if let Some(ActiveModal::PlaylistEditor { error, .. }) =
                            &mut self.active_modal
                        {
                            *error = Some("Enter a playlist title.".into());
                        }
                    } else if let Some(orig) = original_name {
                        let existing_bid = self
                            .library
                            .snapshot()
                            .playlists
                            .iter()
                            .find(|p| p.name == orig)
                            .and_then(|p| p.browse_id.clone());
                        match self.library.update_playlist_meta(
                            &orig,
                            &clean,
                            &description,
                            &privacy,
                        ) {
                            Ok(()) => {
                                if let Some(bid) = existing_bid
                                    && (self.account_signed_in
                                        || self.prefs.google_session().is_some())
                                {
                                    self.runtime.send(RuntimeCmd::EditAccountPlaylist {
                                        browse_id: bid,
                                        title: clean.clone(),
                                        description: rl_jvm::trim(&description).to_string(),
                                        privacy,
                                    });
                                }
                                if self.route == Route::PlaylistDetail(orig) {
                                    self.route = Route::PlaylistDetail(clean);
                                }
                                self.active_modal = None;
                            }
                            Err(msg) => {
                                if let Some(ActiveModal::PlaylistEditor { error, .. }) =
                                    &mut self.active_modal
                                {
                                    *error = Some(msg);
                                }
                            }
                        }
                    } else if self.library.create_playlist(&clean, &description, &privacy) {
                        if self.account_signed_in || self.prefs.google_session().is_some() {
                            self.runtime.send(RuntimeCmd::CreateAccountPlaylist {
                                local_name: clean.clone(),
                                title: clean.clone(),
                                description: rl_jvm::trim(&description).to_string(),
                                privacy,
                                video_ids: Vec::new(),
                            });
                        }
                        self.status_toast = Some(format!("Created playlist '{clean}'"));
                        self.active_modal = None;
                    } else if let Some(ActiveModal::PlaylistEditor { error, .. }) =
                        &mut self.active_modal
                    {
                        *error = Some(format!("There is already a playlist named \"{clean}\"."));
                    }
                }
            }
            Message::MigrationTabChanged(next_tab) => {
                if let Some(ActiveModal::PlaylistMigration { tab, .. }) = &mut self.active_modal {
                    *tab = next_tab;
                }
            }
            Message::MigrationNameChanged(next_name) => {
                if let Some(ActiveModal::PlaylistMigration { parsed_name, .. }) =
                    &mut self.active_modal
                {
                    *parsed_name = next_name.chars().take(150).collect();
                }
            }
            Message::MigrationInputChanged(text) => {
                if let Some(ActiveModal::PlaylistMigration { input, .. }) = &mut self.active_modal {
                    *input = text;
                }
            }
            Message::ParseAndResolveMigration => {
                if let Some(ActiveModal::PlaylistMigration {
                    input,
                    resolving,
                    progress_done,
                    progress_total,
                    progress_status,
                    matches,
                    status,
                    ..
                }) = &mut self.active_modal
                {
                    let trimmed = rl_jvm::trim(input).to_string();
                    if rl_jvm::is_blank(&trimmed) {
                        *status = Some(
                            "Paste a playlist link or tracks (Title — Artist per line)".into(),
                        );
                    } else {
                        *resolving = true;
                        *progress_done = 0;
                        *progress_total = 0;
                        *progress_status = "Reading playlist…".into();
                        matches.clear();
                        *status = None;
                        self.runtime
                            .send(RuntimeCmd::ResolveMigrationInput { input: trimmed });
                    }
                }
            }
            Message::SaveMigratedPlaylist => {
                if let Some(ActiveModal::PlaylistMigration {
                    parsed_name,
                    matches,
                    ..
                }) = self.active_modal.clone()
                {
                    let tracks: Vec<Track> = matches.into_iter().filter_map(|m| m.track).collect();
                    if !tracks.is_empty() {
                        let requested = if rl_jvm::is_blank(&parsed_name) {
                            "Imported Playlist"
                        } else {
                            parsed_name.trim()
                        };
                        let final_name = self
                            .library
                            .create_imported_playlist(requested, tracks.clone());
                        if self.account_signed_in || self.prefs.google_session().is_some() {
                            let video_ids: Vec<String> =
                                tracks.iter().map(|t| t.id.clone()).collect();
                            self.runtime.send(RuntimeCmd::CreateAccountPlaylist {
                                local_name: final_name.clone(),
                                title: final_name.clone(),
                                description: String::new(),
                                privacy: "PRIVATE".into(),
                                video_ids,
                            });
                        }
                        self.active_modal = None;
                        self.status_toast = Some(format!(
                            "Imported playlist '{final_name}' ({} songs)",
                            tracks.len()
                        ));
                    }
                }
            }
            Message::ExportPlaylistCopy(name) => {
                if let Some(pl) = self
                    .library
                    .snapshot()
                    .playlists
                    .iter()
                    .find(|p| p.name == name)
                    .cloned()
                {
                    self.runtime.send(RuntimeCmd::ExportPlaylistAction {
                        playlist: pl,
                        as_csv: false,
                        save_to_disk: false,
                    });
                }
            }
            Message::ExportPlaylistCsvSave(name) => {
                if let Some(pl) = self
                    .library
                    .snapshot()
                    .playlists
                    .iter()
                    .find(|p| p.name == name)
                    .cloned()
                {
                    self.runtime.send(RuntimeCmd::ExportPlaylistAction {
                        playlist: pl,
                        as_csv: true,
                        save_to_disk: true,
                    });
                }
            }

            Message::ClearAudioCache => self.runtime.send(RuntimeCmd::ClearAudioCache {
                keep_id: self.current_track.as_ref().map(|t| t.id.clone()),
                known_tracks: self.collect_known_tracks(),
            }),
            Message::ClearArtworkCache => self.runtime.send(RuntimeCmd::ClearArtworkCache),
            Message::ClearLyricsCache => {
                self.custom_lyrics_by_track.clear();
                self.runtime.send(RuntimeCmd::ClearLyricsCache);
            }
            Message::SetSongCacheLimit(limit_mb) => {
                let clean = limit_mb.max(0);
                self.song_cache_limit_mb = clean;
                self.prefs.put_int("songCacheLimitMb", clean);
                let _ = self.prefs.flush();
                self.runtime.send(RuntimeCmd::ApplySongCacheLimit {
                    limit_mb: clean,
                    keep_id: self.current_track.as_ref().map(|t| t.id.clone()),
                    known_tracks: self.collect_known_tracks(),
                });
            }
            Message::RefreshStorageSizes => {
                self.storage_sizes = None;
                self.runtime.send(RuntimeCmd::ComputeStorageSizes);
            }
            Message::PickLocalMusicFolder => self.runtime.send(RuntimeCmd::PickLocalMusicFolder),
            Message::RemoveLocalMusicFolder(folder) => self.runtime.send(
                RuntimeCmd::RemoveLocalMusicFolder(std::path::PathBuf::from(folder)),
            ),
            Message::OpenDataFolder => self.runtime.send(RuntimeCmd::OpenDataFolder),
            Message::ClearListenHistory => {
                self.library.clear_listen_history();
                self.status_toast = Some("Listening history cleared".into());
            }
            Message::ClearSearchHistory => {
                self.search_history.clear();
                let _ =
                    SearchHistoryStore::save(&self.runtime.paths.data_dir, &self.search_history);
                self.status_toast = Some("Search history cleared".into());
            }
            Message::ConfirmAction(kind) => {
                self.active_modal = None;
                let next = match kind {
                    ConfirmKind::ClearListenHistory => Message::ClearListenHistory,
                    ConfirmKind::ClearSearchHistory => Message::ClearSearchHistory,
                    ConfirmKind::ClearRecognitionHistory => Message::ClearRecognitionHistory,
                    ConfirmKind::RemoveAllDownloads => Message::DeleteAllDownloads,
                    ConfirmKind::ClearSongCache => Message::ClearAudioCache,
                    ConfirmKind::ClearImageCache => Message::ClearArtworkCache,
                    ConfirmKind::ClearLyricsCache => Message::ClearLyricsCache,
                };
                return self.update(next);
            }
            Message::DeleteAllDownloads => self.runtime.send(RuntimeCmd::DeleteAllDownloads {
                keep_id: self.current_track.as_ref().map(|t| t.id.clone()),
                known_tracks: self.collect_known_tracks(),
            }),
            Message::ToggleBackupIncludeAccounts(v) => self.backup_include_accounts = v,
            Message::ExportBackup => {
                self.runtime.send(RuntimeCmd::ExportBackup {
                    include_accounts: self.backup_include_accounts,
                    prefs_snapshot: Box::new(self.prefs.clone()),
                });
            }
            Message::PickAndRestoreBackup => {
                self.runtime.send(RuntimeCmd::PickAndRestoreBackup {
                    prefs_snapshot: Box::new(self.prefs.clone()),
                });
            }
            Message::RestoreBackupPathChanged(p) => self.restore_path_input = p,
            Message::RunRestoreBackup => {
                if !rl_jvm::is_blank(&self.restore_path_input) {
                    self.runtime.send(RuntimeCmd::RestoreBackup {
                        path: self.restore_path_input.trim().into(),
                        prefs_snapshot: Box::new(self.prefs.clone()),
                    });
                }
            }
            Message::CheckUpdates => {
                self.update_state = UpdateState::Checking;
                self.runtime.send(RuntimeCmd::CheckUpdates);
            }
            Message::DownloadUpdate(rel) => {
                self.update_state = UpdateState::Downloading {
                    release: rel.clone(),
                    progress: 0.0,
                };
                self.runtime.send(RuntimeCmd::DownloadUpdate(rel));
            }
            Message::CancelUpdateDownload => {
                self.runtime.send(RuntimeCmd::CancelUpdateDownload);
                self.update_state = if let Some(rel) = self.available_update.clone() {
                    UpdateState::Available(rel)
                } else {
                    UpdateState::Idle {
                        last_checked_at: self.last_update_checked_at.clone(),
                    }
                };
            }
            Message::InstallUpdate => {
                if let UpdateState::Ready {
                    release,
                    installer_path,
                } = self.update_state.clone()
                {
                    self.runtime.send(RuntimeCmd::InstallUpdate {
                        release,
                        installer_path,
                        relaunch: true,
                    });
                }
            }
            Message::WindowOpened(id) => {
                if self.main_window_id.is_none() {
                    self.main_window_id = Some(id);
                }
                #[cfg(target_os = "macos")]
                if !self.runtime.headless && Some(id) == self.main_window_id {
                    rl_platform::macos_os::install_menu_bar();
                }
                #[cfg(target_os = "windows")]
                if !self.runtime.headless && Some(id) == self.main_window_id {
                    return window::run(id, |win| {
                        let hwnd = win
                            .window_handle()
                            .ok()
                            .and_then(|h| {
                                use iced::window::raw_window_handle::RawWindowHandle;
                                match h.as_raw() {
                                    RawWindowHandle::Win32(w) => Some(w.hwnd.get()),
                                    _ => None,
                                }
                            })
                            .unwrap_or(0);
                        Message::WindowsMainWindowHandle(hwnd)
                    });
                }
            }
            Message::WindowClosed(id) => {
                if Some(id) == self.pip_window_id {
                    self.pip_window_id = None;
                    self.pip_lyrics_enabled = false;
                    self.pip_minimized = true;
                    self.pip_hovered = false;
                    self.pip_hover_alpha = 0.0;
                    self.pip_backdrop_light = false;
                    self.pip_dark_ink_blend = 0.0;
                    self.pip_x11_window_id = None;
                    self.pip_last_linux_backdrop_poll = None;
                    self.pip_last_linux_topmost_reassert = None;
                    if self.pip_geom_dirty_at.take().is_some() {
                        let _ = self.prefs.flush();
                    }
                    self.prefs.put_bool("floatingLyricsEnabled", false);
                    let _ = self.prefs.flush();
                } else if Some(id) == self.main_window_id {
                    self.persist_last_playback_if_live(true);
                    let close_pip = self.close_pip_window_task();
                    return Task::batch([close_pip, iced::exit()]);
                }
            }
            Message::WindowResizedFor(id, size) => {
                if Some(id) == self.pip_window_id {
                    if size.width >= rl_store::prefs::PIP_MIN_WIDTH
                        && size.height >= rl_store::prefs::PIP_MIN_HEIGHT
                    {
                        self.pip_window_size = size;
                        self.prefs
                            .save_floating_lyrics_size(size.width, size.height);
                        self.pip_geom_dirty_at = Some(Instant::now());
                    }
                } else if self.main_window_id.is_none() || Some(id) == self.main_window_id {
                    let was_compact = self.is_compact_layout();
                    self.window_size = size;
                    #[cfg(target_os = "linux")]
                    iced_wgpu::window::compositor::set_suppress_present(false);
                    if !was_compact && self.is_compact_layout() && self.player_queue_open {
                        self.arm_portrait_queue_pin(true);
                    }
                }
            }
            Message::WindowMovedFor(id, pos) => {
                if Some(id) == self.pip_window_id {
                    self.pip_window_pos = Some(pos);
                    self.prefs.save_floating_lyrics_pos(pos.x, pos.y);
                    self.pip_geom_dirty_at = Some(Instant::now());
                } else {
                    iced_winit::skip_next_redraw();
                }
            }
            Message::WindowFocused(id) => {
                if Some(id) == self.main_window_id {
                    self.main_window_focused = true;
                    self.main_window_minimized = false;
                    self.main_window_minimized_at = None;
                    self.main_window_unfocused_at = None;
                    self.pip_minimized = true;
                    #[cfg(target_os = "linux")]
                    iced_wgpu::window::compositor::set_suppress_present(false);
                    self.ensure_animated_artwork_running(true);
                    if self.video_mode
                        && let Some(ref url) = self.mv_stream_url
                        && let Some(ref tr) = self.current_track
                        && !self.runtime.has_active_mv_decoder_for(&tr.id)
                    {
                        self.runtime.start_mv_decoder(
                            &tr.id,
                            url,
                            self.mv_user_agent.as_deref(),
                            self.mv_natural_dims,
                            self.effective_position_ms(),
                        );
                    }
                    return self.close_pip_window_task();
                }
            }
            Message::WindowUnfocused(id) => {
                if Some(id) == self.main_window_id {
                    self.main_window_focused = false;
                    self.main_window_unfocused_at = Some(Instant::now());
                    if self.pip_lyrics_enabled && self.current_track.is_some() {
                        self.pip_minimized = false;
                        return self.open_pip_window_task();
                    }
                }
            }
            Message::WindowEventFor(id, ev) => match ev {
                window::Event::Opened { size, .. } if Some(id) == self.main_window_id => {
                    if size.width >= 100.0 && size.height >= 100.0 {
                        return self.update(Message::WindowResizedFor(id, size));
                    }
                }
                #[cfg(target_os = "linux")]
                window::Event::Opened { .. } if Some(id) == self.pip_window_id => {
                    let set_top = window::set_level(id, window::Level::AlwaysOnTop);
                    if let Some(xid) = self.pip_x11_window_id {
                        spawn_linux_pip_topmost(xid);
                    }
                    return set_top;
                }
                window::Event::Focused => return self.update(Message::WindowFocused(id)),
                window::Event::Unfocused => {
                    #[cfg(target_os = "linux")]
                    if Some(id) == self.pip_window_id {
                        if let Some(xid) = self.pip_x11_window_id {
                            spawn_linux_pip_topmost(xid);
                        }
                        return window::set_level(id, window::Level::AlwaysOnTop);
                    }
                    return self.update(Message::WindowUnfocused(id));
                }
                window::Event::Moved(pos) => return self.update(Message::WindowMovedFor(id, pos)),
                window::Event::Resized(sz) => {
                    return self.update(Message::WindowResizedFor(id, sz));
                }
                window::Event::CloseRequested if Some(id) == self.pip_window_id => {
                    return self.update(Message::ClosePipWindow);
                }
                window::Event::CloseRequested if Some(id) == self.main_window_id => {
                    self.persist_last_playback_if_live(true);
                    if let UpdateState::Ready {
                        release,
                        installer_path,
                    } = self.update_state.clone()
                    {
                        self.runtime.send(RuntimeCmd::InstallUpdate {
                            release,
                            installer_path,
                            relaunch: false,
                        });
                    }
                }
                window::Event::Closed => return self.update(Message::WindowClosed(id)),
                _ => {}
            },
            Message::PipHoverChanged(h) => {
                self.pip_hovered = h;
            }
            Message::DragPipWindow => {
                if let Some(id) = self.pip_window_id {
                    return window::drag(id);
                }
            }
            Message::ResizePipWindow(direction) => {
                if let Some(id) = self.pip_window_id {
                    return window::drag_resize(id, direction);
                }
            }
            Message::RestoreMainWindowFromPip => {
                self.pip_minimized = true;
                self.main_window_minimized = false;
                self.main_window_minimized_at = None;
                self.main_window_unfocused_at = None;
                #[cfg(target_os = "linux")]
                iced_wgpu::window::compositor::set_suppress_present(false);
                let close_pip = self.close_pip_window_task();
                if let Some(id) = self.main_window_id {
                    return Task::batch([
                        close_pip,
                        window::minimize(id, false),
                        window::gain_focus(id),
                    ]);
                }
                return close_pip;
            }
            Message::PipWheelScroll(dy) => {
                self.pip_manual_browse = true;
                self.pip_manual_offset =
                    (self.pip_manual_offset - dy * 45.0).clamp(-3000.0, 3000.0);
                self.pip_manual_last_scroll = Some(Instant::now());
            }
            Message::PipDragScroll(dy) => {
                self.pip_manual_browse = true;
                self.pip_manual_offset = (self.pip_manual_offset + dy).clamp(-3000.0, 3000.0);
                self.pip_manual_last_scroll = Some(Instant::now());
            }
            Message::PipSyncLyrics => {
                self.pip_manual_browse = false;
                self.pip_manual_offset = 0.0;
                self.pip_manual_last_scroll = None;
            }
            Message::LinuxPipWindowHandle(xid) => {
                self.pip_x11_window_id = xid;
                #[cfg(target_os = "linux")]
                if self.pip_window_id.is_some() {
                    if let Some(win_xid) = xid {
                        spawn_linux_pip_topmost(win_xid);
                    }
                    let now = Instant::now();
                    self.pip_last_linux_topmost_reassert = Some(now);
                    self.pip_last_linux_backdrop_poll = Some(now);
                    let (px, py, pw, ph) = self.linux_pip_window_rect_px();
                    let cur_light = self.pip_backdrop_light;
                    spawn_linux_pip_backdrop_sample(xid, (px, py, pw, ph), cur_light);
                }
            }
            Message::LinuxPipBackdropSampled(is_light) => {
                if self.pip_window_id.is_some() {
                    self.pip_backdrop_light = is_light;
                }
            }
            Message::WindowsMainWindowHandle(hwnd) => {
                #[cfg(target_os = "windows")]
                rl_platform::windows_os::bind_windows_window_identity(
                    hwnd,
                    Some(&self.runtime.paths.data_dir),
                );
                self.runtime.attach_windows_taskbar_controls(
                    hwnd,
                    self.current_track.is_some(),
                    self.playback.is_playing,
                );
            }
            Message::OpenRecap => {
                self.refresh_recap_summary();
                self.navigate_to(Route::Recap);
                self.preload_recap_artworks();
                if self.account_signed_in && !self.recap_auto_synced && !self.recap_syncing_ytm {
                    self.recap_syncing_ytm = true;
                    self.runtime
                        .send(RuntimeCmd::SyncRecapYtmHistory { silent: true });
                }
                self.sync_recap_with_all_peers(true, Some(5));
            }
            Message::SetRecapPeriod(period) => {
                self.recap_period = period;
                self.refresh_recap_summary();
                self.preload_recap_artworks();
            }
            Message::SetRecapSource(source) => {
                self.recap_source = source;
                self.refresh_recap_summary();
                self.preload_recap_artworks();
            }
            Message::OpenRecapStory => {
                self.refresh_recap_summary();
                self.preload_recap_artworks();
                if self.account_signed_in && !self.recap_auto_synced && !self.recap_syncing_ytm {
                    self.recap_syncing_ytm = true;
                    self.runtime
                        .send(RuntimeCmd::SyncRecapYtmHistory { silent: true });
                }
                self.sync_recap_with_all_peers(true, Some(5));
                if self.playback.is_playing {
                    self.runtime.player.pause();
                }
                self.recap_story_open = true;
                self.recap_story_prev_slide = 0;
                self.recap_story_slide = 0;
                self.recap_story_direction = 1;
                self.recap_story_elapsed = 0.0;
                self.recap_story_transition = 0.0;
                self.recap_story_bg_from =
                    CosmicStorySlideParams::for_slide(0, &self.recap_summary.music_mbti.code);
                self.recap_story_paused = false;
                if let Some(preview_track) =
                    Self::recap_story_track_for_slide(&self.recap_summary, 0)
                {
                    self.start_recap_story_preview(preview_track);
                }
            }
            Message::CloseRecapStory => {
                self.close_recap_story();
            }
            Message::RecapStoryNext => {
                if self.recap_story_slide + 1 < RECAP_STORY_SLIDE_COUNT {
                    self.transition_recap_story_slide(self.recap_story_slide + 1);
                } else {
                    self.close_recap_story();
                }
            }
            Message::RecapStoryPrev => {
                let target = self.recap_story_slide.saturating_sub(1);
                self.transition_recap_story_slide(target);
            }
            Message::RecapStoryGoto(idx) => {
                self.transition_recap_story_slide(idx);
            }
            Message::RecapStorySwallowClick => {}
            Message::ToggleRecapStoryPause => {
                self.recap_story_paused = !self.recap_story_paused;
                if self.recap_story_preview_track.is_some() {
                    if self.recap_story_paused {
                        self.runtime.pause_story_preview();
                    } else {
                        self.runtime.resume_story_preview();
                    }
                }
            }
            Message::ToggleRecapStoryMute => {
                self.recap_story_muted = !self.recap_story_muted;
                self.runtime
                    .set_story_preview_volume(if self.recap_story_muted {
                        0.0
                    } else {
                        self.desired_volume
                    });
            }
            Message::SetCompactDockCollapsed(collapsed) => {
                self.compact_dock_collapsed = collapsed;
            }
            Message::DockTabDragStart(pos) => {
                let p = pos.clamp(0.0, 2.0);
                self.dock_pill_dragging = true;
                self.dock_pill_drag_pos = p;
            }
            Message::DockTabDragMove(pos) => {
                let p = pos.clamp(0.0, 2.0);
                self.dock_pill_drag_pos = p;
            }
            Message::DockTabDragEnd(target) => {
                let idx = target.min(2);
                self.dock_pill_dragging = false;
                let target_route = match idx {
                    0 => Route::Home,
                    1 => Route::LibraryRoot,
                    _ => Route::ListenTogether,
                };
                if self.route != target_route {
                    self.switch_root_tab(target_route);
                }
            }
            Message::DockTabDragCancel => {
                self.dock_pill_dragging = false;
            }
            Message::DockTabTap(idx) => {
                self.dock_pill_dragging = false;
                if idx == 0 {
                    return self.handle_home_button_press();
                }
                let target_route = match idx.min(2) {
                    0 => Route::Home,
                    1 => Route::LibraryRoot,
                    _ => Route::ListenTogether,
                };
                if self.route != target_route {
                    self.switch_root_tab(target_route);
                }
            }
            Message::PageScrolled(y) => {
                let prev_y = self.page_scroll_y;
                let clamped_y = y.max(0.0);
                if let Some((tok, target_y, rem)) = self.pending_page_scroll_restore {
                    if tok == self.current_route_scroll_id {
                        if (clamped_y - target_y).abs() <= 3.0 {
                            self.pending_page_scroll_restore = None;
                        } else if clamped_y <= 1.0 && target_y > 8.0 && rem > 0 {
                            // Ignore the initial y=0 layout event before scroll_to lands.
                            return Task::none();
                        } else if rem <= 5 {
                            self.pending_page_scroll_restore = None;
                        }
                    } else {
                        self.pending_page_scroll_restore = None;
                    }
                }
                let delta = clamped_y - prev_y;
                if let Some((_, _, expected_y)) = self.home_scroll_to_top
                    && clamped_y > expected_y + 24.0
                {
                    self.home_scroll_to_top = None;
                }
                self.page_scroll_y = clamped_y;
                super::views_browse::set_live_page_scroll_y(
                    self.current_route_scroll_id,
                    clamped_y,
                );
                if self.is_compact_layout()
                    && self.overlay == Overlay::None
                    && !self.search_dropdown_open
                {
                    let header_h = 72.0 + self.safe_bar_insets().0;
                    if clamped_y <= 4.0 {
                        self.compact_dock_collapsed = false;
                        self.compact_past_header = false;
                    } else {
                        self.compact_past_header = clamped_y > header_h;
                        if delta > 6.0 {
                            self.compact_dock_collapsed = true;
                        } else if delta < -6.0 {
                            self.compact_dock_collapsed = false;
                        }
                    }
                }
                if (matches!(self.route, Route::Library(_))
                    && (self.page_scroll_y - prev_y).abs() >= 240.0)
                    || (matches!(self.route, Route::Catalog { .. } | Route::PlaylistDetail(_))
                        && (self.page_scroll_y - prev_y).abs() >= 360.0)
                {
                    self.ensure_visible_route_artworks();
                }
            }
            Message::PullRefreshDragDelta(dy) => {
                self.pull_refresh_releasing = false;
                let max_px = 140.0_f32;
                let resistance =
                    0.50 * (1.0 - (self.pull_refresh_offset / max_px).clamp(0.0, 0.90));
                let factor = if dy > 0.0 { resistance } else { 1.0 };
                self.pull_refresh_offset =
                    (self.pull_refresh_offset + dy * factor).clamp(0.0, max_px);
            }
            Message::PullRefreshRelease => {
                if self.pull_refresh_offset >= 84.0 && !self.page_refreshing() {
                    self.trigger_current_page_refresh();
                }
                self.pull_refresh_releasing = true;
            }
            Message::SetRecapCardTheme(idx) => {
                self.recap_card_theme = idx;
            }
            Message::OpenRecapExportPicker {
                format,
                default_target,
            } => {
                self.modal_anim = 0.0;
                self.active_modal = Some(ActiveModal::RecapExportPicker {
                    target: default_target,
                    format,
                    theme_idx: self.recap_card_theme,
                });
            }
            Message::SetRecapExportTarget(next_target) => {
                if let Some(ActiveModal::RecapExportPicker { ref mut target, .. }) =
                    self.active_modal
                {
                    *target = next_target;
                }
            }
            Message::SetRecapExportFormat(next_format) => {
                if let Some(ActiveModal::RecapExportPicker { ref mut format, .. }) =
                    self.active_modal
                {
                    *format = next_format;
                }
            }
            Message::SetRecapExportTheme(next_theme) => {
                self.recap_card_theme = next_theme;
                if let Some(ActiveModal::RecapExportPicker {
                    ref mut theme_idx, ..
                }) = self.active_modal
                {
                    *theme_idx = next_theme;
                }
            }
            Message::ConfirmExportRecapCard => {
                if let Some(ActiveModal::RecapExportPicker {
                    target,
                    format,
                    theme_idx,
                }) = self.active_modal.take()
                {
                    self.recap_card_theme = theme_idx;
                    self.dispatch_recap_card_export(target, format, theme_idx);
                }
            }
            Message::ExportRecapCard(format) => {
                self.dispatch_recap_card_export(
                    RecapExportTarget::CompleteSummary,
                    format,
                    self.recap_card_theme,
                );
            }
            Message::SaveRecapPlaylist => {
                let tracks: Vec<Track> = self
                    .recap_summary
                    .top_tracks
                    .iter()
                    .take(50)
                    .map(|st| st.track.clone())
                    .collect();
                if tracks.is_empty() {
                    self.status_toast = Some("No tracks in this Recap period yet.".into());
                } else {
                    let requested = format!("My {} Recap", self.recap_summary.period.label());
                    let count = tracks.len();
                    let final_name = self
                        .library
                        .create_imported_playlist(&requested, tracks.clone());
                    if self.account_signed_in || self.prefs.google_session().is_some() {
                        let video_ids: Vec<String> = tracks
                            .iter()
                            .filter(|t| !t.id.starts_with("local:") && !rl_jvm::is_blank(&t.id))
                            .map(|t| t.id.clone())
                            .collect();
                        if !video_ids.is_empty() {
                            self.runtime.send(RuntimeCmd::CreateAccountPlaylist {
                                local_name: final_name.clone(),
                                title: final_name.clone(),
                                description: format!(
                                    "Record Labs {} Recap",
                                    self.recap_summary.period.label()
                                ),
                                privacy: "PRIVATE".into(),
                                video_ids,
                            });
                        }
                    }
                    self.status_toast =
                        Some(format!("Saved playlist '{final_name}' ({count} tracks)"));
                }
            }
            Message::SyncRecapYtmHistory => {
                if !self.recap_syncing_ytm {
                    self.recap_syncing_ytm = true;
                    self.runtime
                        .send(RuntimeCmd::SyncRecapYtmHistory { silent: false });
                }
                self.sync_recap_with_all_peers(true, Some(5));
            }
            Message::PickAndMergeKmpBackup => {
                self.runtime.send(RuntimeCmd::PickAndMergeKmpBackup);
            }
            Message::PickAndImportTakeout => {
                self.runtime.send(RuntimeCmd::PickAndImportTakeout);
            }
            Message::DismissHomeRecapBanner => {
                self.recap_home_dismissed = true;
                self.prefs.put_bool("recapHomeBannerDismissed", true);
            }
        }
        Task::none()
    }

    fn handle_tick(&mut self) -> Task<Message> {
        let now_inst = Instant::now();
        let raw_dt = now_inst
            .duration_since(self.last_frame)
            .as_secs_f32()
            .clamp(0.001, 0.500);
        let dt = raw_dt.min(0.050);
        self.last_frame = now_inst;
        let prev_playback_loading = self.playback_loading;
        let had_toast_or_banner = self.status_toast.is_some() || self.library_sync_banner.is_some();

        self.playback = self.runtime.playback_snapshot();
        if matches!(self.active_modal, Some(ActiveModal::ConnectDevices))
            && rl_platform::supports_native_airplay()
            && self
                .cast_last_poll_at
                .is_none_or(|at| now_inst.duration_since(at) >= Duration::from_secs(1))
        {
            self.cast_last_poll_at = Some(now_inst);
            self.cast_airplay_route = rl_platform::current_airplay_route_name();
        }
        let has_cast_session = self.cast_active_session.is_some();
        let has_remote_owner = self.connect_remote_owner_id.is_some();
        if has_remote_owner || has_cast_session {
            self.restored_resume_position_ms = None;
        } else if let Some(resume_ms) = self.restored_resume_ms_for_current() {
            if self.playback.status == PlaybackStatus::Idle || self.playback_loading {
                self.playback.position_ms = resume_ms;
                if self.playback.duration_ms <= 0 {
                    self.playback.duration_ms = self
                        .current_track
                        .as_ref()
                        .map_or(0, |t| t.duration_ms.max(0));
                }
            } else if self.playback.is_ready && !self.playback_loading {
                self.restored_resume_position_ms = None;
                if resume_ms > 2_500 && self.playback.position_ms < 1_500 {
                    self.smooth_pos_ms = resume_ms as f64;
                    self.runtime.player.seek_ms(resume_ms);
                    if self.video_mode && self.mv_stream_url.is_some() {
                        self.mv_pending_seek_ms = Some(resume_ms);
                    }
                }
            }
        } else if self.restored_resume_position_ms.is_some() {
            self.restored_resume_position_ms = None;
        }
        self.playback.volume = if self.muted { 0.0 } else { self.desired_volume };
        if self.playback.auto_advance_count > self.last_auto_advance_count {
            self.last_auto_advance_count = self.playback.auto_advance_count;
            let advanced_id = self.playback.active_track_id.clone();
            self.sync_ui_to_auto_advanced_track(advanced_id);
        }
        if self.playback_loading {
            if !self.await_stream_start
                && ((self.playback.status == PlaybackStatus::Playing
                    && (self.playback.is_ready || self.playback.position_ms > 0))
                    || self.playback.status == PlaybackStatus::Error)
            {
                self.playback_loading = false;
            } else if has_remote_owner {
                self.playback.is_playing = self.connect_remote_is_playing;
                self.playback.is_ready = false;
                self.playback.position_ms = self.connect_mirrored_position_ms();
                self.playback.duration_ms = self.connect_remote_duration_ms.max(
                    self.current_track
                        .as_ref()
                        .map_or(0, |t| t.duration_ms.max(0)),
                );
                self.playback.status = PlaybackStatus::Buffering;
            } else {
                let resume_ms = self.restored_resume_ms_for_current().unwrap_or(0);
                self.playback.is_playing = false;
                self.playback.is_ready = false;
                self.playback.position_ms = resume_ms;
                self.playback.duration_ms = if resume_ms > 0 {
                    self.current_track
                        .as_ref()
                        .map_or(0, |t| t.duration_ms.max(0))
                } else {
                    0
                };
                self.playback.status = PlaybackStatus::Buffering;
            }
        } else if let Some(ref cs) = self.cast_active_session {
            self.playback.is_playing = cs.is_playing;
            self.playback.is_ready = true;
            self.playback.position_ms = cs.position_ms.max(0);
            if cs.duration_ms > 0 {
                self.playback.duration_ms = cs.duration_ms;
            }
            self.playback.status = if cs.is_buffering {
                PlaybackStatus::Buffering
            } else if cs.is_playing {
                PlaybackStatus::Playing
            } else {
                PlaybackStatus::Paused
            };
        } else if has_remote_owner && !self.playback.is_ready {
            self.playback.is_playing = self.connect_remote_is_playing;
            self.playback.position_ms = self.connect_mirrored_position_ms();
            self.playback.duration_ms = self.playback.duration_ms.max(
                self.connect_remote_duration_ms.max(
                    self.current_track
                        .as_ref()
                        .map_or(0, |t| t.duration_ms.max(0)),
                ),
            );
        } else if !self.await_stream_start
            && self.playback.is_playing
            && !self.sleep_timer_end_of_track
            && self.repeat_mode != RepeatMode::One
            && !self.shuffle_enabled
        {
            let next_track = self.queue.get(self.queue_index + 1).or_else(|| {
                if self.repeat_mode == RepeatMode::All && self.queue.len() > 1 {
                    self.queue.first()
                } else {
                    None
                }
            });
            if let Some(next_track) = next_track
                && self.prefetched_next_id.as_deref() != Some(next_track.id.as_str())
            {
                self.prefetched_next_id = Some(next_track.id.clone());
                self.runtime.send(RuntimeCmd::PrefetchNextTrack {
                    track: Box::new(next_track.clone()),
                    generation: self.runtime.current_play_generation(),
                    enabled_sources: self.enabled_stream_sources(),
                });
            }
        }
        let now_ready = self.playback.is_ready && self.current_track.is_some();
        if now_ready && !self.connect_was_ready {
            if let Some(seek_ms) = self.connect_pending_seek_ms.take() {
                self.smooth_pos_ms = seek_ms as f64;
                self.runtime.player.seek_ms(seek_ms);
            }
            self.runtime.send(RuntimeCmd::ConnectNotifyPlayerReady);
            if let Some(ref owner_id) = self.connect_remote_owner_id
                && let Some(ref track) = self.current_track
            {
                self.runtime.send(RuntimeCmd::SendConnectTrackReady {
                    owner_id: owner_id.clone(),
                    track_id: track.id.clone(),
                });
            }
        }
        let os_np_key = (
            self.current_track.as_ref().map(|t| t.id.clone()),
            self.playback.is_playing && !self.playback_loading,
        );
        if self.last_os_now_playing_key.as_ref() != Some(&os_np_key) {
            self.last_os_now_playing_key = Some(os_np_key.clone());
            self.runtime
                .publish_os_now_playing(self.current_track.as_ref(), os_np_key.1);
        }
        self.connect_was_ready = now_ready;
        let connect_interval_ms =
            if !self.connect_devices.is_empty() || self.connect_remote_owner_id.is_some() {
                300
            } else {
                2_000
            };
        if self.connect_last_pushed.elapsed().as_millis() >= connect_interval_ms {
            self.connect_last_pushed = Instant::now();
            let snap = self.build_connect_playback_state();
            self.runtime
                .send(RuntimeCmd::UpdateConnectPlayback(Box::new(snap)));
        }
        if self.connect_volume_dirty {
            self.maybe_broadcast_connect_volume(false);
        }
        if !self.connect_devices.is_empty()
            && self.recap_periodic_sync_at.elapsed() >= Duration::from_secs(120)
        {
            self.recap_periodic_sync_at = Instant::now();
            self.sync_recap_with_all_peers(true, None);
        }
        self.ambient_time_secs += dt;
        self.play_bounce.step(dt);
        self.palette_blend = (self.palette_blend + dt / 1.0).min(1.0);
        self.accent_color =
            crate::theme::mix_colors(self.accent_color, self.accent_target, (dt * 4.5).min(1.0));

        // Page transition animation is driven directly by `PageTransitionWidget` on
        // `RedrawRequested` (zero `app.view()` rebuilds during transitions); keep a
        // safety timeout here if the window was hidden mid-transition, and keep unit
        // test stepping intact.
        if self.page_anim < 1.0 {
            let dur = match self.page_transition {
                PageTransitionKind::Fade => 0.24,
                PageTransitionKind::Push | PageTransitionKind::Pop => {
                    if cfg!(target_os = "android") || self.is_compact_layout() {
                        0.30
                    } else {
                        0.44
                    }
                }
                PageTransitionKind::ZoomOpen => {
                    if cfg!(target_os = "android") || self.is_compact_layout() {
                        0.28
                    } else {
                        0.36
                    }
                }
                PageTransitionKind::None => 0.01,
            };
            #[cfg(test)]
            {
                self.page_anim = (self.page_anim + dt / dur).min(1.0);
                if self.page_anim >= 1.0 {
                    self.page_transition = PageTransitionKind::None;
                    self.previous_route = None;
                    self.page_zoom_origin = None;
                    self.page_transition_started_at = None;
                }
            }
            #[cfg(not(test))]
            if self
                .page_transition_started_at
                .is_some_and(|t| t.elapsed() >= Duration::from_secs_f32(dur + 0.25))
            {
                self.page_anim = 1.0;
                self.page_transition = PageTransitionKind::None;
                self.previous_route = None;
                self.page_zoom_origin = None;
                self.page_transition_started_at = None;
            }
        }

        // Overlay open/close animation & drag snap-back spring (`Main.kt:4014-4020`, `SheetFlight.kt`)
        let compact_mode = self.is_compact_layout();
        if self.overlay != Overlay::None {
            if !self.mini_drag_opening {
                if compact_mode {
                    super::lyrics_canvas::step_spring_unit(
                        &mut self.overlay_anim,
                        &mut self.overlay_spring_vel,
                        1.0,
                        240.0,
                        1.0,
                        dt,
                    );
                    if (1.0 - self.overlay_anim).abs() < 0.008
                        && self.overlay_spring_vel.abs() < 0.08
                    {
                        self.overlay_anim = 1.0;
                        self.overlay_spring_vel = 0.0;
                    }
                    self.overlay_anim = self.overlay_anim.clamp(0.0, 1.0);
                } else {
                    let (stiff, damp) = if super::UNIFIED_LANDSCAPE_SHEET_MORPH {
                        (290.0, 0.90)
                    } else {
                        (280.0, 0.92)
                    };
                    super::lyrics_canvas::step_spring_unit(
                        &mut self.overlay_anim,
                        &mut self.overlay_spring_vel,
                        1.0,
                        stiff,
                        damp,
                        dt,
                    );
                    let (pos_eps, vel_eps) = if super::UNIFIED_LANDSCAPE_SHEET_MORPH {
                        (0.0015, 0.025)
                    } else {
                        (0.005, 0.06)
                    };
                    if (1.0 - self.overlay_anim).abs() < pos_eps
                        && self.overlay_spring_vel.abs() < vel_eps
                    {
                        self.overlay_anim = 1.0;
                        self.overlay_spring_vel = 0.0;
                    }
                    self.overlay_anim = self.overlay_anim.clamp(0.0, 1.0);
                }
            }
            if !self.overlay_dragging
                && (self.overlay_drag_y > 0.01 || self.overlay_drag_vel.abs() > 0.1)
            {
                super::lyrics_canvas::step_spring(
                    &mut self.overlay_drag_y,
                    &mut self.overlay_drag_vel,
                    0.0,
                    500.0,
                    1.0,
                    dt,
                );
            }
        } else if self.closing_overlay.is_some() {
            if compact_mode {
                super::lyrics_canvas::step_spring_unit(
                    &mut self.overlay_anim,
                    &mut self.overlay_spring_vel,
                    0.0,
                    340.0,
                    0.68,
                    dt,
                );
                self.overlay_anim = self.overlay_anim.clamp(-0.045, 1.05);
            } else {
                let (stiff, damp) = if super::UNIFIED_LANDSCAPE_SHEET_MORPH {
                    (320.0, 0.92)
                } else {
                    (300.0, 0.95)
                };
                super::lyrics_canvas::step_spring_unit(
                    &mut self.overlay_anim,
                    &mut self.overlay_spring_vel,
                    0.0,
                    stiff,
                    damp,
                    dt,
                );
                self.overlay_anim = self.overlay_anim.clamp(0.0, 1.0);
            }
            let settled_close = if compact_mode {
                self.overlay_anim <= 0.004 && self.overlay_spring_vel.abs() <= 0.08
            } else {
                self.overlay_anim <= 0.002 && self.overlay_spring_vel.abs() <= 0.04
            };
            if settled_close {
                self.overlay_anim = 0.0;
                self.overlay_spring_vel = 0.0;
                self.closing_overlay = None;
                self.overlay_swap_from = None;
                self.overlay_swap_anim = 1.0;
                self.overlay_drag_y = 0.0;
                self.overlay_drag_vel = 0.0;
                self.overlay_dragging = false;
                self.mini_drag_opening = false;
                self.runtime.stop_animated_decoder();
                if let Some(pending) = self.pending_nav_after_overlay_close.take() {
                    self.apply_post_close_nav(pending);
                }
                self.maybe_trim_process_memory();
            }
        } else if self.overlay == Overlay::None {
            self.overlay_spring_vel = 0.0;
            self.mini_drag_opening = false;
            self.runtime.stop_animated_decoder();
        }
        // Periodically compact/trim cold allocations during sustained audio playback so
        // iGPU systems stay lean without affecting active audio or lyrics rendering.
        if !self.video_mode
            && (self.playback.is_playing || cfg!(target_os = "linux"))
            && !super::views_browse::is_touch_scroll_active()
            && self.last_ws_trim_at.elapsed() >= Duration::from_secs(20)
        {
            self.maybe_trim_process_memory();
        }
        // Dock sliding Liquid Glass pill spring (`Main.kt:5643-5680`: dampingRatio=0.72, stiffness=420)
        if !self.dock_pill_dragging {
            let target_idx = self
                .compact_dock_tab_index()
                .map(|i| i as f32)
                .unwrap_or(self.dock_pill_pos);
            if (self.dock_pill_pos - target_idx).abs() > 0.001 || self.dock_pill_vel.abs() > 0.005 {
                super::lyrics_canvas::step_spring_unit(
                    &mut self.dock_pill_pos,
                    &mut self.dock_pill_vel,
                    target_idx,
                    420.0,
                    0.72,
                    dt,
                );
            } else {
                self.dock_pill_pos = target_idx;
                self.dock_pill_vel = 0.0;
            }
        } else {
            let target = self.dock_pill_drag_pos.clamp(0.0, 2.0);
            if (self.dock_pill_pos - target).abs() > 0.001 || self.dock_pill_vel.abs() > 0.005 {
                super::lyrics_canvas::step_spring_unit(
                    &mut self.dock_pill_pos,
                    &mut self.dock_pill_vel,
                    target,
                    1200.0,
                    1.0,
                    dt,
                );
                self.dock_pill_pos = self.dock_pill_pos.clamp(0.0, 2.0);
            } else {
                self.dock_pill_pos = target;
                self.dock_pill_vel = 0.0;
            }
        }
        let held_goal = if self.dock_pill_dragging {
            1.0_f32
        } else {
            0.0_f32
        };
        if (self.dock_pill_held - held_goal).abs() > 0.001 || self.dock_pill_held_vel.abs() > 0.005
        {
            super::lyrics_canvas::step_spring_unit(
                &mut self.dock_pill_held,
                &mut self.dock_pill_held_vel,
                held_goal,
                520.0,
                0.60,
                dt,
            );
            self.dock_pill_held = self.dock_pill_held.clamp(0.0, 1.18);
        } else {
            self.dock_pill_held = held_goal;
            self.dock_pill_held_vel = 0.0;
        }
        // Compact portrait top header hide + KMP-matched morphing dock spring
        let hdr_goal = self.compact_header_hide_target();
        if (self.compact_header_hide_anim - hdr_goal).abs() > 0.002
            || self.compact_header_hide_vel.abs() > 0.01
        {
            super::lyrics_canvas::step_spring_unit(
                &mut self.compact_header_hide_anim,
                &mut self.compact_header_hide_vel,
                hdr_goal,
                300.0,
                0.94,
                dt,
            );
            self.compact_header_hide_anim = self.compact_header_hide_anim.clamp(0.0, 1.0);
            if cfg!(any(target_os = "android", target_os = "ios")) {
                crate::shaders::notify_touch_scroll_activity();
            }
        } else {
            self.compact_header_hide_anim = hdr_goal;
            self.compact_header_hide_vel = 0.0;
        }
        let dock_goal = self.compact_dock_collapse_target();
        if (self.compact_dock_collapse_anim - dock_goal).abs() > 0.002
            || self.compact_dock_collapse_vel.abs() > 0.01
        {
            super::lyrics_canvas::step_spring_unit(
                &mut self.compact_dock_collapse_anim,
                &mut self.compact_dock_collapse_vel,
                dock_goal,
                370.0,
                0.80,
                dt,
            );
            self.compact_dock_collapse_anim = self.compact_dock_collapse_anim.clamp(-0.04, 1.04);
            if cfg!(any(target_os = "android", target_os = "ios")) {
                crate::shaders::notify_touch_scroll_activity();
            }
        } else {
            self.compact_dock_collapse_anim = dock_goal;
            self.compact_dock_collapse_vel = 0.0;
        }
        // Smooth lyrics loading <-> content crossfade
        if self.lyrics_loading {
            if self.lyrics_loading_fade < 1.0 {
                self.lyrics_loading_fade = (self.lyrics_loading_fade + dt / 0.14).min(1.0);
            }
            if self.lyrics_content_fade > 0.0 {
                self.lyrics_content_fade = (self.lyrics_content_fade - dt / 0.12).max(0.0);
            }
        } else {
            if self.lyrics_loading_fade > 0.0 {
                self.lyrics_loading_fade = (self.lyrics_loading_fade - dt / 0.18).max(0.0);
            }
            if self.lyrics_content_fade < 1.0 {
                self.lyrics_content_fade = (self.lyrics_content_fade + dt / 0.28).min(1.0);
            }
        }
        if self.pull_refresh_releasing && self.pull_refresh_offset > 0.0 {
            self.pull_refresh_offset = (self.pull_refresh_offset - 540.0 * dt).max(0.0);
            if self.pull_refresh_offset <= 0.5 {
                self.pull_refresh_offset = 0.0;
                self.pull_refresh_releasing = false;
            }
        }
        if matches!(self.overlay, Overlay::Player | Overlay::Lyrics) {
            let keep_corners = self.player_queue_open
                || self.active_modal.is_some()
                || self.player_header_visible
                || self.search_dropdown_open
                || self.mv_fullscreen;
            if keep_corners {
                self.player_corners_idle_secs = 0.0;
                self.player_corners_alpha = (self.player_corners_alpha + dt / 0.25).min(1.0);
            } else {
                self.player_corners_idle_secs += dt;
                if self.player_corners_idle_secs >= 3.0 {
                    self.player_corners_alpha = (self.player_corners_alpha - dt / 0.25).max(0.0);
                } else {
                    self.player_corners_alpha = (self.player_corners_alpha + dt / 0.25).min(1.0);
                }
            }
        } else {
            self.player_corners_idle_secs = 0.0;
            self.player_corners_alpha = 1.0;
        }
        if self.overlay == Overlay::Lyrics {
            let keep_lyrics_ctrl = self.player_queue_open
                || self.active_modal.is_some()
                || self.search_dropdown_open
                || self.mv_fullscreen;
            if keep_lyrics_ctrl {
                self.lyrics_controls_visible = true;
                self.lyrics_idle_secs = 0.0;
            } else if self.lyrics_controls_visible {
                self.lyrics_idle_secs += dt;
                if self.lyrics_idle_secs >= 3.0 {
                    self.lyrics_controls_visible = false;
                }
            }
            let anim_step = dt / 0.32;
            if self.lyrics_controls_visible {
                self.lyrics_controls_anim = (self.lyrics_controls_anim + anim_step).min(1.0);
            } else {
                self.lyrics_controls_anim = (self.lyrics_controls_anim - anim_step).max(0.0);
            }
        } else {
            self.lyrics_controls_visible = true;
            self.lyrics_controls_anim = 1.0;
            self.lyrics_idle_secs = 0.0;
        }
        if self.status_toast != self.last_status_toast {
            self.last_status_toast = self.status_toast.clone();
            if self.status_toast.is_some() {
                self.status_toast_shown_at = Some(now_inst);
                self.status_toast_alpha = 0.0;
            } else {
                self.status_toast_shown_at = None;
                self.status_toast_alpha = 0.0;
            }
        }
        if self.status_toast.is_some()
            && let Some(shown_at) = self.status_toast_shown_at
        {
            let e = now_inst.duration_since(shown_at).as_secs_f32();
            if e >= 3.10 {
                self.status_toast = None;
                self.last_status_toast = None;
                self.status_toast_shown_at = None;
                self.status_toast_alpha = 0.0;
            } else if e >= 2.80 {
                self.status_toast_alpha = (1.0 - (e - 2.80) / 0.30).clamp(0.0, 1.0);
            } else {
                self.status_toast_alpha = (e / 0.20).clamp(0.0, 1.0);
            }
        }
        if let Some((_, at)) = &self.library_sync_banner
            && now_inst.duration_since(*at) >= Duration::from_millis(3_500)
        {
            self.library_sync_banner = None;
        }
        if self.pip_window_id.is_some() || self.pip_native_open {
            let hover_target = if self.pip_hovered { 1.0_f32 } else { 0.0_f32 };
            let step = dt.min(0.05) / 0.16;
            if self.pip_hover_alpha < hover_target {
                self.pip_hover_alpha = (self.pip_hover_alpha + step).min(hover_target);
            } else if self.pip_hover_alpha > hover_target {
                self.pip_hover_alpha = (self.pip_hover_alpha - step).max(hover_target);
            }
            let dark_ink_target = if self.pip_backdrop_light && !self.pip_hovered {
                1.0_f32
            } else {
                0.0_f32
            };
            let ink_step = dt.min(0.05) / 0.20;
            if self.pip_dark_ink_blend < dark_ink_target {
                self.pip_dark_ink_blend = (self.pip_dark_ink_blend + ink_step).min(dark_ink_target);
            } else if self.pip_dark_ink_blend > dark_ink_target {
                self.pip_dark_ink_blend = (self.pip_dark_ink_blend - ink_step).max(dark_ink_target);
            }
        }
        if let Some(last_pip_scroll) = self.pip_manual_last_scroll
            && now_inst.duration_since(last_pip_scroll) >= Duration::from_millis(4_500)
        {
            self.pip_manual_browse = false;
            self.pip_manual_last_scroll = None;
            self.pip_manual_offset = 0.0;
        }
        if self.overlay_swap_from.is_some() {
            let swap_dur = if self.is_compact_layout() { 0.42 } else { 0.26 };
            self.overlay_swap_anim = (self.overlay_swap_anim + dt / swap_dur).min(1.0);
            if self.overlay_swap_anim >= 1.0 {
                self.overlay_swap_from = None;
            }
        }

        // Smooth Mini Player shape & size transitions (`280ms` morph).
        let mini_step = dt / 0.28;
        let pill_target = if self.mini_player_pill {
            1.0_f32
        } else {
            0.0_f32
        };
        let prev_pill_anim = self.mini_player_pill_anim;
        if self.mini_player_pill_anim < pill_target {
            self.mini_player_pill_anim = (self.mini_player_pill_anim + mini_step).min(1.0);
        } else if self.mini_player_pill_anim > pill_target {
            self.mini_player_pill_anim = (self.mini_player_pill_anim - mini_step).max(0.0);
        }
        let min_target = if self.mini_player_minimalist {
            1.0_f32
        } else {
            0.0_f32
        };
        let prev_min_anim = self.mini_player_minimalist_anim;
        if self.mini_player_minimalist_anim < min_target {
            self.mini_player_minimalist_anim =
                (self.mini_player_minimalist_anim + mini_step).min(1.0);
        } else if self.mini_player_minimalist_anim > min_target {
            self.mini_player_minimalist_anim =
                (self.mini_player_minimalist_anim - mini_step).max(0.0);
        }
        if (self.mini_player_pill_anim - prev_pill_anim).abs() > 1e-5
            || (self.mini_player_minimalist_anim - prev_min_anim).abs() > 1e-5
        {
            crate::shaders::invalidate_liquid_glass_backdrop();
        }

        // Smooth `Accent colours` <-> `Flat queue` <-> `Flat` theme transitions (`300ms`).
        let flat_step = dt / 0.30;
        let flat_target = if self.flat_theme { 1.0_f32 } else { 0.0_f32 };
        let prev_flat_anim = self.flat_theme_anim;
        if self.flat_theme_anim < flat_target {
            self.flat_theme_anim = (self.flat_theme_anim + flat_step).min(1.0);
        } else if self.flat_theme_anim > flat_target {
            self.flat_theme_anim = (self.flat_theme_anim - flat_step).max(0.0);
        }
        let queue_flat_target = if self.is_browse_queue_flat() {
            1.0_f32
        } else {
            0.0_f32
        };
        let prev_q_flat_anim = self.browse_queue_flat_anim;
        if self.browse_queue_flat_anim < queue_flat_target {
            self.browse_queue_flat_anim = (self.browse_queue_flat_anim + flat_step).min(1.0);
        } else if self.browse_queue_flat_anim > queue_flat_target {
            self.browse_queue_flat_anim = (self.browse_queue_flat_anim - flat_step).max(0.0);
        }
        if (self.flat_theme_anim - prev_flat_anim).abs() > 1e-5
            || (self.browse_queue_flat_anim - prev_q_flat_anim).abs() > 1e-5
        {
            crate::shaders::invalidate_liquid_glass_backdrop();
        }

        // Smooth landscape Home <-> spinning Refresh icon morph (`240ms`).
        let home_morph_target = if self.home_loading { 1.0_f32 } else { 0.0_f32 };
        let home_morph_step = dt / 0.24;
        if self.home_refresh_morph < home_morph_target {
            self.home_refresh_morph = (self.home_refresh_morph + home_morph_step).min(1.0);
        } else if self.home_refresh_morph > home_morph_target {
            self.home_refresh_morph = (self.home_refresh_morph - home_morph_step).max(0.0);
        }
        if self.home_loading || self.home_refresh_morph > 0.002 {
            self.home_refresh_spin = (self.home_refresh_spin + dt * 5.6) % std::f32::consts::TAU;
        } else {
            self.home_refresh_morph = 0.0;
            self.home_refresh_spin = 0.0;
        }

        // Queue drawer animation (separate Browse right-queue and Player/Lyrics left-queue)
        let q_step = dt / 0.30;
        let gq_target = if self.global_queue_open {
            1.0_f32
        } else {
            0.0_f32
        };
        if self.global_queue_anim < gq_target {
            self.global_queue_anim = (self.global_queue_anim + q_step).min(1.0);
        } else if self.global_queue_anim > gq_target {
            self.global_queue_anim = (self.global_queue_anim - q_step).max(0.0);
        }
        if self.overlay == Overlay::None {
            self.portrait_queue_pin_ready = false;
            self.portrait_queue_pin_wait_ticks = 0;
            if compact_mode
                && self.player_queue_open
                && self.portrait_queue_history_offset_y() > 0.5
            {
                self.player_queue_anim = 0.0;
            }
        } else if self.player_queue_open
            && compact_mode
            && !self.portrait_queue_pin_ready
            && self.overlay_anim > 0.02
        {
            self.portrait_queue_pin_wait_ticks =
                self.portrait_queue_pin_wait_ticks.saturating_add(1);
            if self.portrait_queue_pin_wait_ticks >= 8 {
                self.portrait_queue_pin_ready = true;
            }
        }
        let pq_target = if self.player_queue_open
            && (!compact_mode || (self.overlay != Overlay::None && self.portrait_queue_pin_ready))
        {
            1.0_f32
        } else {
            0.0_f32
        };
        if self.player_queue_anim < pq_target {
            self.player_queue_anim = (self.player_queue_anim + q_step).min(1.0);
        } else if self.player_queue_anim > pq_target {
            self.player_queue_anim = (self.player_queue_anim - q_step).max(0.0);
        }

        // Smooth displaced queue row Y animations (220ms cubic-bezier(0.16, 1, 0.3, 1))
        if !self.queue_row_offsets.is_empty() {
            self.queue_row_offsets.retain(|_, slide| {
                slide.elapsed_s += dt;
                let t = (slide.elapsed_s / 0.220).clamp(0.0, 1.0);
                let eased = super::lyrics_canvas::cubic_bezier_easing(0.16, 1.0, 0.3, 1.0, t);
                slide.offset_y = slide.from_y * (1.0 - eased);
                t < 1.0
            });
        }

        // Modal scale/alpha entrance + KMP `IosMenuDialog` spring (`damping 0.72, stiffness 900`) & 110ms close
        if self.active_modal.is_some() && self.modal_anim < 1.0 {
            self.modal_anim = (self.modal_anim + dt / 0.22).min(1.0);
        }
        if self
            .active_modal
            .as_ref()
            .is_some_and(ActiveModal::is_context_menu)
            && !self.menu_closing
        {
            super::lyrics_canvas::step_spring(
                &mut self.menu_anim_pos,
                &mut self.menu_anim_vel,
                1.0,
                900.0,
                0.72,
                dt,
            );
        } else if self.menu_closing {
            self.menu_close_t = (self.menu_close_t + dt / 0.11).min(1.0);
            let t = self.menu_close_t;
            // FastOutLinearIn approximation: cubic ease-in from 1.0 down to 0.0
            self.menu_anim_pos = (1.0 - t * t * t).max(0.0);
            if t >= 1.0 {
                self.menu_closing = false;
                self.closing_modal = None;
                self.menu_anim_pos = 0.0;
            }
        }

        let mut tasks: Vec<Task<Message>> = Vec::new();
        let drained_events = self.runtime.drain_events();
        let had_runtime_events = !drained_events.is_empty();
        for ev in drained_events {
            if let Some(t) = self.handle_runtime_event(ev) {
                tasks.push(t);
            }
        }

        // Translate lyrics expand/fade transition (`Main.kt:13628-13652`)
        self.lyrics_translate_anim.step(dt);

        // Dynamic LandscapeHeader animations & 3000ms auto-hide (`Main.kt:939-944, 4208-4252, 4824-4872`)
        if self.overlay != Overlay::None
            && self.player_header_visible
            && !self.search_dropdown_open
            && !self.header_hovered
        {
            self.player_header_idle_secs += dt;
            if self.player_header_idle_secs >= 3.0 {
                self.player_header_visible = false;
                self.player_header_idle_secs = 0.0;
            }
        } else {
            self.player_header_idle_secs = 0.0;
        }
        let compact = self.is_compact_layout();
        let header_visible_target = if self.overlay == Overlay::None || self.player_header_visible {
            1.0_f32
        } else {
            0.0_f32
        };
        let header_start_pad_target = if self.overlay == Overlay::None && !compact {
            76.0_f32
        } else {
            0.0_f32
        };
        let q_panel_w = self.queue_panel_width.clamp(260.0, 368.0);
        let header_left_q_target =
            if !compact && self.overlay != Overlay::None && self.player_queue_open {
                q_panel_w
            } else {
                0.0_f32
            };
        let header_right_q_target = if !compact
            && self.global_queue_open
            && (self.overlay == Overlay::None || !self.player_header_visible)
        {
            q_panel_w
        } else {
            0.0_f32
        };
        self.header_slide_tween
            .set_target(header_visible_target, 0.30);
        self.header_start_pad_tween
            .set_target(header_start_pad_target, 0.32);
        self.header_left_queue_tween
            .set_target(header_left_q_target, 0.32);
        self.header_right_queue_tween
            .set_target(header_right_q_target, 0.36);
        self.header_slide_anim = self.header_slide_tween.step(dt);
        self.header_start_pad = self.header_start_pad_tween.step(dt);
        self.header_left_queue_inset = self.header_left_queue_tween.step(dt);
        self.header_right_queue_inset = self.header_right_queue_tween.step(dt);

        // Smooth playback clock interpolation for 60 FPS word-by-word karaoke sweep
        let reported = self.playback.position_ms;
        if self.repeat_mode == RepeatMode::One
            && self.playback.is_playing
            && !self.playback_loading
            && self.last_reported_pos_ms > 10_000
            && reported < 3_000
        {
            self.play_accum_ms = 0;
            self.last_recorded_play_track = None;
        }
        self.smooth_pos_ms = advance_smooth_playback_pos_ms(
            self.smooth_pos_ms,
            reported,
            self.last_reported_pos_ms,
            raw_dt,
            self.playback.tempo,
            self.playback.is_playing,
            self.scrub_override.is_some(),
        );
        self.last_reported_pos_ms = reported;

        if self.playback.is_ready {
            self.scrub_override = None;
        }

        if self.playback.is_playing
            && !self.playback_loading
            && self.current_track.is_some()
            && !super::views_browse::is_touch_scroll_active()
            && self.last_playback_persist_at.elapsed() >= Duration::from_secs(5)
        {
            let cur_pos = self.effective_position_ms();
            let cur_id = self.current_track.as_ref().map(|t| t.id.as_str());
            let needs_save = match &self.last_persisted_playback_key {
                Some((saved_id, saved_pos)) => {
                    Some(saved_id.as_str()) != cur_id || (cur_pos - *saved_pos).abs() >= 3_000
                }
                None => true,
            };
            if needs_save {
                self.persist_last_playback_if_live(true);
            } else {
                self.last_playback_persist_at = Instant::now();
            }
        }

        self.refresh_lyrics_rows_cache();
        if (self.overlay == Overlay::Lyrics || (self.overlay == Overlay::Player && compact_mode))
            && (!self.rich_lyrics.is_empty() || !self.plain_lyrics.is_empty())
        {
            let rows = build_lyrics_rows(self);
            let is_preview = self.overlay == Overlay::Player && compact_mode;
            let pane_w = if compact_mode {
                (self.window_size.width - 48.0).max(240.0)
            } else {
                estimated_lyrics_pane_width(
                    self.window_size.width,
                    self.player_queue_anim,
                    self.queue_panel_width,
                    self.lyrics_video_gap_tween.value,
                    self.lyrics_trailing_weight_tween.value,
                )
            };
            let track_id = self
                .current_track
                .as_ref()
                .map(|t| t.id.as_str())
                .unwrap_or_default()
                .to_string();
            let provider = lyrics_provider_label(self);
            let pos_ms = self.smooth_lyrics_position_ms();
            let manual_offset = self.lyrics_manual_offset;
            let font_size = if is_preview {
                22.0
            } else if compact_mode {
                self.effective_lyrics_font_size()
            } else {
                self.lyrics_font_size.clamp(20.0, 68.0)
            };
            let step_provider = if is_preview {
                None
            } else {
                provider.as_deref()
            };
            let step_trans_expand = if is_preview {
                0.0
            } else {
                self.lyrics_translate_anim.expand
            };
            step_lyrics_motion_with_opts(
                &mut self.lyrics_motion,
                &track_id,
                &rows,
                pos_ms,
                manual_offset,
                pane_w,
                font_size,
                step_provider,
                self.playback.is_playing && !self.playback_loading,
                step_trans_expand,
                compact_mode,
                dt,
            );
        }

        // Sleep timer check
        if let Some(deadline) = self.sleep_timer_until_ms
            && now_ms() >= deadline
        {
            self.sleep_timer_until_ms = None;
            self.runtime.player.pause();
            self.status_toast = Some("Sleep timer paused playback".into());
        }

        let has_ytm_session = self.account_signed_in || self.prefs.google_session().is_some();
        if has_ytm_session && self.last_cookie_rotation.elapsed().as_secs() >= 600 {
            self.last_cookie_rotation = Instant::now();
            self.runtime.send(RuntimeCmd::RotateCookies);
        }
        if let Some(revalidate_at) = self.account_revalidate_after
            && Instant::now() >= revalidate_at
            && self.prefs.google_session().is_some()
        {
            self.account_revalidate_after = None;
            self.runtime.send(RuntimeCmd::ValidateAccount);
        }

        // Debounced live Search Suggestions (70 ms, matching KMP)
        if let Some((q, at)) = self.search_debounce.clone()
            && at.elapsed().as_millis() >= 70
        {
            self.search_debounce = None;
            self.search_suggestions_loading = true;
            self.runtime
                .send(RuntimeCmd::SearchSuggestions { query: q });
        }

        if let Some(track) = self.current_track.clone()
            && self.playback.is_playing
            && !self.playback_loading
            && !self.pause_listen_history
        {
            let min_listen_ms = i64::from(self.history_min_seconds.clamp(1, 100)) * 1000;
            let dt_ms = (raw_dt * 1000.0).round() as i64;
            self.play_accum_ms += dt_ms.clamp(1, 500);
            if self.play_accum_ms >= min_listen_ms
                && self.last_recorded_play_track.as_deref() != Some(&track.id)
            {
                let listen_at_ms = now_ms();
                let recorded = self.library.record_listen(
                    track.clone(),
                    self.play_accum_ms,
                    listen_at_ms,
                    min_listen_ms,
                    false,
                );
                if recorded {
                    self.last_recorded_play_track = Some(track.id.clone());
                    self.refresh_recap_summary();
                    if !self.connect_devices.is_empty() {
                        let ev = WindowsListenEvent {
                            track_id: track.id.clone(),
                            at_ms: listen_at_ms,
                            play_time_ms: self.play_accum_ms,
                            source: "record_labs".to_string(),
                            estimated: false,
                        };
                        if let Some(payload_json) = build_single_event_recap_sync(&track, &ev) {
                            self.runtime.send(RuntimeCmd::SendConnectRecapSync {
                                target: None,
                                payload_json,
                            });
                        }
                    }
                    if has_ytm_session
                        && !track.id.starts_with("local:")
                        && !rl_jvm::is_blank(&track.id)
                    {
                        let dur_ms = self
                            .effective_duration_ms()
                            .max(track.duration_ms)
                            .max(self.play_accum_ms);
                        self.runtime.send(RuntimeCmd::ReportYtmPlayback {
                            video_id: track.id,
                            playlist_id: None,
                            watched_secs: (self.play_accum_ms as f64) / 1000.0,
                            duration_secs: (dur_ms as f64) / 1000.0,
                        });
                    }
                }
            }
        }

        if self.lastfm_last_tick_at.elapsed() >= Duration::from_secs(1) {
            self.lastfm_last_tick_at = Instant::now();
            if !self.lastfm_session_key.is_empty()
                && !self.lastfm_api_key.is_empty()
                && !self.lastfm_api_secret.is_empty()
            {
                let dur_ms = self.effective_duration_ms();
                let pos_ms = self.effective_position_ms();
                let scrobble_track = self.current_track.as_ref().map(|t| ScrobbleTrack {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    artist: t.artist.clone(),
                    album: t.album.clone(),
                    duration_ms: dur_ms.max(t.duration_ms),
                });
                let cfg = ScrobbleConfig {
                    signed_in: true,
                    scrobbling_enabled: self.lastfm_scrobbling,
                    now_playing_enabled: self.lastfm_now_playing,
                    min_duration_sec: i64::from(self.lastfm_min_song_sec.clamp(10, 60)),
                    delay_percent: f64::from(self.lastfm_scrobble_percent.clamp(30, 95)) / 100.0,
                    delay_seconds: i64::from(self.lastfm_max_wait_sec.clamp(30, 360)),
                };
                let actions = self.lastfm_state.report_at(
                    now_ms(),
                    scrobble_track.as_ref(),
                    self.playback.is_playing && !self.playback_loading,
                    pos_ms,
                    dur_ms,
                    &cfg,
                );
                for act in actions {
                    match act {
                        ScrobbleAction::UpdateNowPlaying { params } => {
                            let tid = self
                                .current_track
                                .as_ref()
                                .map(|t| t.id.clone())
                                .unwrap_or_default();
                            self.runtime.send(RuntimeCmd::LastFmSubmit {
                                method: "track.updateNowPlaying".into(),
                                track_id: tid,
                                started_sec: 0,
                                params,
                                api_key: self.lastfm_api_key.clone(),
                                api_secret: self.lastfm_api_secret.clone(),
                                session_key: self.lastfm_session_key.clone(),
                            });
                        }
                        ScrobbleAction::Scrobble {
                            track_id,
                            started_sec,
                            params,
                        } => {
                            self.runtime.send(RuntimeCmd::LastFmSubmit {
                                method: "track.scrobble".into(),
                                track_id,
                                started_sec,
                                params,
                                api_key: self.lastfm_api_key.clone(),
                                api_secret: self.lastfm_api_secret.clone(),
                                session_key: self.lastfm_session_key.clone(),
                            });
                        }
                    }
                }
            }
        }

        if self.playback.ended
            && self.connect_remote_owner_id.is_none()
            && let Some(track) = &self.current_track
            && self.last_ended_handled_id.as_deref() != Some(&track.id)
        {
            self.last_ended_handled_id = Some(track.id.clone());
            if self.sleep_timer_end_of_track {
                self.sleep_timer_end_of_track = false;
                self.runtime.player.pause();
                self.status_toast = Some("Sleep timer stopped after track".into());
            } else {
                match self.repeat_mode {
                    RepeatMode::One => {
                        let list = self.queue.clone();
                        let idx = self.queue_index;
                        self.start_playback_queue(list, idx);
                    }
                    _ => self.advance_queue(1),
                }
            }
        }

        if let Some((target_video, started)) = self.pending_version_switch
            && started.elapsed() >= Duration::from_secs(15)
        {
            self.pending_version_switch = None;
            self.counterpart_aligning = false;
            self.execute_track_version_switch(target_video);
        }

        let target_mv_ratio = self.target_mv_aspect_ratio();
        self.mv_aspect_tween.set_target(target_mv_ratio, 0.45);
        self.mv_aspect_ratio = self.mv_aspect_tween.step(dt);

        let page_w = self.window_size.width.max(340.0);
        let page_h = self.window_size.height.max(520.0);
        let has_live_mv = self.video_mode && self.mv_frame.is_some();
        let target_vs = if has_live_mv { 1.0 } else { 0.0 };
        let target_ws = if has_live_mv && target_mv_ratio > 1.05 {
            1.0
        } else {
            0.0
        };
        let base_cover_h = (page_h * 0.50).max(200.0);
        let target_box_h = if has_live_mv && target_mv_ratio > 1.05 {
            ((page_w - 32.0) / target_mv_ratio.clamp(1.05, 2.4) + 64.0).min(page_h * 0.62)
        } else {
            base_cover_h
        };
        self.portrait_video_shape_tween.set_target(target_vs, 0.45);
        self.portrait_wide_shape_tween.set_target(target_ws, 0.45);
        if !self.portrait_box_h_tween.is_animating() && !has_live_mv && self.held_mv_frame.is_none()
        {
            self.portrait_box_h_tween.snap(base_cover_h);
        } else {
            self.portrait_box_h_tween.set_target(target_box_h, 0.45);
        }
        let p_vs = self.portrait_video_shape_tween.step(dt);
        let _ = self.portrait_wide_shape_tween.step(dt);
        let _ = self.portrait_box_h_tween.step(dt);
        if !has_live_mv && p_vs <= 0.01 {
            self.held_mv_frame = None;
            if !self.video_mode {
                self.mv_prev_frame = None;
            }
        }
        let header_room = if self.is_compact_layout() {
            0.0
        } else {
            64.0 * self.header_slide_anim.clamp(0.0, 1.0)
        };
        let q_width = if self.is_compact_layout() {
            0.0
        } else {
            self.queue_panel_width.clamp(260.0, 368.0)
                * super::lyrics_canvas::ease_out_cubic(self.player_queue_anim)
        };
        let (safe_top, _, safe_bar_bottom, _) = self.safe_bar_insets();
        let p_square = kmp_player_artwork_edge(page_w, page_h, q_width, header_room);
        let p_max_w = (page_w - q_width - 84.0).max(p_square);
        let p_max_h = if page_h < 540.0 {
            (page_h - 92.0 - safe_top - safe_bar_bottom - header_room * 0.5).max(112.0)
        } else if cfg!(target_os = "android") && page_h < 680.0 {
            (page_h - 244.0 - header_room - safe_top - safe_bar_bottom).max(132.0)
        } else if cfg!(target_os = "android") && page_h < 780.0 {
            (page_h - 290.0 - header_room - safe_top - safe_bar_bottom).max(160.0)
        } else {
            (page_h - 120.0 - header_room - safe_top - safe_bar_bottom - 250.0).max(200.0)
        };
        let p_target_edge = music_video_edge(p_square, target_mv_ratio, p_max_w, p_max_h);
        self.player_edge_tween.set_target(p_target_edge, 0.45);
        let _ = self.player_edge_tween.step(dt);

        let l_square = kmp_lyrics_artwork_size(page_w, page_h, q_width, header_room);
        let l_max_w = ((page_w - q_width - 68.0) * 0.50 - 24.0).max(l_square);
        let l_max_h = if page_h < 540.0 {
            (page_h - 178.0 - header_room * 0.5 - safe_top - safe_bar_bottom).max(76.0)
        } else {
            let controls_budget = if page_h < 900.0 { 196.0 } else { 222.0 };
            (page_h - 48.0 - header_room - safe_top - safe_bar_bottom - controls_budget).max(120.0)
        };
        let l_target_edge = music_video_edge(l_square, target_mv_ratio, l_max_w, l_max_h);
        self.lyrics_edge_tween.set_target(l_target_edge, 0.45);
        let _ = self.lyrics_edge_tween.step(dt);

        let is_wide_mv = target_mv_ratio > 1.01;
        self.lyrics_video_gap_tween
            .set_target(if is_wide_mv { 120.0 } else { 8.0 }, 0.45);
        self.lyrics_trailing_weight_tween
            .set_target(if is_wide_mv { 0.001 } else { 0.10 }, 0.45);
        let _ = self.lyrics_video_gap_tween.step(dt);
        let _ = self.lyrics_trailing_weight_tween.step(dt);

        if self.mv_fullscreen && self.video_mode {
            self.mv_fullscreen_anim = (self.mv_fullscreen_anim + dt / 0.42).min(1.0);
            self.mv_fullscreen_controls_idle += dt;
        } else if self.mv_fullscreen_anim > 0.0 {
            self.mv_fullscreen_anim = (self.mv_fullscreen_anim - dt / 0.38).max(0.0);
            if self.mv_fullscreen_anim <= 0.001 {
                self.mv_fullscreen_anim = 0.0;
                self.mv_fullscreen_origin = None;
                self.mv_fullscreen_controls_idle = 0.0;
            }
        }

        if self.animated_switching_off {
            self.artwork_reveal = (self.artwork_reveal - dt).max(0.0);
            if self.artwork_reveal <= 0.001 {
                self.animated_switching_off = false;
                self.held_animated_frame = None;
            }
        } else {
            let has_anim_frame = self.animated_cover_handle.is_some()
                || self.animated_cover_portrait_handle.is_some();
            let reveal_target = if (self.animated_artwork && !self.video_mode && has_anim_frame)
                || (self.video_mode && self.mv_frame.is_some())
            {
                1.0
            } else {
                0.0
            };
            if reveal_target > self.artwork_reveal {
                self.artwork_reveal = (self.artwork_reveal + dt).min(reveal_target);
            } else if reveal_target < self.artwork_reveal {
                self.artwork_reveal = (self.artwork_reveal - dt).max(reveal_target);
            }
        }

        if let Some(target_ms) = self.mv_pending_seek_ms
            && self
                .mv_last_seek_restart_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(220))
        {
            self.mv_pending_seek_ms = None;
            self.mv_last_seek_restart_at = Some(Instant::now());
            if self.video_mode
                && let Some(ref url) = self.mv_stream_url
                && let Some(ref tr) = self.current_track
            {
                self.runtime.start_mv_decoder(
                    &tr.id,
                    url,
                    self.mv_user_agent.as_deref(),
                    self.mv_natural_dims,
                    target_ms,
                );
            }
        }

        if self.outgoing_artwork_handle.is_some() {
            self.outgoing_artwork_wait_secs += dt;
            let new_cover_ready = self
                .current_track
                .as_ref()
                .and_then(|t| t.artwork_url.as_deref())
                .is_some_and(|u| self.artwork_cache.contains_key(u));
            if new_cover_ready || self.outgoing_artwork_wait_secs >= 0.9 {
                self.outgoing_artwork_alpha = (self.outgoing_artwork_alpha - dt / 0.45).max(0.0);
                if self.outgoing_artwork_alpha <= 0.001 {
                    self.outgoing_artwork_handle = None;
                    self.outgoing_artwork_blur_handle = None;
                    self.outgoing_artwork_track_id = None;
                    self.outgoing_artwork_alpha = 0.0;
                    self.outgoing_artwork_wait_secs = 0.0;
                }
            }
        }

        if self.active_counterpart.is_some()
            && matches!(self.overlay, Overlay::Player | Overlay::Lyrics)
        {
            if self.artwork_hovered {
                self.artwork_hover_idle_secs = 0.0;
                self.version_pill_alpha = (self.version_pill_alpha + dt / 0.30).min(1.0);
            } else {
                self.artwork_hover_idle_secs += dt;
                if self.artwork_hover_idle_secs >= 3.0 {
                    self.version_pill_alpha = (self.version_pill_alpha - dt / 0.20).max(0.0);
                } else {
                    self.version_pill_alpha = (self.version_pill_alpha + dt / 0.30).min(1.0);
                }
            }
        } else {
            self.artwork_hover_idle_secs = 0.0;
            self.version_pill_alpha = 1.0;
        }

        let suspend_visuals = self.main_window_minimized
            || (self.pause_visuals_in_background && !self.main_window_focused);
        if self.video_mode && !self.playback_loading && !self.await_stream_start && !suspend_visuals
        {
            let mv_audio_ms = if self.scrub_override.is_some() {
                self.effective_position_ms()
            } else {
                self.smooth_pos_ms.round() as i64
            };
            match self.runtime.poll_mv_frame(
                mv_audio_ms,
                self.effective_duration_ms(),
                self.playback.is_playing,
                self.playback.tempo,
            ) {
                MvPollOutcome::Frame {
                    track_id,
                    width,
                    height,
                    rgba,
                } => {
                    if self.current_track.as_ref().map(|t| t.id.as_str()) == Some(track_id.as_str())
                    {
                        crate::shaders::invalidate_liquid_glass_backdrop();
                        self.mv_prev_frame = None;
                        self.mv_frame = Some(ImageHandle::from_rgba(width, height, rgba));
                    }
                }
                MvPollOutcome::NeedReResolve { track_id } => {
                    if self.current_track.as_ref().map(|t| t.id.as_str()) == Some(track_id.as_str())
                    {
                        self.runtime.send(RuntimeCmd::ResolveMusicVideo {
                            track_id,
                            preferred_height: self.mv_selected_height,
                            generation: Some(self.runtime.current_play_generation()),
                        });
                    }
                }
                MvPollOutcome::None => {}
            }
        } else if self.animated_artwork
            && !self.video_mode
            && !suspend_visuals
            && matches!(self.overlay, Overlay::Player | Overlay::Lyrics)
        {
            self.ensure_animated_artwork_running(false);
            if let Some((tid, w, h, rgba)) = self.runtime.poll_animated_frame()
                && self.current_track.as_ref().map(|t| t.id.as_str()) == Some(tid.as_str())
            {
                if compact_mode {
                    let win_w = self.window_size.width.max(320.0);
                    let cover_h = (self.window_size.height.max(480.0) * 0.50).max(200.0);
                    let (cw, ch, faded) = super::views_player::apply_portrait_cover_fade_fast(
                        rgba, w, h, win_w, cover_h,
                    );
                    self.animated_cover_portrait_handle =
                        Some(ImageHandle::from_rgba(cw, ch, faded));
                    self.animated_cover_handle = None;
                } else {
                    self.animated_cover_portrait_handle = None;
                    self.animated_cover_handle = Some(ImageHandle::from_rgba(w, h, rgba));
                }
            }
        }

        if ((self.overlay == Overlay::None && self.closing_overlay.is_none()) || suspend_visuals)
            && (self.animated_cover_handle.is_some()
                || self.animated_cover_portrait_handle.is_some()
                || self.held_animated_frame.is_some())
        {
            self.runtime.stop_animated_decoder();
            self.animated_cover_handle = None;
            self.animated_cover_portrait_handle = None;
            self.held_animated_frame = None;
        }
        if (self.main_window_minimized || Self::is_android_surface_suspended())
            && !self.has_pip_open()
        {
            super::lyrics_canvas::clear_glyph_effect_caches();
        }
        if suspend_visuals {
            self.runtime.set_mv_paused(true);
            if self.mv_frame.is_some() || self.mv_prev_frame.is_some() {
                self.mv_frame = None;
                self.mv_prev_frame = None;
            }
            if self.main_window_minimized && !self.has_pip_open() {
                super::views_player::clear_pip_canvas_shadow_cache();
            }
        }

        let mut enqueued_artwork_work = false;
        for url in super::chrome::drain_visible_artworks(24) {
            if !self.artwork_cache.contains_key(&url)
                && !self.artwork_inflight.contains(&url)
                && !self.artwork_retries.contains_key(&url)
            {
                enqueued_artwork_work = true;
                self.ensure_artwork_priority(&url);
            }
        }

        if self.last_artwork_retry_check.elapsed() >= Duration::from_secs(1) {
            self.last_artwork_retry_check = Instant::now();
            self.artwork_retries.retain(|_, (attempts, failed_at)| {
                *attempts < 6 || failed_at.elapsed() < Duration::from_secs(20)
            });
            let backoff_secs = [1_u64, 2, 4, 8, 12, 15];
            let retry_urls: Vec<String> = self
                .artwork_retries
                .iter()
                .filter(|(url, (attempts, failed_at))| {
                    let wait = backoff_secs
                        .get(usize::from(attempts.saturating_sub(1)))
                        .copied()
                        .unwrap_or(15);
                    *attempts > 0
                        && *attempts < 6
                        && !self.artwork_inflight.contains(*url)
                        && !self.artwork_cache.contains_key(*url)
                        && failed_at.elapsed() >= Duration::from_secs(wait)
                })
                .take(16)
                .map(|(url, _)| url.clone())
                .collect();
            for url in retry_urls {
                if let Some((_, ts)) = self.artwork_retries.get_mut(&url) {
                    *ts = Instant::now();
                }
                enqueued_artwork_work = true;
                self.ensure_artwork_priority(&url);
            }
        }

        if self.discord_settings.enabled
            && self
                .last_discord_sync
                .is_none_or(|t| t.elapsed().as_secs() >= 4)
        {
            self.send_discord_sync();
        }
        if let Some(drag) = self.queue_drag
            && let Some(list_top_y) = drag.list_top_y
        {
            let on_right = self.queue_drag_on_right;
            let is_portrait_q = !on_right && compact_mode;
            let (scroll_y, viewport_h) = if on_right {
                (self.browse_queue_scroll_y, self.browse_queue_viewport_h)
            } else if is_portrait_q {
                (self.portrait_queue_scroll_y, self.portrait_queue_viewport_h)
            } else {
                (self.player_queue_scroll_y, self.player_queue_viewport_h)
            };
            let list_h = if viewport_h > 20.0 {
                viewport_h
            } else {
                (self.window_size.height - 180.0).max(200.0)
            };
            let zone = (list_h * 0.20).clamp(24.0, 96.0);
            let rel_y = drag.cur_win_y - list_top_y;
            let scroll_delta = if rel_y < zone {
                let factor = (1.0 - (rel_y / zone).clamp(0.0, 1.0)).clamp(0.0, 1.0);
                -1320.0 * factor * dt
            } else if rel_y > list_h - zone {
                let factor = ((rel_y - (list_h - zone)) / zone).clamp(0.0, 1.0);
                1320.0 * factor * dt
            } else {
                0.0
            };
            let (min_scroll, max_scroll, min_ghost_top) = if is_portrait_q {
                let hist_off = self.portrait_queue_history_offset_y();
                let up_base = self.portrait_queue_upnext_base_y();
                let up_rows = self.queue.len().saturating_sub(self.queue_index + 1);
                (
                    hist_off.min(scroll_y),
                    (up_base + (up_rows as f32) * 60.0).max(hist_off),
                    (up_base - scroll_y).max(0.0),
                )
            } else {
                (
                    ((self.queue_index as f32) * 72.0).min(scroll_y),
                    ((self.queue.len().saturating_sub(1) as f32) * 72.0).max(0.0),
                    ((self.queue_index + 1) as f32 * 72.0 - scroll_y).max(0.0),
                )
            };
            let _ = min_ghost_top;
            if scroll_delta.abs() > 0.01 {
                let next_scroll = (scroll_y + scroll_delta).clamp(min_scroll, max_scroll);
                if (next_scroll - scroll_y).abs() > 0.01 {
                    if on_right {
                        self.browse_queue_scroll_y = next_scroll;
                    } else if is_portrait_q {
                        self.portrait_queue_scroll_y = next_scroll;
                    } else {
                        self.player_queue_scroll_y = next_scroll;
                    }
                    if let Some(mut d) = self.queue_drag {
                        let min_top = if is_portrait_q {
                            (self.portrait_queue_upnext_base_y() - next_scroll).max(0.0)
                        } else {
                            ((self.queue_index + 1) as f32 * 72.0 - next_scroll).max(0.0)
                        };
                        let max_top = (list_h - 34.0).max(min_top);
                        d.ghost_top = d.ghost_top.clamp(min_top, max_top);
                        self.queue_drag = Some(d);
                    }
                    self.step_queue_drag_swaps();
                    let sid = if on_right {
                        super::chrome::browse_queue_scroll_id()
                    } else if is_portrait_q {
                        super::views_player::portrait_queue_scroll_id()
                    } else {
                        super::chrome::player_queue_scroll_id()
                    };
                    tasks.push(iced::widget::operation::scroll_to(
                        sid,
                        iced::widget::operation::AbsoluteOffset {
                            x: 0.0,
                            y: next_scroll,
                        },
                    ));
                }
            }
        }
        if self.pending_browse_queue_pin && self.global_queue_anim > 0.05 && !self.queue.is_empty()
        {
            let raw_y = (self.queue_index as f32) * 72.0;
            let target_y = if self.browse_queue_viewport_h > 40.0 {
                let total_h = (self.queue.len() as f32) * 72.0 + 12.0;
                raw_y.min((total_h - self.browse_queue_viewport_h).max(0.0))
            } else {
                raw_y
            };
            self.browse_queue_pin_attempts = 0;
            self.pending_browse_queue_pin = false;
            self.browse_queue_scroll_y = target_y;
            tasks.push(iced::widget::operation::scroll_to(
                super::chrome::browse_queue_scroll_id(),
                iced::widget::operation::AbsoluteOffset {
                    x: 0.0,
                    y: target_y,
                },
            ));
        }
        if self.pending_player_queue_pin && self.overlay != Overlay::None && !self.queue.is_empty()
        {
            if compact_mode {
                if self.overlay_anim > 0.01 && self.player_queue_open {
                    let target_y = self.portrait_queue_history_offset_y();
                    if self.portrait_queue_pin_attempts > 1 {
                        self.portrait_queue_pin_attempts -= 1;
                    } else {
                        self.portrait_queue_pin_attempts = 0;
                        self.player_queue_pin_attempts = 0;
                        self.pending_player_queue_pin = false;
                        self.pending_portrait_queue_pin = false;
                    }
                    self.portrait_queue_scroll_y = target_y;
                    tasks.push(iced::widget::operation::scroll_to(
                        super::views_player::portrait_queue_scroll_id(),
                        iced::widget::operation::AbsoluteOffset {
                            x: 0.0,
                            y: target_y,
                        },
                    ));
                }
            } else if self.player_queue_anim > 0.05 {
                let raw_y = (self.queue_index as f32) * 72.0;
                let target_y = if self.player_queue_viewport_h > 40.0 {
                    let total_h = (self.queue.len() as f32) * 72.0 + 12.0;
                    raw_y.min((total_h - self.player_queue_viewport_h).max(0.0))
                } else {
                    raw_y
                };
                self.player_queue_pin_attempts = 0;
                self.pending_player_queue_pin = false;
                self.player_queue_scroll_y = target_y;
                tasks.push(iced::widget::operation::scroll_to(
                    super::chrome::player_queue_scroll_id(),
                    iced::widget::operation::AbsoluteOffset {
                        x: 0.0,
                        y: target_y,
                    },
                ));
            }
        } else if self.pending_portrait_queue_pin
            && self.overlay != Overlay::None
            && self.overlay_anim > 0.01
            && (self.player_queue_open || self.player_queue_anim > 0.02)
            && compact_mode
        {
            let target_y = self.portrait_queue_history_offset_y();
            if self.portrait_queue_pin_attempts > 1 {
                self.portrait_queue_pin_attempts -= 1;
            } else {
                self.portrait_queue_pin_attempts = 0;
                self.pending_portrait_queue_pin = false;
            }
            self.portrait_queue_scroll_y = target_y;
            tasks.push(iced::widget::operation::scroll_to(
                super::views_player::portrait_queue_scroll_id(),
                iced::widget::operation::AbsoluteOffset {
                    x: 0.0,
                    y: target_y,
                },
            ));
        }
        if self.pending_search_focus {
            self.pending_search_focus = false;
            let select_all = self.pending_search_select_all;
            self.pending_search_select_all = false;
            let id = super::chrome::search_input_id();
            if select_all {
                tasks.push(iced::widget::operation::focus(id.clone()));
                tasks.push(iced::widget::operation::select_all(id));
            } else {
                tasks.push(
                    iced::widget::operation::is_focused(id).map(Message::FocusSearchIfUnfocused),
                );
            }
        }
        if let Some((tok, target_y, rem)) = self.pending_page_scroll_restore {
            if tok != self.current_route_scroll_id
                || rem == 0
                || self.home_scroll_to_top.is_some()
                || super::views_browse::is_touch_scroll_active()
            {
                self.pending_page_scroll_restore = None;
            } else if self.page_transition == PageTransitionKind::None || self.route != Route::Home
            {
                self.pending_page_scroll_restore = Some((tok, target_y, rem - 1));
                tasks.push(iced::widget::operation::scroll_to(
                    super::views_browse::home_scroll_id(),
                    iced::widget::scrollable::AbsoluteOffset {
                        x: 0.0,
                        y: target_y,
                    },
                ));
            }
        }
        if let Some((start_y, elapsed, _)) = self.home_scroll_to_top {
            if self.route != Route::Home || self.overlay != Overlay::None {
                self.home_scroll_to_top = None;
            } else {
                let dur = (0.28 + (start_y / 3200.0).min(0.16)).clamp(0.28, 0.44);
                let next_elapsed = (elapsed + dt).min(dur);
                let t = (next_elapsed / dur).clamp(0.0, 1.0);
                let eased = 1.0 - (1.0 - t).powi(3);
                let next_y = if t >= 1.0 {
                    0.0
                } else {
                    (start_y * (1.0 - eased)).max(0.0)
                };
                self.page_scroll_y = next_y;
                if t >= 1.0 || next_y <= 0.5 {
                    self.home_scroll_to_top = None;
                    self.page_scroll_y = 0.0;
                    tasks.push(iced::widget::operation::scroll_to(
                        super::views_browse::home_scroll_id(),
                        iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: 0.0 },
                    ));
                } else {
                    self.home_scroll_to_top = Some((start_y, next_elapsed, next_y));
                    tasks.push(iced::widget::operation::scroll_to(
                        super::views_browse::home_scroll_id(),
                        iced::widget::scrollable::AbsoluteOffset { x: 0.0, y: next_y },
                    ));
                }
            }
        }
        let story_target_a = if self.recap_story_open { 1.0 } else { 0.0 };
        if (self.recap_story_overlay_anim - story_target_a).abs() > 0.001 {
            if self.recap_story_open {
                self.recap_story_overlay_anim =
                    (self.recap_story_overlay_anim + dt / 0.36).min(1.0);
            } else {
                self.recap_story_overlay_anim =
                    (self.recap_story_overlay_anim - dt / 0.28).max(0.0);
            }
        } else {
            self.recap_story_overlay_anim = story_target_a;
        }
        if self.recap_story_open && self.recap_story_transition < 1.0 {
            self.recap_story_transition = (self.recap_story_transition + dt / 0.96).min(1.0);
        }
        if self.recap_story_open && !self.recap_story_paused && self.active_modal.is_none() {
            self.recap_story_elapsed += dt;
            if self.recap_story_elapsed >= RECAP_STORY_SLIDE_SECS {
                if self.recap_story_slide + 1 < RECAP_STORY_SLIDE_COUNT {
                    self.transition_recap_story_slide(self.recap_story_slide + 1);
                } else {
                    self.recap_story_elapsed = RECAP_STORY_SLIDE_SECS;
                    self.recap_story_paused = true;
                }
            }
        }
        if self
            .pip_geom_dirty_at
            .is_some_and(|at| now_inst.duration_since(at) >= Duration::from_millis(500))
        {
            self.pip_geom_dirty_at = None;
            let _ = self.prefs.flush();
        }
        #[cfg(target_os = "linux")]
        if let Some(pip_id) = self.pip_window_id {
            let sampled = LINUX_PIP_BACKDROP_RESULT.swap(0, Ordering::AcqRel);
            if sampled != 0 {
                self.pip_backdrop_light = sampled == 2;
            }
            let reassert_due = !self.pip_hovered
                && self
                    .pip_last_linux_topmost_reassert
                    .is_none_or(|at| now_inst.duration_since(at) >= Duration::from_millis(3_500));
            if reassert_due {
                self.pip_last_linux_topmost_reassert = Some(now_inst);
                tasks.push(window::set_level(pip_id, window::Level::AlwaysOnTop));
                if let Some(xid) = self.pip_x11_window_id {
                    spawn_linux_pip_topmost(xid);
                }
            }
            let sample_due = !self.pip_hovered
                && self
                    .pip_last_linux_backdrop_poll
                    .is_none_or(|at| now_inst.duration_since(at) >= Duration::from_millis(1_000));
            if sample_due {
                self.pip_last_linux_backdrop_poll = Some(now_inst);
                let pip_xid = self.pip_x11_window_id;
                let (px, py, pw, ph) = self.linux_pip_window_rect_px();
                let cur_light = self.pip_backdrop_light;
                spawn_linux_pip_backdrop_sample(pip_xid, (px, py, pw, ph), cur_light);
            }
        }
        #[cfg(target_os = "linux")]
        {
            static KEEP_MAIN_LAYER: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
            let keep_main = *KEEP_MAIN_LAYER.get_or_init(|| {
                std::env::var("RECORDLABS_KEEP_MAIN_LAYER")
                    .ok()
                    .is_some_and(|v| v.trim() == "1")
            });
            let should_suppress = !keep_main
                && ((self.main_window_minimized
                    && self
                        .main_window_minimized_at
                        .is_none_or(|t| now_inst.duration_since(t) >= Duration::from_millis(400)))
                    || (self.pip_native_open
                        && !self.main_window_focused
                        && self.main_window_unfocused_at.is_none_or(|t| {
                            now_inst.duration_since(t) >= Duration::from_millis(400)
                        })));
            iced_wgpu::window::compositor::set_suppress_present(should_suppress);
        }
        if self.pip_native_open {
            self.render_and_present_win_pip();
        }
        if self.page_anim < 0.999
            || self.overlay_dragging
            || self.closing_overlay.is_some()
            || (self.overlay != Overlay::None && self.overlay_anim < 0.999)
            || (self.global_queue_anim > 0.001 && self.global_queue_anim < 0.999)
            || (self.player_queue_anim > 0.001 && self.player_queue_anim < 0.999)
        {
            crate::shaders::invalidate_liquid_glass_backdrop();
        }
        let visual_active = had_runtime_events
            || enqueued_artwork_work
            || had_toast_or_banner
            || self.status_toast.is_some()
            || self.library_sync_banner.is_some()
            || prev_playback_loading != self.playback_loading
            || !tasks.is_empty()
            || self.needs_interactive_120hz_tick()
            || self.needs_high_fps_tick()
            || self.needs_ambient_fps_tick()
            || self.needs_slow_ambient_fps_tick()
            || self.needs_medium_fps_tick()
            || self.has_pip_open()
            || self.search_debounce.is_some()
            || self.mv_pending_seek_ms.is_some();
        if !visual_active {
            iced_winit::skip_next_redraw();
        }
        if tasks.is_empty() {
            Task::none()
        } else {
            Task::batch(tasks)
        }
    }

    fn handle_runtime_event(&mut self, ev: RuntimeEvent) -> Option<Task<Message>> {
        match ev {
            RuntimeEvent::HomeLoaded { append, feed } => {
                self.home_loading = false;
                match feed {
                    Ok(mut next_feed) => {
                        if !append {
                            for shelf in next_feed.shelves.iter().take(2) {
                                for item in shelf.items.iter().take(8) {
                                    if let Some(ref url) = item.artwork_url {
                                        self.ensure_artwork_priority(url);
                                    }
                                }
                            }
                        }
                        if append {
                            let existing_titles: HashSet<String> = self
                                .home_server_shelves
                                .iter()
                                .map(|s| s.title.trim().to_lowercase())
                                .collect();
                            for mut shelf in next_feed.shelves {
                                self.filter_explicit_shelf(&mut shelf);
                                if !shelf.items.is_empty()
                                    && !existing_titles.contains(&shelf.title.trim().to_lowercase())
                                {
                                    self.home_server_shelves.push(shelf);
                                }
                            }
                            self.home_feed.continuation = next_feed.continuation;
                        } else {
                            if self.active_home_chip.is_some() && next_feed.chips.is_empty() {
                                next_feed.chips = self.home_feed.chips.clone();
                            }
                            for shelf in &mut next_feed.shelves {
                                self.filter_explicit_shelf(shelf);
                            }
                            self.home_server_shelves = next_feed.shelves.clone();
                            self.home_feed = next_feed;
                            if self.speed_dial_refresh_pending || self.speed_dial_cells.is_empty() {
                                self.speed_dial_page = 0;
                                self.speed_dial_seed = next_speed_dial_seed();
                                self.speed_dial_refresh_pending = false;
                                self.rebuild_speed_dial_cells();
                            }
                            self.home_auto_pages = 0;
                            self.home_expanded_titles.clear();
                        }
                        self.rebuild_arranged_home_shelves();
                        if !append {
                            self.preload_speed_dial_artworks();
                        }
                        let expand_targets: Vec<(String, String, Option<String>)> = self
                            .home_server_shelves
                            .iter()
                            .filter(|s| s.items.len() < 20)
                            .filter_map(|s| {
                                let bid = s.more_browse_id.clone()?;
                                if self
                                    .home_expanded_titles
                                    .insert(s.title.trim().to_lowercase())
                                {
                                    Some((s.title.clone(), bid, s.more_params.clone()))
                                } else {
                                    None
                                }
                            })
                            .collect();
                        if !expand_targets.is_empty() {
                            self.runtime.send(RuntimeCmd::ExpandHomeShelves {
                                targets: expand_targets,
                            });
                        }
                        let max_auto = 10;
                        if self.home_auto_pages < max_auto
                            && !self.home_server_shelves.is_empty()
                            && let Some(cont) = self.home_feed.continuation.clone()
                        {
                            self.home_auto_pages += 1;
                            self.home_loading = true;
                            self.runtime.send(RuntimeCmd::LoadHome {
                                params: self.active_home_chip.clone(),
                                continuation: Some(cont),
                                with_account: self.account_home_enabled(),
                            });
                        }
                    }
                    Err(e) => {
                        if self.speed_dial_refresh_pending {
                            self.speed_dial_refresh_pending = false;
                            self.speed_dial_page = 0;
                            self.speed_dial_seed = next_speed_dial_seed();
                            self.rebuild_speed_dial_cells();
                            self.preload_speed_dial_artworks();
                        }
                        self.status_toast = Some(format!("Home load note: {e}"));
                    }
                }
                rl_platform::trim_process_working_set();
                self.last_ws_trim_at = Instant::now();
                self.last_mem_trim_at = Instant::now();
            }
            RuntimeEvent::HomeSupplementalLoaded {
                mut personalized,
                mut supplemental,
            } => {
                for shelf in &mut personalized {
                    self.filter_explicit_shelf(shelf);
                }
                for shelf in &mut supplemental {
                    self.filter_explicit_shelf(shelf);
                }
                self.home_personalized_shelves = personalized;
                self.home_supplemental_shelves = supplemental;
                self.rebuild_arranged_home_shelves();
                if self.speed_dial_cells.is_empty() {
                    self.rebuild_speed_dial_cells();
                }
                self.preload_speed_dial_artworks();
                let expand_targets: Vec<(String, String, Option<String>)> = self
                    .home_supplemental_shelves
                    .iter()
                    .filter(|s| s.items.len() < 20)
                    .filter_map(|s| {
                        let bid = s.more_browse_id.clone()?;
                        if self
                            .home_expanded_titles
                            .insert(s.title.trim().to_lowercase())
                        {
                            Some((s.title.clone(), bid, s.more_params.clone()))
                        } else {
                            None
                        }
                    })
                    .collect();
                if !expand_targets.is_empty() {
                    self.runtime.send(RuntimeCmd::ExpandHomeShelves {
                        targets: expand_targets,
                    });
                }
                rl_platform::trim_process_working_set();
                self.last_ws_trim_at = Instant::now();
                self.last_mem_trim_at = Instant::now();
            }
            RuntimeEvent::HomeShelvesExpanded { updates } => {
                let mut changed = false;
                for (title, mut expanded_items) in updates {
                    if self.hide_explicit {
                        expanded_items
                            .retain(|item| !item.track.as_ref().is_some_and(|t| t.explicit));
                    }
                    for shelf in self
                        .home_server_shelves
                        .iter_mut()
                        .chain(self.home_supplemental_shelves.iter_mut())
                    {
                        if shelf.title.eq_ignore_ascii_case(&title)
                            && expanded_items.len() > shelf.items.len()
                        {
                            shelf.items = expanded_items.clone();
                            changed = true;
                        }
                    }
                }
                if changed {
                    self.rebuild_arranged_home_shelves();
                }
            }
            RuntimeEvent::SearchLoaded {
                query,
                generation,
                results,
            } => {
                if generation != self.search_generation {
                    return None;
                }
                self.search_loading = false;
                match results {
                    Ok(mut res) => {
                        if self.hide_explicit {
                            res.tracks.retain(|t| !t.explicit);
                        }
                        for t in &res.tracks {
                            if let Some(ref url) = t.artwork_url {
                                self.ensure_artwork(url);
                            }
                        }
                        for c in res
                            .albums
                            .iter()
                            .chain(res.artists.iter())
                            .chain(res.playlists.iter())
                        {
                            if let Some(ref url) = c.artwork_url {
                                self.ensure_artwork(url);
                            }
                        }
                        self.search_results = res;
                        if !self.pause_search_history && !rl_jvm::is_blank(&query) {
                            self.search_history.retain(|h| h != &query);
                            self.search_history.insert(0, query);
                            if self.search_history.len() > 20 {
                                self.search_history.truncate(20);
                            }
                            let _ = SearchHistoryStore::save(
                                &self.runtime.paths.data_dir,
                                &self.search_history,
                            );
                        }
                    }
                    Err(e) => self.status_toast = Some(format!("Search error: {e}")),
                }
            }
            RuntimeEvent::SearchSuggestionsLoaded {
                query,
                suggestions,
                mut top_result,
                mut tracks,
                artists,
                albums,
                loading_more,
            } => {
                if query.trim() == self.search_query.trim() {
                    if self.hide_explicit {
                        tracks.retain(|t| !t.explicit);
                        if top_result
                            .as_ref()
                            .and_then(|top| top.track.as_ref())
                            .is_some_and(|t| t.explicit)
                        {
                            top_result = None;
                        }
                    }
                    self.search_suggestions = suggestions;
                    if let Some(url) = top_result.as_ref().and_then(|top| {
                        top.track
                            .as_ref()
                            .and_then(|t| t.artwork_url.clone())
                            .or_else(|| top.item.as_ref().and_then(|i| i.artwork_url.clone()))
                    }) {
                        self.ensure_artwork_priority(&url);
                    }
                    self.search_suggestion_top = top_result;
                    for t in &tracks {
                        if let Some(ref url) = t.artwork_url {
                            self.ensure_artwork_priority(url);
                        }
                    }
                    for c in artists.iter().chain(albums.iter()) {
                        if let Some(ref url) = c.artwork_url {
                            self.ensure_artwork_priority(url);
                        }
                    }
                    self.search_suggestion_tracks = tracks;
                    self.search_suggestion_artists = artists;
                    self.search_suggestion_albums = albums;
                    self.search_suggestions_loading = loading_more;
                }
            }
            RuntimeEvent::CatalogLoaded {
                cache_key,
                browse_id,
                kind,
                page,
            } => {
                if self.catalog_loading.as_deref() == Some(cache_key.as_str()) {
                    self.catalog_loading = None;
                }
                if let Ok(mut p) = page {
                    self.filter_explicit_catalog(&mut p);
                    if let Some(ref url) = p.artwork_url {
                        self.ensure_high_res_artwork(url);
                        if kind.eq_ignore_ascii_case("Artist") {
                            let wide = artist_hero_banner_url(url, self.window_size.width);
                            self.ensure_high_res_artwork(&wide);
                        }
                    }
                    let init_art_cap = if cfg!(target_os = "android") { 10 } else { 16 };
                    for t in p.tracks.iter().take(init_art_cap) {
                        if let Some(ref url) = t.artwork_url {
                            self.ensure_artwork_priority(url);
                        }
                    }
                    for al in p.albums.iter().take(8) {
                        if let Some(ref url) = al.artwork_url {
                            self.ensure_artwork_priority(url);
                        }
                    }
                    if kind.eq_ignore_ascii_case("Artist") {
                        let artist_name = rl_jvm::trim(&p.title).to_string();
                        if !artist_name.is_empty()
                            && !self.artist_logos.contains_key(&browse_id)
                            && self.artist_logo_inflight.insert(browse_id.clone())
                        {
                            self.runtime.send(RuntimeCmd::FetchArtistLogo {
                                artist_id: browse_id.clone(),
                                artist_name,
                            });
                        }
                        if let Some(top_shelf) = p
                            .shelves
                            .iter()
                            .find(|s| is_top_songs_shelf_title(&s.title))
                            && let Some(ref ep) = top_shelf.more_endpoint
                        {
                            self.runtime.send(RuntimeCmd::ExpandArtistTopSongs {
                                cache_key: cache_key.clone(),
                                browse_id: ep.clone(),
                                params: top_shelf.more_params.clone(),
                            });
                        }
                    } else if kind.eq_ignore_ascii_case("Album")
                        && p.tracks
                            .iter()
                            .any(|t| t.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_OMV"))
                    {
                        self.runtime.send(RuntimeCmd::ResolveAlbumOfficialAudio {
                            cache_key: cache_key.clone(),
                            tracks: p.tracks.clone(),
                        });
                    } else if kind.eq_ignore_ascii_case("Playlist") {
                        fn norm(id: &str) -> &str {
                            id.strip_prefix("VL").unwrap_or(id)
                        }
                        fn is_placeholder_title(t: &str) -> bool {
                            let s = rl_jvm::trim(t);
                            rl_jvm::is_blank(s)
                                || s.eq_ignore_ascii_case("Music")
                                || s.to_ascii_lowercase().starts_with("unknown")
                        }
                        let target = norm(rl_jvm::trim(&browse_id));
                        if is_placeholder_title(&p.title) {
                            let fallback_title = self
                                .library
                                .snapshot()
                                .playlists
                                .iter()
                                .find(|pl| {
                                    pl.browse_id
                                        .as_deref()
                                        .map(|b| norm(rl_jvm::trim(b)))
                                        .is_some_and(|b| b == target)
                                })
                                .map(|pl| pl.name.clone())
                                .or_else(|| match &self.route {
                                    Route::Catalog {
                                        browse_id: cur_bid,
                                        title: cur_title,
                                        ..
                                    } if norm(rl_jvm::trim(cur_bid)) == target => {
                                        Some(cur_title.clone())
                                    }
                                    _ => None,
                                });
                            if let Some(ft) = fallback_title
                                && !rl_jvm::is_blank(&ft)
                            {
                                p.title = ft;
                            }
                        }
                        if p.tracks.is_empty() {
                            let local_fallback = self
                                .library
                                .snapshot()
                                .playlists
                                .iter()
                                .find(|pl| {
                                    pl.browse_id
                                        .as_deref()
                                        .map(|b| norm(rl_jvm::trim(b)))
                                        .is_some_and(|b| b == target)
                                })
                                .map(|pl| {
                                    (pl.sidebar_artwork().map(str::to_string), pl.tracks.clone())
                                });
                            if let Some((art, tracks)) = local_fallback {
                                if p.artwork_url.is_none() {
                                    p.artwork_url = art;
                                }
                                if !tracks.is_empty() {
                                    for t in &tracks {
                                        if let Some(ref url) = t.artwork_url {
                                            self.ensure_artwork_priority(url);
                                        }
                                    }
                                    p.tracks = tracks;
                                }
                            }
                            // Never replace an already populated playlist cache with an empty transient result.
                            if p.tracks.is_empty()
                                && self
                                    .catalog_pages
                                    .get(&cache_key)
                                    .is_some_and(|cur| !cur.tracks.is_empty())
                            {
                                return None;
                            }
                        } else {
                            self.library.update_remote_playlist_meta(
                                &browse_id,
                                Some(p.tracks.len() as i32),
                                p.artwork_url.as_deref(),
                            );
                        }
                    }
                    self.insert_catalog_page(cache_key, p);
                }
                self.maybe_trim_process_memory();
            }
            RuntimeEvent::ArtistLogoLoaded { artist_id, rgba } => {
                self.artist_logo_inflight.remove(&artist_id);
                let handle = rgba.map(|(bytes, w, h)| (ImageHandle::from_rgba(w, h, bytes), w, h));
                self.artist_logo_order.retain(|id| id != &artist_id);
                self.artist_logo_order.push_back(artist_id.clone());
                self.artist_logos.insert(artist_id, handle);
                while self.artist_logo_order.len() > 24 {
                    if let Some(evict) = self.artist_logo_order.pop_front() {
                        self.artist_logos.remove(&evict);
                    }
                }
            }
            RuntimeEvent::ArtistTopSongsLoaded { cache_key, tracks } => {
                if let Some(page) = self.catalog_pages.get_mut(&cache_key) {
                    if tracks.len() > page.tracks.len() {
                        page.tracks = tracks.clone();
                    }
                    if let Some(top_shelf) = page
                        .shelves
                        .iter_mut()
                        .find(|s| is_top_songs_shelf_title(&s.title))
                    {
                        let urls: Vec<String> = tracks
                            .iter()
                            .filter_map(|t| t.artwork_url.clone())
                            .collect();
                        let expanded: Vec<CatalogShelfItem> =
                            tracks.into_iter().map(CatalogShelfItem::Track).collect();
                        if expanded.len() > top_shelf.items.len() {
                            top_shelf.items = expanded;
                            for u in urls {
                                self.ensure_artwork(&u);
                            }
                        }
                    }
                }
            }
            RuntimeEvent::AlbumOfficialAudioResolved {
                cache_key,
                replacements,
            } => {
                if let Some(page) = self.catalog_pages.get_mut(&cache_key) {
                    let mut new_urls = Vec::new();
                    for t in &mut page.tracks {
                        if let Some(rep) = replacements.get(&t.id) {
                            let merged = Track {
                                album: if rl_jvm::is_blank(&rep.album) {
                                    t.album.clone()
                                } else {
                                    rep.album.clone()
                                },
                                artwork_url: rep
                                    .artwork_url
                                    .clone()
                                    .or_else(|| t.artwork_url.clone()),
                                ..rep.clone()
                            };
                            if let Some(ref u) = merged.artwork_url {
                                new_urls.push(u.clone());
                            }
                            *t = merged;
                        }
                    }
                    for u in new_urls {
                        self.ensure_artwork(&u);
                    }
                }
            }
            RuntimeEvent::TrackArtistResolved {
                artist,
                browse_id,
                title,
            } => {
                let target = if let Some(bid) = browse_id {
                    Some(PendingPostCloseNav::Route(Route::Catalog {
                        browse_id: bid,
                        kind: "Artist".into(),
                        title,
                        params: None,
                    }))
                } else if !rl_jvm::is_blank(&artist) {
                    Some(PendingPostCloseNav::Search(artist))
                } else {
                    None
                };
                if let Some(nav) = target {
                    if self.closing_overlay.is_some() || self.overlay != Overlay::None {
                        self.pending_nav_after_overlay_close = Some(nav);
                    } else {
                        self.apply_post_close_nav(nav);
                    }
                }
            }
            RuntimeEvent::TrackAlbumResolved {
                query,
                browse_id,
                title,
            } => {
                let target = if let Some(bid) = browse_id {
                    Some(PendingPostCloseNav::Route(Route::Catalog {
                        browse_id: bid,
                        kind: "Album".into(),
                        title,
                        params: None,
                    }))
                } else if !rl_jvm::is_blank(&query) {
                    Some(PendingPostCloseNav::Search(query))
                } else {
                    None
                };
                if let Some(nav) = target {
                    if self.closing_overlay.is_some() || self.overlay != Overlay::None {
                        self.pending_nav_after_overlay_close = Some(nav);
                    } else {
                        self.apply_post_close_nav(nav);
                    }
                }
            }
            RuntimeEvent::RadioLoaded {
                seed_track,
                mut tracks,
                append_mode,
            } => {
                self.radio_prefill_in_flight = false;
                if self.hide_explicit {
                    tracks.retain(|t| !t.explicit);
                }
                if !tracks.is_empty() {
                    let stored: Vec<String> =
                        tracks.iter().take(18).map(|t| t.id.clone()).collect();
                    self.last_radio_by_seed
                        .insert(seed_track.id.clone(), stored);
                    for t in &tracks {
                        if !self.recent_radio_suggestions.iter().any(|id| id == &t.id) {
                            self.recent_radio_suggestions.push_back(t.id.clone());
                            if self.recent_radio_suggestions.len() > 120 {
                                self.recent_radio_suggestions.pop_front();
                            }
                        }
                    }
                    for t in tracks.iter().take(20) {
                        if let Some(ref url) = t.artwork_url {
                            self.ensure_artwork_priority(url);
                        }
                    }

                    let is_active_seed = self.current_track.as_ref().map(|t| t.id.as_str())
                        == Some(seed_track.id.as_str());
                    let is_tail_seed =
                        self.queue.last().map(|t| t.id.as_str()) == Some(seed_track.id.as_str());

                    if append_mode {
                        if is_active_seed || is_tail_seed {
                            let mut seen: HashSet<String> =
                                self.queue.iter().map(|t| t.id.clone()).collect();
                            for t in tracks {
                                if seen.insert(t.id.clone()) {
                                    self.queue.push(t);
                                }
                            }
                            self.clear_prefetched_next();
                            self.ensure_queue_artworks();
                        }
                    } else if is_active_seed {
                        let cur_idx = self.queue_index.min(self.queue.len().saturating_sub(1));
                        let preserve_until = self
                            .manual_queue_tail_index
                            .filter(|&t| t >= cur_idx && t < self.queue.len())
                            .unwrap_or(cur_idx);
                        let mut next_q = if self.queue.is_empty() {
                            vec![seed_track.as_ref().clone()]
                        } else {
                            self.queue[..=preserve_until].to_vec()
                        };
                        let mut seen: HashSet<String> =
                            next_q.iter().map(|t| t.id.clone()).collect();
                        for t in tracks {
                            if seen.insert(t.id.clone()) {
                                next_q.push(t);
                            }
                        }
                        self.queue = next_q;
                        self.queue_index = cur_idx.min(self.queue.len().saturating_sub(1));
                        self.clear_prefetched_next();
                        self.ensure_queue_artworks();
                    }
                }
            }
            RuntimeEvent::AccountLibrarySynced {
                liked,
                playlists,
                history,
                complete,
                account_view,
                error,
            } => {
                self.library_sync_in_flight = false;
                if let Some(err) = error {
                    self.library_sync_banner = Some((err, Instant::now()));
                } else {
                    let liked_slice: &[Track] = if self.auto_sync_library { &liked } else { &[] };
                    let playlist_count = playlists.len();
                    let merge_complete = complete && account_view;
                    self.library
                        .merge_remote(liked_slice, &playlists, merge_complete, now_ms());
                    if !history.is_empty() && !self.pause_listen_history {
                        self.library.merge_remote_history(&history, now_ms());
                    }
                    self.refresh_recap_summary();
                    self.rebuild_arranged_home_shelves();
                    if self.speed_dial_cells.is_empty() {
                        self.rebuild_speed_dial_cells();
                    }
                    self.preload_speed_dial_artworks();
                    if self.auto_sync_library {
                        self.library_sync_banner = Some((
                            format!(
                                "Synced {} liked tracks & {} playlists",
                                liked.len(),
                                playlist_count
                            ),
                            Instant::now(),
                        ));
                    } else if playlist_count > 0 {
                        self.library_sync_banner =
                            Some((format!("Synced {playlist_count} playlists"), Instant::now()));
                    }
                }
            }
            RuntimeEvent::AccountPlaylistsVerified { deleted_names } => {
                for name in &deleted_names {
                    let _ = self.library.delete_playlist(name);
                    if self.route == Route::PlaylistDetail(name.clone()) {
                        self.navigate_to(Route::LibraryRoot);
                    }
                }
                if !deleted_names.is_empty() {
                    self.rebuild_arranged_home_shelves();
                }
            }
            RuntimeEvent::AccountPlaylistLinked {
                local_name,
                browse_id,
                release_tracks,
            } => {
                self.library
                    .link_playlist(&local_name, browse_id.clone(), now_ms());
                if release_tracks {
                    self.library.release_playlist_tracks(&browse_id);
                }
            }
            RuntimeEvent::PlaylistCoverUpdated {
                playlist_name,
                browse_id,
                cover_url,
                error,
            } => {
                self.playlist_action_busy = None;
                if let Some(err) = error {
                    self.status_toast = Some(err);
                } else {
                    if !browse_id.is_empty() {
                        self.library
                            .link_playlist(&playlist_name, browse_id.clone(), now_ms());
                        self.library.release_playlist_tracks(&browse_id);
                    }
                    if let Some(ref url) = cover_url {
                        self.library
                            .set_playlist_cover(&playlist_name, Some(url.clone()), true);
                        self.ensure_artwork_priority(url);
                    }
                    self.status_toast = Some("Playlist cover updated".into());
                }
            }
            RuntimeEvent::PlaylistCoverRemoved {
                playlist_name,
                error,
            } => {
                self.playlist_action_busy = None;
                if let Some(err) = error {
                    self.status_toast = Some(err);
                } else {
                    self.library.set_playlist_cover(&playlist_name, None, false);
                    self.status_toast = Some("Custom cover removed".into());
                }
            }
            RuntimeEvent::PlaylistShareReady {
                playlist_name,
                browse_id,
                url,
                is_private,
            } => {
                self.playlist_action_busy = None;
                if let Some(bid) = browse_id {
                    self.library
                        .link_playlist(&playlist_name, bid.clone(), now_ms());
                    self.library.release_playlist_tracks(&bid);
                }
                match url {
                    Ok(link) => {
                        self.status_toast = Some(if is_private {
                            "Playlist link copied (set to Unlisted or Public for others to open)"
                                .into()
                        } else {
                            "Playlist link copied".into()
                        });
                        return Some(Self::write_clipboard(link));
                    }
                    Err(err) => self.status_toast = Some(err),
                }
            }
            RuntimeEvent::PlaylistCollabReady {
                playlist_name,
                browse_id,
                invite_url,
            } => {
                self.playlist_action_busy = None;
                if let Some(bid) = browse_id {
                    self.library
                        .link_playlist(&playlist_name, bid.clone(), now_ms());
                    self.library.release_playlist_tracks(&bid);
                }
                match invite_url {
                    Ok(link) => {
                        self.library
                            .set_playlist_collaborative(&playlist_name, true, true);
                        self.status_toast =
                            Some("Invite link copied — share it with collaborators".into());
                        return Some(Self::write_clipboard(link));
                    }
                    Err(err) => self.status_toast = Some(err),
                }
            }
            RuntimeEvent::PlaylistCollabStopped {
                playlist_name,
                result,
            } => {
                self.playlist_action_busy = None;
                match result {
                    Ok(()) => {
                        self.library
                            .set_playlist_collaborative(&playlist_name, false, false);
                        self.status_toast = Some("Collaboration stopped".into());
                    }
                    Err(err) => self.status_toast = Some(err),
                }
            }
            RuntimeEvent::LibraryAudioListsLoaded {
                downloaded,
                cached,
                cache_bytes,
            } => {
                self.cached_downloaded_tracks = downloaded;
                self.cached_cached_tracks = cached;
                self.cached_audio_cache_bytes = cache_bytes;
                if matches!(
                    self.route,
                    Route::Library(LibraryTab::Downloaded | LibraryTab::Cached)
                ) {
                    self.ensure_visible_route_artworks();
                } else {
                    let urls: Vec<String> = self
                        .cached_downloaded_tracks
                        .iter()
                        .chain(self.cached_cached_tracks.iter())
                        .take(16)
                        .filter_map(|t| t.artwork_url.clone())
                        .collect();
                    for u in urls {
                        self.ensure_artwork(&u);
                    }
                }
            }
            RuntimeEvent::TrackDownloadRemoved { track_id, title } => {
                self.cached_downloaded_tracks.retain(|t| t.id != track_id);
                self.request_library_audio_lists();
                self.status_toast = Some(format!("Removed '{}' from downloads", title));
            }
            RuntimeEvent::StreamPlaybackStarted {
                track_id,
                source_label,
                duration_ms,
            } => {
                if let Some(track) = self.current_track.as_mut()
                    && track.id == track_id
                {
                    self.await_stream_start = false;
                    if track.duration_ms <= 0 && duration_ms > 0 {
                        track.duration_ms = duration_ms;
                    }
                    self.current_source_label = source_label;
                    let keep_playing = self.mv_was_playing_before_switch.take().unwrap_or(true);
                    if !keep_playing {
                        self.runtime.player.pause();
                    }
                    self.runtime
                        .publish_os_now_playing(self.current_track.as_ref(), keep_playing);
                    self.send_discord_sync();
                }
            }
            RuntimeEvent::PlaybackFailed {
                track_id, message, ..
            } => {
                let is_cur =
                    self.current_track.as_ref().map(|t| t.id.as_str()) == Some(track_id.as_str());
                if is_cur {
                    self.await_stream_start = false;
                    self.playback_loading = false;
                }
                self.status_toast = Some(message);
                if is_cur
                    && self.auto_skip_next_on_error
                    && (self.queue_index + 1 < self.queue.len()
                        || self.repeat_mode == RepeatMode::All)
                {
                    self.advance_queue(1);
                }
            }
            RuntimeEvent::ArtworkLoaded {
                url,
                rgba,
                width,
                height,
                high_res,
                palette,
                accent_argb,
            } => {
                self.artwork_inflight.remove(&url);
                self.artwork_retries.remove(&url);
                let is_current = self
                    .current_track
                    .as_ref()
                    .and_then(|t| t.artwork_url.as_deref())
                    .map(str::trim)
                    == Some(url.as_str());
                if is_current {
                    self.refresh_current_blur_from_rgba(&url, &rgba, width, height);
                    #[cfg(any(target_os = "android", target_os = "ios"))]
                    self.runtime.publish_os_now_playing(
                        self.current_track.as_ref(),
                        self.playback.is_playing,
                    );
                }
                let q_start = self.queue_index.saturating_sub(4);
                let q_end = (self.queue_index + 20).min(self.queue.len());
                let in_queue_window = self.queue.get(q_start..q_end).is_some_and(|slice| {
                    slice
                        .iter()
                        .filter_map(|t| t.artwork_url.as_deref())
                        .map(str::trim)
                        .any(|u| u == url.as_str())
                });
                let expected_rgba_len = (width as usize)
                    .saturating_mul(height as usize)
                    .saturating_mul(4);
                let is_hero = self.is_active_hero_artwork_url(&url) || (high_res && !is_current);
                if is_hero && expected_rgba_len > 0 && rgba.len() >= expected_rgba_len {
                    let (hw, hh, hbuf) = Self::downscale_rgba_max_dim(
                        &rgba[..expected_rgba_len],
                        width,
                        height,
                        640,
                    );
                    let hero_arc: std::sync::Arc<[u8]> = std::sync::Arc::from(hbuf);
                    self.hero_artwork_rgba.retain(|(u, ..)| u != &url);
                    self.hero_artwork_rgba
                        .push_back((url.clone(), hw, hh, hero_arc));
                    while self.hero_artwork_rgba.len() > 2 {
                        self.hero_artwork_rgba.pop_front();
                    }
                }
                if is_current || (width <= 640 && height <= 640 && in_queue_window) {
                    let rgba_arc: std::sync::Arc<[u8]> = std::sync::Arc::from(rgba.clone());
                    if is_current {
                        self.current_artwork_rgba =
                            Some((url.clone(), width, height, rgba_arc.clone()));
                    }
                    self.recent_artwork_rgba.retain(|(u, ..)| u != &url);
                    self.recent_artwork_rgba
                        .push_back((url.clone(), width, height, rgba_arc));
                    while self.recent_artwork_rgba.len() > 2 {
                        self.recent_artwork_rgba.pop_front();
                    }
                }
                let handle = ImageHandle::from_rgba(width, height, rgba);
                let accent_color =
                    crate::theme::contrasting_accent(crate::theme::color_from_argb(accent_argb));
                if is_current {
                    self.set_ambient_target(palette, accent_color);
                }
                self.artwork_lru_seq = self.artwork_lru_seq.wrapping_add(1);
                let seq = self.artwork_lru_seq;
                self.artwork_cache.insert(
                    url,
                    CachedArtwork {
                        handle,
                        palette,
                        accent_color,
                        width,
                        height,
                        high_res: high_res || width.max(height) > 256,
                        last_used_seq: seq,
                    },
                );
                self.trim_artwork_cache();
            }
            RuntimeEvent::ArtworkFailed { url } => {
                self.artwork_inflight.remove(&url);
                let prev = self.artwork_retries.get(&url).map_or(0, |(c, _)| *c);
                self.artwork_retries
                    .insert(url, (prev.saturating_add(1), Instant::now()));
            }
            RuntimeEvent::AnimatedArtworkReady {
                track_id,
                stream_url,
            } => {
                if self.animated_artwork
                    && !self.video_mode
                    && self.current_track.as_ref().map(|t| t.id.as_str()) == Some(track_id.as_str())
                {
                    self.animated_stream_url = Some((track_id.clone(), stream_url.clone()));
                    let settled = self
                        .last_track_switch_at
                        .is_none_or(|t| t.elapsed() >= Duration::from_millis(180));
                    if settled && matches!(self.overlay, Overlay::Player | Overlay::Lyrics) {
                        self.runtime.start_animated_decoder(&track_id, &stream_url);
                    }
                }
            }
            RuntimeEvent::LyricsLoaded { track_id, result } => {
                let expected_id = self
                    .lyrics_source_track
                    .as_ref()
                    .or(self.current_track.as_ref())
                    .map(|t| t.id.as_str());
                if expected_id == Some(track_id.as_str()) {
                    let manual_provider = if self
                        .pending_manual_lyrics_provider
                        .as_ref()
                        .is_some_and(|(id, _)| id == &track_id)
                    {
                        self.pending_manual_lyrics_provider.take().map(|(_, p)| p)
                    } else {
                        None
                    };
                    if let Some(requested_prov) = manual_provider {
                        match result {
                            Ok(mut res) => {
                                let stored_provider = if rl_jvm::is_blank(&res.provider)
                                    || res.provider.eq_ignore_ascii_case("Custom")
                                {
                                    requested_prov.clone()
                                } else {
                                    res.provider.clone()
                                };
                                res.provider = stored_provider.clone();
                                res.manually_selected = true;
                                self.custom_lyrics_by_track
                                    .insert(track_id.clone(), res.lyrics.clone());
                                self.custom_lyrics_providers_by_track
                                    .insert(track_id.clone(), stored_provider.clone());
                                if !res.songwriters.is_empty() {
                                    self.custom_lyrics_songwriters_by_track
                                        .insert(track_id.clone(), res.songwriters.clone());
                                }
                                self.persist_custom_lyrics_map();
                                self.apply_lyrics_result(Ok(res));
                                self.status_toast =
                                    Some(format!("Loaded lyrics from {stored_provider}"));
                            }
                            Err(err) => {
                                self.apply_lyrics_result(Err(err));
                                self.status_toast =
                                    Some(format!("No lyrics found on {requested_prov}"));
                            }
                        }
                    } else {
                        let has_manual_override =
                            self.custom_lyrics_by_track.contains_key(&track_id)
                                || self.current_track.as_ref().is_some_and(|t| {
                                    self.custom_lyrics_by_track.contains_key(&t.id)
                                });
                        let reject_stale_auto = match &result {
                            Ok(res) => {
                                !res.manually_selected
                                    && (has_manual_override
                                        || rl_lyrics::providers::has_all_zero_timestamps(
                                            &res.lyrics,
                                        ))
                            }
                            Err(_) => has_manual_override,
                        };
                        if !reject_stale_auto {
                            self.apply_lyrics_result(result);
                        }
                    }
                }
            }
            RuntimeEvent::LyricsSongwritersLoaded {
                track_id,
                songwriters,
            } => {
                if !songwriters.is_empty() {
                    let is_manual = self.custom_lyrics_by_track.contains_key(&track_id)
                        || self
                            .lyrics_result
                            .as_ref()
                            .is_some_and(|r| r.manually_selected);
                    if is_manual
                        && self.custom_lyrics_by_track.contains_key(&track_id)
                        && self
                            .custom_lyrics_songwriters_by_track
                            .get(&track_id)
                            .is_none_or(Vec::is_empty)
                    {
                        self.custom_lyrics_songwriters_by_track
                            .insert(track_id.clone(), songwriters.clone());
                        self.persist_custom_lyrics_map();
                    }
                    let expected_id = self
                        .lyrics_source_track
                        .as_ref()
                        .or(self.current_track.as_ref())
                        .map(|t| t.id.as_str());
                    if expected_id == Some(track_id.as_str()) && self.lyrics_songwriters.is_empty()
                    {
                        self.lyrics_songwriters = songwriters.clone();
                        if let Some(ref mut res) = self.lyrics_result {
                            res.songwriters = songwriters;
                        }
                    }
                }
            }
            RuntimeEvent::LyricsTranslated {
                track_id,
                target_lang,
                provider,
                translations,
            } => {
                let expected_id = self
                    .lyrics_source_track
                    .as_ref()
                    .or(self.current_track.as_ref())
                    .map(|t| t.id.as_str());
                if expected_id == Some(track_id.as_str())
                    && target_lang == self.lyrics_target_lang
                    && rl_lyrics::translate::normalize_provider(&provider)
                        == rl_lyrics::translate::normalize_provider(
                            &self.lyrics_translation_provider,
                        )
                {
                    let orig_lines = self.lyric_line_texts();
                    let mapped: Vec<String> = orig_lines
                        .iter()
                        .map(|orig| {
                            translations
                                .get(rl_jvm::trim(orig))
                                .cloned()
                                .unwrap_or_default()
                        })
                        .collect();
                    let has_translations = mapped.iter().any(|s| !rl_jvm::is_blank(s));
                    if has_translations {
                        self.lyrics_translated_lines = mapped.clone();
                        self.shown_translated_lines = mapped;
                    } else {
                        self.lyrics_translated_lines.clear();
                        self.shown_translated_lines.clear();
                    }
                    self.lyrics_translate_anim
                        .set_visible(self.lyrics_translate_enabled && has_translations);
                }
            }
            RuntimeEvent::StoryPreviewStarted {
                track_id,
                generation: _,
            } => {
                if self.recap_story_open
                    && self
                        .recap_story_preview_track
                        .as_ref()
                        .is_some_and(|t| t.id == track_id)
                {
                    self.recap_story_preview_loading = false;
                }
            }
            RuntimeEvent::StoryPreviewFailed {
                track_id,
                generation: _,
            } => {
                if self
                    .recap_story_preview_track
                    .as_ref()
                    .is_some_and(|t| t.id == track_id)
                {
                    self.recap_story_preview_loading = false;
                }
            }
            RuntimeEvent::LyricsCandidatesLoaded {
                cache_key,
                candidates,
                ..
            } => {
                if !candidates.is_empty() {
                    self.lyrics_search_cache.retain(|(k, _)| k != &cache_key);
                    self.lyrics_search_cache
                        .push_back((cache_key, candidates.clone()));
                    if self.lyrics_search_cache.len() > 12 {
                        self.lyrics_search_cache.pop_front();
                    }
                }
                if let Some(ActiveModal::LyricsSearch {
                    loading,
                    candidates: list,
                    ..
                }) = &mut self.active_modal
                {
                    *loading = false;
                    *list = candidates;
                }
            }
            RuntimeEvent::TrackCounterpartResolved {
                track_id,
                counterpart,
                detected_music_video_type,
            } => {
                if self.current_track.as_ref().map(|t| t.id.as_str()) == Some(track_id.as_str()) {
                    if let Some(ref mvt) = detected_music_video_type
                        && let Some(ref mut cur) = self.current_track
                    {
                        let is_detected_video = matches!(
                            mvt.as_str(),
                            "MUSIC_VIDEO_TYPE_OMV"
                                | "MUSIC_VIDEO_TYPE_UGC"
                                | "MUSIC_VIDEO_TYPE_OFFICIAL_SOURCE_MUSIC"
                        );
                        if cur.music_video_type.is_none()
                            || (!cur.has_music_video() && is_detected_video)
                        {
                            cur.music_video_type = Some(mvt.clone());
                            cur.is_official = mvt == "MUSIC_VIDEO_TYPE_ATV";
                            if let Some(slot) = self.queue.get_mut(self.queue_index)
                                && slot.id == track_id
                            {
                                slot.music_video_type = cur.music_video_type.clone();
                                slot.is_official = cur.is_official;
                            }
                            if let Some(ref mut lyr) = self.lyrics_source_track
                                && lyr.id == track_id
                            {
                                lyr.music_video_type = cur.music_video_type.clone();
                                lyr.is_official = cur.is_official;
                            }
                        }
                    }
                    let cur_is_mv = self
                        .current_track
                        .as_ref()
                        .is_some_and(Track::has_music_video);
                    self.counterpart_is_song_to_video = !cur_is_mv;
                    if cur_is_mv && !self.video_mode {
                        self.video_mode = true;
                        self.runtime.stop_animated_decoder();
                        self.animated_cover_handle = None;
                        self.animated_cover_portrait_handle = None;
                        self.animated_stream_url = None;
                        self.animated_fetch_dispatched_id = None;
                        self.held_animated_frame = None;
                        self.animated_switching_off = false;
                        self.last_animated_restart_at = None;
                        self.mv_pending_start_ms = Some(self.effective_position_ms().max(0));
                        self.runtime.send(RuntimeCmd::ResolveMusicVideo {
                            track_id: track_id.clone(),
                            preferred_height: self.mv_selected_height,
                            generation: Some(self.runtime.current_play_generation()),
                        });
                    }
                    if let Some(ref cp) = counterpart {
                        if let Some(ref url) = cp.track.artwork_url {
                            self.ensure_artwork(url);
                        }
                        if cur_is_mv {
                            self.lyrics_source_track = Some(cp.track.clone());
                            self.fetch_lyrics_for(&cp.track);
                        }
                        if cp.segments.is_empty() {
                            let (song_id, video_id) = if self.counterpart_is_song_to_video {
                                (track_id, cp.track.id.clone())
                            } else {
                                (cp.track.id.clone(), track_id)
                            };
                            self.runtime
                                .send(RuntimeCmd::AlignCounterpart { song_id, video_id });
                        }
                    }
                    self.active_counterpart = counterpart;
                }
            }
            RuntimeEvent::CounterpartAligned {
                song_id,
                video_id,
                segments,
            } => {
                if let Some(cur_id) = self.current_track.as_ref().map(|t| t.id.as_str())
                    && (cur_id == song_id || cur_id == video_id)
                {
                    self.counterpart_aligning = false;
                    if let Some(ref mut cp) = self.active_counterpart {
                        if self.counterpart_is_song_to_video {
                            cp.segments = segments;
                        } else {
                            let rev = TrackCounterpart {
                                track: cp.track.clone(),
                                segments,
                            }
                            .reversed(cp.track.clone());
                            cp.segments = rev.segments;
                        }
                    }
                    if let Some((target_video, _)) = self.pending_version_switch.take() {
                        self.execute_track_version_switch(target_video);
                    }
                }
            }
            RuntimeEvent::MusicVideoResolved {
                track_id,
                video_url,
                user_agent,
                natural_width,
                natural_height,
                heights,
                selected_height,
                captions,
            } => {
                if self.video_mode
                    && self.current_track.as_ref().map(|t| t.id.as_str()) == Some(track_id.as_str())
                {
                    self.mv_heights = heights;
                    self.mv_selected_height = selected_height;
                    self.mv_captions = captions;
                    self.mv_stream_url = Some(video_url.clone());
                    self.mv_user_agent = Some(user_agent);
                    self.mv_natural_dims = (natural_width.max(2), natural_height.max(2));
                    let pos = self
                        .mv_pending_start_ms
                        .take()
                        .unwrap_or_else(|| self.effective_position_ms());
                    let suspend_visuals = self.main_window_minimized
                        || (self.pause_visuals_in_background && !self.main_window_focused);
                    if !suspend_visuals {
                        self.runtime.start_mv_decoder(
                            &track_id,
                            &video_url,
                            self.mv_user_agent.as_deref(),
                            self.mv_natural_dims,
                            pos,
                        );
                    }
                }
            }
            RuntimeEvent::MusicVideoResolveFailed { track_id } => {
                if self.video_mode
                    && self.current_track.as_ref().map(|t| t.id.as_str()) == Some(track_id.as_str())
                    && self.mv_stream_url.is_none()
                {
                    self.status_toast = Some("Could not load music video stream".into());
                }
            }
            RuntimeEvent::TrackDownloaded { track, result } => {
                let ok = result.is_ok();
                self.status_toast = Some(match result {
                    Ok(()) => format!("Downloaded '{}'", track.title),
                    Err(e) => e,
                });
                if ok {
                    self.cached_downloaded_tracks.retain(|t| t.id != track.id);
                    self.cached_downloaded_tracks.insert(0, track.clone());
                    if let Some(ref url) = track.artwork_url {
                        let sanitized = rl_store::prefs::sanitize_migrated_url(url);
                        if !sanitized.is_empty() {
                            self.artwork_retries.remove(&sanitized);
                            self.artwork_retries.remove(url.trim());
                            if self
                                .artwork_cache
                                .get(&sanitized)
                                .is_some_and(|entry| !entry.high_res)
                            {
                                self.artwork_cache.remove(&sanitized);
                                self.artwork_inflight.remove(&sanitized);
                            }
                            self.ensure_high_res_artwork(&sanitized);
                        }
                    }
                    self.request_library_audio_lists();
                }
            }
            RuntimeEvent::AccountValidated {
                signed_in,
                transient_error,
                from_apply_session,
                profile,
                use_page_id,
                rotated_cookie,
            } => {
                let was_signed_in = self.account_signed_in;
                let prev_use_page_id = self.prefs.google_use_page_id();
                self.prefs.set_google_use_page_id(use_page_id);
                if let Some(ref c) = rotated_cookie {
                    self.prefs.put_string("googleCookie", c);
                }
                let _ = self.prefs.flush();

                if transient_error {
                    // Never sign the user out on transient network/server/timeout errors.
                    if self.prefs.google_session().is_some() {
                        self.account_signed_in = true;
                        if self.account_profile.is_none() {
                            self.account_profile = self.prefs.load_google_profile().map(
                                |(name, email, channel_handle, photo_url)| GoogleAccountProfile {
                                    name,
                                    photo_url,
                                    email,
                                    channel_handle,
                                },
                            );
                        }
                        self.account_revalidate_after =
                            Some(Instant::now() + Duration::from_secs(60));
                    }
                    return None;
                }

                if signed_in {
                    self.account_invalid_strikes = 0;
                    self.account_revalidate_after = None;
                } else if !from_apply_session
                    && self.prefs.google_session().is_some()
                    && self.account_invalid_strikes == 0
                {
                    // Require a second consecutive explicit rejection before dropping UI session state.
                    self.account_invalid_strikes = 1;
                    self.account_signed_in = true;
                    self.account_revalidate_after = Some(Instant::now() + Duration::from_secs(15));
                    return None;
                } else {
                    self.account_revalidate_after = None;
                }

                self.account_signed_in = signed_in;
                if signed_in {
                    if let Some(ref p) = profile {
                        let prev = self.account_profile.as_ref();
                        let merged = GoogleAccountProfile {
                            name: if !rl_jvm::is_blank(&p.name) {
                                p.name.clone()
                            } else {
                                prev.map(|x| x.name.clone()).unwrap_or_default()
                            },
                            photo_url: p
                                .photo_url
                                .as_deref()
                                .map(rl_store::prefs::sanitize_migrated_url)
                                .filter(|s| !s.is_empty())
                                .or_else(|| {
                                    prev.and_then(|x| x.photo_url.as_deref())
                                        .map(rl_store::prefs::sanitize_migrated_url)
                                        .filter(|s| !s.is_empty())
                                }),
                            email: p
                                .email
                                .clone()
                                .or_else(|| prev.and_then(|x| x.email.clone())),
                            channel_handle: p
                                .channel_handle
                                .clone()
                                .or_else(|| prev.and_then(|x| x.channel_handle.clone())),
                        };
                        self.prefs.save_google_profile(
                            &merged.name,
                            merged.email.as_deref().unwrap_or(""),
                            merged.channel_handle.as_deref().unwrap_or(""),
                            merged.photo_url.as_deref(),
                        );
                        if let Some(ref url) = merged.photo_url {
                            self.ensure_artwork_priority(url);
                        }
                        self.account_profile = Some(merged);
                    } else if self.account_profile.is_none() {
                        self.account_profile = self.prefs.load_google_profile().map(
                            |(name, email, channel_handle, photo_url)| GoogleAccountProfile {
                                name,
                                photo_url,
                                email,
                                channel_handle,
                            },
                        );
                    }
                    if let Some(ref url) = self
                        .account_profile
                        .as_ref()
                        .and_then(|x| x.photo_url.clone())
                    {
                        self.ensure_artwork_priority(url);
                    }
                } else {
                    self.account_profile = None;
                }
                self.sync_listen_together_identity_from_account();
                self.maybe_start_connect();
                if signed_in
                    && (!was_signed_in
                        || prev_use_page_id != use_page_id
                        || (self.account_home_enabled() && self.home_server_shelves.is_empty()))
                {
                    let chip = self.active_home_chip.clone();
                    self.dispatch_home_load(chip);
                }
                if signed_in {
                    self.runtime.send(RuntimeCmd::SyncAccountLibrary);
                    if !self.recap_auto_synced && !self.recap_syncing_ytm {
                        self.recap_syncing_ytm = true;
                        self.runtime
                            .send(RuntimeCmd::SyncRecapYtmHistory { silent: true });
                    }
                } else {
                    self.recap_auto_synced = false;
                    self.recap_peer_last_sync.clear();
                    self.recap_peer_last_reply.clear();
                    self.profile_synced_peers.clear();
                }
            }
            RuntimeEvent::CookieRotated { cookie } => {
                self.prefs.put_string("googleCookie", &cookie);
                let _ = self.prefs.flush();
            }
            RuntimeEvent::BrowserLoginStatus(msg) => {
                self.login_status = Some(msg);
            }
            RuntimeEvent::BrowserLoginFinished { result } => {
                self.login_busy = false;
                self.login_status = None;
                match result {
                    Ok(sess) => {
                        self.reset_account_state_for_switch();
                        self.prefs.save_google_session(
                            &sess.cookie,
                            &sess.visitor_data,
                            &sess.data_sync_id,
                        );
                        self.account_signed_in = true;
                        self.show_more_content = true;
                        self.prefs.put_bool("moreContent", true);
                        let _ = self.prefs.flush();
                        self.status_toast = Some("Signed in with Google!".into());
                        if self.route == Route::GoogleLogin {
                            let _ = self.update(Message::NavigateBack);
                        }
                        self.runtime.send(RuntimeCmd::ApplySession {
                            cookie: sess.cookie,
                            visitor_data: sess.visitor_data,
                            data_sync_id: sess.data_sync_id,
                        });
                    }
                    Err(e) => self.status_toast = Some(e),
                }
            }
            RuntimeEvent::LocalMusicScanned { tracks } => {
                self.local_tracks = tracks;
                if matches!(self.route, Route::Library(LibraryTab::Local)) {
                    self.ensure_visible_route_artworks();
                }
            }
            RuntimeEvent::LocalMusicFoldersUpdated { folders, tracks } => {
                self.local_folders = folders;
                self.local_tracks = tracks;
                if matches!(self.route, Route::Library(LibraryTab::Local)) {
                    self.ensure_visible_route_artworks();
                }
            }
            RuntimeEvent::StorageSizesLoaded {
                audio_mb,
                artwork_mb,
                lyrics_mb,
            } => {
                self.storage_sizes = Some((audio_mb, artwork_mb, lyrics_mb));
            }
            RuntimeEvent::BackupCompleted { message } => {
                self.status_toast = Some(match message {
                    Ok(m) | Err(m) => m,
                });
            }
            RuntimeEvent::BackupRestored { result } => match result {
                Ok((lib, hist, settings_count)) => {
                    if let Some(snapshot) = lib {
                        self.recognition_history = snapshot.recognitions.clone();
                        self.library.replace_with(snapshot);
                    }
                    if let Some(h) = hist {
                        self.search_history = h;
                    }
                    self.prefs = self.runtime.load_preferences();
                    self.reload_prefs_into_state();
                    if !self.connect_local_silenced && self.connect_remote_owner_id.is_none() {
                        self.runtime.player.set_volume(if self.muted {
                            0.0
                        } else {
                            self.desired_volume
                        });
                    }
                    self.runtime
                        .player
                        .set_tuning(self.playback.tempo, self.playback.pitch_semitones);
                    self.runtime
                        .player
                        .set_normalize_volume(self.playback.normalize_volume);
                    self.runtime
                        .player
                        .set_crossfade_seconds(self.playback.crossfade_seconds);
                    self.runtime.send(RuntimeCmd::ValidateAccount);
                    self.refresh_recap_summary();
                    self.status_toast = Some(format!(
                        "Backup restored ({settings_count} settings). Restart Record Labs if anything looks out of date."
                    ));
                }
                Err(e) => self.status_toast = Some(format!("Restore failed: {e}")),
            },
            RuntimeEvent::UpdateChecked { result } => {
                let checked = format_hm_utc(now_ms());
                self.last_update_checked_at = Some(checked.clone());
                match result {
                    Ok(Some(rel)) => {
                        self.available_update = Some(rel.clone());
                        self.update_state = UpdateState::Available(rel);
                    }
                    Ok(None) => {
                        self.available_update = None;
                        self.update_state = UpdateState::UpToDate {
                            checked_at: Some(checked),
                        };
                    }
                    Err(err) => {
                        self.status_toast = Some(format!("Update check failed: {err}"));
                        self.update_state = UpdateState::Failed {
                            message: err,
                            release: self.available_update.clone(),
                        };
                    }
                }
            }
            RuntimeEvent::UpdateDownloadProgress { version, progress } => {
                let rel = self
                    .available_update
                    .clone()
                    .or_else(|| match &self.update_state {
                        UpdateState::Downloading { release, .. } => Some(release.clone()),
                        UpdateState::Available(r) => Some(r.clone()),
                        _ => None,
                    });
                if let Some(mut r) = rel {
                    if !version.is_empty() {
                        r.version = version;
                    }
                    self.update_state = UpdateState::Downloading {
                        release: r,
                        progress: progress.clamp(0.0, 1.0),
                    };
                }
            }
            RuntimeEvent::UpdateReady {
                release,
                installer_path,
            } => {
                self.available_update = Some(release.clone());
                self.update_state = UpdateState::Ready {
                    release,
                    installer_path,
                };
            }
            RuntimeEvent::UpdateDownloadFailed(err) => {
                self.status_toast = Some(err.clone());
                self.update_state = UpdateState::Failed {
                    message: err,
                    release: self.available_update.clone(),
                };
            }
            RuntimeEvent::RecognitionProgress {
                seconds,
                level,
                spectrum,
                device_name,
                detected_note,
                hum_confidence,
            } => {
                if self.recognizing_busy {
                    self.recognition_seconds = seconds;
                    self.recognition_level = level;
                    self.recognition_spectrum = spectrum;
                    self.recognition_device = Some(device_name);
                    self.recognition_detected_note = detected_note;
                    self.recognition_hum_confidence = hum_confidence;
                }
            }
            RuntimeEvent::RecognitionFinished { result } => {
                let was_busy = self.recognizing_busy;
                self.recognizing_busy = false;
                self.recognition_level = 0.0;
                self.recognition_spectrum = [0.0; rl_media::microphone::MIC_SPECTRUM_BARS];
                self.recognition_detected_note = None;
                self.recognition_hum_confidence = 0.0;
                match result {
                    Ok(matched) => {
                        if let Some(ref art) = matched.artwork_url {
                            self.ensure_artwork(art);
                        }
                        self.recognition_status = Some(matched.summary.clone());
                        let entry = RecognitionEntry {
                            id: matched
                                .track
                                .as_ref()
                                .map_or_else(|| format!("rec-{}", now_ms()), |t| t.id.clone()),
                            title: matched.title.clone(),
                            artist: matched.artist.clone(),
                            album: matched.album.clone(),
                            artwork_url: matched.artwork_url.clone(),
                            recognized_at_ms: now_ms(),
                            track: matched.track.clone(),
                        };
                        let mut snap = self.library.snapshot().clone();
                        snap.recognitions.insert(0, entry);
                        if snap.recognitions.len() > 25 {
                            snap.recognitions.truncate(25);
                        }
                        self.recognition_history = snap.recognitions.clone();
                        self.library.replace_with(snap);
                        self.last_recognition = Some(matched);
                    }
                    Err(e) => {
                        if was_busy && e != "Cancelled" {
                            self.recognition_status = Some(e);
                        }
                    }
                }
            }
            RuntimeEvent::ConnectStateUpdated {
                devices,
                remote_owner_id,
                status,
            } => {
                let had_remote = self.connect_remote_owner_id.is_some();
                self.connect_devices = devices;
                self.connect_remote_owner_id = if self.connect_standalone_mode {
                    None
                } else {
                    remote_owner_id
                };
                self.connect_status = status;
                if self.connect_remote_owner_id.is_none() {
                    self.clear_connect_remote_mirror();
                }
                if (had_remote || self.connect_standalone_mode)
                    && self.connect_remote_owner_id.is_none()
                    && self.connect_local_silenced
                {
                    self.connect_local_silenced = false;
                    let vol = if self.muted { 0.0 } else { self.desired_volume };
                    self.playback.volume = vol;
                    self.runtime.player.set_volume(vol);
                }
                self.recap_peer_last_sync
                    .retain(|id, _| self.connect_devices.iter().any(|d| &d.id == id));
                self.recap_peer_last_reply
                    .retain(|id, _| self.connect_devices.iter().any(|d| &d.id == id));
                let new_peers: Vec<String> = self
                    .connect_devices
                    .iter()
                    .filter(|d| !self.recap_peer_last_sync.contains_key(&d.id))
                    .map(|d| d.id.clone())
                    .collect();
                for peer_id in new_peers {
                    self.recap_peer_last_sync
                        .insert(peer_id.clone(), Instant::now());
                    self.send_recap_sync_to_peer(&peer_id, true);
                }
                let new_profile_peers: Vec<String> = self
                    .connect_devices
                    .iter()
                    .filter(|d| self.profile_synced_peers.insert(d.id.clone()))
                    .map(|d| d.id.clone())
                    .collect();
                if !new_profile_peers.is_empty() {
                    let payload = self.build_profile_sync_payload(true);
                    if let Ok(payload_json) = serde_json::to_string(&payload) {
                        for peer_id in new_profile_peers {
                            self.runtime.send(RuntimeCmd::SendConnectProfileSync {
                                target: Some(peer_id),
                                payload_json: payload_json.clone(),
                            });
                        }
                    }
                }
            }
            RuntimeEvent::ConnectRemoteState(remote) => self.handle_connect_remote_state(*remote),
            RuntimeEvent::ConnectCommand {
                command,
                position_ms,
                track,
            } => self.handle_connect_command(&command, position_ms, track),
            RuntimeEvent::ConnectLocalOwnership {
                handed_track_id,
                handed_position_ms,
            } => self.handle_connect_local_ownership(handed_track_id, handed_position_ms),
            RuntimeEvent::ConnectTakeoverPrepare(handed) => {
                self.handle_connect_takeover_prepare(*handed)
            }
            RuntimeEvent::ConnectTransferStalled(name) => {
                self.status_toast = Some(format!("Couldn't move playback to {name}"));
            }
            RuntimeEvent::ConnectRecapSync {
                sender,
                payload_json,
            } => {
                if let Ok(packet) = parse_recap_sync_packet(&payload_json) {
                    let tracks: Vec<Track> = packet
                        .tracks
                        .into_iter()
                        .map(RecapSyncTrack::into_track)
                        .collect();
                    let added = self
                        .library
                        .merge_recap_sync_events(&tracks, &packet.events);
                    if added > 0 {
                        self.refresh_recap_summary();
                        self.preload_recap_artworks();
                    }
                    if packet.request_reply
                        && self
                            .recap_peer_last_reply
                            .get(&sender)
                            .is_none_or(|t| t.elapsed() >= Duration::from_secs(10))
                    {
                        self.recap_peer_last_reply
                            .insert(sender.clone(), Instant::now());
                        self.send_recap_sync_to_peer(&sender, false);
                    }
                }
            }
            RuntimeEvent::DataSyncIdRecovered(sync_id) => {
                if !rl_jvm::is_blank(&sync_id) {
                    self.prefs.put_string("googleDataSyncId", &sync_id);
                    let _ = self.prefs.flush();
                    if self.account_signed_in {
                        if !self.library_sync_in_flight {
                            self.library_sync_in_flight = true;
                            self.runtime.send(RuntimeCmd::SyncAccountLibrary);
                        }
                        if !self.recap_auto_synced && !self.recap_syncing_ytm {
                            self.recap_syncing_ytm = true;
                            self.runtime
                                .send(RuntimeCmd::SyncRecapYtmHistory { silent: true });
                        }
                    }
                }
            }
            RuntimeEvent::StorageCleared { kind, message } => {
                self.status_toast = Some(message);
                if kind == "audio" || kind == "downloads" {
                    self.request_library_audio_lists();
                } else if kind == "artwork" {
                    self.local_tracks.clear();
                    if matches!(self.route, Route::Library(LibraryTab::Local)) {
                        self.runtime
                            .send(RuntimeCmd::ScanLocalMusic { extra_folder: None });
                    }
                }
            }
            RuntimeEvent::LastFmSignedIn { result } => match result {
                Ok((key, user)) => {
                    self.lastfm_session_key = key.clone();
                    self.lastfm_username = user.clone();
                    self.lastfm_last_result = Some(format!("Signed in as {user}"));
                    self.prefs.put_string("lastFmSessionKey", key);
                    self.prefs.put_string("lastFmUsername", &user);
                    let _ = self.prefs.flush();
                    self.active_modal = None;
                    self.status_toast = Some(format!("Connected Last.fm ({user})"));
                }
                Err(err) => {
                    if let Some(ActiveModal::LastFmLogin {
                        submitting, error, ..
                    }) = &mut self.active_modal
                    {
                        *submitting = false;
                        *error = Some(err);
                    }
                }
            },
            RuntimeEvent::LastFmStatus {
                status,
                session_expired,
                failed_scrobble,
            } => {
                self.lastfm_last_result = Some(status.clone());
                if let Some((track_id, started_sec)) = failed_scrobble {
                    self.lastfm_state
                        .mark_scrobble_failed(&track_id, started_sec);
                }
                if session_expired {
                    self.lastfm_session_key.clear();
                    self.lastfm_username.clear();
                    self.prefs.remove("lastFmSessionKey");
                    self.prefs.remove("lastFmUsername");
                    let _ = self.prefs.flush();
                    self.status_toast = Some(status);
                }
            }
            RuntimeEvent::DiscordStatusUpdated {
                status,
                user,
                error,
            } => {
                self.discord_status = status;
                if let Some(ref u) = user
                    && let Some(ref avatar_url) = u.avatar_url
                {
                    self.ensure_artwork(avatar_url);
                }
                self.discord_user = user;
                self.discord_error = error;
            }
            RuntimeEvent::DiscordOAuthTokensUpdated {
                access_token,
                refresh_token,
                expires_at_sec,
            } => {
                if let Some(access) = access_token {
                    self.discord_logged_in = true;
                    self.prefs.save_discord_oauth_tokens(
                        &access,
                        refresh_token.as_deref().unwrap_or(""),
                        expires_at_sec,
                    );
                } else {
                    self.discord_logged_in = false;
                    self.prefs.clear_discord_oauth_tokens();
                }
            }
            RuntimeEvent::ListenTogetherUpdated(snap) => {
                self.apply_listen_together_snapshot(*snap);
            }
            RuntimeEvent::MigrationProgress {
                status,
                done,
                total,
            } => {
                if let Some(ActiveModal::PlaylistMigration {
                    progress_done,
                    progress_total,
                    progress_status,
                    ..
                }) = &mut self.active_modal
                {
                    *progress_done = done;
                    *progress_total = total;
                    *progress_status = status;
                }
            }
            RuntimeEvent::MigrationResolved {
                service: src_service,
                name,
                matches: found_matches,
                error,
            } => {
                if let Some(ActiveModal::PlaylistMigration {
                    resolving,
                    service,
                    parsed_name,
                    matches,
                    status,
                    ..
                }) = &mut self.active_modal
                {
                    *resolving = false;
                    *service = src_service;
                    if rl_jvm::is_blank(parsed_name) && !rl_jvm::is_blank(&name) {
                        *parsed_name = name;
                    }
                    let ready = found_matches.iter().filter(|m| m.track.is_some()).count();
                    let total = found_matches.len();
                    *matches = found_matches;
                    *status = error.or_else(|| {
                        Some(format!("Matched {ready} of {total} song(s) ready to save"))
                    });
                }
            }
            RuntimeEvent::PlaylistExportReady {
                playlist_name,
                count,
                clipboard_text,
                saved_path,
                error,
            } => {
                if let Some(err) = error {
                    self.status_toast = Some(err);
                } else if let Some(text_body) = clipboard_text {
                    self.status_toast = Some(format!("Copied '{playlist_name}' ({count} songs)"));
                    return Some(Self::write_clipboard(text_body));
                } else if let Some(path) = saved_path {
                    let fname = std::path::Path::new(&path)
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("playlist.csv");
                    self.status_toast = Some(format!("Saved {fname} ({count} songs)"));
                }
            }
            RuntimeEvent::MediaKeyReceived(cmd) => {
                let now = Instant::now();
                let is_dup = self.last_media_key.as_ref().is_some_and(|(prev, at)| {
                    *prev == cmd && now.duration_since(*at).as_millis() < 220
                });
                if is_dup {
                    return None;
                }
                self.last_media_key = Some((cmd, now));
                match cmd {
                    MediaCommand::PlayPause => {
                        self.play_bounce.trigger_pulse();
                        let _ = self.update(Message::TogglePlayPause);
                    }
                    MediaCommand::Play => {
                        if !self.playback.is_playing {
                            self.play_bounce.trigger_pulse();
                            let _ = self.update(Message::TogglePlayPause);
                        }
                    }
                    MediaCommand::Pause => {
                        if self.playback.is_playing {
                            self.play_bounce.trigger_pulse();
                            let _ = self.update(Message::TogglePlayPause);
                        }
                    }
                    MediaCommand::Next => self.advance_queue(1),
                    MediaCommand::Previous => {
                        let _ = self.update(Message::PreviousTrack);
                    }
                    MediaCommand::Stop => {
                        let _ = self.update(Message::MediaStop);
                    }
                }
            }
            RuntimeEvent::PipOverlay(ev) => match ev {
                rl_platform::PipOverlayEvent::HoverChanged(h) => {
                    self.pip_hovered = h;
                    self.pip_native_animating = true;
                }
                rl_platform::PipOverlayEvent::BackdropLightChanged(is_light) => {
                    self.pip_backdrop_light = is_light;
                    self.pip_native_animating = true;
                }
                rl_platform::PipOverlayEvent::Moved { x, y } => {
                    if x > -4000.0 && y > -4000.0 {
                        self.pip_window_pos = Some(iced::Point::new(x, y));
                        self.prefs.save_floating_lyrics_pos(x, y);
                        self.pip_geom_dirty_at = Some(Instant::now());
                    }
                }
                rl_platform::PipOverlayEvent::Resized { width, height } => {
                    if width >= rl_store::prefs::PIP_MIN_WIDTH
                        && height >= rl_store::prefs::PIP_MIN_HEIGHT
                    {
                        self.pip_window_size = iced::Size::new(width, height);
                        self.prefs.save_floating_lyrics_size(width, height);
                        self.pip_geom_dirty_at = Some(Instant::now());
                        self.pip_native_last_render_key = None;
                        self.render_and_present_win_pip();
                    }
                }
                rl_platform::PipOverlayEvent::WheelScrolled(dy) => {
                    self.pip_manual_browse = true;
                    self.pip_manual_offset = (self.pip_manual_offset + dy).clamp(-3000.0, 3000.0);
                    self.pip_manual_last_scroll = Some(Instant::now());
                    self.pip_native_animating = true;
                }
                rl_platform::PipOverlayEvent::PointerDown { x: _, y } => {
                    self.pip_native_drag = Some((y, y, false));
                }
                rl_platform::PipOverlayEvent::PointerMove { x: _, y } => {
                    if let Some((start_y, ref mut last_y, ref mut dragged)) = self.pip_native_drag {
                        if (y - start_y).abs() > 4.0 {
                            *dragged = true;
                        }
                        if *dragged {
                            let dy = y - *last_y;
                            self.pip_manual_browse = true;
                            self.pip_manual_offset =
                                (self.pip_manual_offset + dy).clamp(-3000.0, 3000.0);
                            self.pip_manual_last_scroll = Some(Instant::now());
                            *last_y = y;
                        }
                    }
                }
                rl_platform::PipOverlayEvent::PointerUp { x, y } => {
                    let dragged = self.pip_native_drag.take().is_some_and(|d| d.2);
                    if !dragged {
                        let pt = iced::Point::new(x, y);
                        let hits = self.pip_native_hits.clone();
                        if hits.close_btn.is_some_and(|r| r.contains(pt)) {
                            return Some(self.update(Message::ClosePipWindow));
                        } else if hits.restore_btn.is_some_and(|r| r.contains(pt)) {
                            return Some(self.update(Message::RestoreMainWindowFromPip));
                        } else if hits.prev_btn.is_some_and(|r| r.contains(pt)) {
                            let task = self.update(Message::PreviousTrack);
                            self.pip_native_last_render_key = None;
                            self.pip_native_animating = true;
                            self.render_and_present_win_pip();
                            return Some(task);
                        } else if hits.play_btn.is_some_and(|r| r.contains(pt)) {
                            let task = self.update(Message::TogglePlayPause);
                            self.pip_native_last_render_key = None;
                            self.pip_native_animating = true;
                            self.render_and_present_win_pip();
                            return Some(task);
                        } else if hits.next_btn.is_some_and(|r| r.contains(pt)) {
                            let task = self.update(Message::NextTrack);
                            self.pip_native_last_render_key = None;
                            self.pip_native_animating = true;
                            self.render_and_present_win_pip();
                            return Some(task);
                        } else if hits.sync_btn.is_some_and(|r| r.contains(pt)) {
                            let task = self.update(Message::PipSyncLyrics);
                            self.pip_native_last_render_key = None;
                            self.pip_native_animating = true;
                            self.render_and_present_win_pip();
                            return Some(task);
                        } else if let Some((_, ms)) = hits.rows.iter().find(|(r, _)| r.contains(pt))
                        {
                            let task = self.update(Message::SeekToLyric(*ms));
                            self.pip_native_last_render_key = None;
                            self.pip_native_animating = true;
                            self.render_and_present_win_pip();
                            return Some(task);
                        }
                    }
                }
                rl_platform::PipOverlayEvent::Closed => {
                    return Some(self.update(Message::ClosePipWindow));
                }
            },
            RuntimeEvent::RecapYtmHistoryLoaded {
                entries,
                error,
                silent,
            } => {
                self.recap_syncing_ytm = false;
                if entries.is_empty() {
                    if !silent && let Some(err) = error {
                        self.status_toast = Some(err);
                    }
                } else {
                    self.recap_auto_synced = true;
                    let pairs: Vec<(Track, i64)> = entries
                        .into_iter()
                        .map(|e| (e.track, e.approx_at_ms))
                        .collect();
                    let added = self.library.merge_dated_ytm_history(&pairs, now_ms());
                    self.refresh_recap_summary();
                    self.preload_recap_artworks();
                    if added > 0 {
                        self.sync_recap_with_all_peers(false, None);
                    }
                    if !silent {
                        self.status_toast = Some(if added > 0 {
                            format!("Synced {added} dated YouTube Music plays into Recap")
                        } else {
                            "YouTube Music history is already up to date in Recap".into()
                        });
                    }
                }
            }
            RuntimeEvent::KmpBackupMerged { result } => match result {
                Ok(snapshot) => {
                    let changed = self.library.merge_backup_snapshot(&snapshot);
                    self.refresh_recap_summary();
                    self.preload_recap_artworks();
                    if changed {
                        self.sync_recap_with_all_peers(false, None);
                    }
                    self.status_toast = Some(if changed {
                        "Merged KMP backup into your library & Recap history".into()
                    } else {
                        "KMP backup merged (all tracks & plays were already present)".into()
                    });
                }
                Err(err) => {
                    self.status_toast = Some(format!("Merge KMP backup failed: {err}"));
                }
            },
            RuntimeEvent::TakeoutImported { result } => match result {
                Ok(events) => {
                    let total = events.len();
                    let added = self.library.merge_takeout_events(&events);
                    self.refresh_recap_summary();
                    self.preload_recap_artworks();
                    if added > 0 {
                        self.sync_recap_with_all_peers(false, None);
                    }
                    self.status_toast = Some(format!(
                        "Imported Google Takeout ({added} new plays from {total} entries)"
                    ));
                }
                Err(err) => {
                    self.status_toast = Some(format!("Takeout import failed: {err}"));
                }
            },
            RuntimeEvent::RecapCardExported { result } => match result {
                Ok(msg) | Err(msg) => {
                    self.status_toast = Some(msg);
                }
            },
            RuntimeEvent::RecapArtistAvatarsLoaded(map) => {
                self.recap_artist_avatars_inflight = false;
                for (artist_key, url_opt) in map {
                    if let Some(url) = url_opt
                        && !rl_jvm::is_blank(&url)
                    {
                        self.recap_artist_avatars.insert(artist_key, url.clone());
                        self.ensure_artwork(&url);
                    }
                }
            }
            RuntimeEvent::PairingLoginStatus(msg) => {
                if self.pairing_active {
                    self.pairing_status = Some(msg);
                }
            }
            RuntimeEvent::PairingLoginFinished { result } => {
                self.pairing_active = false;
                self.pairing_code = None;
                self.pairing_qr_matrix = None;
                self.pairing_status = None;
                match result {
                    Ok(payload) => {
                        self.prefs.save_google_session(
                            &payload.cookie,
                            &payload.visitor_data,
                            &payload.data_sync_id,
                        );
                        self.prefs.save_google_profile(
                            &payload.account_name,
                            &payload.account_email,
                            &payload.account_channel_handle,
                            payload.account_photo_url.as_deref(),
                        );
                        if let Some(ref ps) = payload.profile_sync {
                            self.apply_profile_sync_payload(ps);
                        }
                        if !rl_jvm::is_blank(&payload.account_name) {
                            let photo_opt = payload
                                .account_photo_url
                                .as_deref()
                                .map(rl_store::prefs::sanitize_migrated_url)
                                .filter(|s| !rl_jvm::is_blank(s));
                            if let Some(ref url) = photo_opt {
                                self.ensure_artwork_priority(url);
                            }
                            self.account_profile = Some(GoogleAccountProfile {
                                name: payload.account_name.clone(),
                                email: (!rl_jvm::is_blank(&payload.account_email))
                                    .then(|| payload.account_email.clone()),
                                channel_handle: (!rl_jvm::is_blank(
                                    &payload.account_channel_handle,
                                ))
                                .then(|| payload.account_channel_handle.clone()),
                                photo_url: photo_opt,
                            });
                        }
                        self.sync_listen_together_identity_from_account();
                        self.account_signed_in = true;
                        self.show_more_content = true;
                        self.prefs.put_bool("moreContent", true);
                        let _ = self.prefs.flush();
                        let sender = rl_jvm::trim(&payload.sender_device_name);
                        self.status_toast = Some(if sender.is_empty() {
                            "Signed in from paired device!".into()
                        } else {
                            format!("Signed in via {sender}!")
                        });
                        if self.route == Route::GoogleLogin {
                            let _ = self.update(Message::NavigateBack);
                        }
                        self.runtime.send(RuntimeCmd::ApplySession {
                            cookie: payload.cookie,
                            visitor_data: payload.visitor_data,
                            data_sync_id: payload.data_sync_id,
                        });
                    }
                    Err(err) => {
                        self.status_toast = Some(err);
                    }
                }
            }
            RuntimeEvent::PairingSendFinished(outcome) => {
                self.link_device_busy = false;
                match outcome {
                    Ok(msg) => {
                        self.link_device_code_input.clear();
                        self.link_device_status = Some(msg.clone());
                        self.status_toast = Some(msg);
                    }
                    Err(err) => {
                        self.link_device_status = Some(err.clone());
                        self.status_toast = Some(err);
                    }
                }
            }
            RuntimeEvent::ConnectProfileSync {
                sender,
                payload_json,
            } => {
                if let Ok(packet) =
                    serde_json::from_str::<rl_connect::pairing::ProfileSyncPayload>(&payload_json)
                {
                    let _ = self.apply_profile_sync_payload(&packet);
                    if packet.request_reply && self.profile_synced_peers.insert(sender.clone()) {
                        let reply_payload = self.build_profile_sync_payload(false);
                        if let Ok(reply_json) = serde_json::to_string(&reply_payload) {
                            self.runtime.send(RuntimeCmd::SendConnectProfileSync {
                                target: Some(sender),
                                payload_json: reply_json,
                            });
                        }
                    }
                }
            }
            RuntimeEvent::ConnectVolumeSync { volume, muted } => {
                if !self.connect_standalone_mode {
                    self.apply_remote_connect_volume(volume, muted);
                }
            }
            RuntimeEvent::CastDevicesUpdated(devices) => {
                self.cast_devices = devices;
                self.cast_discovering = false;
            }
            RuntimeEvent::CastSessionUpdated(session_opt) => {
                if let Some(ref cs) = session_opt {
                    self.playback.is_playing = cs.is_playing;
                    self.playback.position_ms = cs.position_ms.max(0);
                    if cs.duration_ms > 0 {
                        self.playback.duration_ms = cs.duration_ms;
                    }
                    self.playback_loading = cs.is_buffering;
                    self.await_stream_start = false;
                }
                self.cast_active_session = session_opt;
            }
            RuntimeEvent::CastTrackFinished { track_id, .. } => {
                if self.cast_active_session.is_some()
                    && self.last_ended_handled_id.as_deref() != Some(track_id.as_str())
                {
                    self.last_ended_handled_id = Some(track_id);
                    self.advance_queue(1);
                }
            }
            RuntimeEvent::CastError(msg) => {
                self.status_toast = Some(msg);
            }
            RuntimeEvent::SavedLoginProfilesCleared(res) => match res {
                Ok(()) => {
                    self.status_toast = Some("Saved browser login profiles cleared".into());
                }
                Err(err) => {
                    self.status_toast = Some(err);
                }
            },
            RuntimeEvent::AndroidSeekTo(pos_ms) => {
                let target = pos_ms.max(0);
                self.smooth_pos_ms = target as f64;
                self.last_reported_pos_ms = target;
                self.playback.position_ms = target;
                self.runtime.player.seek_ms(target);
                if self.video_mode && self.mv_stream_url.is_some() {
                    self.mv_pending_seek_ms = Some(target);
                }
                self.persist_last_playback_if_live(true);
                self.broadcast_listen_playback("seek");
                self.runtime
                    .publish_os_now_playing(self.current_track.as_ref(), self.playback.is_playing);
            }
            RuntimeEvent::AndroidAudioFocus(focus) => match focus {
                rl_platform::android_os::AndroidAudioFocus::Loss
                | rl_platform::android_os::AndroidAudioFocus::BecomingNoisy => {
                    self.android_paused_by_transient_focus = false;
                    self.runtime.player.set_duck_gain(1.0);
                    if self.playback.is_playing {
                        self.play_bounce.trigger_pulse();
                        return Some(self.update(Message::TogglePlayPause));
                    }
                }
                rl_platform::android_os::AndroidAudioFocus::LossTransient => {
                    if self.playback.is_playing {
                        self.android_paused_by_transient_focus = true;
                        self.play_bounce.trigger_pulse();
                        return Some(self.update(Message::TogglePlayPause));
                    }
                }
                rl_platform::android_os::AndroidAudioFocus::LossTransientCanDuck => {
                    self.runtime.player.set_duck_gain(0.25);
                }
                rl_platform::android_os::AndroidAudioFocus::Gain => {
                    self.runtime.player.set_duck_gain(1.0);
                    if self.android_paused_by_transient_focus {
                        self.android_paused_by_transient_focus = false;
                        if !self.playback.is_playing {
                            self.play_bounce.trigger_pulse();
                            return Some(self.update(Message::TogglePlayPause));
                        }
                    }
                }
            },
            RuntimeEvent::AndroidTaskRemoved => {
                self.persist_last_playback_to_prefs(true);
                let _ = self.prefs.flush();
                let _ = self.library.save();
                self.playback_loading = false;
                self.await_stream_start = false;
                self.runtime.player.pause();
                self.runtime.player.stop();
                self.runtime.send(RuntimeCmd::StopConnect);
                if self.listen_active_room.is_some() {
                    self.runtime.send(RuntimeCmd::ListenLeaveRoom);
                }
                let cleared_discord = self.discord_settings.clone();
                self.runtime.send(RuntimeCmd::SyncDiscord {
                    enabled: false,
                    settings: Box::new(cleared_discord),
                    track: Box::new(None),
                    is_playing: false,
                    position_ms: 0,
                    duration_ms: 0,
                    speed: 1.0,
                });
                self.runtime.hide_win_pip();
                self.runtime.publish_os_now_playing(None, false);
            }
            RuntimeEvent::MacMenuAction(action) => {
                use rl_platform::macos_os::MacMenuAction;
                let nav = |this: &mut Self, route: Route| -> Option<Task<Message>> {
                    this.active_modal = None;
                    this.search_dropdown_open = false;
                    this.overlay = Overlay::None;
                    Some(this.update(Message::Navigate(route)))
                };
                match action {
                    MacMenuAction::OpenAbout => {
                        return nav(self, Route::Settings(SettingsSection::About));
                    }
                    MacMenuAction::CheckForUpdates => {
                        self.active_modal = None;
                        self.search_dropdown_open = false;
                        self.overlay = Overlay::None;
                        let t1 =
                            self.update(Message::Navigate(Route::Settings(SettingsSection::About)));
                        let t2 = self.update(Message::CheckUpdates);
                        return Some(Task::batch([t1, t2]));
                    }
                    MacMenuAction::OpenSettings => return nav(self, Route::SettingsMenu),
                    MacMenuAction::OpenProfile => return nav(self, Route::Profile),
                    MacMenuAction::SignInOrSwitchAccount => {
                        return nav(self, Route::GoogleLogin);
                    }
                    MacMenuAction::MusicRecap => return nav(self, Route::Recap),
                    MacMenuAction::RecognitionHistory => {
                        return nav(self, Route::RecognitionHistory);
                    }
                    MacMenuAction::Integrations => {
                        return nav(self, Route::ProfileIntegrations);
                    }
                    MacMenuAction::DiscordIntegration => {
                        return nav(self, Route::DiscordIntegration);
                    }
                    MacMenuAction::LastFmIntegration => {
                        return nav(self, Route::LastFmIntegration);
                    }
                    MacMenuAction::ListenTogether => return nav(self, Route::ListenTogether),
                    MacMenuAction::SettingsAppearance => {
                        return nav(self, Route::Settings(SettingsSection::Appearance));
                    }
                    MacMenuAction::SettingsPlayback => {
                        return nav(self, Route::Settings(SettingsSection::Playback));
                    }
                    MacMenuAction::SettingsStreamSources => {
                        return nav(self, Route::Settings(SettingsSection::StreamSources));
                    }
                    MacMenuAction::SettingsContent => {
                        return nav(self, Route::Settings(SettingsSection::Content));
                    }
                    MacMenuAction::SettingsLyrics => {
                        return nav(self, Route::Settings(SettingsSection::Lyrics));
                    }
                    MacMenuAction::SettingsPrivacy => {
                        return nav(self, Route::Settings(SettingsSection::Privacy));
                    }
                    MacMenuAction::SettingsStorage => {
                        return nav(self, Route::Settings(SettingsSection::Storage));
                    }
                    MacMenuAction::SettingsBackup => {
                        return nav(self, Route::Settings(SettingsSection::Backup));
                    }
                    MacMenuAction::Home => return nav(self, Route::Home),
                    MacMenuAction::Library => return nav(self, Route::LibraryRoot),
                    MacMenuAction::Search => return nav(self, Route::Search),
                    MacMenuAction::PlayPause => {
                        return self.handle_runtime_event(RuntimeEvent::MediaKeyReceived(
                            MediaCommand::PlayPause,
                        ));
                    }
                    MacMenuAction::NextTrack => {
                        return self.handle_runtime_event(RuntimeEvent::MediaKeyReceived(
                            MediaCommand::Next,
                        ));
                    }
                    MacMenuAction::PreviousTrack => {
                        return self.handle_runtime_event(RuntimeEvent::MediaKeyReceived(
                            MediaCommand::Previous,
                        ));
                    }
                    MacMenuAction::TogglePip => {
                        return Some(self.update(Message::TogglePipLyrics));
                    }
                }
            }
            RuntimeEvent::AndroidBackPressed => {
                if self.active_modal.is_some()
                    || self.search_dropdown_open
                    || self.recap_story_open
                    || self.mv_fullscreen
                    || (self.global_queue_open && self.overlay == Overlay::None)
                    || self.overlay != Overlay::None
                    || !self.back_stack.is_empty()
                {
                    return Some(self.update(Message::EscapePressed));
                }
                match self.route {
                    Route::Settings(_) => {
                        self.navigate_back_to_parent(Route::SettingsMenu);
                        return Some(Self::unfocus_inputs());
                    }
                    Route::SettingsMenu
                    | Route::ProfileIntegrations
                    | Route::DiscordIntegration
                    | Route::LastFmIntegration
                    | Route::RecognitionHistory
                    | Route::Recap
                    | Route::GoogleLogin => {
                        self.navigate_back_to_parent(Route::Profile);
                        return Some(Self::unfocus_inputs());
                    }
                    Route::ListenTogetherSettings => {
                        self.navigate_back_to_parent(Route::ListenTogether);
                        return Some(Self::unfocus_inputs());
                    }
                    Route::Library(_) | Route::LibraryCategory(_) | Route::PlaylistDetail(_) => {
                        self.navigate_back_to_parent(Route::LibraryRoot);
                        return Some(Self::unfocus_inputs());
                    }
                    _ => {}
                }
                if self.route != Route::Home {
                    self.switch_root_tab(Route::Home);
                    return Some(Self::unfocus_inputs());
                }
                rl_platform::android_os::move_task_to_back();
            }
            RuntimeEvent::QrCodeScanned(raw) => {
                if let Some(code) = rl_connect::pairing::normalize_pairing_code(&raw) {
                    self.link_device_code_input = code;
                    self.link_device_status = Some("QR scanned — approving device…".into());
                    return Some(self.update(Message::ApproveDevicePairing));
                } else {
                    self.link_device_status =
                        Some("Scanned QR is not a valid Record Labs pairing code.".into());
                }
            }
            RuntimeEvent::CarConnected(connected) => {
                self.car_connected = connected;
                if connected {
                    self.sync_car_bridge();
                    if self.car_auto_play
                        && !self.playback.is_playing
                        && self.current_track.is_some()
                    {
                        return Some(self.update(Message::TogglePlayPause));
                    }
                }
            }
            RuntimeEvent::CarSkipQueueIndex(idx) => {
                if idx < self.queue.len() {
                    let track = self.queue[idx].clone();
                    return Some(self.update(Message::PlayTrack(track)));
                }
            }
            RuntimeEvent::CarPlaySearch(query) => {
                let q = rl_jvm::trim(&query).to_string();
                if !q.is_empty() {
                    self.search_query = q;
                    self.trigger_search();
                }
            }
            RuntimeEvent::CarPlayMediaId(media_id) => {
                return self.handle_car_media_id(&media_id);
            }
        }
        None
    }

    fn trigger_search(&mut self) {
        self.search_dropdown_open = false;
        self.search_suggestions_loading = false;
        let q = rl_jvm::trim(&self.search_query).to_string();
        if self.route != Route::Search {
            self.navigate_to(Route::Search);
        }
        if rl_jvm::is_blank(&q) {
            return;
        }
        self.search_generation = self.search_generation.wrapping_add(1);
        self.search_active_query = q.clone();
        self.search_results = SearchResults::default();
        self.search_submitted = true;
        self.search_loading = true;
        self.search_debounce = None;
        if self.route == Route::Search {
            self.page_scroll_y = 0.0;
            self.bump_route_scroll_ids();
        }
        self.runtime.send(RuntimeCmd::Search {
            query: q,
            filter: self.search_filter.clone(),
            generation: self.search_generation,
        });
    }

    pub fn maybe_start_connect(&mut self) {
        let is_listen_guest = self.listen_active_room.is_some() && !self.listen_is_host;
        let has_cookie = self.prefs.google_session().is_some();
        if (!self.account_signed_in && !has_cookie) || is_listen_guest {
            self.runtime.send(RuntimeCmd::StopConnect);
            self.connect_remote_owner_id = None;
            self.clear_connect_remote_mirror();
            if self.connect_local_silenced {
                self.connect_local_silenced = false;
                let vol = if self.muted { 0.0 } else { self.desired_volume };
                self.playback.volume = vol;
                self.runtime.player.set_volume(vol);
            }
            return;
        }
        let email = self
            .account_profile
            .as_ref()
            .and_then(|p| p.email.clone())
            .filter(|s| !rl_jvm::is_blank(s))
            .unwrap_or_else(|| self.prefs.google_account_email());
        let channel_handle = self
            .account_profile
            .as_ref()
            .and_then(|p| p.channel_handle.clone())
            .filter(|s| !rl_jvm::is_blank(s))
            .unwrap_or_else(|| self.prefs.google_account_channel_handle());
        let data_sync_id = self
            .prefs
            .google_session()
            .map(|s| s.data_sync_id)
            .unwrap_or_default();
        self.runtime.send(RuntimeCmd::StartConnect {
            email,
            channel_handle,
            data_sync_id,
            signed_in: self.account_signed_in || has_cookie,
        });
        self.runtime.send(RuntimeCmd::SetConnectStandaloneMode(
            self.connect_standalone_mode,
        ));
    }

    fn send_recap_sync_to_peer(&mut self, peer_id: &str, request_reply: bool) {
        let chunks = build_recap_sync_chunks(self.library.snapshot(), 50, request_reply);
        for payload_json in chunks {
            self.runtime.send(RuntimeCmd::SendConnectRecapSync {
                target: Some(peer_id.to_string()),
                payload_json,
            });
        }
    }

    fn sync_recap_with_all_peers(&mut self, request_reply: bool, min_cooldown_secs: Option<u64>) {
        if self.connect_devices.is_empty() {
            return;
        }
        let now = Instant::now();
        let peer_ids: Vec<String> = self
            .connect_devices
            .iter()
            .filter(|d| {
                min_cooldown_secs.is_none_or(|secs| {
                    self.recap_peer_last_sync
                        .get(&d.id)
                        .is_none_or(|t| t.elapsed() >= Duration::from_secs(secs))
                })
            })
            .map(|d| d.id.clone())
            .collect();
        if peer_ids.is_empty() {
            return;
        }
        let chunks = build_recap_sync_chunks(self.library.snapshot(), 50, request_reply);
        for peer_id in peer_ids {
            self.recap_peer_last_sync.insert(peer_id.clone(), now);
            for payload_json in &chunks {
                self.runtime.send(RuntimeCmd::SendConnectRecapSync {
                    target: Some(peer_id.clone()),
                    payload_json: payload_json.clone(),
                });
            }
        }
    }

    fn maybe_broadcast_connect_volume(&mut self, force: bool) {
        if self.connect_standalone_mode {
            self.connect_volume_dirty = false;
            return;
        }
        let throttle_ok = force
            || self
                .connect_volume_last_sent_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(60));
        if throttle_ok {
            self.connect_volume_dirty = false;
            self.connect_volume_last_sent_at = Some(Instant::now());
            self.runtime.send(RuntimeCmd::SendConnectVolume {
                volume: if self.muted { 0.0 } else { self.desired_volume },
                muted: self.muted,
            });
        } else {
            self.connect_volume_dirty = true;
        }
    }

    fn apply_remote_connect_volume(&mut self, volume: f32, muted: bool) {
        let clamped = volume.clamp(0.0, 1.0);
        let is_muted = muted || clamped <= 0.001;
        self.connect_volume_dirty = false;
        self.muted = is_muted;
        self.desired_volume = if is_muted { 0.0 } else { clamped };
        if !is_muted && clamped > 0.01 {
            self.pre_mute_volume = clamped;
        }
        self.playback.volume = if is_muted { 0.0 } else { self.desired_volume };
        if !self.connect_local_silenced && self.connect_remote_owner_id.is_none() {
            self.runtime.player.set_volume(self.playback.volume);
            let snap = self.build_connect_playback_state();
            self.runtime
                .send(RuntimeCmd::UpdateConnectPlayback(Box::new(snap)));
        }
        if self.remember_volume && !is_muted {
            self.prefs.put_float("playerVolume", self.desired_volume);
            let _ = self.prefs.flush();
        }
    }

    pub fn build_connect_playback_state(&self) -> ConnectPlaybackState {
        let vol = if self.muted { 0.0 } else { self.desired_volume };
        ConnectPlaybackState {
            owner_id: self.runtime.lan_connect.local_device_id().to_string(),
            track: self.current_track.clone(),
            position_ms: self.effective_position_ms(),
            duration_ms: self.effective_duration_ms(),
            is_playing: self.playback.is_playing,
            sent_at_ms: now_ms(),
            queue: self.queue.iter().take(100).cloned().collect(),
            queue_index: self.queue_index as i32,
            is_ready: self.playback.is_ready && self.current_track.is_some(),
            volume_milli: Some((vol.clamp(0.0, 1.0) * 1000.0).round() as u16),
            muted: Some(self.muted),
        }
    }

    fn dedup_connect_queue(queue: Vec<Track>) -> Vec<Track> {
        let mut seen_ids = HashSet::new();
        queue
            .into_iter()
            .filter(|t| seen_ids.insert(t.id.clone()))
            .collect()
    }

    fn handle_connect_remote_state(&mut self, remote: ConnectPlaybackState) {
        if self.connect_standalone_mode {
            return;
        }
        if remote.track.is_none() && self.connect_remote_owner_id.is_none() {
            self.clear_connect_remote_mirror();
            self.connect_local_silenced = false;
            let vol = if self.muted { 0.0 } else { self.desired_volume };
            self.playback.volume = vol;
            self.runtime.player.set_volume(vol);
            if self.playback.is_playing {
                self.playback_loading = false;
                self.runtime.player.pause();
                self.status_toast = Some("Lost the connection to the playing device".into());
            }
            return;
        }
        self.restored_resume_position_ms = None;
        self.connect_local_silenced = true;
        self.runtime.player.set_volume(0.0);
        if let Some(vm) = remote.volume_milli
            && self
                .connect_last_local_volume_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(1_500))
        {
            let target_vol = (f32::from(vm.min(1000))) / 1000.0;
            let target_muted = remote.muted.unwrap_or(vm == 0);
            if (target_vol - self.desired_volume).abs() > 0.005 || target_muted != self.muted {
                self.apply_remote_connect_volume(target_vol, target_muted);
            }
        }
        let Some(remote_track) = remote.track else {
            return;
        };
        let target = (remote.position_ms - if remote.is_playing { 250 } else { 0 }).max(0);
        let remote_dur = remote.duration_ms.max(remote_track.duration_ms).max(0);
        self.connect_remote_is_playing = remote.is_playing;
        self.connect_remote_pos_ms = target;
        self.connect_remote_pos_at = Some(Instant::now());
        self.connect_remote_duration_ms = remote_dur;
        if !remote.queue.is_empty() {
            let deduped = Self::dedup_connect_queue(remote.queue);
            if !deduped.is_empty() {
                let q_idx = (remote.queue_index.max(0) as usize).min(deduped.len() - 1);
                self.queue = deduped;
                self.queue_index = q_idx;
                self.manual_queue_tail_index = Some(q_idx);
                self.ensure_queue_artworks();
            }
        }
        let track_differs =
            self.current_track.as_ref().map(|t| t.id.as_str()) != Some(remote_track.id.as_str());
        let restored_idle_needs_load = !track_differs
            && self.playback.status == PlaybackStatus::Idle
            && !self.playback_loading
            && !self.await_stream_start
            && !self.playback.is_ready;
        if track_differs || restored_idle_needs_load {
            self.connect_applying_sync = true;
            self.connect_pending_seek_ms = Some(target);
            self.connect_was_ready = false;
            let idx = self
                .queue
                .iter()
                .position(|t| t.id == remote_track.id)
                .unwrap_or(0);
            if self.queue.is_empty() {
                self.start_playback_queue_internal(vec![remote_track.clone()], 0);
            } else {
                let q = self.queue.clone();
                self.start_playback_queue_internal(q, idx);
            }
            self.runtime.player.set_volume(0.0);
            if !remote.is_playing {
                self.runtime.player.pause();
            }
            self.playback.is_playing = remote.is_playing;
            self.playback.position_ms = target;
            if remote_dur > 0 {
                self.playback.duration_ms = remote_dur;
                if let Some(cur) = self.current_track.as_mut()
                    && cur.duration_ms != remote_dur
                {
                    cur.duration_ms = remote_dur;
                }
            }
            self.smooth_pos_ms = target as f64;
            self.last_reported_pos_ms = target;
            self.connect_applying_sync = false;
            return;
        }

        let mirror_ready = self.playback.is_ready && !self.playback_loading;
        let drift = self.playback.position_ms - target;
        if mirror_ready && !(-350..=150).contains(&drift) {
            self.runtime.player.seek_ms(target);
            self.smooth_pos_ms = target as f64;
        }
        if mirror_ready && remote.is_playing && !self.playback.is_playing {
            self.runtime.player.play();
        }
        if !remote.is_playing && (self.playback.is_playing || mirror_ready) {
            self.runtime.player.pause();
        }
        if remote_dur > 0 {
            self.playback.duration_ms = self.playback.duration_ms.max(remote_dur);
            if let Some(cur) = self.current_track.as_mut()
                && cur.duration_ms != remote_dur
            {
                cur.duration_ms = remote_dur;
            }
        }
        self.playback.is_playing = remote.is_playing;
        self.playback.position_ms = target;
        self.smooth_pos_ms = target as f64;
        self.last_reported_pos_ms = target;
        if mirror_ready {
            self.runtime.send(RuntimeCmd::ConnectNotifyPlayerReady);
            self.runtime.send(RuntimeCmd::SendConnectTrackReady {
                owner_id: remote.owner_id,
                track_id: remote_track.id,
            });
        }
    }

    fn handle_connect_command(
        &mut self,
        command: &str,
        position_ms: Option<i64>,
        track: Option<Track>,
    ) {
        if self.connect_standalone_mode {
            return;
        }
        self.connect_applying_sync = true;
        match command {
            "take_ownership" => {
                self.connect_local_silenced = false;
                let vol = if self.muted { 0.0 } else { self.desired_volume };
                self.playback.volume = vol;
                self.runtime.player.set_volume(vol);
            }
            "toggle" => {
                let _ = self.update(Message::TogglePlayPause);
            }
            "play" => {
                if !self.playback.is_playing {
                    let _ = self.update(Message::TogglePlayPause);
                }
            }
            "pause" => {
                self.playback_loading = false;
                self.await_stream_start = false;
                self.runtime.player.pause();
            }
            "next" => self.advance_queue(1),
            "previous" => {
                let _ = self.update(Message::PreviousTrack);
            }
            "seek" => {
                if let Some(pos) = position_ms {
                    let clamped = pos.max(0);
                    self.smooth_pos_ms = clamped as f64;
                    self.runtime.player.seek_ms(clamped);
                    if self.video_mode && self.mv_stream_url.is_some() {
                        self.mv_pending_seek_ms = Some(clamped);
                    }
                }
            }
            "play_track" => {
                if let Some(trk) = track {
                    self.connect_local_silenced = false;
                    let vol = if self.muted { 0.0 } else { self.desired_volume };
                    self.playback.volume = vol;
                    self.runtime.player.set_volume(vol);
                    self.manual_queue_tail_index = None;
                    self.start_playback_queue_internal(vec![trk], 0);
                }
            }
            "queue_next" => {
                if let Some(trk) = track {
                    self.enqueue_track_kmp(trk, true);
                }
            }
            "play_queue_index" => {
                if let Some(idx) = position_ms.and_then(|v| usize::try_from(v).ok()) {
                    self.play_existing_queue_index(idx);
                }
            }
            "queue_move" => {
                if let (Some(trk), Some(to_idx)) =
                    (track, position_ms.and_then(|v| usize::try_from(v).ok()))
                    && let Some(from_idx) = self.queue.iter().position(|q| q.id == trk.id)
                    && from_idx > self.queue_index
                    && to_idx > self.queue_index
                    && to_idx < self.queue.len()
                    && from_idx != to_idx
                {
                    let item = self.queue.remove(from_idx);
                    self.queue.insert(to_idx, item);
                    self.clear_prefetched_next();
                }
            }
            _ => {}
        }
        self.connect_applying_sync = false;
    }

    fn handle_connect_local_ownership(
        &mut self,
        handed_track_id: Option<String>,
        handed_position_ms: Option<i64>,
    ) {
        self.connect_remote_owner_id = None;
        self.clear_connect_remote_mirror();
        self.connect_local_silenced = false;
        let vol = if self.muted { 0.0 } else { self.desired_volume };
        self.playback.volume = vol;
        self.runtime.player.set_volume(vol);
        if let (Some(handed_pos), Some(cur)) = (handed_position_ms, self.current_track.as_ref())
            && handed_track_id.as_deref() == Some(cur.id.as_str())
            && self.playback.is_ready
        {
            let target = handed_pos.max(0);
            if (target - self.playback.position_ms).abs() > 60 {
                self.runtime.player.seek_ms(target);
                self.smooth_pos_ms = target as f64;
            }
        }
        if !self.playback.is_ready && !self.queue.is_empty() {
            let resume_at = handed_position_ms
                .unwrap_or_else(|| self.effective_position_ms())
                .max(0);
            self.connect_applying_sync = true;
            self.connect_pending_seek_ms = Some(resume_at);
            self.connect_was_ready = false;
            let q = self.queue.clone();
            self.start_playback_queue_internal(q, self.queue_index);
            self.connect_applying_sync = false;
        } else if !self.playback.is_playing {
            self.runtime.player.play();
        }
    }

    fn handle_connect_takeover_prepare(&mut self, handed: ConnectPlaybackState) {
        if self.connect_standalone_mode {
            return;
        }
        let Some(handed_track) = handed.track else {
            return;
        };
        self.connect_applying_sync = true;
        self.connect_local_silenced = true;
        self.runtime.player.set_volume(0.0);
        let deduped = Self::dedup_connect_queue(handed.queue);
        let (q, idx) = if deduped.is_empty() {
            (vec![handed_track], 0)
        } else {
            let i = (handed.queue_index.max(0) as usize).min(deduped.len() - 1);
            (deduped, i)
        };
        self.manual_queue_tail_index = Some(idx);
        self.connect_pending_seek_ms = Some(handed.position_ms.max(0));
        self.connect_was_ready = false;
        self.start_playback_queue_internal(q, idx);
        self.runtime.player.set_volume(0.0);
        if !handed.is_playing {
            self.runtime.player.pause();
        }
        self.connect_applying_sync = false;
    }

    pub fn start_playback_queue(&mut self, tracks: Vec<Track>, start_index: usize) {
        if !self.connect_standalone_mode
            && self.connect_remote_owner_id.is_some()
            && !self.connect_applying_sync
        {
            if let Some(chosen) = tracks.get(start_index).or_else(|| tracks.first()).cloned() {
                self.runtime
                    .send(RuntimeCmd::SendConnectPlayTrack(Box::new(chosen)));
            }
            return;
        }
        self.manual_queue_tail_index = None;
        if !self.connect_applying_sync {
            if self.connect_local_silenced {
                self.connect_local_silenced = false;
                let vol = if self.muted { 0.0 } else { self.desired_volume };
                self.playback.volume = vol;
                self.runtime.player.set_volume(vol);
            }
            if !self.connect_standalone_mode {
                self.runtime.send(RuntimeCmd::ConnectClaimLocalPlay);
            }
        }
        self.start_playback_queue_internal(tracks, start_index);
    }

    pub fn play_existing_queue_index(&mut self, start_index: usize) {
        if start_index >= self.queue.len() {
            return;
        }
        if let Some(tail) = self.manual_queue_tail_index
            && start_index >= tail
        {
            self.manual_queue_tail_index = None;
        }
        let tracks = self.queue.clone();
        self.start_playback_queue_internal(tracks, start_index);
    }

    fn radio_excluded_ids(&self, seed_id: &str) -> Vec<String> {
        let mut out: Vec<String> = self.queue.iter().map(|t| t.id.clone()).collect();
        if let Some(prev) = self.last_radio_by_seed.get(seed_id) {
            out.extend(prev.iter().cloned());
        }
        out
    }

    fn radio_recent_suggestions(&self) -> Vec<String> {
        self.recent_radio_suggestions.iter().cloned().collect()
    }

    fn swap_drag_neighbor(&mut self, old_idx: usize, new_idx: usize) {
        let row_pitch: f32 = if !self.queue_drag_on_right && self.is_compact_layout() {
            60.0
        } else {
            72.0
        };
        self.queue.swap(old_idx, new_idx);
        if let Some(tail) = self.manual_queue_tail_index {
            if tail == old_idx {
                self.manual_queue_tail_index = Some(new_idx);
            } else if tail == new_idx {
                self.manual_queue_tail_index = Some(old_idx);
            }
        }
        if let Some(key) = queue_row_key_at(&self.queue, old_idx) {
            let prev = self
                .queue_row_offsets
                .get(&key)
                .map(|s| s.offset_y)
                .unwrap_or(0.0);
            let delta_rows = (new_idx as isize - old_idx as isize) as f32;
            let from_y = prev + delta_rows * row_pitch;
            self.queue_row_offsets.insert(
                key,
                QueueRowSlide {
                    offset_y: from_y,
                    from_y,
                    elapsed_s: 0.0,
                },
            );
        }
    }

    fn step_queue_drag_swaps(&mut self) {
        let Some(mut drag) = self.queue_drag else {
            return;
        };
        let is_portrait_q = !self.queue_drag_on_right && self.is_compact_layout();
        let row_pitch: f32 = if is_portrait_q { 60.0 } else { 72.0 };
        let base_y: f32 = if is_portrait_q {
            self.portrait_queue_upnext_base_y()
        } else {
            0.0
        };
        let cur_scroll_y = if self.queue_drag_on_right {
            self.browse_queue_scroll_y
        } else if is_portrait_q {
            self.portrait_queue_scroll_y
        } else {
            self.player_queue_scroll_y
        };
        let content_middle_y = drag.ghost_top + row_pitch * 0.48 + cur_scroll_y;
        let q_idx = self.queue_index;
        let row_y = |idx: usize| -> f32 {
            if is_portrait_q {
                base_y + (idx.saturating_sub(q_idx + 1) as f32) * row_pitch
            } else {
                (idx as f32) * row_pitch
            }
        };
        let mut swapped = false;
        while drag.idx + 1 < self.queue.len() && content_middle_y >= row_y(drag.idx + 1) + 2.0 {
            let next_idx = drag.idx + 1;
            self.swap_drag_neighbor(drag.idx, next_idx);
            drag.idx = next_idx;
            swapped = true;
        }
        while drag.idx > self.queue_index + 1 && content_middle_y <= row_y(drag.idx) - 6.0 {
            let prev_idx = drag.idx - 1;
            self.swap_drag_neighbor(drag.idx, prev_idx);
            drag.idx = prev_idx;
            swapped = true;
        }
        if swapped {
            self.clear_prefetched_next();
        }
        self.queue_drag = Some(drag);
    }

    fn enqueue_track_kmp(&mut self, track: Track, play_next: bool) {
        if self.queue.is_empty() {
            self.start_playback_queue(vec![track], 0);
            return;
        }
        if self
            .queue
            .get(self.queue_index)
            .is_some_and(|cur| cur.id == track.id)
        {
            return;
        }
        // Remove existing duplicate outside current active index so re-queuing moves cleanly.
        let mut i = 0;
        while i < self.queue.len() {
            if i != self.queue_index && self.queue[i].id == track.id {
                self.queue.remove(i);
                if i < self.queue_index {
                    self.queue_index = self.queue_index.saturating_sub(1);
                }
                if let Some(tail) = self.manual_queue_tail_index
                    && i <= tail
                {
                    let next_tail = tail.saturating_sub(1);
                    self.manual_queue_tail_index = if next_tail > self.queue_index {
                        Some(next_tail)
                    } else {
                        None
                    };
                }
            } else {
                i += 1;
            }
        }

        if play_next {
            let pending = self
                .manual_queue_tail_index
                .map_or(0, |tail| tail.saturating_sub(self.queue_index));
            let insert_pos = (self.queue_index + 1 + pending).min(self.queue.len());
            if let Some(ref url) = track.artwork_url {
                self.ensure_artwork_priority(url);
            }
            self.queue.insert(insert_pos, track);
            self.manual_queue_tail_index = Some(insert_pos);
        } else {
            if let Some(ref url) = track.artwork_url {
                self.ensure_artwork_priority(url);
            }
            self.queue.push(track);
        }
        self.clear_prefetched_next();
    }

    fn maybe_prefill_radio(&mut self) {
        if !self.auto_load_more || self.radio_prefill_in_flight || self.queue.len() <= 1 {
            return;
        }
        let remaining = self.queue.len().saturating_sub(self.queue_index + 1);
        if remaining >= 24 {
            return;
        }
        let Some(seed) = self.queue.last().cloned() else {
            return;
        };
        if rl_jvm::is_blank(&seed.id) || seed.local_path.is_some() {
            return;
        }
        let excluded = self.radio_excluded_ids(&seed.id);
        let recent = self.radio_recent_suggestions();
        self.radio_prefill_in_flight = true;
        self.runtime.send(RuntimeCmd::StartRadio {
            track: Box::new(seed),
            append_mode: true,
            excluded_ids: excluded,
            recent_suggestions: recent,
        });
    }

    fn maybe_prefill_radio_near_bottom(&mut self) {
        if !self.auto_load_more
            || self.radio_prefill_in_flight
            || self.queue.is_empty()
            || self
                .last_scroll_prefill_at
                .is_some_and(|t| t.elapsed() < Duration::from_millis(2_500))
        {
            return;
        }
        let Some(seed) = self.queue.last().cloned() else {
            return;
        };
        if rl_jvm::is_blank(&seed.id) || seed.local_path.is_some() {
            return;
        }
        let excluded = self.radio_excluded_ids(&seed.id);
        let recent = self.radio_recent_suggestions();
        self.radio_prefill_in_flight = true;
        self.last_scroll_prefill_at = Some(Instant::now());
        self.runtime.send(RuntimeCmd::StartRadio {
            track: Box::new(seed),
            append_mode: true,
            excluded_ids: excluded,
            recent_suggestions: recent,
        });
    }

    fn execute_track_version_switch(&mut self, to_video: bool) {
        if self.video_mode == to_video {
            return;
        }
        let Some(cp) = self.active_counterpart.clone() else {
            return;
        };
        if self.status_toast.as_deref() == Some("Matching the position…") {
            self.status_toast = None;
        }
        let cur_pos = self.effective_position_ms();
        let mapped_pos = if to_video == self.counterpart_is_song_to_video {
            if cp.segments.is_empty() {
                cur_pos
            } else {
                cp.map_position(cur_pos)
            }
        } else if cp.segments.is_empty() {
            cur_pos
        } else {
            cp.reversed(Track::default()).map_position(cur_pos)
        };
        let was_playing = self.playback.is_playing;
        self.mv_was_playing_before_switch = Some(was_playing);
        self.pending_version_switch = None;
        let new_track = cp.track.clone();
        self.begin_artwork_track_crossfade(&new_track.id);
        if let Some(old_track) = self.current_track.clone() {
            let swapped_cp = if cp.segments.is_empty() {
                TrackCounterpart {
                    track: old_track,
                    segments: Vec::new(),
                }
            } else {
                cp.reversed(old_track)
            };
            self.active_counterpart = Some(swapped_cp);
            self.counterpart_is_song_to_video = !self.counterpart_is_song_to_video;
        }
        let prev_mv = if !to_video && self.video_mode {
            self.mv_frame.clone().or_else(|| self.mv_prev_frame.clone())
        } else {
            None
        };
        self.video_mode = to_video;
        self.mv_fullscreen &= to_video;
        if !self.mv_fullscreen {
            self.mv_fullscreen_anim = 0.0;
            self.mv_fullscreen_origin = None;
            self.mv_fullscreen_opened_window = false;
        }
        self.held_mv_frame = prev_mv;
        self.mv_frame = None;
        self.mv_prev_frame = None;
        self.held_mv_frame = None;
        self.mv_stream_url = None;
        self.mv_user_agent = None;
        self.mv_natural_dims = (1280, 720);
        self.mv_pending_seek_ms = None;
        self.mv_pending_start_ms = Some(mapped_pos.max(0));
        self.artwork_reveal = 0.0;
        self.animated_switching_off = false;
        self.held_animated_frame = None;
        self.runtime.stop_animated_decoder();
        self.animated_cover_handle = None;
        self.animated_cover_portrait_handle = None;
        self.animated_stream_url = None;
        self.animated_fetch_dispatched_id = None;
        self.last_animated_restart_at = None;
        self.last_track_switch_at = Some(Instant::now());
        if let Some(slot) = self.queue.get_mut(self.queue_index) {
            *slot = new_track.clone();
        }
        self.current_track = Some(new_track.clone());
        if let Some(ref url) = new_track.artwork_url {
            self.ensure_high_res_artwork(url);
        }
        self.runtime.stop_mv_decoder();
        if !to_video {
            rl_platform::trim_process_working_set();
            self.last_ws_trim_at = Instant::now();
            self.last_mem_trim_at = Instant::now();
        }
        self.runtime.player.stop();
        let generation = self.runtime.bump_play_generation();
        self.playback_loading = true;
        self.await_stream_start = true;
        self.playback.position_ms = mapped_pos.max(0);
        self.smooth_pos_ms = mapped_pos.max(0) as f64;
        self.runtime.send(RuntimeCmd::ResolveAndPlay {
            track: Box::new(new_track.clone()),
            generation,
            low_quality: self.low_quality,
            enabled_sources: self.enabled_stream_sources(),
            start_position_ms: mapped_pos.max(0),
        });
        if to_video {
            self.runtime.send(RuntimeCmd::ResolveMusicVideo {
                track_id: new_track.id,
                preferred_height: self.mv_selected_height,
                generation: Some(generation),
            });
        } else if self.animated_artwork {
            self.animated_fetch_dispatched_id = Some(new_track.id.clone());
            self.runtime.send(RuntimeCmd::FetchAnimatedArtwork {
                track: Box::new(new_track),
                generation: Some(generation),
            });
        }
    }

    fn start_playback_queue_internal(&mut self, tracks: Vec<Track>, start_index: usize) {
        if tracks.is_empty() {
            return;
        }
        let single_track_start = tracks.len() == 1;
        let idx = start_index.min(tracks.len() - 1);
        let track = tracks[idx].clone();
        self.begin_artwork_track_crossfade(&track.id);
        self.radio_prefill_in_flight = false;
        self.runtime.player.stop();
        self.last_auto_advance_count = self.runtime.playback_snapshot().auto_advance_count;
        let generation = self.runtime.bump_play_generation();
        self.queue = tracks;
        self.queue_index = idx;
        self.queue_row_offsets.clear();
        self.queue_drag = None;
        self.pending_browse_queue_pin = true;
        self.pending_player_queue_pin = true;
        self.pending_portrait_queue_pin = true;
        self.browse_queue_pin_attempts = 1;
        self.player_queue_pin_attempts = 1;
        self.portrait_queue_pin_attempts = 4;
        self.portrait_queue_scroll_y = self.portrait_queue_history_offset_y();
        self.current_track = Some(track.clone());
        self.current_source_label = "Resolving stream…".into();
        self.playback_loading = true;
        self.await_stream_start = true;
        self.clear_prefetched_next();
        self.scrub_override = None;
        self.playback.is_playing = false;
        self.playback.is_ready = false;
        self.playback.position_ms = 0;
        self.playback.duration_ms = 0;
        self.playback.status = PlaybackStatus::Buffering;
        self.last_ended_handled_id = None;
        self.last_recorded_play_track = None;
        self.play_accum_ms = 0;

        self.runtime.stop_animated_decoder();
        self.runtime.stop_mv_decoder();
        self.animated_cover_handle = None;
        self.animated_cover_portrait_handle = None;
        self.animated_stream_url = None;
        self.animated_fetch_dispatched_id = None;
        self.held_animated_frame = None;
        self.animated_switching_off = false;
        self.last_animated_restart_at = None;
        self.last_track_switch_at = Some(Instant::now());
        self.active_counterpart = None;
        self.counterpart_is_song_to_video = !track.has_music_video();
        self.video_mode = track.has_music_video();
        self.lyrics_source_track = Some(track.clone());
        self.mv_frame = None;
        self.mv_prev_frame = None;
        self.held_mv_frame = None;
        self.mv_stream_url = None;
        self.mv_user_agent = None;
        self.mv_natural_dims = (1280, 720);
        self.mv_pending_start_ms = None;
        self.mv_pending_seek_ms = None;
        self.mv_was_playing_before_switch = None;
        self.pending_version_switch = None;
        #[cfg(target_os = "ios")]
        if self.mv_fullscreen {
            rl_platform::ios_os::set_landscape_fullscreen(false);
        }
        self.counterpart_aligning = false;
        self.mv_fullscreen = false;
        self.mv_fullscreen_anim = 0.0;
        self.mv_fullscreen_origin = None;
        self.mv_fullscreen_opened_window = false;
        self.mv_captions.clear();
        self.mv_heights.clear();

        self.library
            .add_to_history(track.clone(), self.pause_listen_history);
        self.restored_resume_position_ms = None;
        self.prefs.save_last_playback(track.clone(), 0);
        let _ = self.prefs.flush();
        self.last_persisted_playback_key = Some((track.id.clone(), 0));
        self.last_playback_persist_at = Instant::now();

        self.smooth_pos_ms = 0.0;
        self.last_reported_pos_ms = 0;
        self.lyrics_motion = LyricsMotionState::default();
        self.lyrics_manual_offset = 0.0;
        self.pip_manual_browse = false;
        self.pip_manual_offset = 0.0;
        self.pip_manual_last_scroll = None;

        if let Some(ref url) = track.artwork_url {
            if let Some(cached) = self.artwork_cache.get(url) {
                let target = cached.palette;
                let accent = cached.accent_color;
                self.set_ambient_target(target, accent);
            }
            if let Some((rw, rh, rgba_arc)) = self.lookup_artwork_rgba(url) {
                self.refresh_current_blur_from_rgba(url, &rgba_arc, rw, rh);
            }
            self.ensure_high_res_artwork(url);
        } else {
            self.set_ambient_target(neutral_ambient_palette(), Color::WHITE);
        }

        self.ensure_queue_artworks();

        self.fetch_lyrics_for(&track);
        self.runtime.send(RuntimeCmd::ResolveTrackCounterpart {
            track: Box::new(track.clone()),
            generation: Some(generation),
        });
        if self.video_mode {
            self.runtime.send(RuntimeCmd::ResolveMusicVideo {
                track_id: track.id.clone(),
                preferred_height: self.mv_selected_height,
                generation: Some(generation),
            });
        } else if self.animated_artwork {
            self.animated_fetch_dispatched_id = Some(track.id.clone());
            self.runtime.send(RuntimeCmd::FetchAnimatedArtwork {
                track: Box::new(track.clone()),
                generation: Some(generation),
            });
        }
        if single_track_start && self.autoplay {
            let excluded = self.radio_excluded_ids(&track.id);
            let recent = self.radio_recent_suggestions();
            self.radio_prefill_in_flight = true;
            self.runtime.send(RuntimeCmd::StartRadio {
                track: Box::new(track.clone()),
                append_mode: false,
                excluded_ids: excluded,
                recent_suggestions: recent,
            });
        } else if !single_track_start && self.auto_load_more {
            self.maybe_prefill_radio();
        }
        if self.cast_active_session.is_some() {
            if let Some(ref mut cs) = self.cast_active_session {
                cs.track_id = Some(track.id.clone());
                cs.position_ms = 0;
                cs.duration_ms = track.duration_ms.max(0);
                cs.is_buffering = true;
                cs.is_playing = true;
            }
            self.runtime.send(RuntimeCmd::CastResolveAndPlay {
                track: Box::new(track),
                generation,
                low_quality: self.low_quality,
                enabled_sources: self.enabled_stream_sources(),
                start_position_ms: 0,
            });
        } else {
            self.runtime.send(RuntimeCmd::ResolveAndPlay {
                track: Box::new(track),
                generation,
                low_quality: self.low_quality,
                enabled_sources: self.enabled_stream_sources(),
                start_position_ms: 0,
            });
        }
        self.broadcast_listen_playback("play");
    }

    fn disconnect_cast_and_optionally_resume(&mut self) {
        let resume_ms = self.effective_position_ms().max(0);
        let was_playing = self
            .cast_active_session
            .as_ref()
            .is_some_and(|s| s.is_playing)
            || self.playback.is_playing;
        let dev_name = self
            .cast_active_session
            .as_ref()
            .map(|s| s.device_name.clone());
        self.cast_active_session = None;
        self.runtime.send(RuntimeCmd::CastDisconnect);
        if was_playing && let Some(track) = self.current_track.clone() {
            let generation = self.runtime.bump_play_generation();
            self.playback_loading = true;
            self.await_stream_start = true;
            self.playback.position_ms = resume_ms;
            self.smooth_pos_ms = resume_ms as f64;
            self.runtime.send(RuntimeCmd::ResolveAndPlay {
                track: Box::new(track),
                generation,
                low_quality: self.low_quality,
                enabled_sources: self.enabled_stream_sources(),
                start_position_ms: resume_ms,
            });
        }
        self.status_toast = Some(match dev_name {
            Some(name) => format!("Disconnected from {name}"),
            None => "Cast disconnected".into(),
        });
    }

    pub(crate) fn recap_story_slide_tracks(summary: &rl_store::recap::RecapSummary) -> Vec<Track> {
        let mut pool: Vec<Track> = Vec::new();
        let mut seen_pool: HashSet<String> = HashSet::new();
        let mut push_pool = |track: &Track| {
            if !track.id.is_empty() && seen_pool.insert(track.id.clone()) {
                pool.push(track.clone());
            }
        };
        for st in &summary.top_tracks {
            push_pool(&st.track);
        }
        if let Some(ref bt) = summary.binge_track {
            push_pool(&bt.track);
        }
        for b in &summary.monthly_buckets {
            if let Some(ref tr) = b.top_track {
                push_pool(tr);
            }
        }
        if pool.is_empty() {
            return Vec::new();
        }

        let top = &summary.top_tracks;
        let peak_month_track = summary
            .monthly_buckets
            .iter()
            .filter(|b| b.top_track.is_some())
            .max_by_key(|b| b.play_time_ms)
            .and_then(|b| b.top_track.clone());

        let mut used: HashSet<String> = HashSet::new();
        let mut last_id: Option<String> = None;
        let mut last_artist: Option<String> = None;
        let mut out: Vec<Track> = Vec::with_capacity(13);

        let artist_norm = |s: &str| s.trim().to_lowercase();
        let is_same_artist = |a: &str, b: Option<&str>| {
            let na = artist_norm(a);
            !na.is_empty() && b.is_some_and(|prev| prev == na)
        };

        for slide in 0..super::views_recap::RECAP_STORY_SLIDE_COUNT {
            let mut chosen: Option<Track> = None;

            // Semantic target per slide (prefer tracks not yet used across earlier slides)
            let semantic_candidate: Option<Track> = match slide {
                // 01 Cover: energetic #2 opener without spoiling #1 anthem
                0 => top
                    .get(1)
                    .or_else(|| top.first())
                    .map(|st| st.track.clone()),
                // 02 Listening Time: deep favorite (#3 or next unused)
                1 => top.get(2).map(|st| st.track.clone()),
                // 03 Top Songs: #1 track anthem reveal
                2 => top.first().map(|st| st.track.clone()),
                // 04 Top Artists: first unused track from #1 artist
                3 => summary.top_artists.first().and_then(|a| {
                    let needle = a.name.to_lowercase();
                    pool.iter()
                        .find(|tr| {
                            !used.contains(&tr.id) && tr.artist.to_lowercase().contains(&needle)
                        })
                        .cloned()
                }),
                // 05 Top Albums: first unused track from #1 album (or album artist)
                4 => summary.top_albums.first().and_then(|alb| {
                    let alb_low = alb.title.to_lowercase();
                    let art_low = alb.artist.to_lowercase();
                    pool.iter()
                        .find(|tr| {
                            !used.contains(&tr.id)
                                && !tr.album.is_empty()
                                && tr.album.to_lowercase() == alb_low
                        })
                        .or_else(|| {
                            pool.iter().find(|tr| {
                                !used.contains(&tr.id)
                                    && !art_low.is_empty()
                                    && tr.artist.to_lowercase().contains(&art_low)
                            })
                        })
                        .cloned()
                }),
                // 10 Listening Trends: peak month's top track or binge track
                9 => peak_month_track
                    .as_ref()
                    .filter(|tr| !used.contains(&tr.id))
                    .cloned()
                    .or_else(|| {
                        summary
                            .binge_track
                            .as_ref()
                            .filter(|b| !used.contains(&b.track.id))
                            .map(|b| b.track.clone())
                    }),
                _ => None,
            };

            if let Some(cand) = semantic_candidate
                && !used.contains(&cand.id)
                && last_id.as_deref() != Some(cand.id.as_str())
            {
                chosen = Some(cand);
            }

            // Pick next unused track from pool, preferring a different artist than previous slide
            if chosen.is_none() {
                chosen = pool
                    .iter()
                    .find(|tr| {
                        !used.contains(&tr.id)
                            && last_id.as_deref() != Some(tr.id.as_str())
                            && !is_same_artist(&tr.artist, last_artist.as_deref())
                    })
                    .cloned()
                    .or_else(|| {
                        pool.iter()
                            .find(|tr| {
                                !used.contains(&tr.id) && last_id.as_deref() != Some(tr.id.as_str())
                            })
                            .cloned()
                    });
            }

            // Small libraries (< 13 unique tracks): reset `used` while avoiding consecutive repeat
            if chosen.is_none() {
                used.clear();
                chosen = pool
                    .iter()
                    .find(|tr| {
                        last_id.as_deref() != Some(tr.id.as_str())
                            && !is_same_artist(&tr.artist, last_artist.as_deref())
                    })
                    .cloned()
                    .or_else(|| {
                        pool.iter()
                            .find(|tr| last_id.as_deref() != Some(tr.id.as_str()))
                            .cloned()
                    })
                    .or_else(|| pool.first().cloned());
            }

            if let Some(tr) = chosen {
                used.insert(tr.id.clone());
                last_id = Some(tr.id.clone());
                let na = artist_norm(&tr.artist);
                last_artist = if na.is_empty() { None } else { Some(na) };
                out.push(tr);
            }
        }
        out
    }

    pub(crate) fn recap_story_track_for_slide(
        summary: &rl_store::recap::RecapSummary,
        slide: usize,
    ) -> Option<Track> {
        let tracks = Self::recap_story_slide_tracks(summary);
        tracks
            .get(slide)
            .cloned()
            .or_else(|| tracks.first().cloned())
    }

    fn close_recap_story(&mut self) {
        self.recap_story_open = false;
        self.recap_story_preview_loading = false;
        self.recap_story_preview_track = None;
        self.recap_story_preview_track_id = None;
        self.recap_story_paused = false;
        self.runtime.stop_story_preview();
    }

    fn start_recap_story_preview(&mut self, track: Track) {
        if self
            .recap_story_preview_track
            .as_ref()
            .map(|t| t.id.as_str())
            == Some(track.id.as_str())
            && (self.recap_story_preview_loading || self.runtime.story_player_is_playing())
        {
            return;
        }
        let hook_ms = if track.duration_ms >= 90_000 {
            ((track.duration_ms as f64 * 0.26) as i64).clamp(25_000, 55_000)
        } else if track.duration_ms >= 45_000 {
            15_000
        } else {
            0
        };

        let generation = self.runtime.bump_story_play_generation();
        self.recap_story_preview_loading = true;
        self.recap_story_preview_track = Some(track.clone());
        self.recap_story_preview_track_id = Some(track.id.clone());

        if let Some(ref url) = track.artwork_url {
            self.ensure_high_res_artwork(url);
        }

        let vol = if self.recap_story_muted {
            0.0
        } else {
            self.desired_volume
        };
        self.runtime.send(RuntimeCmd::ResolveAndPlayStoryPreview {
            track: Box::new(track),
            generation,
            low_quality: self.low_quality,
            enabled_sources: self.enabled_stream_sources(),
            start_position_ms: hook_ms,
            volume: vol,
        });
    }

    fn transition_recap_story_slide(&mut self, next: usize) {
        let clamped = next.min(RECAP_STORY_SLIDE_COUNT.saturating_sub(1));
        let mbti_code = self.recap_summary.music_mbti.code.as_str();
        let cur_target = CosmicStorySlideParams::for_slide(self.recap_story_slide, mbti_code);
        let t_e = story_morph_ease(self.recap_story_transition);
        self.recap_story_bg_from =
            CosmicStorySlideParams::mix(self.recap_story_bg_from, cur_target, t_e);
        self.recap_story_prev_slide = self.recap_story_slide;
        self.recap_story_direction = if clamped >= self.recap_story_slide {
            1
        } else {
            -1
        };
        self.recap_story_slide = clamped;
        self.recap_story_elapsed = 0.0;
        self.recap_story_transition = 0.0;
        if let Some(track) = Self::recap_story_track_for_slide(&self.recap_summary, clamped) {
            self.start_recap_story_preview(track);
        }
    }

    fn clear_prefetched_next(&mut self) {
        self.prefetched_next_id = None;
        self.runtime.player.queue_next(None);
    }

    fn arm_portrait_queue_pin(&mut self, hide_until_pinned: bool) {
        let hist_off = self.portrait_queue_history_offset_y();
        self.pending_portrait_queue_pin = true;
        self.portrait_queue_pin_attempts = 12;
        self.portrait_queue_pin_ready = hist_off <= 0.5;
        self.portrait_queue_pin_wait_ticks = 0;
        self.portrait_queue_scroll_y = hist_off;
        if hide_until_pinned && hist_off > 0.5 {
            self.player_queue_anim = 0.0;
        }
    }

    fn close_overlay_animated(&mut self) {
        if self.overlay != Overlay::None {
            self.closing_overlay = Some(self.overlay);
            self.overlay = Overlay::None;
            self.overlay_drag_y = 0.0;
            self.overlay_dragging = false;
            self.mini_drag_opening = false;
            self.overlay_drag_vel = 0.0;
            self.overlay_drag_last_at = None;
            self.overlay_drag_start_y = None;
            self.overlay_drag_max_y = 0.0;
            self.player_header_visible = false;
            self.search_dropdown_open = false;
            self.portrait_queue_pin_ready = false;
            self.portrait_queue_pin_wait_ticks = 0;
            self.sync_library_search_page();
            if self.global_queue_open {
                self.pending_browse_queue_pin = true;
                self.browse_queue_pin_attempts = 3;
                self.snap_browse_header_queue_inset();
            }
        }
    }

    fn apply_post_close_nav(&mut self, nav: PendingPostCloseNav) {
        match nav {
            PendingPostCloseNav::Route(route) => self.navigate_to(route),
            PendingPostCloseNav::Search(q) => {
                self.search_query = q;
                self.trigger_search();
            }
        }
    }

    fn open_overlay(&mut self, ov: Overlay) {
        self.home_scroll_to_top = None;
        self.search_dropdown_open = false;
        self.pending_nav_after_overlay_close = None;
        let prev = self.overlay;
        if ov != Overlay::None {
            self.last_active_overlay = ov;
        }
        self.closing_overlay = None;
        let closing_portrait_queue = self.is_compact_layout()
            && prev != Overlay::None
            && self.player_queue_open
            && matches!(ov, Overlay::Lyrics | Overlay::Player);
        if closing_portrait_queue {
            self.player_queue_open = false;
        }
        if prev != Overlay::None && ov != Overlay::None && prev != ov && !closing_portrait_queue {
            self.overlay_swap_from = Some(prev);
            self.overlay_swap_anim = 0.0;
        } else {
            self.overlay_swap_from = None;
            self.overlay_swap_anim = 1.0;
        }
        self.overlay = ov;
        if ov != Overlay::None && self.player_queue_open {
            self.pending_player_queue_pin = true;
            self.player_queue_pin_attempts = 1;
            if self.is_compact_layout() {
                self.arm_portrait_queue_pin(prev == Overlay::None);
            }
        } else if ov == Overlay::None {
            self.portrait_queue_pin_ready = false;
            self.portrait_queue_pin_wait_ticks = 0;
            if self.global_queue_open {
                self.pending_browse_queue_pin = true;
                self.browse_queue_pin_attempts = 1;
            }
        }
        self.overlay_drag_y = 0.0;
        self.overlay_dragging = false;
        self.mini_drag_opening = false;
        self.overlay_drag_vel = 0.0;
        self.overlay_drag_last_at = None;
        self.overlay_drag_start_y = None;
        self.overlay_drag_from_pill = false;
        self.overlay_drag_max_y = 0.0;
        self.player_header_visible = false;
        self.player_header_idle_secs = 0.0;
        self.player_corners_idle_secs = 0.0;
        self.player_corners_alpha = 1.0;
        self.lyrics_controls_visible = true;
        self.lyrics_controls_anim = 1.0;
        self.lyrics_idle_secs = 0.0;
        self.sync_library_search_page();
        if self.overlay_anim <= 0.01 {
            self.overlay_anim = 0.0;
        }
        if matches!(ov, Overlay::Player | Overlay::Lyrics)
            && self.video_mode
            && prev == Overlay::None
            && let Some(ref url) = self.mv_stream_url
            && let Some(ref tr) = self.current_track
            && !self.runtime.has_active_mv_decoder_for(&tr.id)
        {
            self.runtime.start_mv_decoder(
                &tr.id,
                url,
                self.mv_user_agent.as_deref(),
                self.mv_natural_dims,
                self.effective_position_ms(),
            );
        }
        self.last_animated_restart_at = None;
        self.ensure_animated_artwork_running(true);
        if ov == Overlay::Lyrics
            && let Some(t) = self.current_track.clone()
            && self.lyrics_result.is_none()
            && !self.lyrics_loading
        {
            self.fetch_lyrics_for(&t);
        }
    }

    pub(crate) fn sync_ui_to_auto_advanced_track(&mut self, active_track_id: Option<String>) {
        if self.queue.is_empty() {
            return;
        }
        let next_idx = if let Some(ref tid) = active_track_id {
            if self
                .queue
                .get(self.queue_index + 1)
                .is_some_and(|t| t.id == *tid)
            {
                self.queue_index + 1
            } else if let Some(found) = self
                .queue
                .iter()
                .enumerate()
                .skip(self.queue_index + 1)
                .find(|(_, t)| t.id == *tid)
                .map(|(i, _)| i)
                .or_else(|| self.queue.iter().position(|t| t.id == *tid))
            {
                found
            } else if self.queue_index + 1 < self.queue.len() {
                self.queue_index + 1
            } else if self.repeat_mode == RepeatMode::All {
                0
            } else {
                return;
            }
        } else if self.queue_index + 1 < self.queue.len() {
            self.queue_index + 1
        } else if self.repeat_mode == RepeatMode::All {
            0
        } else {
            return;
        };

        let track = self.queue[next_idx].clone();
        self.begin_artwork_track_crossfade(&track.id);
        self.queue_index = next_idx;
        self.queue_row_offsets.clear();
        self.queue_drag = None;
        self.pending_browse_queue_pin = true;
        self.pending_player_queue_pin = true;
        self.pending_portrait_queue_pin = true;
        self.browse_queue_pin_attempts = 1;
        self.player_queue_pin_attempts = 1;
        self.portrait_queue_pin_attempts = 4;
        self.portrait_queue_scroll_y = self.portrait_queue_history_offset_y();
        self.current_track = Some(track.clone());
        self.current_source_label = "Gapless Stream".into();
        self.playback_loading = false;
        self.await_stream_start = false;
        self.prefetched_next_id = None;
        self.scrub_override = None;
        self.last_ended_handled_id = None;
        self.last_recorded_play_track = None;
        self.play_accum_ms = 0;

        self.runtime.stop_animated_decoder();
        self.runtime.stop_mv_decoder();
        self.animated_cover_handle = None;
        self.animated_cover_portrait_handle = None;
        self.animated_stream_url = None;
        self.animated_fetch_dispatched_id = None;
        self.held_animated_frame = None;
        self.animated_switching_off = false;
        self.last_animated_restart_at = None;
        self.last_track_switch_at = Some(Instant::now());
        self.active_counterpart = None;
        self.counterpart_is_song_to_video = !track.has_music_video();
        self.video_mode = track.has_music_video();
        self.lyrics_source_track = Some(track.clone());
        self.mv_frame = None;
        self.mv_prev_frame = None;
        self.held_mv_frame = None;
        self.mv_stream_url = None;
        self.mv_user_agent = None;
        self.mv_natural_dims = (1280, 720);
        self.mv_pending_start_ms = None;
        self.mv_pending_seek_ms = None;
        self.mv_was_playing_before_switch = None;
        self.pending_version_switch = None;
        #[cfg(target_os = "ios")]
        if self.mv_fullscreen {
            rl_platform::ios_os::set_landscape_fullscreen(false);
        }
        self.counterpart_aligning = false;
        self.mv_fullscreen = false;
        self.mv_fullscreen_anim = 0.0;
        self.mv_fullscreen_origin = None;
        self.mv_fullscreen_opened_window = false;
        self.mv_captions.clear();
        self.mv_heights.clear();

        self.library
            .add_to_history(track.clone(), self.pause_listen_history);
        self.restored_resume_position_ms = None;
        self.prefs.save_last_playback(track.clone(), 0);
        let _ = self.prefs.flush();
        self.last_persisted_playback_key = Some((track.id.clone(), 0));
        self.last_playback_persist_at = Instant::now();

        self.smooth_pos_ms = self.playback.position_ms as f64;
        self.last_reported_pos_ms = self.playback.position_ms;
        self.lyrics_motion = LyricsMotionState::default();
        self.lyrics_manual_offset = 0.0;
        self.pip_manual_browse = false;
        self.pip_manual_offset = 0.0;
        self.pip_manual_last_scroll = None;

        if let Some(ref url) = track.artwork_url {
            if let Some(cached) = self.artwork_cache.get(url) {
                let target = cached.palette;
                let accent = cached.accent_color;
                self.set_ambient_target(target, accent);
            }
            if let Some((rw, rh, rgba_arc)) = self.lookup_artwork_rgba(url) {
                self.refresh_current_blur_from_rgba(url, &rgba_arc, rw, rh);
            }
            self.ensure_high_res_artwork(url);
        } else {
            self.set_ambient_target(neutral_ambient_palette(), Color::WHITE);
        }

        self.ensure_queue_artworks();

        self.fetch_lyrics_for(&track);
        let gen_opt = Some(self.runtime.current_play_generation());
        self.runtime.send(RuntimeCmd::ResolveTrackCounterpart {
            track: Box::new(track.clone()),
            generation: gen_opt,
        });
        if self.video_mode {
            self.runtime.send(RuntimeCmd::ResolveMusicVideo {
                track_id: track.id.clone(),
                preferred_height: self.mv_selected_height,
                generation: gen_opt,
            });
        } else if self.animated_artwork {
            self.animated_fetch_dispatched_id = Some(track.id.clone());
            self.runtime.send(RuntimeCmd::FetchAnimatedArtwork {
                track: Box::new(track),
                generation: gen_opt,
            });
        }
        self.runtime
            .publish_os_now_playing(self.current_track.as_ref(), self.playback.is_playing);
        if self.discord_settings.enabled {
            self.send_discord_sync();
        }
        self.broadcast_listen_playback("play");
    }

    fn apply_listen_together_snapshot(&mut self, snap: ListenTogetherSnapshot) {
        let was_in_room = self.listen_active_room.is_some();
        let prev_sync_seq = self.listen_state.playback_sync.as_ref().map(|s| s.sequence);
        let prev_guest_seq = self.listen_state.guest_command.as_ref().map(|c| c.sequence);
        let prev_notice_seq = self.listen_state.notice.as_ref().map(|n| n.sequence);

        self.listen_active_room = snap.room_code.clone();
        self.listen_is_host = snap.is_host;
        if snap.room_code.is_some() && !snap.is_host {
            self.listen_guest_controls = snap.guest_controls_allowed;
        }
        if was_in_room != snap.room_code.is_some() {
            self.maybe_start_connect();
        }

        if let Some(ref notice) = snap.notice
            && Some(notice.sequence) != prev_notice_seq
            && !notice.text.is_empty()
        {
            self.status_toast = Some(notice.text.clone());
        }

        if snap.is_host {
            for req in &snap.pending_join_requests {
                if self
                    .listen_blocked_users
                    .iter()
                    .any(|u| u.eq_ignore_ascii_case(&req.username))
                {
                    self.runtime.send(RuntimeCmd::ListenRejectJoin {
                        user_id: req.user_id.clone(),
                        reason: "Blocked by host".into(),
                    });
                } else if self.listen_auto_approve_join {
                    self.runtime
                        .send(RuntimeCmd::ListenApproveJoin(req.user_id.clone()));
                }
            }
            for sug in &snap.pending_suggestions {
                if self
                    .listen_blocked_users
                    .iter()
                    .any(|u| u.eq_ignore_ascii_case(&sug.username))
                {
                    self.runtime.send(RuntimeCmd::ListenRejectSuggestion {
                        suggestion_id: sug.suggestion_id.clone(),
                        reason: "Blocked by host".into(),
                    });
                } else if self.listen_auto_approve_suggestions {
                    self.runtime.send(RuntimeCmd::ListenApproveSuggestion(
                        sug.suggestion_id.clone(),
                    ));
                    self.enqueue_track_kmp(sug.track.clone(), true);
                }
            }
            if let Some(ref gc) = snap.guest_command
                && Some(gc.sequence) != prev_guest_seq
                && self.listen_guest_controls
            {
                match gc.action.as_str() {
                    "play" => {
                        if !self.playback.is_playing {
                            let _ = self.update(Message::TogglePlayPause);
                        }
                    }
                    "pause" => {
                        if self.playback.is_playing {
                            let _ = self.update(Message::TogglePlayPause);
                        }
                    }
                    "toggle" => {
                        let _ = self.update(Message::TogglePlayPause);
                    }
                    "next" => self.advance_queue(1),
                    "previous" => {
                        let _ = self.update(Message::PreviousTrack);
                    }
                    "play_track" => {
                        if let Some(ref t) = gc.track {
                            self.start_playback_queue(vec![t.clone()], 0);
                        }
                    }
                    "queue_next" => {
                        if let Some(ref t) = gc.track {
                            self.enqueue_track_kmp(t.clone(), true);
                            self.broadcast_listen_playback("sync");
                        }
                    }
                    _ => {}
                }
            }
        } else if snap.room_code.is_some()
            && let Some(ref sync) = snap.playback_sync
            && Some(sync.sequence) != prev_sync_seq
        {
            self.listen_suppress_broadcast = true;
            let wanted_track_id = sync
                .track
                .as_ref()
                .map(|t| t.id.clone())
                .or_else(|| sync.track_id.clone());
            let cur_id = self.current_track.as_ref().map(|t| t.id.clone());
            if let Some(ref trk) = sync.track
                && cur_id.as_deref() != Some(trk.id.as_str())
            {
                let mut q = if sync.queue.is_empty() {
                    vec![trk.clone()]
                } else {
                    sync.queue.clone()
                };
                let start_idx = q.iter().position(|t| t.id == trk.id).unwrap_or_else(|| {
                    q.insert(0, trk.clone());
                    0
                });
                self.start_playback_queue_internal(q, start_idx);
                if sync.position_ms > 1_500 {
                    self.runtime.player.seek_ms(sync.position_ms.max(0));
                }
                if sync.action.eq_ignore_ascii_case("pause") {
                    self.runtime.player.pause();
                }
            } else {
                let drift = (self.effective_position_ms() - sync.position_ms).abs();
                if drift > 1_800 || sync.action.eq_ignore_ascii_case("seek") {
                    let target = sync.position_ms.max(0);
                    self.smooth_pos_ms = target as f64;
                    self.runtime.player.seek_ms(target);
                }
                if sync.action.eq_ignore_ascii_case("pause") {
                    if self.playback.is_playing {
                        self.runtime.player.pause();
                    }
                } else if !self.playback.is_playing && self.current_track.is_some() {
                    self.runtime.player.play();
                }
            }
            if let Some(tid) = wanted_track_id
                && !tid.is_empty()
            {
                self.runtime.send(RuntimeCmd::ListenSendBufferReady(tid));
            }
            self.listen_suppress_broadcast = false;
        }

        self.listen_state = snap;
    }

    pub(crate) fn account_home_enabled(&self) -> bool {
        self.show_more_content && self.prefs.google_session().is_some()
    }

    pub(crate) fn dispatch_home_load(&mut self, chip: Option<String>) {
        self.active_home_chip = chip.clone();
        self.home_loading = true;
        self.home_auto_pages = 0;
        let with_account = self.account_home_enabled();
        self.runtime.send(RuntimeCmd::LoadHome {
            params: chip.clone(),
            continuation: None,
            with_account,
        });
        if chip.is_none() {
            let snap = self.library.snapshot().clone();
            self.runtime.send(RuntimeCmd::LoadHomeSupplemental {
                account_home: with_account,
                local_history: snap.history,
                local_liked: snap.liked,
            });
        } else {
            self.home_personalized_shelves.clear();
            self.home_supplemental_shelves.clear();
        }
        self.rebuild_arranged_home_shelves();
    }

    fn is_editorial_shelf(title: &str) -> bool {
        let low = title.trim().to_lowercase();
        low.contains("trending")
            || low.contains("charts")
            || low.contains("top songs")
            || low.contains("top music video")
            || low.contains("new release")
            || low.contains("new album")
            || low.contains("international hits")
            || low.contains("global hits")
            || low.contains("moods")
            || low.contains("featured playlist")
    }

    fn is_editorial_shelf_kmp(shelf: &HomeShelf) -> bool {
        let playlists: Vec<&str> = shelf
            .items
            .iter()
            .filter_map(|i| i.browse_id.as_deref())
            .filter(|id| {
                id.starts_with("RDCLAK")
                    || id.starts_with("VLRDCLAK")
                    || id.starts_with("VLPL")
                    || id.starts_with("PL")
            })
            .collect();
        if !playlists.is_empty() {
            let rdclak = playlists
                .iter()
                .filter(|id| id.starts_with("RDCLAK") || id.starts_with("VLRDCLAK"))
                .count();
            if rdclak * 5 >= playlists.len() * 4 {
                return true;
            }
        }
        Self::is_editorial_shelf(&shelf.title)
    }

    pub(crate) fn rebuild_arranged_home_shelves(&mut self) {
        if self.active_home_chip.is_some() {
            self.home_feed.shelves = self.home_server_shelves.clone();
            return;
        }

        let snap = self.library.snapshot().clone();
        let to_home_item = |t: &Track| HomeItem {
            title: t.title.clone(),
            subtitle: t.artist.clone(),
            artwork_url: t.artwork_url.clone(),
            track: Some(t.clone()),
            browse_id: None,
            kind: None,
            url: None,
        };

        let mut local_fallback: Vec<HomeShelf> = Vec::new();
        {
            let mut seen_ids = HashSet::new();
            let mut qp_items = Vec::new();
            for t in snap
                .most_played(24, None)
                .into_iter()
                .chain(snap.liked.iter().take(16).cloned())
                .chain(snap.history.iter().take(16).cloned())
            {
                if seen_ids.insert(t.id.clone()) {
                    if let Some(ref u) = t.artwork_url {
                        self.ensure_artwork(u);
                    }
                    qp_items.push(to_home_item(&t));
                    if qp_items.len() >= 24 {
                        break;
                    }
                }
            }
            if !qp_items.is_empty() {
                local_fallback.push(HomeShelf::new(
                    "Quick picks",
                    qp_items,
                    HomeShelfLayout::List,
                ));
            }
        }
        {
            let mut seen_ids = HashSet::new();
            let mut hist_items = Vec::new();
            for t in snap.history.iter().take(24) {
                if seen_ids.insert(t.id.clone()) {
                    if let Some(ref u) = t.artwork_url {
                        self.ensure_artwork(u);
                    }
                    hist_items.push(to_home_item(t));
                }
            }
            if !hist_items.is_empty() {
                local_fallback.push(HomeShelf::new(
                    "Listen again",
                    hist_items,
                    HomeShelfLayout::Cards,
                ));
            }
        }

        let mut personal_shelves = Vec::new();
        let mut account_own_shelves = Vec::new();
        let mut editorial_shelves = Vec::new();
        let mut seen_titles = HashSet::new();

        let personalized_override_titles: HashSet<String> = self
            .home_personalized_shelves
            .iter()
            .filter(|s| !s.items.is_empty())
            .map(|s| s.title.trim().to_lowercase())
            .collect();

        if self.account_home_enabled() {
            // Signed-in Home prioritizes real YouTube Music account server shelves BEFORE local fallback,
            // while letting personalized taste shelves (like Trending songs for you / New albums for you)
            // replace generic editorial shelves of the same title.
            for shelf in &self.home_server_shelves {
                if shelf.items.is_empty() {
                    continue;
                }
                let key = shelf.title.trim().to_lowercase();
                if personalized_override_titles.contains(&key) {
                    continue;
                }
                if !seen_titles.insert(key) {
                    continue;
                }
                if Self::is_editorial_shelf_kmp(shelf) {
                    editorial_shelves.push(shelf.clone());
                } else {
                    account_own_shelves.push(shelf.clone());
                }
            }
            for shelf in &self.home_personalized_shelves {
                if shelf.items.is_empty() {
                    continue;
                }
                let key = shelf.title.trim().to_lowercase();
                if seen_titles.insert(key) {
                    personal_shelves.push(shelf.clone());
                }
            }
            for shelf in &local_fallback {
                if shelf.items.is_empty() {
                    continue;
                }
                let key = shelf.title.trim().to_lowercase();
                if seen_titles.insert(key) {
                    personal_shelves.push(shelf.clone());
                }
            }
            for shelf in &self.home_supplemental_shelves {
                if shelf.items.is_empty() {
                    continue;
                }
                let key = shelf.title.trim().to_lowercase();
                if personalized_override_titles.contains(&key) {
                    continue;
                }
                if !seen_titles.insert(key) {
                    continue;
                }
                if Self::is_editorial_shelf_kmp(shelf) {
                    editorial_shelves.push(shelf.clone());
                } else {
                    account_own_shelves.push(shelf.clone());
                }
            }
        } else {
            for shelf in self
                .home_personalized_shelves
                .iter()
                .chain(local_fallback.iter())
            {
                if shelf.items.is_empty() {
                    continue;
                }
                let key = shelf.title.trim().to_lowercase();
                if seen_titles.insert(key) {
                    personal_shelves.push(shelf.clone());
                }
            }

            for shelf in self
                .home_server_shelves
                .iter()
                .chain(self.home_supplemental_shelves.iter())
            {
                if shelf.items.is_empty() {
                    continue;
                }
                let key = shelf.title.trim().to_lowercase();
                if !seen_titles.insert(key) {
                    continue;
                }
                if Self::is_editorial_shelf_kmp(shelf) {
                    editorial_shelves.push(shelf.clone());
                } else {
                    personal_shelves.push(shelf.clone());
                }
            }
        }

        if self.account_home_enabled() {
            let leading_keys = ["quick picks", "listen again"];
            let mut arranged = Vec::new();
            let mut rest_account = Vec::new();
            for s in account_own_shelves {
                let k = s.title.trim().to_lowercase();
                if leading_keys.contains(&k.as_str()) {
                    arranged.push(s);
                } else {
                    rest_account.push(s);
                }
            }
            let mut rest_personal = Vec::new();
            for s in personal_shelves {
                let k = s.title.trim().to_lowercase();
                if leading_keys.contains(&k.as_str()) {
                    arranged.push(s);
                } else {
                    rest_personal.push(s);
                }
            }
            arranged.extend(rest_account);
            arranged.extend(rest_personal);
            arranged.extend(editorial_shelves);
            self.home_feed.shelves = arranged;
        } else {
            personal_shelves.extend(editorial_shelves);
            self.home_feed.shelves = personal_shelves;
        }

        self.home_feed.shelves.iter_mut().for_each(|shelf| {
            if self.hide_explicit {
                shelf
                    .items
                    .retain(|i| !i.track.as_ref().is_some_and(|t| t.explicit));
            }
        });
        if self.hide_explicit {
            self.home_feed.shelves.retain(|s| !s.items.is_empty());
        }

        let shelf_urls: Vec<String> = self
            .home_feed
            .shelves
            .iter()
            .flat_map(|s| s.items.iter())
            .filter_map(|i| i.artwork_url.clone())
            .collect();
        for u in shelf_urls {
            self.ensure_artwork(&u);
        }
    }

    fn advance_queue(&mut self, delta: isize) {
        if self.queue.is_empty() {
            return;
        }
        let next_idx = if delta > 0 {
            if self.queue_index + 1 < self.queue.len() {
                self.queue_index + 1
            } else if self.repeat_mode == RepeatMode::All {
                0
            } else {
                if self.autoplay
                    && let Some(seed) = self.current_track.clone()
                    && seed.local_path.is_none()
                    && !self.radio_prefill_in_flight
                {
                    let excluded = self.radio_excluded_ids(&seed.id);
                    let recent = self.radio_recent_suggestions();
                    self.radio_prefill_in_flight = true;
                    self.runtime.send(RuntimeCmd::StartRadio {
                        track: Box::new(seed),
                        append_mode: true,
                        excluded_ids: excluded,
                        recent_suggestions: recent,
                    });
                }
                if self.video_mode {
                    #[cfg(target_os = "ios")]
                    if self.mv_fullscreen {
                        rl_platform::ios_os::set_landscape_fullscreen(false);
                    }
                    self.video_mode = false;
                    self.mv_fullscreen = false;
                    self.mv_fullscreen_anim = 0.0;
                    self.mv_fullscreen_origin = None;
                    self.mv_fullscreen_opened_window = false;
                    self.mv_frame = None;
                    self.mv_prev_frame = None;
                    self.mv_stream_url = None;
                    self.mv_pending_seek_ms = None;
                    self.artwork_reveal = 0.0;
                    self.runtime.stop_mv_decoder();
                }
                return;
            }
        } else if self.queue_index > 0 {
            self.queue_index - 1
        } else if self.repeat_mode == RepeatMode::All {
            self.queue.len() - 1
        } else {
            0
        };
        self.play_existing_queue_index(next_idx);
    }

    fn fetch_lyrics_for(&mut self, track: &Track) {
        if let Some(custom) = self.custom_lyrics_by_track.get(&track.id).cloned() {
            let provider = self
                .custom_lyrics_providers_by_track
                .get(&track.id)
                .cloned()
                .filter(|p| !rl_jvm::is_blank(p) && !p.eq_ignore_ascii_case("Custom"))
                .unwrap_or_default();
            let songwriters = self
                .custom_lyrics_songwriters_by_track
                .get(&track.id)
                .cloned()
                .unwrap_or_default();
            self.apply_lyrics_result(Ok(LyricsResult {
                lyrics: custom,
                provider,
                manually_selected: true,
                songwriters: songwriters.clone(),
            }));
            if songwriters.is_empty() {
                self.runtime.send(RuntimeCmd::ResolveLyricsSongwriters {
                    track: Box::new(track.clone()),
                });
            }
            return;
        }
        self.lyrics_loading = true;
        self.lyrics_loading_fade = 0.0;
        self.lyrics_content_fade = 0.0;
        self.lyrics_error = None;
        self.lyrics_result = None;
        self.lyrics_songwriters.clear();
        self.rich_lyrics.clear();
        self.plain_lyrics.clear();
        self.romanized_lines.clear();
        self.romanized_word_spans.clear();
        self.lyrics_translated_lines.clear();
        self.shown_translated_lines.clear();
        self.lyrics_translate_anim.reset_hidden();
        self.runtime.send(RuntimeCmd::FetchLyrics {
            track: Box::new(track.clone()),
            enabled_providers: self.enabled_lyrics_providers(),
            generation: Some(self.runtime.current_play_generation()),
        });
    }

    fn apply_lyrics_result(&mut self, result: Result<LyricsResult, String>) {
        self.lyrics_loading = false;
        let is_upgrade = result.is_ok() && self.lyrics_result.is_some();
        if !is_upgrade {
            self.lyrics_content_fade = 0.0;
            self.lyrics_motion = LyricsMotionState::default();
        }
        match result {
            Ok(res) => {
                self.lyrics_error = None;
                self.rich_lyrics = parse_rich_lyrics(&res.lyrics);
                self.plain_lyrics = parse_plain_lrc(&res.lyrics);
                self.lyrics_songwriters = res.songwriters.clone();
                self.lyrics_result = Some(res);
                self.recompute_romanization();
                if self.lyrics_translate_enabled {
                    self.request_translation();
                }
            }
            Err(e) => {
                self.lyrics_error = Some(e);
                self.lyrics_result = None;
                self.lyrics_songwriters.clear();
                self.rich_lyrics.clear();
                self.plain_lyrics.clear();
                self.romanized_word_spans.clear();
            }
        }
    }

    fn lyric_line_texts(&self) -> Vec<String> {
        if !self.rich_lyrics.is_empty() {
            self.rich_lyrics.iter().map(|l| l.text.clone()).collect()
        } else {
            self.plain_lyrics.iter().map(|l| l.text.clone()).collect()
        }
    }

    fn recompute_romanization(&mut self) {
        if !self.romanize_enabled {
            self.romanized_lines.clear();
            self.romanized_word_spans.clear();
            return;
        }
        let texts = self.lyric_line_texts();
        let mut flat = Vec::with_capacity(texts.len());
        let mut spans = Vec::with_capacity(texts.len());
        for line in texts {
            let words = romanize_words(&line);
            let line_str = if words.is_some() {
                String::new()
            } else {
                romanize(&line).unwrap_or_default()
            };
            flat.push(line_str);
            spans.push(words);
        }
        self.romanized_lines = flat;
        self.romanized_word_spans = spans;
    }

    pub fn sync_car_bridge(&self) {
        if !cfg!(any(target_os = "android", target_os = "ios")) {
            return;
        }
        let track_json = |t: &Track| {
            serde_json::json!({
                "id": t.id,
                "title": t.title,
                "artist": t.artist,
                "album": t.album,
                "artworkUrl": t.artwork_url.as_deref().unwrap_or(""),
            })
        };
        let snap = self.library.snapshot();
        let queue_arr: Vec<serde_json::Value> =
            self.queue.iter().take(40).map(track_json).collect();
        let recent_arr: Vec<serde_json::Value> =
            snap.history.iter().take(40).map(track_json).collect();
        let liked_arr: Vec<serde_json::Value> =
            snap.liked.iter().take(40).map(track_json).collect();
        let downloads_arr: Vec<serde_json::Value> = self
            .cached_downloaded_tracks
            .iter()
            .take(40)
            .map(track_json)
            .collect();
        let playlists_arr: Vec<serde_json::Value> = snap
            .playlists
            .iter()
            .take(40)
            .map(|pl| {
                let tracks: Vec<serde_json::Value> =
                    pl.tracks.iter().take(40).map(track_json).collect();
                serde_json::json!({
                    "name": pl.name,
                    "count": pl.tracks.len(),
                    "tracks": tracks,
                })
            })
            .collect();
        let payload = serde_json::json!({
            "queue": queue_arr,
            "recent": recent_arr,
            "liked": liked_arr,
            "downloads": downloads_arr,
            "playlists": playlists_arr,
        })
        .to_string();

        #[cfg(target_os = "android")]
        rl_platform::android_os::sync_car_state(
            &payload,
            self.car_mode_enabled,
            self.car_show_downloads,
            self.car_show_playlists,
            self.car_show_queue,
            self.car_show_artwork,
        );
        #[cfg(target_os = "ios")]
        rl_platform::ios_os::sync_car_state(
            &payload,
            self.car_mode_enabled,
            self.car_show_downloads,
            self.car_show_playlists,
            self.car_show_queue,
            self.car_show_artwork,
        );
        let _ = payload;
    }

    fn handle_car_media_id(&mut self, media_id: &str) -> Option<Task<Message>> {
        if let Some(rest) = media_id.strip_prefix("queue:") {
            if let Ok(idx) = rest.parse::<usize>()
                && idx < self.queue.len()
            {
                let track = self.queue[idx].clone();
                return Some(self.update(Message::PlayTrack(track)));
            }
            return None;
        }
        if let Some(tid) = media_id.strip_prefix("track:") {
            let snap = self.library.snapshot();
            let found = self
                .queue
                .iter()
                .find(|t| t.id == tid)
                .cloned()
                .or_else(|| snap.liked.iter().find(|t| t.id == tid).cloned())
                .or_else(|| snap.history.iter().find(|h| h.id == tid).cloned())
                .or_else(|| {
                    self.cached_downloaded_tracks
                        .iter()
                        .find(|d| d.id == tid)
                        .cloned()
                });
            if let Some(track) = found {
                return Some(self.update(Message::PlayTrack(track)));
            }
            return None;
        }
        if let Some(pl_name) = media_id.strip_prefix("playlist:") {
            let tracks = self
                .library
                .snapshot()
                .playlists
                .iter()
                .find(|p| p.name == pl_name)
                .map(|p| p.tracks.clone())
                .unwrap_or_default();
            if !tracks.is_empty() {
                return Some(self.update(Message::PlayQueueList(tracks, 0)));
            }
            return None;
        }
        if let Some(rest) = media_id.strip_prefix("playlist_track:")
            && let Some((pl_name, idx_str)) = rest.rsplit_once(':')
            && let Ok(idx) = idx_str.parse::<usize>()
        {
            let tracks = self
                .library
                .snapshot()
                .playlists
                .iter()
                .find(|p| p.name == pl_name)
                .map(|p| p.tracks.clone())
                .unwrap_or_default();
            if idx < tracks.len() {
                return Some(self.update(Message::PlayQueueList(tracks, idx)));
            }
            return None;
        }
        match media_id {
            "liked_all" => {
                let tracks: Vec<Track> = self.library.snapshot().liked.clone();
                if !tracks.is_empty() {
                    return Some(self.update(Message::PlayQueueList(tracks, 0)));
                }
            }
            "downloads_all" => {
                let tracks: Vec<Track> = self.cached_downloaded_tracks.clone();
                if !tracks.is_empty() {
                    return Some(self.update(Message::PlayQueueList(tracks, 0)));
                }
            }
            "recent_all" => {
                let tracks: Vec<Track> = self
                    .library
                    .snapshot()
                    .history
                    .iter()
                    .take(40)
                    .cloned()
                    .collect();
                if !tracks.is_empty() {
                    return Some(self.update(Message::PlayQueueList(tracks, 0)));
                }
            }
            m if m.starts_with("cmd:shuffle:") => {
                return Some(self.update(Message::ToggleShuffle));
            }
            m if m.starts_with("cmd:repeat:") => {
                return Some(self.update(Message::CycleRepeat));
            }
            _ => {}
        }
        None
    }

    fn start_mic_recognition(&mut self) {
        if !self.recognizing_busy {
            self.recognizing_busy = true;
            self.recognition_level = 0.0;
            self.recognition_spectrum = [0.0; rl_media::microphone::MIC_SPECTRUM_BARS];
            self.recognition_seconds = 0.0;
            self.recognition_device = None;
            self.recognition_detected_note = None;
            self.recognition_hum_confidence = 0.0;
            self.last_recognition = None;
            let status_msg = if self.recognition_selected_device.as_deref()
                == Some(rl_media::microphone::SYSTEM_LOOPBACK_DEVICE_ID)
            {
                "Listening to PC system audio…"
            } else {
                "Listening for music or humming…"
            };
            self.recognition_status = Some(status_msg.into());
            self.runtime.send(RuntimeCmd::RecognizeMic {
                preferred_device: self.recognition_selected_device.clone(),
            });
        }
    }

    fn cancel_mic_recognition(&mut self) {
        if self.recognizing_busy {
            self.recognizing_busy = false;
            self.recognition_level = 0.0;
            self.recognition_spectrum = [0.0; rl_media::microphone::MIC_SPECTRUM_BARS];
            self.recognition_seconds = 0.0;
            self.recognition_detected_note = None;
            self.recognition_hum_confidence = 0.0;
            self.runtime.send(RuntimeCmd::CancelRecognition);
        }
    }

    fn request_translation(&self) {
        let lines = self.lyric_line_texts();
        let Some(src_track) = self
            .lyrics_source_track
            .as_ref()
            .or(self.current_track.as_ref())
        else {
            return;
        };
        if lines.is_empty() {
            return;
        }
        let meta_track = self.current_track.as_ref().unwrap_or(src_track);
        self.runtime.send(RuntimeCmd::TranslateLyrics {
            track_id: src_track.id.clone(),
            track_title: meta_track.title.clone(),
            track_artist: meta_track.artist.clone(),
            lines,
            target_lang: self.lyrics_target_lang.clone(),
            provider: self.lyrics_translation_provider.clone(),
        });
    }

    fn restore_discord_oauth_on_boot(&mut self) {
        #[cfg(any(target_os = "android", target_os = "ios"))]
        if let Some((access_token, refresh_token, expires_at_sec)) =
            self.prefs.discord_oauth_tokens()
        {
            self.discord_logged_in = true;
            let vendor_id = self.prefs.discord_device_vendor_id();
            let client_uuid = self.prefs.discord_client_uuid();
            self.runtime.send(RuntimeCmd::DiscordOAuthRestore {
                access_token,
                refresh_token,
                expires_at_sec,
                vendor_id,
                client_uuid,
            });
            if self.discord_settings.enabled {
                self.discord_status = "connecting".into();
                self.send_discord_sync();
            }
        } else if self.discord_settings.enabled {
            self.discord_status = "signed_out".into();
        }
    }

    fn send_discord_sync(&mut self) {
        self.last_discord_sync = Some(Instant::now());
        self.runtime.send(RuntimeCmd::SyncDiscord {
            enabled: self.discord_settings.enabled,
            settings: Box::new(self.discord_settings.clone()),
            track: Box::new(self.current_track.clone()),
            is_playing: self.playback.is_playing,
            position_ms: self.playback.position_ms,
            duration_ms: self.effective_duration_ms(),
            speed: self.playback.tempo,
        });
    }

    fn set_ambient_target(&mut self, next: [f32; 64], accent: Color) {
        self.palette_from =
            mix_ambient_palettes(&self.palette_from, &self.palette_to, self.palette_blend);
        self.palette_to = next;
        self.palette_blend = 0.0;
        self.accent_target = accent;
    }
}

pub(crate) fn collection_visible_track_range(
    scroll_y: f32,
    viewport_h: f32,
    header_offset_y: f32,
    total: usize,
) -> std::ops::Range<usize> {
    if total == 0 {
        return 0..0;
    }
    const ROW_H: f32 = 72.0;
    if scroll_y <= 8.0 {
        let count = (((viewport_h.max(480.0) - header_offset_y).max(0.0) / ROW_H).ceil() as usize)
            .saturating_add(10)
            .max(18);
        return 0..count.min(total);
    }
    let rel_y = (scroll_y - header_offset_y).max(0.0);
    let first = ((rel_y / ROW_H).floor() as usize)
        .saturating_sub(6)
        .min(total);
    let count = ((viewport_h.max(480.0) / ROW_H).ceil() as usize) + 16;
    let end = first.saturating_add(count).min(total);
    first..end
}

pub(crate) fn library_visible_track_range(
    scroll_y: f32,
    viewport_h: f32,
    total: usize,
) -> std::ops::Range<usize> {
    if total == 0 {
        return 0..0;
    }
    const HEADER_EST: f32 = 200.0;
    const ROW_H: f32 = 64.0;
    let rel_y = (scroll_y - HEADER_EST).max(0.0);
    let first = ((rel_y / ROW_H).floor() as usize)
        .saturating_sub(4)
        .min(total);
    let count = ((viewport_h.max(480.0) / ROW_H).ceil() as usize) + 12;
    let end = first.saturating_add(count).min(total);
    first..end
}

pub(crate) fn shuffle_slice_deterministic<T>(items: &mut [T], seed: u64) {
    let mut state = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    for i in (1..items.len()).rev() {
        state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        let j = (z as usize) % (i + 1);
        items.swap(i, j);
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

pub fn format_hm_utc(ms: i64) -> String {
    let secs = ms.div_euclid(1000).rem_euclid(86_400);
    let h = secs / 3_600;
    let m = (secs % 3_600) / 60;
    format!("{h:02}:{m:02} UTC")
}

/// Howard Hinnant's civil calendar conversion from Unix epoch seconds (safe zero-dependency helper).
pub fn civil_ymd_from_unix_ms(ms: i64) -> (i64, u32, u32) {
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = y + i64::from(m <= 2);
    (year, m, d)
}

pub fn day_header_for_ms(ms: i64, now_epoch_ms: i64) -> String {
    let day = ms.div_euclid(86_400_000);
    let today = now_epoch_ms.div_euclid(86_400_000);
    if day == today {
        "Today".into()
    } else if day + 1 == today {
        "Yesterday".into()
    } else {
        let (y, m, d) = civil_ymd_from_unix_ms(ms);
        format!("{y:04}-{m:02}-{d:02}")
    }
}

/// Advances the 60 FPS visual playback clock without braking backward between coarse
/// audio backend period callbacks (e.g. Linux ALSA/PulseAudio/PipeWire 100-300 ms buffers).
pub(crate) fn advance_smooth_playback_pos_ms(
    smooth_pos_ms: f64,
    reported: i64,
    last_reported: i64,
    raw_dt: f32,
    tempo: f32,
    is_playing: bool,
    has_scrub_override: bool,
) -> f64 {
    if !is_playing || has_scrub_override {
        return reported as f64;
    }
    if (reported - last_reported).abs() > 800 || reported < last_reported - 40 {
        return reported as f64;
    }
    let mut next = smooth_pos_ms + f64::from(raw_dt) * 1000.0 * f64::from(tempo);
    let drift = (reported as f64) - next;
    if drift.abs() > 900.0 {
        return reported as f64;
    }
    if reported != last_reported {
        next += drift * 0.12;
    } else if drift.abs() > 600.0 {
        next += drift * 0.08;
    }
    next
}

impl Drop for RecordLabsApp {
    fn drop(&mut self) {
        self.persist_last_playback_if_live(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effective_position_does_not_clamp_to_one_ms_when_duration_unknown() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.current_track = None;
        app.playback.duration_ms = 0;
        app.playback.position_ms = 42_500;
        assert_eq!(app.effective_duration_ms(), 0);
        assert_eq!(app.effective_position_ms(), 42_500);

        app.playback.duration_ms = 30_000;
        assert_eq!(app.effective_position_ms(), 30_000);
    }

    #[test]
    fn track_switch_sets_loading_and_resets_position_to_zero() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.playback.position_ms = 75_000;
        app.playback.duration_ms = 180_000;
        app.playback.is_playing = true;
        app.playback.is_ready = true;
        let t = Track {
            id: "v-new".into(),
            title: "Void".into(),
            artist: "The Neighbourhood".into(),
            ..Track::default()
        };
        app.start_playback_queue(vec![t], 0);
        assert!(app.playback_loading);
        assert!(app.await_stream_start);
        assert_eq!(app.effective_position_ms(), 0);
        assert!(!app.playback.is_playing);
    }

    #[test]
    fn queue_swipe_removes_at_threshold_and_keeps_below() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.queue = vec![
            Track {
                id: "t0".into(),
                title: "A".into(),
                ..Track::default()
            },
            Track {
                id: "t1".into(),
                title: "B".into(),
                ..Track::default()
            },
            Track {
                id: "t2".into(),
                title: "C".into(),
                ..Track::default()
            },
        ];
        app.queue_index = 0;

        let _ = app.update(Message::QueueItemSwipeEnd { idx: 1, dx: 72.0 });
        assert_eq!(app.queue.len(), 3);

        let _ = app.update(Message::QueueItemSwipeEnd { idx: 1, dx: -110.0 });
        assert_eq!(app.queue.len(), 2);
        assert_eq!(app.queue[1].id, "t2");
    }

    #[test]
    fn queue_item_drag_follows_cursor_with_hysteresis_and_bounds() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.queue = ["t0", "t1", "t2", "t3"]
            .into_iter()
            .map(|id| Track {
                id: id.into(),
                title: id.into(),
                ..Track::default()
            })
            .collect();
        app.queue_index = 0;

        // Row 1 sits at y = 272..340 when list_top_y = 200 and scroll_y = 0 (press at middle 306 => grab 34)
        let _ = app.update(Message::QueueItemDragStart {
            idx: 1,
            row_win_y: 272.0,
            press_win_y: 306.0,
        });
        assert!(app.queue_drag.is_some());

        // Move +20px (ghost middle 126 < 146 slot 2 boundary): updates cur_win_y without swapping yet
        let _ = app.update(Message::QueueItemDragMove {
            cur_win_y: 326.0,
            list_top_y: 200.0,
        });
        let drag = app.queue_drag.as_ref().copied().expect("drag active");
        assert_eq!(drag.idx, 1);
        assert_eq!(drag.cur_win_y, 326.0);
        assert_eq!(app.queue[1].id, "t1");

        // Move past slot 2 top (cur_win_y 348 => ghost middle 148 >= 146): swaps t1 -> slot 2
        let _ = app.update(Message::QueueItemDragMove {
            cur_win_y: 348.0,
            list_top_y: 200.0,
        });
        let drag = app.queue_drag.as_ref().copied().expect("drag active");
        assert_eq!(drag.idx, 2);
        assert_eq!(app.queue[1].id, "t2");
        assert_eq!(app.queue[2].id, "t1");

        // Hysteresis check: ghost middle at 142 (> 138 = 2*72 - 6) does NOT flicker back
        let _ = app.update(Message::QueueItemDragMove {
            cur_win_y: 342.0,
            list_top_y: 200.0,
        });
        assert_eq!(app.queue[2].id, "t1");

        // Dragging further down moves t1 -> slot 3, and past the bottom stays clamped at 3
        let _ = app.update(Message::QueueItemDragMove {
            cur_win_y: 520.0,
            list_top_y: 200.0,
        });
        assert_eq!(app.queue[3].id, "t1");
        assert_eq!(app.queue_drag.map(|d| d.idx), Some(3));

        // Dragging all the way above Playing item never replaces queue_index 0
        let _ = app.update(Message::QueueItemDragMove {
            cur_win_y: 120.0,
            list_top_y: 200.0,
        });
        assert_eq!(app.queue[0].id, "t0");
        assert_eq!(app.queue[1].id, "t1");

        let _ = app.update(Message::QueueItemDragEnd);
        assert!(app.queue_drag.is_none());
    }

    #[test]
    fn sync_ui_to_auto_advanced_track_updates_track_without_stopping_audio_and_clears_prefetch() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.queue = ["t0", "t1", "t2"]
            .into_iter()
            .map(|id| Track {
                id: id.into(),
                title: format!("Title {id}"),
                artist: "Artist".into(),
                ..Track::default()
            })
            .collect();
        app.queue_index = 0;
        app.current_track = Some(app.queue[0].clone());
        app.prefetched_next_id = Some("t1".into());
        app.smooth_pos_ms = 142_000.0;
        app.last_reported_pos_ms = 142_000;
        app.playback.position_ms = 1_250;
        app.playback.is_playing = true;
        app.playback_loading = true;

        app.sync_ui_to_auto_advanced_track(Some("t1".into()));

        assert_eq!(app.queue_index, 1);
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("t1")
        );
        assert_eq!(app.current_source_label, "Gapless Stream");
        assert!(!app.playback_loading);
        assert!(!app.await_stream_start);
        assert_eq!(app.prefetched_next_id, None);
        assert_eq!(app.smooth_pos_ms, 1_250.0);

        // Removing queued item clears any prefetched ID for next playback
        app.prefetched_next_id = Some("t2".into());
        let _ = app.update(Message::RemoveQueueIndex(2));
        assert_eq!(app.prefetched_next_id, None);
    }

    #[test]
    fn reopen_last_overlay_restores_lyrics_with_queue_open_and_flick_dismisses() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let _ = app.update(Message::OpenOverlay(Overlay::Lyrics));
        app.player_queue_open = true;
        let _ = app.update(Message::CloseOverlay);
        assert_eq!(app.overlay, Overlay::None);

        let _ = app.update(Message::ReopenLastOverlay);
        assert_eq!(app.overlay, Overlay::Lyrics);
        assert!(app.player_queue_open);

        // Fast downward flick dismisses above 36px even below 100px
        app.overlay_drag_y = 50.0;
        app.overlay_drag_vel = 600.0;
        let _ = app.update(Message::OverlayDragRelease);
        assert_eq!(app.overlay, Overlay::None);
    }

    #[test]
    fn keyboard_shortcut_and_media_key_dedup() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.queue = vec![
            Track {
                id: "k1".into(),
                title: "First".into(),
                artist: "Artist".into(),
                ..Track::default()
            },
            Track {
                id: "k2".into(),
                title: "Second".into(),
                artist: "Artist".into(),
                ..Track::default()
            },
        ];
        app.current_track = Some(app.queue[0].clone());
        app.queue_index = 0;

        // Space shortcut toggles play/pause state through ShortcutPlayPause
        let _ = app.update(Message::ShortcutPlayPause);
        assert!(app.playback_loading || app.playback.is_playing || app.current_track.is_some());

        // Hardware/SMTC Next advances once, duplicate within <220ms is ignored
        app.handle_runtime_event(RuntimeEvent::MediaKeyReceived(MediaCommand::Next));
        assert_eq!(app.queue_index, 1);
        app.handle_runtime_event(RuntimeEvent::MediaKeyReceived(MediaCommand::Next));
        assert_eq!(app.queue_index, 1);

        // Escape priority: SearchDropdown -> Modal -> Overlay -> Back
        app.search_dropdown_open = true;
        let _ = app.update(Message::EscapePressed);
        assert!(!app.search_dropdown_open);

        app.route = Route::LibraryRoot;
        app.back_stack.push(Route::Home);
        let _ = app.update(Message::OpenOverlay(Overlay::Player));
        assert_eq!(app.overlay, Overlay::Player);
        let _ = app.update(Message::EscapePressed);
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.route, Route::LibraryRoot);
        let _ = app.update(Message::EscapePressed);
        assert_eq!(app.route, Route::Home);
    }

    #[test]
    fn overlay_drag_begin_move_release_works_on_first_drag() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let _ = app.update(Message::OpenOverlay(Overlay::Player));
        assert_eq!(app.overlay, Overlay::Player);
        assert_eq!(app.overlay_drag_y, 0.0);

        // Immediate first drag down from empty area starts tracking from pixel 0
        let _ = app.update(Message::OverlayDragBegin {
            start_y: 120.0,
            from_pill: false,
        });
        assert_eq!(app.overlay_drag_start_y, Some(120.0));
        assert!(!app.overlay_dragging);

        let _ = app.update(Message::GlobalCursorMoved(400.0, 200.0));
        assert!(app.overlay_dragging);
        assert_eq!(app.overlay_drag_y, 80.0);
        assert!(!app.player_header_visible);

        // Releasing below threshold (80 < 100 and slow) snaps back without dismissing
        let _ = app.update(Message::GlobalMouseLeftReleased);
        assert!(!app.overlay_dragging);
        assert_eq!(app.overlay, Overlay::Player);

        // Second drag beyond 100px dismisses immediately
        let _ = app.update(Message::OverlayDragBegin {
            start_y: 120.0,
            from_pill: true,
        });
        let _ = app.update(Message::GlobalCursorMoved(400.0, 260.0));
        assert_eq!(app.overlay_drag_y, 140.0);
        let _ = app.update(Message::GlobalMouseLeftReleased);
        assert_eq!(app.overlay, Overlay::None);
    }

    #[test]
    fn typing_in_search_opens_dropdown_without_leaving_home() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.route = Route::Home;
        assert!(!app.search_dropdown_open);

        let _ = app.update(Message::SearchQueryChanged("ado".into()));
        assert_eq!(app.route, Route::Home);
        assert!(app.search_dropdown_open);
        assert!(!app.search_submitted);
        assert!(app.search_suggestions_loading);
        assert!(app.search_debounce.is_some());

        app.handle_runtime_event(RuntimeEvent::SearchSuggestionsLoaded {
            query: "ado".into(),
            suggestions: vec!["ado show".into(), "ado new genesis".into()],
            top_result: Some(SearchTopResult {
                kind: "Song".into(),
                track: Some(Track {
                    id: "top0".into(),
                    title: "Ado Top".into(),
                    artist: "Ado".into(),
                    ..Track::default()
                }),
                item: None,
            }),
            tracks: vec![Track {
                id: "s1".into(),
                title: "Show".into(),
                artist: "Ado".into(),
                ..Track::default()
            }],
            artists: vec![],
            albums: vec![],
            loading_more: false,
        });
        assert_eq!(app.search_suggestions.len(), 2);
        assert_eq!(app.search_suggestion_tracks.len(), 1);
        assert!(!app.search_suggestions_loading);
        assert_eq!(app.route, Route::Home);

        let _ = app.update(Message::SubmitSearch);
        assert_eq!(app.route, Route::Search);
        assert!(!app.search_dropdown_open);
        assert!(app.search_submitted);
    }

    #[test]
    fn home_supplemental_merges_kmp_categories_with_arranged_order() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let sample_item = |id: &str, title: &str| HomeItem {
            title: title.into(),
            subtitle: "Artist".into(),
            artwork_url: None,
            track: Some(Track {
                id: id.into(),
                title: title.into(),
                artist: "Artist".into(),
                ..Track::default()
            }),
            browse_id: None,
            kind: None,
            url: None,
        };

        app.handle_runtime_event(RuntimeEvent::HomeLoaded {
            append: false,
            feed: Ok(HomeFeed {
                chips: vec![],
                shelves: vec![
                    HomeShelf::new(
                        "Trending",
                        vec![sample_item("tr1", "Trend 1")],
                        HomeShelfLayout::Cards,
                    ),
                    HomeShelf::new(
                        "Quick picks",
                        vec![sample_item("qp0", "Server QP")],
                        HomeShelfLayout::List,
                    ),
                ],
                continuation: None,
            }),
        });

        app.handle_runtime_event(RuntimeEvent::HomeSupplementalLoaded {
            personalized: vec![
                HomeShelf::new(
                    "Quick picks",
                    vec![sample_item("qp1", "Radio QP")],
                    HomeShelfLayout::List,
                ),
                HomeShelf::new(
                    "Keep listening",
                    vec![sample_item("kl1", "Keep 1")],
                    HomeShelfLayout::Cards,
                ),
            ],
            supplemental: vec![
                HomeShelf::new(
                    "Because you listened to NIKI",
                    vec![sample_item("b1", "Lowkey")],
                    HomeShelfLayout::Cards,
                ),
                HomeShelf::new(
                    "Today's international hits",
                    vec![sample_item("ih1", "Global Hit")],
                    HomeShelfLayout::Cards,
                ),
            ],
        });

        let titles: Vec<&str> = app
            .home_feed
            .shelves
            .iter()
            .map(|s| s.title.as_str())
            .collect();
        // Personalized + mixed non-editorial shelves appear before editorial shelves ("Trending", "Today's international hits").
        // When `account_home_enabled()` is true, real YouTube Music server shelves lead; otherwise local/radio shelves lead.
        assert_eq!(titles[0], "Quick picks");
        let expected_qp = if app.account_home_enabled() {
            "Server QP"
        } else {
            "Radio QP"
        };
        assert_eq!(app.home_feed.shelves[0].items[0].title, expected_qp);
        let idx_keep = titles.iter().position(|t| *t == "Keep listening").unwrap();
        let idx_because = titles
            .iter()
            .position(|t| *t == "Because you listened to NIKI")
            .unwrap();
        let idx_trending = titles.iter().position(|t| *t == "Trending").unwrap();
        let idx_intl = titles
            .iter()
            .position(|t| *t == "Today's international hits")
            .unwrap();
        assert!(idx_keep < idx_trending);
        assert!(idx_because < idx_trending);
        assert!(idx_because < idx_intl);

        // Explicitly verify signed-out arrangement puts personalized Radio QP first.
        app.show_more_content = false;
        app.rebuild_arranged_home_shelves();
        assert_eq!(app.home_feed.shelves[0].items[0].title, "Radio QP");
    }

    #[test]
    fn play_bounce_spring_compresses_and_overshoots_back_to_one() {
        let mut bounce = PlayBounceState::default();
        assert_eq!(bounce.scale, 1.0);

        bounce.press_down();
        for _ in 0..10 {
            bounce.step(0.016);
        }
        assert!(
            bounce.scale < 0.85,
            "expected pressed compression near 0.80, got {}",
            bounce.scale
        );

        bounce.release();
        let mut max_scale = bounce.scale;
        for _ in 0..60 {
            bounce.step(0.016);
            max_scale = max_scale.max(bounce.scale);
        }
        assert!(
            max_scale > 1.02,
            "expected dampingRatio 0.38 overshoot > 1.02, got {max_scale}"
        );
        for _ in 0..60 {
            bounce.step(0.016);
        }
        assert!((bounce.scale - 1.0).abs() < 0.01);

        let mut app = RecordLabsApp::boot_with_mode(true);
        app.current_track = Some(Track {
            id: "b1".into(),
            title: "Bounce".into(),
            ..Track::default()
        });
        let _ = app.update(Message::ShortcutPlayPause);
        assert!(app.play_bounce.pulse_timer > 0.0);
    }

    #[test]
    fn track_menu_actions_pin_share_and_close_modal() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let trk = Track {
            id: "tm1".into(),
            title: "I Know The End".into(),
            artist: "Phoebe Bridgers".into(),
            album: "Punisher".into(),
            ..Track::default()
        };

        let was_pinned = app.is_pinned("tm1");
        app.active_modal = Some(ActiveModal::TrackMenu(trk.clone()));
        let _ = app.update(Message::TogglePinTrack(trk.clone()));
        assert!(app.active_modal.is_none());
        assert_eq!(app.is_pinned("tm1"), !was_pinned);

        // Toggle back so local library_snapshot.json stays unmodified across runs
        app.active_modal = Some(ActiveModal::TrackMenu(trk.clone()));
        let _ = app.update(Message::TogglePinTrack(trk.clone()));
        assert_eq!(app.is_pinned("tm1"), was_pinned);

        app.active_modal = Some(ActiveModal::TrackMenu(trk.clone()));
        let _ = app.update(Message::CopyTrackLink(trk.clone()));
        assert!(app.active_modal.is_none());
        assert_eq!(app.status_toast.as_deref(), Some("Link copied"));

        app.active_modal = Some(ActiveModal::TrackMenu(trk.clone()));
        let _ = app.update(Message::EnqueueNext(trk));
        assert!(app.active_modal.is_none());
    }

    #[test]
    fn space_physical_key_and_char_trigger_play_pause() {
        use iced::{Event, event, keyboard};
        let win = iced::window::Id::unique();
        let make_key = |key: keyboard::Key, physical_key: keyboard::key::Physical| {
            Event::Keyboard(keyboard::Event::KeyPressed {
                key: key.clone(),
                modified_key: key,
                physical_key,
                location: keyboard::Location::Standard,
                modifiers: keyboard::Modifiers::empty(),
                text: None,
                repeat: false,
            })
        };

        let m1 = super::super::handle_app_event(
            make_key(
                keyboard::Key::Named(keyboard::key::Named::Space),
                keyboard::key::Physical::Code(keyboard::key::Code::Space),
            ),
            event::Status::Ignored,
            win,
        );
        assert!(matches!(m1, Some(Message::ShortcutPlayPause)));

        let m2 = super::super::handle_app_event(
            make_key(
                keyboard::Key::Character(" ".into()),
                keyboard::key::Physical::Code(keyboard::key::Code::Space),
            ),
            event::Status::Ignored,
            win,
        );
        assert!(matches!(m2, Some(Message::ShortcutPlayPause)));

        let m_captured = super::super::handle_app_event(
            make_key(
                keyboard::Key::Named(keyboard::key::Named::Space),
                keyboard::key::Physical::Code(keyboard::key::Code::Space),
            ),
            event::Status::Captured,
            win,
        );
        assert!(m_captured.is_none());
    }

    #[test]
    fn translate_lyrics_anim_matches_kmp_enter_and_exit_timings() {
        let mut anim = LyricsTranslateAnimState::default();
        assert!(!anim.visible);
        assert_eq!(anim.expand, 0.0);
        assert_eq!(anim.alpha, 0.0);

        anim.set_visible(true);
        assert!(anim.visible);
        // First 50ms: expand already progressing while alpha waits on 80ms enter delay
        anim.step(0.05);
        assert!(anim.expand > 0.0);
        assert_eq!(anim.alpha, 0.0);

        // Advance well past 80ms + 420ms -> fully expanded & visible
        for _ in 0..16 {
            anim.step(0.04);
        }
        assert!((anim.expand - 1.0).abs() < 0.001);
        assert!((anim.alpha - 1.0).abs() < 0.001);

        // Exit: fadeOut immediately, shrinkVertically delays 60ms
        anim.set_visible(false);
        assert!(!anim.visible);
        anim.step(0.04);
        assert!(anim.alpha < 1.0);
        assert!((anim.expand - 1.0).abs() < 0.001);

        // Finish full exit (260ms fadeOut, 60ms+380ms shrink)
        for _ in 0..16 {
            anim.step(0.04);
        }
        assert!((anim.expand - 0.0).abs() < 0.001);
        assert!((anim.alpha - 0.0).abs() < 0.001);
    }

    #[test]
    fn dynamic_header_tracks_route_queue_insets_auto_hide_and_library_search() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let step_ms = |a: &mut RecordLabsApp, n: usize, ms: u64| {
            for _ in 0..n {
                a.last_frame = Instant::now() - std::time::Duration::from_millis(ms);
                let _ = a.handle_tick();
            }
        };
        app.window_size = iced::Size::new(1600.0, 900.0);
        app.queue_panel_width = 320.0;
        app.global_queue_open = false;
        app.player_queue_open = false;
        app.navigate_to(Route::Home);
        assert_eq!(app.header_slide_anim, 1.0);
        assert!((app.header_start_pad - 76.0).abs() < 0.1);

        // Opening Queue on Browse slides right queue inset cleanly over 360ms
        app.global_queue_open = true;
        step_ms(&mut app, 20, 25);
        assert!(
            (app.header_right_queue_inset - 320.0).abs() < 1.0,
            "got {}",
            app.header_right_queue_inset
        );
        assert!((app.header_left_queue_inset - 0.0).abs() < 0.5);

        // Switching to Player overlay moves queue inset to left and slides start pad 76 -> 0
        app.player_queue_open = true;
        app.open_overlay(Overlay::Player);
        app.player_header_visible = true;
        step_ms(&mut app, 20, 25);
        assert!((app.header_start_pad - 0.0).abs() < 0.5);
        assert!((app.header_left_queue_inset - 320.0).abs() < 1.0);
        assert!((app.header_right_queue_inset - 0.0).abs() < 0.5);

        // Auto-hide pauses when header is hovered, then hides after 3.0s idle
        app.player_header_visible = true;
        app.header_hovered = true;
        step_ms(&mut app, 80, 45);
        assert!(app.player_header_visible);
        app.header_hovered = false;
        step_ms(&mut app, 90, 45);
        assert!(!app.player_header_visible);
        assert!(app.header_slide_anim < 0.05);

        // LibrarySearch dual buffer preserves YT query across Library navigation
        let _ = app.update(Message::CloseOverlay);
        app.navigate_to(Route::Home);
        let _ = app.update(Message::SearchQueryChanged("phoebe".into()));
        app.navigate_to(Route::LibraryRoot);
        assert!(app.library_search_active);
        assert_eq!(app.library_page_label().as_deref(), Some("Library"));
        assert_eq!(app.search_query, "");
        let _ = app.update(Message::SearchQueryChanged("favor".into()));
        assert_eq!(app.active_library_filter_query().as_deref(), Some("favor"));

        // Switching scope to All restores global query and navigates to Search
        let _ = app.update(Message::SearchEverywhereFromLibrary);
        assert_eq!(app.search_query, "favor");
        assert!(matches!(app.route, Route::Search));
    }

    #[test]
    fn kmp_lyrics_artwork_size_stays_consistent_across_queue_widths() {
        let closed = crate::app::views_player::kmp_lyrics_artwork_size(1920.0, 1080.0, 0.0, 0.0);
        let q_min = crate::app::views_player::kmp_lyrics_artwork_size(1920.0, 1080.0, 260.0, 0.0);
        let q_max = crate::app::views_player::kmp_lyrics_artwork_size(1920.0, 1080.0, 368.0, 0.0);
        // Opening queue preserves artwork size near closed (~506px at 1920x1080 with 0.88x density)
        assert!((closed - q_min).abs() < 1.0);
        assert!((closed - q_max).abs() < 1.0);
        assert!(closed > 460.0 && closed < 540.0);
    }

    #[test]
    fn blur_rgba_box3_produces_smooth_queue_artwork_backdrop() {
        let mut src = vec![0u8; 64 * 64 * 4];
        for y in 0..64 {
            for x in 0..64 {
                let i = (y * 64 + x) * 4;
                if x < 32 {
                    src[i] = 240;
                    src[i + 1] = 30;
                    src[i + 2] = 120;
                } else {
                    src[i] = 20;
                    src[i + 1] = 60;
                    src[i + 2] = 220;
                }
                src[i + 3] = 255;
            }
        }
        let blurred = crate::theme::blur_rgba_box3(&src, 64, 64, 96, 96, 12);
        assert_eq!(blurred.len(), 96 * 96 * 4);
        let left_r = blurred[(48 * 96 + 10) * 4];
        let mid_r = blurred[(48 * 96 + 48) * 4];
        let right_r = blurred[(48 * 96 + 86) * 4];
        assert!(left_r > mid_r && mid_r > right_r);
    }

    #[test]
    fn artwork_failed_clears_inflight_and_schedules_retry() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let url = "https://example.com/art=w120-h120-rj".to_string();
        app.artwork_inflight.insert(url.clone());
        app.handle_runtime_event(RuntimeEvent::ArtworkFailed { url: url.clone() });
        assert!(!app.artwork_inflight.contains(&url));
        assert_eq!(app.artwork_retries.get(&url).map(|(c, _)| *c), Some(1));
    }

    #[test]
    fn anchored_context_menu_tracks_cursor_and_sleep_submenu() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let _ = app.update(Message::GlobalCursorMoved(912.0, 444.0));
        assert_eq!(app.last_cursor, Point::new(912.0, 444.0));
        let _ = app.update(Message::OpenModal(ActiveModal::PlayerMenu));
        assert_eq!(app.menu_anchor, Point::new(912.0, 444.0));
        assert!(!app.sleep_timer_menu_expanded);
        let _ = app.update(Message::ToggleSleepTimerSubmenu);
        assert!(app.sleep_timer_menu_expanded);
        let (x, y, ox, oy) = crate::app::modals::anchored_menu_origin(
            app.menu_anchor,
            iced::Size::new(1280.0, 800.0),
            248.0,
            440.0,
            app.menu_at_pointer,
        );
        assert!(x >= 10.0 && x + 248.0 <= 1270.0);
        assert!(y >= 10.0 && y + 440.0 <= 790.0);
        assert_eq!(ox, 1.0);
        assert_eq!(oy, 1.0);

        // Left-side cursor right-click opens directly under cursor with left origin (0.0, 0.0).
        let (px, py, pox, poy) = crate::app::modals::anchored_menu_origin(
            Point::new(180.0, 220.0),
            iced::Size::new(1920.0, 1080.0),
            228.0,
            340.0,
            true,
        );
        assert_eq!(px, 180.0);
        assert_eq!(py, 222.0);
        assert_eq!(pox, 0.0);
        assert_eq!(poy, 0.0);
    }

    #[test]
    fn stream_and_lyrics_provider_last_enabled_guard_blocks_turning_off_final_source() {
        assert!(!super::toggle_allowed(true, 1));
        assert!(super::toggle_allowed(true, 2));
        assert!(super::toggle_allowed(false, 1));

        let mut app = RecordLabsApp::boot_with_mode(true);
        for &src in &rl_store::prefs::ALL_STREAM_SOURCES[1..] {
            app.prefs.set_stream_source_enabled(src, false);
        }
        app.prefs
            .set_stream_source_enabled(rl_store::prefs::ALL_STREAM_SOURCES[0], true);
        let _ = app.update(Message::ToggleStreamSource(
            rl_store::prefs::ALL_STREAM_SOURCES[0].to_string(),
        ));
        assert!(
            app.prefs
                .is_stream_source_enabled(rl_store::prefs::ALL_STREAM_SOURCES[0])
        );

        for &prov in &rl_store::prefs::ALL_LYRICS_PROVIDERS[1..] {
            app.prefs.set_lyrics_provider_enabled(prov, false);
        }
        app.prefs
            .set_lyrics_provider_enabled(rl_store::prefs::ALL_LYRICS_PROVIDERS[0], true);
        let _ = app.update(Message::ToggleLyricsProvider(
            rl_store::prefs::ALL_LYRICS_PROVIDERS[0].to_string(),
        ));
        assert!(
            app.prefs
                .is_lyrics_provider_enabled(rl_store::prefs::ALL_LYRICS_PROVIDERS[0])
        );
    }

    #[test]
    fn kmp_queue_play_next_fifo_shuffle_and_prev_restart() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let t = |id: &str| Track {
            id: id.into(),
            title: id.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            ..Track::default()
        };
        let _ = app.update(Message::PlayQueueList(vec![t("q0"), t("q1"), t("q2")], 1));
        let _ = app.update(Message::EnqueueNext(t("next_a")));
        let _ = app.update(Message::EnqueueNext(t("next_b")));
        let ids: Vec<&str> = app.queue.iter().map(|tr| tr.id.as_str()).collect();
        assert_eq!(ids, vec!["q0", "q1", "next_a", "next_b", "q2"]);

        // ToggleShuffle ON moves active track ("q1") to index 0; OFF preserves order.
        let _ = app.update(Message::ToggleShuffle);
        assert!(app.shuffle_enabled);
        assert_eq!(app.queue_index, 0);
        assert_eq!(app.queue.first().map(|tr| tr.id.as_str()), Some("q1"));
        let shuffled_ids: Vec<String> = app.queue.iter().map(|tr| tr.id.clone()).collect();
        let _ = app.update(Message::ToggleShuffle);
        assert!(!app.shuffle_enabled);
        let after_off: Vec<String> = app.queue.iter().map(|tr| tr.id.clone()).collect();
        assert_eq!(after_off, shuffled_ids);

        // PreviousTrack when > 3_000ms restarts current track instead of stepping back.
        let _ = app.update(Message::PlayQueueList(vec![t("p0"), t("p1")], 1));
        app.playback_loading = false;
        app.playback.duration_ms = 120_000;
        app.playback.position_ms = 5_000;
        let _ = app.update(Message::PreviousTrack);
        assert_eq!(app.queue_index, 1);
        app.playback.position_ms = 1_000;
        let _ = app.update(Message::PreviousTrack);
        assert_eq!(app.queue_index, 0);
    }

    #[test]
    fn mv_counterpart_forward_and_inverse_lyric_mapping() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.video_mode = true;
        app.counterpart_is_song_to_video = true;
        app.active_counterpart = Some(rl_core::models::TrackCounterpart {
            track: Track {
                id: "mv_1".into(),
                ..Track::default()
            },
            segments: vec![rl_core::models::CounterpartSegment {
                from_start_ms: 0,
                to_start_ms: 10_000,
                duration_ms: 60_000,
            }],
        });
        assert_eq!(app.song_position_for_lyrics_ms(25_000), 15_000);
        assert_eq!(app.playback_position_for_lyric_ms(15_000), 25_000);
    }

    #[test]
    fn collect_library_songs_deduplicates_and_matches_beyond_limit() {
        let mut liked = Vec::new();
        for i in 0..90 {
            liked.push(Track {
                id: format!("id_{i}"),
                title: format!("Track {i}"),
                artist: "Artist".into(),
                album: "Album".into(),
                ..Track::default()
            });
        }
        let local = vec![
            Track {
                id: "id_5".into(),
                title: "Track 5".into(),
                artist: "Artist".into(),
                album: "Album".into(),
                ..Track::default()
            },
            Track {
                id: "local_only".into(),
                title: "Midnight Hidden Gem".into(),
                artist: "Indie".into(),
                album: "Local".into(),
                ..Track::default()
            },
        ];
        let unfiltered =
            crate::app::views_browse::collect_library_songs(&liked, &local, &[], &[], None);
        assert_eq!(unfiltered.len(), 80);
        let filtered = crate::app::views_browse::collect_library_songs(
            &liked,
            &local,
            &[],
            &[],
            Some("Midnight Hidden"),
        );
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "local_only");
    }

    #[test]
    fn kmp_settings_tables_have_exact_counts() {
        assert_eq!(super::CONTENT_REGIONS.len(), 32);
        assert_eq!(super::LYRICS_TRANSLATION_LANGUAGES.len(), 30);
        assert_eq!(super::OPEN_SOURCE_LICENSES.len(), 13);
    }

    #[test]
    fn typing_guards_open_library_playlists_and_mv_artwork_helpers() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.playback.is_playing = true;
        app.search_dropdown_open = true;
        assert!(app.is_typing_in_input());
        let _ = app.update(Message::ShortcutPlayPause);
        assert!(app.playback.is_playing);
        let _ = app.update(Message::ShortcutToggleMute);
        assert!(!app.muted);
        app.search_dropdown_open = false;

        let _ = app.update(Message::OpenLibraryPlaylists);
        assert!(app.library_playlists_only);
        assert_eq!(app.library_filter, LibraryFilter::Playlists);
        assert_eq!(app.route, Route::LibraryCategory(LibraryFilter::Playlists));

        app.video_mode = true;
        app.mv_natural_dims = (1920, 1080);
        app.mv_frame = None;
        assert!((app.target_mv_aspect_ratio() - 1.0).abs() < 0.001);

        let (b0, f0) = RecordLabsApp::artwork_reveal_curves(0.0);
        let (b50, _) = RecordLabsApp::artwork_reveal_curves(0.5);
        let (b100, f100) = RecordLabsApp::artwork_reveal_curves(1.0);
        assert!(b0 == 0.0 && f0 == 0.0);
        assert!(b50 > 0.5 && b100 == 1.0 && (f100 - 1.0).abs() < 0.001);

        let (dw, dh) = crate::app::views_browse::fit_artist_logo_size(1200, 300, false);
        assert!(dw <= 560.0 && dh <= 128.0 && dh > 120.0);
        let (cw, ch) = crate::app::views_browse::fit_artist_logo_size(1200, 300, true);
        assert!(cw <= 320.0 && ch <= 84.0);

        // Phase 1 KMP MV edge & box sizing + animated-off blur transition + overlay swap
        let edge = crate::app::views_player::music_video_edge(430.0, 16.0 / 9.0, 1196.0, 430.0);
        let (bw, bh) = crate::app::views_player::artwork_box_size(edge, 16.0 / 9.0);
        assert!((bw - 764.0).abs() <= 2.0 && (bh - 430.0).abs() <= 2.0);

        app.video_mode = false;
        app.animated_artwork = true;
        app.artwork_reveal = 0.8;
        app.animated_cover_handle = Some(ImageHandle::from_rgba(2, 2, vec![255; 16]));
        let _ = app.update(Message::ToggleAnimatedArtwork(false));
        assert!(app.animated_switching_off);
        assert!(app.held_animated_frame.is_some());

        app.open_overlay(Overlay::Player);
        app.open_overlay(Overlay::Lyrics);
        assert_eq!(app.overlay_swap_from, Some(Overlay::Player));
        assert_eq!(app.overlay_swap_anim, 0.0);
    }

    #[test]
    fn phase4_queue_split_fifo_collection_drag_slide_and_active_pin() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let t = |id: &str| Track {
            id: id.into(),
            title: id.into(),
            artist: "Artist".into(),
            ..Track::default()
        };
        let step_ms = |a: &mut RecordLabsApp, n: usize, ms: u64| {
            for _ in 0..n {
                a.last_frame = Instant::now() - std::time::Duration::from_millis(ms);
                let _ = a.handle_tick();
            }
        };

        // 1. Independent Browse & Player/Lyrics queue state across MiniPlayer open/close.
        let _ = app.update(Message::ToggleQueuePanel);
        assert!(app.global_queue_open);
        assert!(!app.player_queue_open);
        let _ = app.update(Message::OpenOverlay(Overlay::Player));
        assert!(app.global_queue_open);
        assert!(!app.player_queue_open);
        let _ = app.update(Message::ToggleQueuePanel);
        assert!(app.player_queue_open);
        let _ = app.update(Message::CloseOverlay);
        assert!(app.global_queue_open);
        assert!(app.pending_browse_queue_pin);

        // 2. EnqueueCollectionNext preserves forward FIFO order matching EnqueueNext.
        let _ = app.update(Message::PlayQueueList(
            vec![t("a"), t("b"), t("c"), t("d")],
            1,
        ));
        let _ = app.update(Message::EnqueueCollectionNext(vec![t("x1"), t("x2")]));
        let ids: Vec<&str> = app.queue.iter().map(|tr| tr.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "b", "x1", "x2", "c", "d"]);

        // 3. Starting queue at index 1 pins scroll target to index * 72.0 when Browse queue opens.
        app.pending_browse_queue_pin = true;
        step_ms(&mut app, 4, 30);
        assert!(!app.pending_browse_queue_pin);
        assert!((app.browse_queue_scroll_y - 72.0).abs() < 0.1);

        // 4. Dragging row 2 past row 3 creates QueueRowSlide displacement and decays over 220ms.
        let _ = app.update(Message::QueueItemDragStart {
            idx: 2,
            row_win_y: 200.0,
            press_win_y: 220.0,
        });
        let _ = app.update(Message::QueueItemDragMove {
            cur_win_y: 270.0,
            list_top_y: 120.0,
        });
        let after_drag: Vec<&str> = app.queue.iter().map(|tr| tr.id.as_str()).collect();
        assert_eq!(after_drag, vec!["a", "b", "x2", "x1", "c", "d"]);
        let key = queue_row_key_at(&app.queue, 2).expect("INFALLIBLE: idx 2 exists");
        assert!(
            app.queue_row_offsets
                .get(&key)
                .is_some_and(|s| s.offset_y > 60.0)
        );
        step_ms(&mut app, 10, 30);
        assert!(app.queue_row_offsets.is_empty());
        let _ = app.update(Message::QueueItemDragEnd);
        assert!(app.queue_drag.is_none());
    }

    #[test]
    fn phase5_connect_mirror_command_handling_and_remote_routing() {
        assert!(matches!(
            rl_platform::env::connect_os_name(),
            "windows" | "linux" | "mac"
        ));

        let mut app = RecordLabsApp::boot_with_mode(true);
        let mk = |id: &str| Track {
            id: id.into(),
            title: id.into(),
            artist: "Artist".into(),
            duration_ms: 120_000,
            ..Track::default()
        };

        // 1. Remote state mutes, deduplicates queue, mirrors position (-250ms while playing)
        app.connect_remote_owner_id = Some("remote_kmp".into());
        app.handle_connect_remote_state(ConnectPlaybackState {
            owner_id: "remote_kmp".into(),
            track: Some(mk("t1")),
            position_ms: 10_000,
            duration_ms: 120_000,
            is_playing: true,
            sent_at_ms: 0,
            queue: vec![mk("t1"), mk("t1"), mk("t2"), mk("t3")],
            queue_index: 0,
            is_ready: true,
            volume_milli: None,
            muted: None,
        });
        assert_eq!(app.queue.len(), 3);
        assert_eq!(app.connect_pending_seek_ms, Some(9_750));
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("t1")
        );

        // 2. While mirroring remote owner, local EnqueueNext & NextTrack do not mutate local queue directly
        let _ = app.update(Message::EnqueueNext(mk("t_remote_next")));
        assert_eq!(app.queue.len(), 3);
        let _ = app.update(Message::NextTrack);
        assert_eq!(app.queue_index, 0);

        // 3. Handover back to local device clears remote owner & triggers local resume/seek path
        app.handle_connect_local_ownership(Some("t1".into()), Some(15_000));
        assert_eq!(app.connect_remote_owner_id, None);

        // 4. Incoming commands on host: seek, queue_next, queue_move
        app.handle_connect_command("seek", Some(42_000), None);
        assert_eq!(app.smooth_pos_ms, 42_000.0);
        app.handle_connect_command("queue_next", None, Some(mk("t4")));
        let ids: Vec<&str> = app.queue.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids, vec!["t1", "t4", "t2", "t3"]);
        app.handle_connect_command("queue_move", Some(3), Some(mk("t4")));
        let ids2: Vec<&str> = app.queue.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(ids2, vec!["t1", "t2", "t3", "t4"]);
    }

    #[test]
    fn followup_kmp_scaling_search_focus_mv_fullscreen_and_headless_isolation() {
        // 1. Speed Dial / shelf adaptive card width matches KMP (avail_w / 7.2).clamp(min, max).round()
        assert_eq!(
            crate::app::views_browse::adaptive_card_width(2140.0, 160.0, 240.0, 12.0),
            240.0
        );
        assert_eq!(
            crate::app::views_browse::adaptive_card_width(1200.0, 160.0, 240.0, 12.0),
            167.0
        );

        let mut app = RecordLabsApp::boot_with_mode(true);
        // 2. Headless boot isolates data_dir strictly inside temp_dir (never %LOCALAPPDATA%\RecordLabs\development)
        assert!(app.runtime.paths.install_id.starts_with("headless-"));
        assert!(
            app.runtime
                .paths
                .data_dir
                .to_string_lossy()
                .contains("record-labs-headless-")
        );

        // 3. Single-click search box sets dropdown open + focus without overwriting caret via select_all;
        // subsequent tap while open keeps caret intact without re-arming pending_search_focus.
        let _ = app.update(Message::SearchBoxClicked);
        assert!(app.search_dropdown_open);
        assert!(app.pending_search_focus);
        assert!(!app.pending_search_select_all);
        app.pending_search_focus = false;
        let _ = app.update(Message::SearchBoxClicked);
        assert!(app.search_dropdown_open);
        assert!(!app.pending_search_focus);
        assert!(!app.pending_search_select_all);

        // 4. Music Video fullscreen toggles cleanly from BOTH Player and Lyrics overlays & animates smoothly
        app.video_mode = true;
        app.mv_frame = Some(ImageHandle::from_rgba(2, 2, vec![255; 16]));
        app.open_overlay(Overlay::Lyrics);
        let _ = app.update(Message::ToggleMvFullscreen(true));
        assert!(app.mv_fullscreen);
        assert_eq!(app.overlay, Overlay::Lyrics);
        for _ in 0..16 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert!((app.mv_fullscreen_anim - 1.0).abs() < 0.01);

        // Escape exits MV fullscreen first without dismissing Lyrics overlay
        let _ = app.update(Message::EscapePressed);
        assert!(!app.mv_fullscreen);
        assert_eq!(app.overlay, Overlay::Lyrics);
        for _ in 0..16 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert!(app.mv_fullscreen_anim <= 0.001);
    }

    #[test]
    fn user_feedback_round2_toast_sync_corners_offset_and_pip() {
        let mut app = RecordLabsApp::boot_with_mode(true);

        // 1. General status toast auto-dismisses after ~3.1s
        app.status_toast = Some("Floating lyrics mode enabled".to_string());
        let _ = app.handle_tick();
        app.status_toast_shown_at = Some(Instant::now() - std::time::Duration::from_secs(4));
        let _ = app.handle_tick();
        assert!(app.status_toast.is_none());
        assert_eq!(app.status_toast_alpha, 0.0);

        // 2. AccountLibrarySynced sets library_sync_banner (not status_toast) and expires after 3.5s
        app.handle_runtime_event(RuntimeEvent::AccountLibrarySynced {
            liked: vec![rl_core::models::Track {
                id: "liked-1".to_string(),
                title: "Liked Song".to_string(),
                artist: "Artist".to_string(),
                ..Default::default()
            }],
            playlists: vec![rl_store::library::WindowsPlaylist {
                name: "Mix".to_string(),
                tracks: Vec::new(),
                browse_id: None,
                description: String::new(),
                privacy: "PRIVATE".to_string(),
                pinned: false,
                cover_url: None,
                collaborative: false,
                remote_count: None,
                linked_at_ms: 0,
                seen_on_account: true,
                keep_local: false,
                last_added_artwork: None,
                custom_cover: false,
            }],
            complete: true,
            history: Vec::new(),
            account_view: true,
            error: None,
        });
        assert!(app.status_toast.is_none());
        assert!(app.library_sync_banner.is_some());
        if let Some((_, shown_at)) = app.library_sync_banner.as_mut() {
            *shown_at = Instant::now() - std::time::Duration::from_secs(4);
        }
        let _ = app.handle_tick();
        assert!(app.library_sync_banner.is_none());

        // 3. Player/Lyrics corner buttons + cursor auto-hide after 3s idle and restore on cursor move
        app.overlay = Overlay::Player;
        app.player_corners_idle_secs = 2.95;
        app.player_corners_alpha = 1.0;
        for _ in 0..20 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert!(app.player_corners_alpha <= 0.05);
        let _ = app.update(Message::GlobalCursorMoved(42.0, 24.0));
        assert_eq!(app.player_corners_idle_secs, 0.0);
        for _ in 0..10 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert!(app.player_corners_alpha >= 0.9);

        // 3b. Active interaction (clicks, wheels, interactive actions, immediate hidden wake) resets idle timer
        app.player_corners_idle_secs = 2.9;
        let _ = app.update(Message::PlayerInteractionWake);
        assert_eq!(app.player_corners_idle_secs, 0.0);

        app.player_corners_idle_secs = 2.9;
        let _ = app.update(Message::CycleRepeat);
        assert_eq!(app.player_corners_idle_secs, 0.0);

        let win = iced::window::Id::unique();
        super::super::set_global_cursor_tracking(false, true, true);
        let wake_click = super::super::handle_app_event(
            iced::Event::Mouse(iced::mouse::Event::ButtonPressed(iced::mouse::Button::Left)),
            iced::event::Status::Ignored,
            win,
        );
        assert!(matches!(wake_click, Some(Message::PlayerInteractionWake)));
        let wake_wheel = super::super::handle_app_event(
            iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
                delta: iced::mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 },
            }),
            iced::event::Status::Ignored,
            win,
        );
        assert!(matches!(wake_wheel, Some(Message::PlayerInteractionWake)));
        let wake_move = super::super::handle_app_event(
            iced::Event::Mouse(iced::mouse::Event::CursorMoved {
                position: Point::new(100.0, 100.0),
            }),
            iced::event::Status::Ignored,
            win,
        );
        assert!(matches!(wake_move, Some(Message::GlobalCursorMoved(_, _))));
        super::super::set_global_cursor_tracking(false, false, false);

        // 4. Unrestricted custom numeric lyrics offset input + keyboard guard
        app.current_track = Some(rl_core::models::Track {
            id: "offset-track".to_string(),
            title: "Offset Test".to_string(),
            artist: "Tester".to_string(),
            ..Default::default()
        });
        let _ = app.update(Message::OpenModal(ActiveModal::LyricsOffset));
        assert!(app.is_typing_in_input());
        let _ = app.update(Message::LyricsOffsetInputChanged("-12500".to_string()));
        let _ = app.update(Message::CommitLyricsOffsetInput);
        assert_eq!(app.current_lyrics_offset_ms(), -12_500);
        assert_eq!(app.lyrics_offset_input, "-12500");
        let _ = app.update(Message::CloseModal);

        // 5. PiP floating lyrics KMP lifecycle & geometry persistence
        let dummy_track = rl_core::models::Track {
            id: "pip-track".to_string(),
            title: "PiP Song".to_string(),
            artist: "Tester".to_string(),
            ..Default::default()
        };
        app.current_track = Some(dummy_track);
        let main_id = window::Id::unique();
        app.main_window_id = Some(main_id);

        // Saved width < 360 discards back to 720x175 default
        app.prefs.put_bool("floatingLyricsSizeSaved", true);
        app.prefs.put_float("floatingLyricsWidth", 305.0);
        app.prefs.put_float("floatingLyricsHeight", 175.0);
        assert_eq!(app.prefs.floating_lyrics_size(), (720.0, 175.0));

        // TogglePipLyrics enables PiP & opens PiP window
        let _ = app.update(Message::TogglePipLyrics);
        assert!(app.pip_lyrics_enabled);
        assert!(!app.pip_minimized);
        assert!(app.pip_window_id.is_some());

        // Focusing main window hides PiP window WITHOUT disabling pip_lyrics_enabled
        let _ = app.update(Message::WindowFocused(main_id));
        assert!(app.pip_lyrics_enabled);
        assert!(app.pip_minimized);
        assert!(app.pip_window_id.is_none());

        // Unfocusing main window while enabled re-opens PiP automatically
        let _ = app.update(Message::WindowUnfocused(main_id));
        assert!(!app.pip_minimized);
        assert!(app.pip_window_id.is_some());

        // RestoreMainWindowFromPip hides PiP while keeping pip_lyrics_enabled = true
        let _ = app.update(Message::RestoreMainWindowFromPip);
        assert!(app.pip_lyrics_enabled);
        assert!(app.pip_minimized);
        assert!(app.pip_window_id.is_none());

        // Reopen & ClosePipWindow permanently disables pip_lyrics_enabled
        let _ = app.update(Message::WindowUnfocused(main_id));
        assert!(app.pip_window_id.is_some());
        let _ = app.update(Message::ClosePipWindow);
        assert!(!app.pip_lyrics_enabled);
        assert!(app.pip_window_id.is_none());
    }

    #[test]
    fn round3_av_blur_crossfade_and_header_queue_inset_stability() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(1600.0, 900.0);
        app.queue_panel_width = 320.0;
        app.global_queue_open = true;
        app.global_queue_anim = 1.0;

        for _ in 0..20 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert!((app.header_right_queue_inset - 320.0).abs() < 1.0);

        // Opening and closing Player overlay keeps Browse header right queue inset steady at 320px
        app.open_overlay(Overlay::Player);
        assert!(!app.player_header_visible);
        for _ in 0..10 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert!((app.header_right_queue_inset - 320.0).abs() < 1.0);
        let _ = app.update(Message::CloseOverlay);
        assert!((app.header_right_queue_inset - 320.0).abs() < 1.0);

        // Audio -> Video switch captures outgoing artwork & reveal blur for smooth 1:1 crossfade
        let song = rl_core::models::Track {
            id: "song-1".to_string(),
            title: "Song".to_string(),
            artist: "Artist".to_string(),
            artwork_url: Some("https://img.example/song.jpg".to_string()),
            ..Default::default()
        };
        let video = rl_core::models::Track {
            id: "vid-1".to_string(),
            title: "Song (Video)".to_string(),
            artist: "Artist".to_string(),
            artwork_url: Some("https://img.example/video.jpg".to_string()),
            music_video_type: Some("MUSIC_VIDEO_TYPE_OMV".to_string()),
            ..Default::default()
        };
        app.current_track = Some(song.clone());
        app.queue = vec![song];
        app.queue_index = 0;
        app.current_blur_url = Some("https://img.example/song.jpg".to_string());
        app.current_reveal_blur_handle = Some(ImageHandle::from_rgba(2, 2, vec![255; 16]));
        app.artwork_cache.insert(
            "https://img.example/song.jpg".to_string(),
            CachedArtwork {
                handle: ImageHandle::from_rgba(2, 2, vec![255; 16]),
                palette: neutral_ambient_palette(),
                accent_color: Color::WHITE,
                width: 2,
                height: 2,
                high_res: true,
                last_used_seq: 1,
            },
        );
        app.active_counterpart = Some(TrackCounterpart {
            track: video,
            segments: Vec::new(),
        });
        app.counterpart_is_song_to_video = true;
        app.execute_track_version_switch(true);
        assert!(app.outgoing_artwork_handle.is_some());
        assert!(app.outgoing_artwork_blur_handle.is_some());
        assert_eq!(app.outgoing_artwork_alpha, 1.0);
    }

    #[test]
    fn phase4b_kmp_pref_keys_explicit_filter_updates_and_day_headers() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.prefs.put_string("audioQuality", "low");
        app.prefs.put_bool("discordAdvancedMode", true);
        app.prefs
            .put_string("discordDetailsTemplate", "{song.name}!");
        app.prefs.put_bool("lyricsPronunciationEnabled", false);
        app.prefs.put_bool("lyricsTranslationEnabled", true);
        app.prefs.put_string("lyricsTranslationLanguage", "ja");
        app.prefs.put_int("historyMinSeconds", 45);
        app.prefs.put_int("songCacheLimitMb", 1024);
        app.reload_prefs_into_state();
        assert!(app.low_quality);
        assert!(app.discord_settings.advanced);
        assert_eq!(app.discord_settings.details_template, "{song.name}!");
        assert!(!app.romanize_enabled);
        assert!(app.lyrics_translate_enabled);
        assert_eq!(app.lyrics_target_lang, "ja");
        assert_eq!(app.history_min_seconds, 45);
        assert_eq!(app.song_cache_limit_mb, 1024);

        // Hide explicit tracks filters Home, Catalog, and Radio responses.
        let _ = app.update(Message::ToggleExplicitFilter(true));
        let clean = rl_core::models::Track {
            id: "clean-1".into(),
            title: "Clean".into(),
            explicit: false,
            ..Default::default()
        };
        let explicit = rl_core::models::Track {
            id: "exp-1".into(),
            title: "Explicit".into(),
            explicit: true,
            ..Default::default()
        };
        let cat_page = CatalogPageData {
            title: "Test".into(),
            tracks: vec![clean.clone(), explicit.clone()],
            ..Default::default()
        };
        app.handle_runtime_event(RuntimeEvent::CatalogLoaded {
            cache_key: "MPRE-1".into(),
            browse_id: "MPRE-1".into(),
            kind: "Album".into(),
            page: Ok(cat_page),
        });
        assert_eq!(app.catalog_pages["MPRE-1"].tracks.len(), 1);
        assert_eq!(app.catalog_pages["MPRE-1"].tracks[0].id, "clean-1");

        app.queue = vec![clean.clone()];
        app.current_track = Some(clean.clone());
        app.handle_runtime_event(RuntimeEvent::RadioLoaded {
            seed_track: Box::new(clean.clone()),
            tracks: vec![
                explicit,
                rl_core::models::Track {
                    id: "clean-2".into(),
                    title: "Clean 2".into(),
                    explicit: false,
                    ..Default::default()
                },
            ],
            append_mode: true,
        });
        assert_eq!(app.queue.len(), 2);
        assert_eq!(app.queue[1].id, "clean-2");

        // UpdateState transitions
        let rel = DesktopRelease {
            version: "0.3.0".into(),
            notes: "Faster playback".into(),
            file_name: "setup.exe".into(),
            download_url: "https://example.com/setup.exe".into(),
            page_url: "https://example.com/rel".into(),
            sha256: None,
            size: 1024,
        };
        app.handle_runtime_event(RuntimeEvent::UpdateChecked {
            result: Ok(Some(rel.clone())),
        });
        assert!(matches!(app.update_state, UpdateState::Available(_)));
        let _ = app.update(Message::DownloadUpdate(rel.clone()));
        assert!(matches!(app.update_state, UpdateState::Downloading { .. }));
        app.handle_runtime_event(RuntimeEvent::UpdateDownloadProgress {
            version: "0.3.0".into(),
            progress: 0.5,
        });
        app.handle_runtime_event(RuntimeEvent::UpdateReady {
            release: rel,
            installer_path: PathBuf::from("C:/tmp/setup.exe"),
        });
        assert!(matches!(app.update_state, UpdateState::Ready { .. }));

        // Date grouping headers
        let base_ms = 1_700_000_000_000_i64;
        assert_eq!(day_header_for_ms(base_ms, base_ms), "Today");
        assert_eq!(
            day_header_for_ms(base_ms - 86_400_000, base_ms),
            "Yesterday"
        );
        assert_eq!(
            day_header_for_ms(base_ms - 2 * 86_400_000, base_ms).len(),
            10
        );
    }

    #[test]
    fn queue_drag_reordering_precision_when_scrolled() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.overlay = Overlay::None;
        app.queue = (0..6)
            .map(|i| rl_core::models::Track {
                id: format!("q-{i}"),
                title: format!("Track {i}"),
                ..Default::default()
            })
            .collect();
        app.queue_index = 0;
        app.browse_queue_scroll_y = 144.0;
        app.browse_queue_viewport_h = 400.0;

        let _ = app.update(Message::QueueItemDragStart {
            idx: 4,
            row_win_y: 288.0,
            press_win_y: 322.0,
        });
        let drag = app.queue_drag.expect("drag started");
        assert!((drag.ghost_top - 144.0).abs() < 0.01);

        // First move at exact cursor position must not jump by -scroll_y.
        let _ = app.update(Message::QueueItemDragMove {
            cur_win_y: 278.0,
            list_top_y: 100.0,
        });
        let drag_after_anchor = app.queue_drag.expect("drag still active");
        assert_eq!(drag_after_anchor.idx, 4);
        assert!((drag_after_anchor.ghost_top - 144.0).abs() < 0.01);

        // Drag upward past row 3 midpoint -> swaps Track 4 into slot 3.
        let _ = app.update(Message::QueueItemDragMove {
            cur_win_y: 200.0,
            list_top_y: 100.0,
        });
        assert_eq!(app.queue_drag.expect("drag swapped").idx, 3);
        assert_eq!(app.queue[3].id, "q-4");
        assert_eq!(app.queue[4].id, "q-3");
    }

    #[test]
    fn floating_lyrics_rgba_is_transparent_and_renders_lyrics() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.current_track = Some(rl_core::models::Track {
            id: "tr-pip".into(),
            title: "begged".into(),
            artist: "Olivia Rodrigo".into(),
            ..Default::default()
        });
        app.plain_lyrics = vec![
            rl_lyrics::LyricLine {
                start_ms: 0,
                text: "Careless words melt it away".into(),
            },
            rl_lyrics::LyricLine {
                start_ms: 4_000,
                text: "I'm a penny in a fountain".into(),
            },
        ];
        app.smooth_pos_ms = 500.0;
        app.pip_hover_alpha = 0.0;

        let mut cam = None;
        let (w_px, h_px, rgba, _hits) = crate::app::views_player::render_floating_lyrics_rgba(
            &app, 420.0, 140.0, 1.0, &mut cam,
        );
        assert_eq!((w_px, h_px), (420, 140));
        // Rounded outer corner is strictly transparent (alpha == 0).
        assert_eq!(rgba[3], 0);
        // Unhovered interior corner stays virtually invisible yet hit-testable (alpha <= 1).
        let interior_idx = ((16usize * 420usize) + 24usize) * 4;
        assert!(rgba[interior_idx + 3] <= 1);
        // Rendered lyric glyphs produce crisp opaque pixels.
        let has_bright_lyric_pixel = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .any(|px| px[3] > 180 && px[0] > 180);
        assert!(has_bright_lyric_pixel);

        // Hovered overlay renders translucent dark backdrop & all 5 top-right control hitboxes.
        app.pip_hover_alpha = 1.0;
        let (_, _, rgba_hover, hover_hits) = crate::app::views_player::render_floating_lyrics_rgba(
            &app, 420.0, 140.0, 1.0, &mut cam,
        );
        let hover_bg_a = rgba_hover[interior_idx + 3];
        assert!((80..=160).contains(&hover_bg_a));
        assert!(hover_hits.prev_btn.is_some());
        assert!(hover_hits.play_btn.is_some());
        assert!(hover_hits.next_btn.is_some());
        assert!(hover_hits.restore_btn.is_some());
        assert!(hover_hits.close_btn.is_some());
    }

    #[test]
    fn pause_visuals_in_background_defaults_off() {
        let app = RecordLabsApp::boot_with_mode(true);
        assert!(!app.pause_visuals_in_background);
    }

    #[test]
    fn recap_route_story_navigation_and_save_playlist_work() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let tr = rl_core::models::Track {
            id: "recap-tr-1".into(),
            title: "Supermassive Black Hole".into(),
            artist: "Muse".into(),
            album: "Black Holes and Revelations".into(),
            duration_ms: 210_000,
            ..Default::default()
        };
        let at_ms = rl_store::recap::ymd_to_unix_ms(2026, 5, 10) + 21 * 3_600_000;
        assert!(app.library.record_listen(tr, 210_000, at_ms, 10_000, false));

        let _ = app.update(Message::SetRecapPeriod(RecapPeriod::Year(2026)));
        let _ = app.update(Message::SetRecapSource(RecapSourceFilter::Combined));
        let _ = app.update(Message::OpenRecap);
        assert_eq!(app.route, Route::Recap);
        assert_eq!(app.recap_summary.total_plays, 1);

        let _ = app.update(Message::OpenRecapStory);
        assert!(app.recap_story_open);
        assert_eq!(app.recap_story_slide, 0);
        assert_eq!(app.recap_story_transition, 0.0);

        let _ = app.update(Message::RecapStorySwallowClick);
        assert!(app.recap_story_open);
        assert_eq!(app.recap_story_slide, 0);

        let _ = app.update(Message::RecapStoryNext);
        assert_eq!(app.recap_story_slide, 1);
        assert_eq!(app.recap_story_prev_slide, 0);
        let _ = app.update(Message::RecapStoryPrev);
        assert_eq!(app.recap_story_slide, 0);

        let slide_track = RecordLabsApp::recap_story_track_for_slide(&app.recap_summary, 7);
        assert_eq!(slide_track.map(|t| t.id), Some("recap-tr-1".into()));

        let _ = app.update(Message::EscapePressed);
        assert!(!app.recap_story_open);
        assert_eq!(app.route, Route::Recap);

        let _ = app.update(Message::SaveRecapPlaylist);
        assert!(
            app.library
                .snapshot()
                .playlists
                .iter()
                .any(|p| p.name.starts_with("My 2026 Recap"))
        );

        let _ = app.update(Message::DismissHomeRecapBanner);
        assert!(app.recap_home_dismissed);
    }

    #[test]
    fn recap_auto_sync_and_connect_peer_sync_converge_without_user_config() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let at_ms = rl_store::recap::ymd_to_unix_ms(2026, 7, 15) + 18 * 3_600_000;
        let peer_track = rl_core::models::Track {
            id: "peer-trk-1".into(),
            title: "Starlight".into(),
            artist: "Muse".into(),
            album: "Black Holes and Revelations".into(),
            duration_ms: 240_000,
            ..Default::default()
        };
        let ev = WindowsListenEvent {
            track_id: "peer-trk-1".into(),
            at_ms,
            play_time_ms: 230_000,
            source: "record_labs".into(),
            estimated: false,
        };
        let payload_json =
            build_single_event_recap_sync(&peer_track, &ev).expect("valid single sync json");

        let _ = app.handle_runtime_event(RuntimeEvent::ConnectRecapSync {
            sender: "android-peer-1".into(),
            payload_json,
        });
        let _ = app.update(Message::SetRecapPeriod(RecapPeriod::Year(2026)));
        assert_eq!(app.recap_summary.total_plays, 1);
        assert_eq!(app.recap_summary.top_tracks[0].track.title, "Starlight");

        // Silent YTM sync within ±18h deduplicates cleanly without showing toast errors
        let _ = app.handle_runtime_event(RuntimeEvent::RecapYtmHistoryLoaded {
            entries: vec![rl_ytm::client::DatedHistoryEntry {
                track: peer_track,
                approx_at_ms: at_ms + 3_600_000,
                bucket_label: "Today".into(),
            }],
            error: None,
            silent: true,
        });
        assert_eq!(app.recap_summary.total_plays, 1);
        assert!(app.status_toast.is_none());
    }

    #[test]
    fn speed_dial_seeded_prioritizes_ytm_shelves_dedupes_song_key_and_varies_with_seed() {
        let mk = |id: &str, title: &str, artist: &str| Track {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            ..Default::default()
        };
        let most_played: Vec<Track> = (0..30)
            .map(|i| {
                mk(
                    &format!("mp-{i}"),
                    &format!("Local Hit {i}"),
                    &format!("Artist {i}"),
                )
            })
            .collect();
        let liked: Vec<Track> = (0..10)
            .map(|i| {
                mk(
                    &format!("lk-{i}"),
                    &format!("Liked {i}"),
                    &format!("Singer {i}"),
                )
            })
            .collect();
        let mk_home_track = |tr: Track| HomeItem {
            title: tr.title.clone(),
            subtitle: tr.artist.clone(),
            artwork_url: None,
            track: Some(tr),
            browse_id: None,
            kind: None,
            url: None,
        };
        let mut feed = HomeFeed::default();
        feed.shelves.push(HomeShelf::new(
            "Speed dial",
            (0..8)
                .map(|i| {
                    mk_home_track(mk(
                        &format!("sd-{i}"),
                        &format!("YTM SD {i}"),
                        &format!("YTM Artist {i}"),
                    ))
                })
                .collect(),
            HomeShelfLayout::List,
        ));
        feed.shelves.push(HomeShelf::new(
            "Quick picks",
            vec![
                // Duplicate song title+artist under different ID should be deduped against most_played[0]
                mk_home_track(mk("dup-local-0", "Local Hit 0", "Artist 0")),
                mk_home_track(mk("qp-1", "Quick Pick Fresh", "Fresh Artist")),
            ],
            HomeShelfLayout::List,
        ));

        let a1 = build_speed_dial_items_seeded(&feed, &[], &liked, &[], &most_played, 111);
        let a2 = build_speed_dial_items_seeded(&feed, &[], &liked, &[], &most_played, 111);
        let b = build_speed_dial_items_seeded(&feed, &[], &liked, &[], &most_played, 999);

        let ids_a1: Vec<String> = a1
            .iter()
            .filter_map(|c| match &c.entry {
                SpeedDialEntry::Track(t) => Some(t.id.clone()),
                _ => None,
            })
            .collect();
        let ids_a2: Vec<String> = a2
            .iter()
            .filter_map(|c| match &c.entry {
                SpeedDialEntry::Track(t) => Some(t.id.clone()),
                _ => None,
            })
            .collect();
        let ids_b: Vec<String> = b
            .iter()
            .filter_map(|c| match &c.entry {
                SpeedDialEntry::Track(t) => Some(t.id.clone()),
                _ => None,
            })
            .collect();

        // Deterministic for same seed, varied across different seeds
        assert_eq!(ids_a1, ids_a2);
        assert_ne!(ids_a1, ids_b);
        // YTM Speed dial / Quick picks tracks are sampled even with >=30 local most_played tracks
        assert!(
            ids_a1
                .iter()
                .any(|id| id.starts_with("sd-") || id == "qp-1"),
            "YTM Speed dial/Quick picks tracks were starved: {ids_a1:?}"
        );
        // Duplicate songKey ("Local Hit 0|Artist 0") must never appear twice
        let local_hit_0_count = a1.iter().filter(|c| c.title == "Local Hit 0").count();
        assert!(local_hit_0_count <= 1);
    }

    #[test]
    fn closing_player_overlay_in_video_mode_preserves_mv_frame() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.main_window_focused = true;
        app.main_window_minimized = false;
        app.video_mode = true;
        app.overlay = Overlay::Player;
        app.mv_frame = Some(ImageHandle::from_rgba(2, 2, vec![255; 16]));

        let _ = app.update(Message::CloseOverlay);
        assert_eq!(app.overlay, Overlay::None);
        app.closing_overlay = None;
        app.overlay_anim = 0.0;

        let _ = app.handle_tick();
        assert!(
            app.mv_frame.is_some(),
            "closing player/lyrics overlay must keep video mode alive instead of clearing mv_frame"
        );
    }

    #[test]
    fn recap_story_audio_isolates_from_mini_player_and_stops_on_exit() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let main_track = Track {
            id: "main-tr-1".into(),
            title: "Main Queue Song".into(),
            artist: "Main Artist".into(),
            duration_ms: 190_000,
            ..Default::default()
        };
        let story_track = Track {
            id: "story-tr-1".into(),
            title: "Story Top Song".into(),
            artist: "Story Artist".into(),
            duration_ms: 210_000,
            ..Default::default()
        };
        let at_ms = rl_store::recap::ymd_to_unix_ms(2026, 6, 15) + 20 * 3_600_000;
        assert!(
            app.library
                .record_listen(story_track, 210_000, at_ms, 10_000, false)
        );

        app.current_track = Some(main_track.clone());
        app.queue = vec![main_track.clone()];
        app.queue_index = 0;
        app.muted = false;

        let _ = app.update(Message::SetRecapPeriod(RecapPeriod::Year(2026)));
        let _ = app.update(Message::OpenRecapStory);
        assert!(app.recap_story_open);
        assert_eq!(
            app.recap_story_preview_track
                .as_ref()
                .map(|t| t.id.as_str()),
            Some("story-tr-1")
        );
        // Main player & Mini Player state must remain completely untouched
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("main-tr-1")
        );
        assert_eq!(app.queue.len(), 1);

        let _ = app.update(Message::ToggleRecapStoryMute);
        assert!(app.recap_story_muted);
        assert!(!app.muted, "muting Story must not mute main player");

        let _ = app.update(Message::RecapStoryNext);
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("main-tr-1")
        );

        let _ = app.update(Message::CloseRecapStory);
        assert!(!app.recap_story_open);
        assert!(app.recap_story_preview_track.is_none());
        assert!(app.recap_story_preview_track_id.is_none());
        assert!(!app.runtime.story_player_is_playing());
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("main-tr-1")
        );
    }

    #[test]
    fn catalog_pages_evict_oldest_while_protecting_active_route() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.route = Route::Catalog {
            browse_id: "MPRE-0".into(),
            kind: "album".into(),
            title: "Album 0".into(),
            params: None,
        };
        for idx in 0..30 {
            let key = format!("MPRE-{idx}");
            app.insert_catalog_page(
                key,
                CatalogPageData {
                    title: format!("Album {idx}"),
                    ..CatalogPageData::default()
                },
            );
        }
        assert_eq!(app.catalog_pages.len(), 10);
        assert!(app.catalog_pages.contains_key("MPRE-0"));
        assert!(!app.catalog_pages.contains_key("MPRE-1"));
        assert!(app.catalog_pages.contains_key("MPRE-29"));
    }

    #[test]
    fn recap_story_track_variety_avoids_repeats_across_13_slides() {
        let mut top_tracks = Vec::new();
        for i in 0..15 {
            top_tracks.push(rl_store::recap::RecapTrackStat {
                track: Track {
                    id: format!("tr-{i}"),
                    title: format!("Track {i}"),
                    artist: format!("Artist {}", i % 7),
                    album: format!("Album {}", i % 4),
                    streams: String::new(),
                    artwork_url: None,
                    duration_ms: 195_000,
                    explicit: false,
                    music_video_type: None,
                    is_official: false,
                    local_path: None,
                },
                play_count: 25 - i,
                play_time_ms: 600_000,
            });
        }
        let summary = rl_store::recap::RecapSummary {
            top_tracks,
            top_artists: vec![rl_store::recap::RecapArtistStat {
                name: "Artist 0".into(),
                artwork_url: None,
                play_count: 50,
                play_time_ms: 1_200_000,
                share_pct: 40,
            }],
            top_albums: vec![rl_store::recap::RecapAlbumStat {
                title: "Album 1".into(),
                artist: "Artist 1".into(),
                artwork_url: None,
                play_time_ms: 900_000,
                play_count: 35,
                unique_tracks: 2,
            }],
            ..rl_store::recap::RecapSummary::default()
        };

        let slides: Vec<Track> = (0..crate::app::views_recap::RECAP_STORY_SLIDE_COUNT)
            .filter_map(|s| RecordLabsApp::recap_story_track_for_slide(&summary, s))
            .collect();
        assert_eq!(slides.len(), 13);
        let unique_ids: HashSet<&str> = slides.iter().map(|t| t.id.as_str()).collect();
        assert_eq!(
            unique_ids.len(),
            13,
            "15-track recap should play 13 distinct songs across 13 slides"
        );
        assert_eq!(slides[2].id, "tr-0", "Slide 3 (Top Songs) reveals #1 track");

        // Small library fallback (3 tracks): adjacent slides still never repeat
        let mut small = summary.clone();
        small.top_tracks.truncate(3);
        let small_slides: Vec<Track> = (0..13)
            .filter_map(|s| RecordLabsApp::recap_story_track_for_slide(&small, s))
            .collect();
        assert_eq!(small_slides.len(), 13);
        for w in small_slides.windows(2) {
            assert_ne!(w[0].id, w[1].id, "adjacent slides should not repeat");
        }
    }

    #[test]
    fn compact_layout_breakpoint_matches_kmp() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(1280.0, 800.0);
        assert!(!app.is_compact_layout());

        app.window_size = iced::Size::new(390.0, 844.0);
        assert!(app.is_compact_layout());
        assert!(!app.is_short_portrait());

        app.window_size = iced::Size::new(360.0, 580.0);
        assert!(app.is_compact_layout());
        assert!(app.is_short_portrait());

        // Wide enough height>width tablet on desktop (<1000dp)
        app.window_size = iced::Size::new(820.0, 1080.0);
        assert!(app.is_compact_layout());

        // Huge portrait monitor >= 1000dp stays desktop
        app.window_size = iced::Size::new(1080.0, 1920.0);
        assert!(!app.is_compact_layout());
    }

    #[test]
    fn connect_remote_silencing_preserves_user_volume_slider() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let _ = app.update(Message::VolumeChanged(0.85));
        assert!((app.desired_volume - 0.85).abs() < 1e-4);
        assert!((app.playback.volume - 0.85).abs() < 1e-4);

        let tr = Track {
            id: "t-remote".into(),
            title: "20 Min".into(),
            artist: "Lil Uzi Vert".into(),
            duration_ms: 220_000,
            ..Track::default()
        };
        app.connect_remote_owner_id = Some("phone-1".into());
        app.handle_connect_remote_state(ConnectPlaybackState {
            owner_id: "phone-1".into(),
            track: Some(tr.clone()),
            position_ms: 10_000,
            duration_ms: 220_000,
            is_playing: true,
            sent_at_ms: 0,
            queue: vec![tr],
            queue_index: 0,
            is_ready: true,
            volume_milli: None,
            muted: None,
        });
        assert!(app.connect_local_silenced);
        assert!((app.runtime.playback_snapshot().volume - 0.0).abs() < 1e-4);

        let _ = app.handle_tick();
        assert!(
            (app.playback.volume - 0.85).abs() < 1e-4,
            "volume slider must stay at 0.85 when local output is silenced for remote playback"
        );
        assert!(!app.muted);

        // User moves slider while remote plays: desired_volume updates, local stays silent
        let _ = app.update(Message::VolumeChanged(0.62));
        assert!((app.desired_volume - 0.62).abs() < 1e-4);
        assert!((app.runtime.playback_snapshot().volume - 0.0).abs() < 1e-4);
        let _ = app.handle_tick();
        assert!((app.playback.volume - 0.62).abs() < 1e-4);

        // Returning local ownership restores 0.62 to backend player
        app.handle_connect_local_ownership(Some("t-remote".into()), Some(12_000));
        assert!(!app.connect_local_silenced);
        assert!((app.playback.volume - 0.62).abs() < 1e-4);
        assert!((app.runtime.playback_snapshot().volume - 0.62).abs() < 1e-4);

        // Remote ConnectVolumeSync moves local slider/desired_volume without echoing dirty flag,
        // and standalone mode ignores incoming volume sync completely.
        let _ = app.handle_runtime_event(RuntimeEvent::ConnectVolumeSync {
            volume: 0.34,
            muted: false,
        });
        assert!((app.desired_volume - 0.34).abs() < 1e-4);
        assert!((app.playback.volume - 0.34).abs() < 1e-4);
        assert!(!app.connect_volume_dirty);

        app.connect_standalone_mode = true;
        let _ = app.handle_runtime_event(RuntimeEvent::ConnectVolumeSync {
            volume: 0.91,
            muted: false,
        });
        assert!((app.desired_volume - 0.34).abs() < 1e-4);
        app.connect_standalone_mode = false;

        // Throttled rapid second volume change sets connect_volume_dirty -> wakes high-fps tick
        // even when connect_devices list hasn't populated yet.
        app.connect_devices.clear();
        let _ = app.update(Message::VolumeChanged(0.50));
        let _ = app.update(Message::VolumeChanged(0.55));
        assert!(app.connect_volume_dirty);
        assert!(app.needs_high_fps_tick());
    }

    #[test]
    fn portrait_queue_lyrics_button_closes_queue_from_both_player_and_lyrics() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(420.0, 840.0);
        assert!(app.is_compact_layout());

        // Case 1: Queue opened over Player, then user taps Lyrics button.
        let _ = app.update(Message::OpenOverlay(Overlay::Player));
        app.player_queue_open = true;
        let _ = app.update(Message::OpenOverlay(Overlay::Lyrics));
        assert_eq!(app.overlay, Overlay::Lyrics);
        assert!(!app.player_queue_open);
        assert!(app.overlay_swap_from.is_none());

        // Case 2: Queue opened while already on Lyrics, then user taps Lyrics button.
        app.player_queue_open = true;
        let _ = app.update(Message::OpenOverlay(Overlay::Lyrics));
        assert_eq!(app.overlay, Overlay::Lyrics);
        assert!(!app.player_queue_open);
    }

    #[test]
    fn compact_sheet_flight_active_matches_dock_handoff_windows() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(420.0, 840.0);
        assert!(app.is_compact_layout());

        // Settled closed -> no movement or flight
        assert!(!app.is_compact_sheet_moving());
        assert!(!app.is_compact_sheet_flight_active());

        // Active flight in flight range (0.002 < anim < 0.992)
        app.overlay = Overlay::Player;
        app.overlay_anim = 0.50;
        assert!(app.is_compact_sheet_moving());
        assert!(app.is_compact_sheet_flight_active());

        // Settled open (>= 0.992) -> flight ended
        app.overlay_anim = 0.995;
        assert!(!app.is_compact_sheet_moving());
        assert!(!app.is_compact_sheet_flight_active());

        // Negative overshoot dock bounce on close -> moving for bounce, flight INACTIVE so dock shows real art/text
        app.overlay = Overlay::None;
        app.closing_overlay = Some(Overlay::Player);
        app.overlay_anim = -0.02;
        assert!(app.is_compact_sheet_moving());
        assert!(!app.is_compact_sheet_flight_active());
    }

    #[test]
    fn library_sync_error_sets_library_banner_not_home_toast() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.library_sync_in_flight = true;
        app.handle_runtime_event(RuntimeEvent::AccountLibrarySynced {
            liked: Vec::new(),
            playlists: Vec::new(),
            complete: false,
            history: Vec::new(),
            account_view: false,
            error: Some("Could not refresh your YouTube Music library right now".into()),
        });
        assert!(!app.library_sync_in_flight);
        assert!(
            app.status_toast.is_none(),
            "library refresh failure must not leak onto Home via status_toast"
        );
        assert_eq!(
            app.library_sync_banner
                .as_ref()
                .map(|(msg, _)| msg.as_str()),
            Some("Could not refresh your YouTube Music library right now")
        );
    }

    #[test]
    fn page_transitions_cover_catalog_zoom_open_root_fade_and_push_pop() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        assert_eq!(app.page_transition, PageTransitionKind::None);
        assert!(app.previous_route.is_none());

        // Catalog pages (Album, Playlist, Artist) unify on ZoomOpen without separate album_flight.
        let album_route = Route::Catalog {
            browse_id: "MPREb_test".into(),
            kind: "Album".into(),
            title: "Test Album".into(),
            params: None,
        };
        let _ = app.update(Message::Navigate(album_route.clone()));
        assert_eq!(app.page_transition, PageTransitionKind::ZoomOpen);
        assert_eq!(app.previous_route, Some(Route::Home));
        assert!((app.page_anim - 0.0).abs() < 1e-4);

        // Navigating back transitions via Pop and retains the exiting route in previous_route.
        let _ = app.update(Message::NavigateBack);
        assert_eq!(app.page_transition, PageTransitionKind::Pop);
        assert_eq!(app.route, Route::Home);
        assert_eq!(app.previous_route, Some(album_route));

        // Navigating between root tabs uses Fade; navigating to a subpage uses Push.
        let _ = app.update(Message::Navigate(Route::Profile));
        assert_eq!(app.page_transition, PageTransitionKind::Fade);
        assert_eq!(app.previous_route, Some(Route::Home));

        let _ = app.update(Message::Navigate(Route::SettingsMenu));
        assert_eq!(app.page_transition, PageTransitionKind::Push);
        assert_eq!(app.previous_route, Some(Route::Profile));

        // Switching back to a root tab from a subpage uses crisp Fade.
        let _ = app.update(Message::SwitchRootTab(Route::LibraryRoot));
        assert_eq!(app.page_transition, PageTransitionKind::Fade);
        assert_eq!(app.previous_route, Some(Route::SettingsMenu));

        // Settling clears previous_route and resets transition kind.
        app.page_anim = 0.98;
        app.last_frame = Instant::now() - std::time::Duration::from_millis(50);
        let _ = app.handle_tick();
        assert_eq!(app.page_transition, PageTransitionKind::None);
        assert!(app.previous_route.is_none());
    }

    #[test]
    fn compact_scroll_collapses_dock_and_hides_header_and_android_back_unwinds_settings() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(393.0, 875.0);
        app.current_track = Some(Track {
            id: "t_dock".into(),
            title: "Test".into(),
            artist: "Artist".into(),
            ..Track::default()
        });

        let _ = app.update(Message::PageScrolled(180.0));
        assert!(app.compact_dock_collapsed);
        assert!(app.compact_past_header);
        assert_eq!(app.compact_header_hide_target(), 1.0);
        assert_eq!(app.compact_dock_collapse_target(), 1.0);

        for _ in 0..45 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(16);
            let _ = app.handle_tick();
        }
        assert!(app.compact_dock_collapse_anim > 0.9);
        assert!(app.compact_header_hide_anim > 0.9);

        let _ = app.update(Message::PageScrolled(120.0));
        assert!(!app.compact_dock_collapsed);
        assert_eq!(app.compact_header_hide_target(), 0.0);
        assert_eq!(app.compact_dock_collapse_target(), 0.0);

        let _ = app.update(Message::Navigate(Route::Profile));
        let _ = app.update(Message::Navigate(Route::SettingsMenu));
        let _ = app.update(Message::Navigate(Route::Settings(
            SettingsSection::Appearance,
        )));
        app.back_stack.clear();
        let _ = app.handle_runtime_event(RuntimeEvent::AndroidBackPressed);
        assert_eq!(app.route, Route::SettingsMenu);
        let _ = app.handle_runtime_event(RuntimeEvent::AndroidBackPressed);
        assert_eq!(app.route, Route::Profile);
    }

    #[test]
    fn speed_dial_click_keeps_items_stable_and_refresh_rotates_once() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let items = (0..12)
            .map(|i| {
                let tr = Track {
                    id: format!("hist_{i}"),
                    title: format!("Song {i}"),
                    artist: format!("Artist {i}"),
                    ..Track::default()
                };
                HomeItem {
                    title: tr.title.clone(),
                    subtitle: tr.artist.clone(),
                    artwork_url: None,
                    track: Some(tr),
                    browse_id: None,
                    kind: None,
                    url: None,
                }
            })
            .collect();
        app.home_feed
            .shelves
            .push(HomeShelf::new("Speed dial", items, HomeShelfLayout::List));
        app.rebuild_speed_dial_cells();
        assert!(!app.speed_dial_cells.is_empty());
        let initial_ids: Vec<Option<String>> = app
            .speed_dial_cells
            .iter()
            .map(|c| match &c.entry {
                SpeedDialEntry::Track(t) => Some(t.id.clone()),
                _ => None,
            })
            .collect();

        // Clicking a Speed Dial cell must NOT mutate speed_dial_cells or bump seed.
        let seed_before = app.speed_dial_seed;
        let _ = app.update(Message::OpenSpeedDialCell(0));
        assert_eq!(app.speed_dial_seed, seed_before);
        let after_click_ids: Vec<Option<String>> = app
            .speed_dial_cells
            .iter()
            .map(|c| match &c.entry {
                SpeedDialEntry::Track(t) => Some(t.id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(after_click_ids, initial_ids);

        // Triggering refresh rotates once on HomeLoaded(append: false), not prematurely on RefreshHome.
        let _ = app.update(Message::RefreshHome);
        assert!(app.speed_dial_refresh_pending);
        assert_eq!(app.speed_dial_seed, seed_before);

        app.handle_runtime_event(RuntimeEvent::HomeLoaded {
            append: false,
            feed: Ok(HomeFeed {
                chips: vec![],
                shelves: vec![],
                continuation: None,
            }),
        });
        assert!(!app.speed_dial_refresh_pending);
        assert_ne!(app.speed_dial_seed, seed_before);

        // Repeat HomeLoaded without RefreshHome or append pagination must not rotate Speed Dial again.
        let seed_after_refresh = app.speed_dial_seed;
        app.handle_runtime_event(RuntimeEvent::HomeLoaded {
            append: false,
            feed: Ok(HomeFeed {
                chips: vec![],
                shelves: vec![],
                continuation: None,
            }),
        });
        assert_eq!(app.speed_dial_seed, seed_after_refresh);

        app.handle_runtime_event(RuntimeEvent::HomeLoaded {
            append: true,
            feed: Ok(HomeFeed {
                chips: vec![],
                shelves: vec![],
                continuation: None,
            }),
        });
        assert_eq!(app.speed_dial_seed, seed_after_refresh);
    }

    #[test]
    fn dock_tab_drag_start_and_move_animate_pill_smoothly_without_snap() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.dock_pill_pos = 0.0;
        app.dock_pill_held = 0.0;

        let _ = app.update(Message::DockTabDragStart(0.45));
        assert!(app.dock_pill_dragging);
        assert!(
            app.dock_pill_held < 0.1,
            "dock_pill_held must not snap immediately on drag start"
        );
        assert!(
            app.dock_pill_pos < 0.1,
            "dock_pill_pos must not snap immediately on drag start"
        );

        let _ = app.update(Message::DockTabDragMove(0.25));
        for _ in 0..8 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(16);
            let _ = app.handle_tick();
        }
        assert!(app.dock_pill_held > 0.25);
        assert!(app.dock_pill_pos > 0.10 && app.dock_pill_pos <= 0.30);
    }

    #[test]
    fn lyrics_loading_crossfades_smoothly_into_fetched_content() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let track = Track {
            id: "lyr_test".into(),
            title: "Test".into(),
            artist: "Tester".into(),
            ..Track::default()
        };
        app.fetch_lyrics_for(&track);
        assert!(app.lyrics_loading);
        assert!((app.lyrics_content_fade - 0.0).abs() < 1e-4);

        for _ in 0..10 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(16);
            let _ = app.handle_tick();
        }
        assert!(app.lyrics_loading_fade > 0.8);

        app.apply_lyrics_result(Ok(LyricsResult {
            lyrics: "[00:01.00] Hello world".into(),
            provider: "Test".into(),
            manually_selected: false,
            songwriters: Vec::new(),
        }));
        assert!(!app.lyrics_loading);
        assert!(
            app.lyrics_loading_fade > 0.5,
            "loading message should overlap briefly instead of cutting abruptly"
        );
        assert!((app.lyrics_content_fade - 0.0).abs() < 1e-4);

        for _ in 0..25 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(16);
            let _ = app.handle_tick();
        }
        assert!(app.lyrics_loading_fade < 0.05);
        assert!(app.lyrics_content_fade > 0.95);
    }

    #[test]
    fn lyrics_font_size_separates_portrait_and_landscape_with_portrait_default_28() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        assert_eq!(app.lyrics_font_size_narrow, 28.0);
        assert_eq!(app.lyrics_font_size, 36.0);

        // Portrait uses narrow config (default 28 sp) independently of landscape.
        app.window_size = iced::Size::new(420.0, 840.0);
        assert_eq!(app.effective_lyrics_font_size(), 28.0);
        let _ = app.update(Message::SetLyricsFontSizeNarrow(52.0));
        assert_eq!(app.effective_lyrics_font_size(), 52.0);
        assert_eq!(app.lyrics_font_size, 36.0);

        // Landscape uses wide config independently of portrait changes.
        app.window_size = iced::Size::new(1440.0, 900.0);
        assert_eq!(app.effective_lyrics_font_size(), 36.0);
        let _ = app.update(Message::SetLyricsFontSize(44.0));
        assert_eq!(app.effective_lyrics_font_size(), 44.0);

        // Switching back to portrait restores user's portrait setting, and reset returns 28.0.
        app.window_size = iced::Size::new(420.0, 840.0);
        assert_eq!(app.effective_lyrics_font_size(), 52.0);
        let _ = app.update(Message::ResetLyricsFontSize(false));
        assert_eq!(app.effective_lyrics_font_size(), 28.0);
        assert_eq!(app.lyrics_font_size, 44.0);
    }

    #[test]
    fn apply_portrait_cover_fade_fast_crops_vertical_and_feathers_bottom() {
        let src_w = 100_u32;
        let src_h = 100_u32;
        let rgba = vec![255_u8; (src_w * src_h * 4) as usize];
        // Wide box (aspect 2.0 > 1.0): slices height to ~50 rows without resampling.
        let (ow, oh, faded) = super::super::views_player::apply_portrait_cover_fade_fast(
            rgba, src_w, src_h, 400.0, 200.0,
        );
        assert_eq!(ow, 100);
        assert_eq!(oh, 50);
        assert_eq!(faded.len(), (ow * oh * 4) as usize);
        // Top row untouched (alpha 255), very bottom row faded to 0.
        assert_eq!(faded[3], 255);
        assert_eq!(faded[faded.len() - 1], 0);
    }

    #[test]
    fn listen_together_identity_fills_default_and_preserves_custom_nickname() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        assert_eq!(app.listen_username, "Listener");

        // Signing in with Google populates Listen Together username when still at default "Listener".
        app.account_profile = Some(GoogleAccountProfile {
            name: "Benyek Kebenyek".into(),
            email: Some("benyek@example.com".into()),
            channel_handle: Some("@kebenyek".into()),
            photo_url: None,
        });
        app.sync_listen_together_identity_from_account();
        assert_eq!(app.listen_username, "Benyek Kebenyek");

        // User-customized nickname must be preserved across subsequent account validations.
        let _ = app.update(Message::ListenUsernameChanged("DJ Kebenyek".into()));
        app.sync_listen_together_identity_from_account();
        assert_eq!(app.listen_username, "DJ Kebenyek");
    }

    #[test]
    fn profile_sync_merges_settings_and_pins_while_protecting_local_keys_and_custom_lt_name() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.listen_username = "CustomNick".into();
        app.prefs.put_string("listenUsername", "CustomNick");
        app.prefs.put_string("googleCookie", "LOCAL_SECRET_COOKIE");
        let _ = app.update(Message::SetLyricsFontSize(34.0));
        let _ = app.update(Message::SetLyricsFontSizeNarrow(26.0));

        let outgoing = app.build_profile_sync_payload(false);
        assert!(!outgoing.prefs.contains_key("lyricsTextSize"));
        assert!(!outgoing.prefs.contains_key("lyricsTextSizeLandscape"));
        assert!(!outgoing.prefs.contains_key("lyricsFontSizePx"));

        let incoming = rl_connect::pairing::ProfileSyncPayload {
            updated_at_ms: 99_000,
            request_reply: false,
            prefs: [
                ("lyricsTextSize".to_string(), "38".to_string()),
                ("lyricsTextSizeLandscape".to_string(), "46".to_string()),
                ("lyricsFontSizePx".to_string(), "50".to_string()),
                ("lyricsFontStyle".to_string(), "classic".to_string()),
                ("listenUsername".to_string(), "OtherDeviceName".to_string()),
                ("googleCookie".to_string(), "POISON_COOKIE".to_string()),
                (
                    "customLyricsByTrack".to_string(),
                    r#"{"trk_c":"[00:05.00] Custom synced line"}"#.to_string(),
                ),
            ]
            .into_iter()
            .collect(),
            pinned_tracks: vec![Track {
                id: "pin_sync_1".into(),
                title: "Synced Pin".into(),
                artist: "Artist".into(),
                ..Track::default()
            }],
        };

        let changed = app.apply_profile_sync_payload(&incoming);
        assert!(changed >= 2);
        // Lyrics font sizes are strictly per-device and never overwritten by profile sync.
        assert_eq!(app.lyrics_font_size_narrow, 26.0);
        assert_eq!(app.lyrics_font_size, 34.0);
        assert_eq!(app.lyrics_font_style, "classic");
        assert_eq!(
            app.custom_lyrics_by_track.get("trk_c").map(String::as_str),
            Some("[00:05.00] Custom synced line")
        );
        // Custom Listen Together nickname and local secrets remain protected.
        assert_eq!(app.listen_username, "CustomNick");
        assert_eq!(app.prefs.get("googleCookie"), Some("LOCAL_SECRET_COOKIE"));
        assert!(
            app.library
                .snapshot()
                .pinned
                .iter()
                .any(|t| t.id == "pin_sync_1")
        );
    }

    #[test]
    fn artist_click_in_overlay_closes_player_before_navigating() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.open_overlay(Overlay::Player);
        app.overlay_anim = 1.0;

        let track = Track {
            id: "trk_art".into(),
            title: "Some Song".into(),
            artist: "NIKI".into(),
            ..Track::default()
        };
        let _ = app.update(Message::OpenTrackArtist(track));
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.closing_overlay, Some(Overlay::Player));
        assert_eq!(app.route, Route::Home);

        // Resolved artist arrives mid-close -> buffered until close animation completes.
        app.handle_runtime_event(RuntimeEvent::TrackArtistResolved {
            artist: "NIKI".into(),
            browse_id: Some("UC_NIKI".into()),
            title: "NIKI".into(),
        });
        assert!(app.closing_overlay.is_some());
        assert_eq!(app.route, Route::Home);

        // Advance frames until close settles.
        for _ in 0..80 {
            if app.closing_overlay.is_none() {
                break;
            }
            app.last_frame = Instant::now() - Duration::from_millis(16);
            let _ = app.handle_tick();
        }
        assert!(app.closing_overlay.is_none());
        assert_eq!(
            app.route,
            Route::Catalog {
                browse_id: "UC_NIKI".into(),
                kind: "Artist".into(),
                title: "NIKI".into(),
                params: None,
            }
        );
    }

    #[test]
    fn landscape_mini_player_drag_up_and_drag_down_morph_realtime() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(1280.0, 820.0);
        app.current_track = Some(Track {
            id: "trk_morph".into(),
            title: "Prima".into(),
            artist: "ADELA".into(),
            duration_ms: 180_000,
            ..Track::default()
        });
        assert!(!app.is_landscape_artwork_morph_active());

        // Drag upward from mini player -> opens overlay immediately in interactive drag mode.
        let _ = app.update(Message::GlobalCursorMoved(400.0, 760.0));
        let _ = app.update(Message::MiniPlayerDragBegin {
            start_y: 770.0,
            current_y: 760.0,
        });
        assert_eq!(app.overlay, Overlay::Player);
        assert!(app.mini_drag_opening);
        assert!(app.overlay_anim > 0.0);
        assert!(app.is_landscape_artwork_morph_active());

        // Continue pulling past total_travel -> morph finishes into resting full-screen player.
        let total_up = app.overlay_drag_open_travel(Overlay::Player);
        let _ = app.update(Message::GlobalCursorMoved(
            400.0,
            (770.0 - total_up - 10.0).max(0.0),
        ));
        assert!((app.overlay_anim - 1.0).abs() < 1e-4);
        assert!(!app.is_landscape_artwork_morph_active());
        let _ = app.update(Message::GlobalMouseLeftReleased);
        assert!(!app.mini_drag_opening);
        assert_eq!(app.overlay, Overlay::Player);

        // Drag down -> morphs smoothly toward mini player without jumping on release.
        let rest_m = app.landscape_morph_metrics(Overlay::Player);
        let _ = app.update(Message::OverlayDragBegin {
            start_y: 200.0,
            from_pill: false,
        });
        let _ = app.update(Message::GlobalCursorMoved(
            400.0,
            200.0 + rest_m.touch_y + 120.0,
        ));
        assert!(app.is_landscape_artwork_morph_active());
        if super::super::UNIFIED_LANDSCAPE_SHEET_MORPH {
            let drag_m = app.landscape_unified_morph_metrics(Overlay::Player);
            assert!(drag_m.t < 0.85 && drag_m.t > 0.05);
            let _ = app.update(Message::GlobalMouseLeftReleased);
            assert_eq!(app.overlay, Overlay::None);
            assert_eq!(app.closing_overlay, Some(Overlay::Player));
            let release_m = app.landscape_unified_morph_metrics(Overlay::Player);
            assert!((release_m.card_y - drag_m.card_y).abs() < 1.5);
        } else {
            let drag_m = app.landscape_morph_metrics(Overlay::Player);
            assert!(drag_m.morph > 0.2);

            let _ = app.update(Message::GlobalMouseLeftReleased);
            assert_eq!(app.overlay, Overlay::None);
            assert_eq!(app.closing_overlay, Some(Overlay::Player));
            let release_m = app.landscape_morph_metrics(Overlay::Player);
            assert!((release_m.sheet_y - drag_m.sheet_y).abs() < 1.5);
        }
    }

    #[test]
    fn landscape_queue_drawer_closes_and_reopens_with_mini_player_preserving_toggle_state() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(1280.0, 820.0);
        app.current_track = Some(Track {
            id: "trk_qsync".into(),
            title: "Track One".into(),
            artist: "Artist A".into(),
            duration_ms: 180_000,
            ..Track::default()
        });
        let _ = app.update(Message::OpenOverlay(Overlay::Player));
        app.overlay_anim = 1.0;
        app.player_queue_open = true;
        app.player_queue_anim = 1.0;

        let open_w = app.landscape_overlay_queue_width(Overlay::Player);
        assert!(open_w >= 260.0);

        // Dragging down toward mini player: legacy morph shrinks effective queue width live,
        // while Option 1 unified container-transform locks it at full width inside the clipped
        // card so artwork and lyrics never shift sideways mid-flight.
        let _ = app.update(Message::OverlayDragBegin {
            start_y: 120.0,
            from_pill: false,
        });
        let _ = app.update(Message::GlobalCursorMoved(400.0, 320.0));
        let mid_w = app.landscape_overlay_queue_width(Overlay::Player);
        if super::super::UNIFIED_LANDSCAPE_SHEET_MORPH {
            assert!((mid_w - open_w).abs() < 0.5);
        } else {
            assert!(mid_w > 0.0 && mid_w < open_w);
        }

        // Closing overlay keeps player_queue_open and player_queue_anim preserved.
        let _ = app.update(Message::CloseOverlay);
        app.overlay_anim = 0.0;
        assert!(app.player_queue_open);
        assert!((app.player_queue_anim - 1.0).abs() < 1e-4);
        if super::super::UNIFIED_LANDSCAPE_SHEET_MORPH {
            assert!((app.landscape_overlay_queue_width(Overlay::Player) - open_w).abs() < 0.5);
        } else {
            assert!(app.landscape_overlay_queue_width(Overlay::Player) < 0.01);
        }

        // Reopening overlay preserves Queue open at exact resting width alongside mini player.
        let _ = app.update(Message::OpenOverlay(Overlay::Player));
        app.overlay_anim = 0.75;
        let reopen_mid_w = app.landscape_overlay_queue_width(Overlay::Player);
        if super::super::UNIFIED_LANDSCAPE_SHEET_MORPH {
            assert!((reopen_mid_w - open_w).abs() < 0.5);
        } else {
            assert!(reopen_mid_w > 0.0 && reopen_mid_w < open_w);
        }
        app.overlay_anim = 1.0;
        assert!((app.landscape_overlay_queue_width(Overlay::Player) - open_w).abs() < 0.5);
    }

    #[test]
    fn quick_picks_and_search_single_track_route_as_single_radio_while_library_queues_sequentially()
    {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let t1 = Track {
            id: "t1".into(),
            title: "One".into(),
            artist: "A".into(),
            ..Track::default()
        };
        let t2 = Track {
            id: "t2".into(),
            title: "Two".into(),
            artist: "B".into(),
            ..Track::default()
        };
        // Single-track PlayQueueList (used by Quick Picks / Search) behaves identically to PlayTrack
        let _ = app.update(Message::PlayQueueList(vec![t1.clone()], 0));
        assert_eq!(app.queue.len(), 1);
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("t1")
        );
        assert!(app.radio_prefill_in_flight);

        // Multi-track PlayQueueList (used by Library / Playlists / Albums) queues sequentially
        let _ = app.update(Message::PlayQueueList(vec![t1, t2], 1));
        assert_eq!(app.queue.len(), 2);
        assert_eq!(app.queue_index, 1);
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("t2")
        );
    }

    #[test]
    fn recap_ytm_history_loaded_retries_when_empty_and_locks_on_data() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        assert!(!app.recap_auto_synced);

        let _ = app.handle_runtime_event(RuntimeEvent::RecapYtmHistoryLoaded {
            entries: Vec::new(),
            error: Some("Transient".into()),
            silent: true,
        });
        assert!(
            !app.recap_auto_synced,
            "empty history fetch must not permanently disable future Recap YTM retries"
        );

        let _ = app.handle_runtime_event(RuntimeEvent::RecapYtmHistoryLoaded {
            entries: vec![rl_ytm::client::DatedHistoryEntry {
                track: Track {
                    id: "ytm_1".into(),
                    title: "Blue".into(),
                    artist: "Billie Eilish".into(),
                    duration_ms: 210_000,
                    ..Track::default()
                },
                approx_at_ms: 1_796_500_000_000,
                bucket_label: "Today".into(),
            }],
            error: None,
            silent: true,
        });
        assert!(app.recap_auto_synced);
    }

    #[test]
    fn play_existing_queue_index_uses_single_shot_pin_without_multiframe_snap() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(1280.0, 820.0);
        let mk = |id: &str| Track {
            id: id.into(),
            title: id.into(),
            artist: "Artist".into(),
            ..Track::default()
        };
        app.queue = vec![mk("q0"), mk("q1"), mk("q2")];
        app.play_existing_queue_index(2);
        assert_eq!(app.queue_index, 2);
        assert!(app.player_queue_pin_attempts <= 1);
        assert!(app.browse_queue_pin_attempts <= 1);
    }

    #[test]
    fn queue_blur_handle_never_falls_back_to_sharp_artwork() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.current_track = Some(Track {
            id: "trk_a".into(),
            title: "Track A".into(),
            artist: "Artist".into(),
            artwork_url: Some("https://example.com/a.jpg".into()),
            ..Track::default()
        });
        let solid_a = vec![180u8; 4 * 4 * 4];
        app.refresh_current_blur_from_rgba("https://example.com/a.jpg", &solid_a, 4, 4);
        assert!(app.current_queue_blur_handle().is_some());

        // Switch track to B whose sharp artwork is cached, but blur isn't built yet.
        let b_url = "https://example.com/b.jpg".to_string();
        let sharp_b = ImageHandle::from_rgba(2, 2, vec![255u8; 2 * 2 * 4]);
        app.artwork_cache.insert(
            b_url.clone(),
            CachedArtwork {
                handle: sharp_b.clone(),
                palette: [0.0; 64],
                accent_color: Color::WHITE,
                width: 2,
                height: 2,
                high_res: true,
                last_used_seq: 1,
            },
        );
        app.current_track = Some(Track {
            id: "trk_b".into(),
            title: "Track B".into(),
            artist: "Artist".into(),
            artwork_url: Some(b_url),
            ..Track::default()
        });
        let returned = app
            .current_queue_blur_handle()
            .expect("should keep previous blurred handle");
        assert_ne!(
            returned, sharp_b,
            "current_queue_blur_handle must never fall back to sharp artwork"
        );
    }

    #[test]
    fn trim_artwork_cache_preserves_speed_dial_and_home_shelves() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let mk_entry = |seq: u64| CachedArtwork {
            handle: ImageHandle::from_rgba(1, 1, vec![0, 0, 0, 255]),
            palette: [0.0; 64],
            accent_color: Color::BLACK,
            width: 1,
            height: 1,
            high_res: false,
            last_used_seq: seq,
        };
        let sd_url = "https://example.com/speed-dial.jpg".to_string();
        let home_url = "https://example.com/home-shelf.jpg".to_string();
        let qp_late_url = "https://example.com/quick-picks-20.jpg".to_string();
        app.speed_dial_cells.push(SpeedDialCell {
            title: "Dial".into(),
            subtitle: "Sub".into(),
            artwork_url: Some(sd_url.clone()),
            entry: SpeedDialEntry::Catalog {
                browse_id: "b1".into(),
                kind: "Album".into(),
                title: "Dial".into(),
                subtitle: "Sub".into(),
                artwork_url: Some(sd_url.clone()),
            },
        });
        let mut qp_items: Vec<rl_ytm::models::HomeItem> = (0..22)
            .map(|i| rl_ytm::models::HomeItem {
                title: format!("QP {i}"),
                subtitle: "Artist".into(),
                artwork_url: None,
                track: Some(Track {
                    id: format!("qp_{i}"),
                    title: format!("QP {i}"),
                    artist: "Artist".into(),
                    artwork_url: Some(if i == 20 {
                        qp_late_url.clone()
                    } else {
                        home_url.clone()
                    }),
                    ..Track::default()
                }),
                browse_id: None,
                kind: Some("Song".into()),
                url: None,
            })
            .collect();
        qp_items.push(rl_ytm::models::HomeItem {
            title: "Pick".into(),
            subtitle: "Artist".into(),
            artwork_url: Some(home_url.clone()),
            track: None,
            browse_id: None,
            kind: Some("Song".into()),
            url: None,
        });
        app.home_feed.shelves.push(rl_ytm::models::HomeShelf {
            title: "Quick picks".into(),
            items: qp_items,
            layout: rl_ytm::models::HomeShelfLayout::List,
            more_browse_id: None,
            more_params: None,
        });
        app.artwork_cache.insert(sd_url.clone(), mk_entry(1));
        app.artwork_cache.insert(home_url.clone(), mk_entry(2));
        app.artwork_cache.insert(qp_late_url.clone(), mk_entry(3));
        for i in 0..700 {
            app.artwork_cache
                .insert(format!("https://example.com/old-{i}.jpg"), mk_entry(i + 10));
        }
        app.trim_artwork_cache();
        assert!(app.artwork_cache.contains_key(&sd_url));
        assert!(app.artwork_cache.contains_key(&home_url));
        assert!(app.artwork_cache.contains_key(&qp_late_url));
        assert!(app.artwork_cache.len() <= 320);
    }

    #[test]
    fn queue_item_swipe_clears_reorder_drag_state() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let mk = |id: &str| Track {
            id: id.into(),
            title: id.into(),
            artist: "Artist".into(),
            ..Track::default()
        };
        app.queue = vec![mk("q0"), mk("q1"), mk("q2")];
        app.queue_drag = Some(QueueDragState {
            idx: 1,
            grab_offset_y: 12.0,
            cur_win_y: 100.0,
            ghost_top: 88.0,
            list_top_y: Some(20.0),
        });
        let _ = app.update(Message::QueueItemSwipe { idx: 1, dx: -36.0 });
        assert!(app.queue_drag.is_none());
        assert_eq!(app.queue_swipe_row, Some((1, -36.0)));
    }

    #[test]
    fn pip_unhovered_frame_renders_soft_shadow_halo() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.current_track = Some(Track {
            id: "pip_1".into(),
            title: "Hello".into(),
            artist: "World".into(),
            ..Track::default()
        });
        app.pip_hovered = false;
        app.pip_hover_alpha = 0.0;
        app.lyrics_result = Some(rl_lyrics::providers::LyricsResult {
            lyrics: "[00:00.00] Hello".into(),
            provider: "Paxsenix".into(),
            manually_selected: false,
            songwriters: Vec::new(),
        });
        let mut cam = None;
        let (_w, _h, rgba, _hits) = crate::app::views_player::render_floating_lyrics_rgba(
            &app, 420.0, 140.0, 1.0, &mut cam,
        );
        let mut has_dark_shadow = false;
        let mut has_bright_glyph = false;
        for px in rgba.as_chunks::<4>().0 {
            let max_rgb = px[0].max(px[1]).max(px[2]);
            let a = px[3];
            if a > 25 && max_rgb < 16 {
                has_dark_shadow = true;
            }
            if a > 120 && max_rgb > 160 {
                has_bright_glyph = true;
            }
        }
        assert!(
            has_bright_glyph,
            "PiP lyrics should render visible white glyph pixels"
        );
        assert!(
            has_dark_shadow,
            "unhovered PiP lyrics should render soft dark shadow halo pixels"
        );
    }

    #[test]
    fn recent_artwork_rgba_skips_wide_banners_and_caps_at_six() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.queue = (0..10)
            .map(|i| Track {
                id: format!("q{i}"),
                title: format!("T{i}"),
                artist: "Artist".into(),
                artwork_url: Some(format!("https://example.com/q{i}.jpg")),
                ..Track::default()
            })
            .collect();
        app.queue_index = 0;

        // Wide banner (>640px) not current should NOT be stored in recent_artwork_rgba
        let _ = app.handle_runtime_event(RuntimeEvent::ArtworkLoaded {
            url: "https://example.com/banner.jpg".into(),
            rgba: vec![1u8; 4 * 10],
            width: 1280,
            height: 720,
            high_res: true,
            palette: [0.0; 64],
            accent_argb: 0xFFFFFFFF,
        });
        assert!(app.recent_artwork_rgba.is_empty());

        // Queue window artworks (<= 640px) get stored and capped at 6
        for i in 0..9 {
            let _ = app.handle_runtime_event(RuntimeEvent::ArtworkLoaded {
                url: format!("https://example.com/q{i}.jpg"),
                rgba: vec![2u8; 4 * 4],
                width: 160,
                height: 160,
                high_res: false,
                palette: [0.0; 64],
                accent_argb: 0xFFFFFFFF,
            });
        }
        assert_eq!(app.recent_artwork_rgba.len(), 2);
    }

    #[test]
    fn trim_artwork_cache_retains_portrait_queue_history_and_visible_upnext() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(390.0, 844.0);
        app.player_queue_open = true;
        app.portrait_queue_viewport_h = 560.0;
        let hist_track = Track {
            id: "hist_keep".into(),
            title: "Hist".into(),
            artist: "Artist".into(),
            artwork_url: Some("https://example.com/hist_keep.jpg".into()),
            ..Track::default()
        };
        let _ = app
            .library
            .record_listen(hist_track, 210_000, now_ms(), 10_000, false);
        app.queue = vec![
            Track {
                id: "cur".into(),
                title: "Cur".into(),
                artist: "Artist".into(),
                artwork_url: Some("https://example.com/cur.jpg".into()),
                ..Track::default()
            },
            Track {
                id: "up0".into(),
                title: "Up0".into(),
                artist: "Artist".into(),
                artwork_url: Some("https://example.com/up0.jpg".into()),
                ..Track::default()
            },
        ];
        app.queue_index = 0;

        for url in [
            "https://example.com/hist_keep.jpg",
            "https://example.com/cur.jpg",
            "https://example.com/up0.jpg",
        ] {
            let _ = app.handle_runtime_event(RuntimeEvent::ArtworkLoaded {
                url: url.into(),
                rgba: vec![9u8; 4 * 16 * 16],
                width: 16,
                height: 16,
                high_res: false,
                palette: [0.0; 64],
                accent_argb: 0xFFFFFFFF,
            });
        }
        // Flood cache past MAX_ARTWORK_CACHE so trim runs
        for i in 0..80 {
            let _ = app.handle_runtime_event(RuntimeEvent::ArtworkLoaded {
                url: format!("https://example.com/flood_{i}.jpg"),
                rgba: vec![1u8; 4 * 16 * 16],
                width: 16,
                height: 16,
                high_res: false,
                palette: [0.0; 64],
                accent_argb: 0xFFFFFFFF,
            });
        }
        assert!(
            app.artwork_cache
                .contains_key("https://example.com/hist_keep.jpg")
        );
        assert!(
            app.artwork_cache
                .contains_key("https://example.com/up0.jpg")
        );
    }

    #[test]
    fn idle_artwork_reveal_zero_and_settled_plain_lyrics_avoid_high_fps() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.playback.is_playing = false;
        app.playback_loading = false;
        app.overlay = Overlay::None;
        app.closing_overlay = None;
        app.overlay_anim = 0.0;
        app.page_anim = 1.0;
        app.modal_anim = 1.0;
        app.palette_blend = 1.0;
        app.artwork_reveal = 0.0;
        app.animated_artwork = false;
        app.video_mode = false;
        assert!(
            !app.needs_high_fps_tick(),
            "idle state with artwork_reveal == 0.0 must not lock into 60 FPS"
        );

        app.playback.is_playing = true;
        app.overlay = Overlay::Lyrics;
        app.overlay_anim = 1.0;
        app.player_corners_idle_secs = 5.0;
        app.player_corners_alpha = 0.0;
        app.lyrics_controls_visible = false;
        app.lyrics_controls_anim = 0.0;
        app.lyrics_motion.settled = true;
        app.lyrics_motion.active_wait = None;
        app.plain_lyrics = vec![rl_lyrics::LyricLine {
            start_ms: 0,
            text: "Plain line".to_string(),
        }];
        app.rich_lyrics.clear();
        assert!(!app.has_word_sync_lyrics());
        app.lyrics_motion.is_animating = false;
        assert!(
            !app.needs_high_fps_tick(),
            "settled plain lyrics should drop below 60 FPS"
        );
        assert!(app.needs_slow_ambient_fps_tick());

        app.lyrics_motion.is_animating = true;
        assert!(
            app.needs_high_fps_tick(),
            "plain lyrics must run at 60 FPS while auto-scroll/line transitions animate"
        );
        app.lyrics_motion.is_animating = false;

        app.rich_lyrics = vec![rl_lyrics::RichLyricLine {
            start_ms: 0,
            end_ms: Some(2_000),
            text: "Hello world".into(),
            words: vec![rl_lyrics::TimedLyricWord {
                text: "Hello".into(),
                start_ms: 0,
                end_ms: 1_000,
                trailing_space: true,
            }],
            agent: None,
            is_background: false,
        }];
        assert!(app.has_word_sync_lyrics());
        assert!(
            app.needs_high_fps_tick(),
            "word-by-word highlight lyrics must remain at 60 FPS"
        );
    }

    #[test]
    fn global_mouse_left_release_clears_orphaned_drags_and_pull_refresh() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let mk = |id: &str| Track {
            id: id.into(),
            title: id.into(),
            artist: "Artist".into(),
            ..Track::default()
        };
        app.queue = vec![mk("q0"), mk("q1"), mk("q2")];
        app.queue_drag = Some(QueueDragState {
            idx: 1,
            grab_offset_y: 8.0,
            cur_win_y: 90.0,
            ghost_top: 82.0,
            list_top_y: Some(20.0),
        });
        app.queue_swipe_row = Some((1, -120.0));
        app.pull_refresh_offset = 64.0;
        app.pull_refresh_releasing = false;

        let _ = app.update(Message::GlobalMouseLeftReleased);
        assert!(app.queue_drag.is_none());
        assert!(app.queue_swipe_row.is_none());
        assert_eq!(app.queue.len(), 2);
        assert!(app.pull_refresh_releasing);
    }

    #[test]
    fn needs_high_fps_tick_drops_to_idle_when_paused_and_static() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.playback.is_playing = false;
        app.playback_loading = false;
        app.recognizing_busy = false;
        app.interaction_high_fps_until = None;
        app.current_track = Some(Track {
            id: "short".into(),
            title: "Short".into(),
            artist: "Artist".into(),
            ..Track::default()
        });
        app.overlay = Overlay::None;
        app.closing_overlay = None;
        app.overlay_anim = 0.0;
        app.page_anim = 1.0;
        app.global_queue_anim = 0.0;
        app.player_queue_anim = 0.0;
        app.modal_anim = 1.0;
        app.palette_blend = 1.0;
        app.artwork_reveal = 0.0;
        app.outgoing_artwork_alpha = 0.0;
        app.status_toast = None;
        app.pip_native_open = false;
        app.pip_window_id = None;
        app.recap_story_open = false;

        assert!(!app.needs_high_fps_tick());
        assert!(!app.needs_ambient_fps_tick());
        assert!(!app.needs_medium_fps_tick());

        // Static Browse playback with short title uses 10 Hz medium tick instead of 60fps.
        app.playback.is_playing = true;
        assert!(!app.needs_high_fps_tick());
        assert!(!app.needs_ambient_fps_tick());
        assert!(app.needs_medium_fps_tick());

        // Long scrolling marquee title self-animates in `MarqueeTextWidget` on
        // `RedrawRequested` without waking `app.view()` rebuilds via ambient tick.
        app.current_track.as_mut().unwrap().title =
            "This Title Definitely Scrolls In Mini Player".into();
        assert!(app.has_active_mini_player_marquee());
        assert!(!app.needs_high_fps_tick());
        assert!(!app.needs_ambient_fps_tick());
        assert!(app.needs_medium_fps_tick());

        // Active UI interactions / transitions still bump cleanly to capped 60 FPS tier.
        app.recognizing_busy = true;
        assert!(app.needs_high_fps_tick());
        assert!(!app.needs_ambient_fps_tick());
        app.recognizing_busy = false;

        app.main_window_minimized = true;
        assert!(!app.needs_high_fps_tick());
        assert!(!app.needs_ambient_fps_tick());
        assert!(!app.needs_medium_fps_tick());
    }

    #[test]
    fn pip_hover_alpha_stays_pinned_at_one_while_hovered() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.pip_native_open = true;
        app.pip_hovered = true;
        app.pip_hover_alpha = 1.0;

        for _ in 0..8 {
            app.last_frame = Instant::now() - Duration::from_millis(33);
            let _ = app.handle_tick();
            assert!(
                (app.pip_hover_alpha - 1.0).abs() < 1e-6,
                "hovered pip_hover_alpha must never dip below 1.0 (got {})",
                app.pip_hover_alpha
            );
        }

        app.pip_hovered = false;
        for _ in 0..12 {
            app.last_frame = Instant::now() - Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert_eq!(app.pip_hover_alpha, 0.0);
    }

    #[test]
    fn home_refresh_morph_and_spin_animate_and_settle() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(1280.0, 800.0);
        app.home_loading = false;
        app.home_refresh_morph = 0.0;
        app.home_refresh_spin = 0.0;

        app.home_loading = true;
        assert!(app.needs_high_fps_tick());
        for _ in 0..10 {
            app.last_frame = Instant::now() - Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert!(
            app.home_refresh_morph > 0.99,
            "morph should reach 1.0 while loading (got {})",
            app.home_refresh_morph
        );
        assert!(
            app.home_refresh_spin > 0.0,
            "spin angle should advance while loading"
        );

        let spin_mid = app.home_refresh_spin;
        app.last_frame = Instant::now() - Duration::from_millis(33);
        let _ = app.handle_tick();
        assert!(
            (app.home_refresh_spin - spin_mid).abs() > 1e-3,
            "spin angle should keep rotating smoothly while home_loading"
        );

        app.home_loading = false;
        for _ in 0..12 {
            app.last_frame = Instant::now() - Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert_eq!(app.home_refresh_morph, 0.0);
        assert_eq!(app.home_refresh_spin, 0.0);
    }

    #[test]
    fn ios_compact_layout_matches_orientation_for_all_iphones_and_ipads() {
        // iPhone SE (portrait & landscape)
        assert!(RecordLabsApp::is_compact_layout_for(375.0, 667.0, true));
        assert!(!RecordLabsApp::is_compact_layout_for(667.0, 375.0, true));
        // iPhone 15 / 15 Pro (portrait & landscape)
        assert!(RecordLabsApp::is_compact_layout_for(393.0, 852.0, true));
        assert!(!RecordLabsApp::is_compact_layout_for(852.0, 393.0, true));
        // iPhone 16 Pro Max (portrait & landscape)
        assert!(RecordLabsApp::is_compact_layout_for(440.0, 956.0, true));
        assert!(!RecordLabsApp::is_compact_layout_for(956.0, 440.0, true));
        // iPad (portrait & landscape)
        assert!(RecordLabsApp::is_compact_layout_for(768.0, 1024.0, true));
        assert!(!RecordLabsApp::is_compact_layout_for(1024.0, 768.0, true));
        // Slide Over narrow width stays compact even if shorter
        assert!(RecordLabsApp::is_compact_layout_for(320.0, 300.0, true));
        // Non-iOS rule remains unchanged
        assert!(RecordLabsApp::is_compact_layout_for(667.0, 375.0, false));
        assert!(!RecordLabsApp::is_compact_layout_for(1280.0, 800.0, false));
    }

    #[test]
    fn artwork_handle_matches_sanitized_cache_key() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let raw_url = "https://yt3.googleusercontent.com/test=w60-h60-l90-rj";
        let sanitized = rl_store::prefs::sanitize_migrated_url(raw_url);
        let h = ImageHandle::from_rgba(1, 1, vec![255, 255, 255, 255]);
        app.artwork_cache.insert(
            sanitized,
            CachedArtwork {
                handle: h.clone(),
                palette: [0.0; 64],
                accent_color: Color::WHITE,
                width: 1,
                height: 1,
                high_res: false,
                last_used_seq: 1,
            },
        );
        assert_eq!(app.artwork_handle(Some(raw_url)), Some(h));
    }

    #[test]
    fn pip_dark_ink_blends_on_light_backdrop_and_reverts_to_white_on_hover() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.pip_native_open = true;
        app.pip_hovered = false;
        app.pip_backdrop_light = true;
        app.pip_dark_ink_blend = 0.0;

        for _ in 0..15 {
            app.last_frame = Instant::now() - Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert!((app.pip_dark_ink_blend - 1.0).abs() < 1e-6);

        // Hovering opens dark gray overlay backdrop so text reverts to white.
        app.pip_hovered = true;
        for _ in 0..15 {
            app.last_frame = Instant::now() - Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert_eq!(app.pip_dark_ink_blend, 0.0);
    }

    #[test]
    fn pip_light_backdrop_renders_dark_charcoal_ink_and_light_halo() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.current_track = Some(Track {
            id: "pip_light".into(),
            title: "Hello".into(),
            artist: "World".into(),
            ..Track::default()
        });
        app.pip_hovered = false;
        app.pip_hover_alpha = 0.0;
        app.pip_backdrop_light = true;
        app.pip_dark_ink_blend = 1.0;
        app.lyrics_result = Some(rl_lyrics::providers::LyricsResult {
            lyrics: "[00:00.00] Hello".into(),
            provider: "Paxsenix".into(),
            manually_selected: false,
            songwriters: Vec::new(),
        });
        let mut cam = None;
        let (_w, _h, rgba, _hits) = crate::app::views_player::render_floating_lyrics_rgba(
            &app, 420.0, 140.0, 1.0, &mut cam,
        );
        let mut has_charcoal_ink = false;
        let mut has_light_halo = false;
        for px in rgba.as_chunks::<4>().0 {
            let r = px[0];
            let g = px[1];
            let b = px[2];
            let a = px[3];
            // Charcoal foreground `#14161A`: high alpha with low unpremultiplied RGB.
            if a > 180 && r < 40 && g < 40 && b < 45 {
                has_charcoal_ink = true;
            }
            // Light soft halo around dark ink: high premultiplied RGB relative to alpha.
            if a > 15 && a < 180 && r > a.saturating_sub(12) {
                has_light_halo = true;
            }
        }
        assert!(
            has_charcoal_ink,
            "light backdrop should render dark charcoal ink"
        );
        assert!(
            has_light_halo,
            "light backdrop should render subtle light halo around charcoal ink"
        );
    }

    #[test]
    fn linux_pip_backdrop_sampled_updates_ink_blend_and_clears_handle() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let pip_id = window::Id::unique();
        app.pip_window_id = Some(pip_id);
        app.pip_lyrics_enabled = true;
        app.pip_minimized = false;
        app.pip_hovered = false;
        app.pip_backdrop_light = false;
        app.pip_dark_ink_blend = 0.0;

        let _ = app.update(Message::LinuxPipWindowHandle(Some(0x1234)));
        assert_eq!(app.pip_x11_window_id, Some(0x1234));

        let _ = app.update(Message::LinuxPipBackdropSampled(true));
        assert!(app.pip_backdrop_light);

        for _ in 0..15 {
            app.last_frame = Instant::now() - Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert!((app.pip_dark_ink_blend - 1.0).abs() < 1e-6);

        let _ = app.update(Message::WindowClosed(pip_id));
        assert!(app.pip_window_id.is_none());
        assert!(app.pip_x11_window_id.is_none());
        assert!(!app.pip_backdrop_light);
        assert_eq!(app.pip_dark_ink_blend, 0.0);
    }

    #[test]
    fn portrait_queue_rearms_pin_after_landscape_close_resize_and_reopen() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let temp_dir = std::env::temp_dir().join("rl_test_portrait_queue_pin");
        let _ = std::fs::remove_dir_all(&temp_dir);
        app.library = rl_store::library::LibraryStore::load(&temp_dir);

        let mk_track = |id: &str, title: &str| Track {
            id: id.into(),
            title: title.into(),
            artist: "beabadoobee".into(),
            duration_ms: 200_000,
            ..Track::default()
        };
        app.library
            .add_to_history(mk_track("hist_1", "Swimming Pools"), false);
        app.library
            .add_to_history(mk_track("hist_2", "To Say Hello"), false);

        let current = mk_track("cur_pylon", "Pylon");
        let up_next = mk_track("next_bags", "Bags");
        app.queue = vec![current.clone(), up_next];
        app.queue_index = 0;
        app.current_track = Some(current);

        let hist_off = app.portrait_queue_history_offset_y();
        assert!(hist_off > 100.0);

        // 1. Landscape with Player Queue open
        app.window_size = iced::Size::new(1280.0, 800.0);
        assert!(!app.is_compact_layout());
        app.open_overlay(Overlay::Player);
        app.player_queue_open = true;
        app.player_queue_anim = 1.0;
        app.portrait_queue_pin_ready = true;

        // 2. Close mini player in landscape, resize to portrait, and tick while closed
        app.close_overlay_animated();
        assert_eq!(app.overlay, Overlay::None);
        let _ = app.update(Message::WindowResized(iced::Size::new(430.0, 900.0)));
        assert!(app.is_compact_layout());

        for _ in 0..10 {
            app.last_frame = Instant::now() - Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        assert!(
            !app.portrait_queue_pin_ready,
            "pin must stay unready while overlay is closed in portrait"
        );
        assert_eq!(app.player_queue_anim, 0.0);
        assert!(app.pending_portrait_queue_pin);
        assert!(app.portrait_queue_pin_attempts >= 8);

        // 3. Reopen mini player in portrait: must arm pin at History offset and hide until pinned
        let _ = app.update(Message::OpenOverlay(Overlay::Player));
        assert_eq!(app.overlay, Overlay::Player);
        assert!(app.pending_portrait_queue_pin);
        assert!(!app.portrait_queue_pin_ready);
        assert!((app.portrait_queue_scroll_y - hist_off).abs() < 1.0);

        // Advance overlay entrance ticks, then deliver PortraitQueueScrolled at target offset
        for _ in 0..4 {
            app.last_frame = Instant::now() - Duration::from_millis(33);
            let _ = app.handle_tick();
        }
        let _ = app.update(Message::PortraitQueueScrolled {
            y: hist_off,
            viewport_h: 500.0,
        });
        assert!(app.portrait_queue_pin_ready);
        assert!(!app.pending_portrait_queue_pin);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn portrait_mini_player_drag_up_tracks_cursor_realtime() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(430.0, 900.0);
        assert!(app.is_compact_layout());
        app.current_track = Some(Track {
            id: "tr_portrait_drag".into(),
            title: "To Say Hello".into(),
            artist: "The Marías".into(),
            duration_ms: 200_000,
            ..Track::default()
        });
        app.overlay = Overlay::None;
        app.overlay_anim = 0.0;
        let start_y = 790.0;
        app.last_cursor = Point::new(215.0, start_y);

        let expected_travel = app.overlay_drag_open_travel(Overlay::Player);
        assert!((expected_travel - (900.0 - 134.0)).abs() < 1e-3);

        let _ = app.update(Message::MiniPlayerDragBegin {
            start_y,
            current_y: start_y,
        });
        assert_eq!(app.overlay, Overlay::Player);
        assert!(app.mini_drag_opening);
        assert!(app.overlay_anim.abs() < 1e-4);

        let mid_y = start_y - expected_travel * 0.5;
        let _ = app.update(Message::GlobalCursorMoved(215.0, mid_y));
        assert!((app.overlay_anim - 0.5).abs() < 1e-3);

        let _ = app.update(Message::GlobalMouseLeftReleased);
        assert_eq!(app.overlay, Overlay::Player);
        assert!(!app.mini_drag_opening);

        // Starting a short drag below threshold and releasing closes cleanly back to mini player.
        app.overlay = Overlay::None;
        app.overlay_anim = 0.0;
        app.last_cursor = Point::new(215.0, start_y);
        let _ = app.update(Message::MiniPlayerDragBegin {
            start_y,
            current_y: start_y,
        });
        let _ = app.update(Message::GlobalCursorMoved(215.0, start_y - 30.0));
        assert!(app.overlay_anim < 0.16);
        let _ = app.update(Message::GlobalMouseLeftReleased);
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.closing_overlay, Some(Overlay::Player));
    }

    #[test]
    fn lyrics_translation_provider_defaults_to_google_and_switches_cleanly() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        assert_eq!(
            app.lyrics_translation_provider,
            rl_lyrics::translate::PROVIDER_GOOGLE
        );

        app.lyrics_translated_lines = vec!["Lama".into()];
        app.shown_translated_lines = vec!["Lama".into()];
        let _ = app.update(Message::SetLyricsTranslationProvider("genius".into()));
        assert_eq!(
            app.lyrics_translation_provider,
            rl_lyrics::translate::PROVIDER_GENIUS
        );
        assert!(app.lyrics_translated_lines.is_empty());
        assert!(app.shown_translated_lines.is_empty());
        assert!(app.active_modal.is_none());
    }

    #[test]
    fn landscape_translate_provider_menu_switches_provider_and_toggles_off() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        assert!(ActiveModal::TranslateProviderMenu.is_context_menu());
        app.lyrics_translate_enabled = false;
        app.lyrics_translation_provider = rl_lyrics::translate::PROVIDER_GENIUS.into();
        app.lyrics_translated_lines = vec!["Lama".into()];
        app.shown_translated_lines = vec!["Lama".into()];
        app.active_modal = Some(ActiveModal::TranslateProviderMenu);

        let _ = app.update(Message::SelectLandscapeLyricsTranslation(Some(
            "google".into(),
        )));
        assert!(app.lyrics_translate_enabled);
        assert_eq!(
            app.lyrics_translation_provider,
            rl_lyrics::translate::PROVIDER_GOOGLE
        );
        assert!(app.lyrics_translated_lines.is_empty());
        assert!(app.shown_translated_lines.is_empty());
        assert!(app.active_modal.is_none());

        app.active_modal = Some(ActiveModal::TranslateProviderMenu);
        let _ = app.update(Message::SelectLandscapeLyricsTranslation(None));
        assert!(!app.lyrics_translate_enabled);
        assert!(app.active_modal.is_none());
    }

    #[test]
    fn minimalist_mini_player_scale_clamps_persists_and_resets() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        assert!((app.mini_player_minimalist_scale - 1.0).abs() < 1e-4);
        let _ = app.update(Message::SetMiniPlayerMinimalistScale(2.0));
        assert!((app.mini_player_minimalist_scale - 1.35).abs() < 1e-4);
        let _ = app.update(Message::SetMiniPlayerMinimalistScale(0.2));
        assert!((app.mini_player_minimalist_scale - 0.75).abs() < 1e-4);
        let _ = app.update(Message::ResetMiniPlayerMinimalistScale);
        assert!((app.mini_player_minimalist_scale - 1.0).abs() < 1e-4);
    }

    #[test]
    fn lyrics_provider_menu_fetch_persists_provider_override() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        assert!(ActiveModal::LyricsProviderMenu.is_context_menu());
        let tr = Track {
            id: "prov1".into(),
            title: "Provider Pick Track".into(),
            artist: "Test Artist".into(),
            ..Track::default()
        };
        app.current_track = Some(tr.clone());
        app.overlay = Overlay::Player;
        app.active_modal = Some(ActiveModal::LyricsProviderMenu);

        let _ = app.update(Message::FetchLyricsFromProvider("LRCLIB".into()));
        assert!(app.active_modal.is_none());
        assert_eq!(app.overlay, Overlay::Lyrics);
        assert_eq!(
            app.pending_manual_lyrics_provider,
            Some(("prov1".to_string(), "LRCLIB".to_string()))
        );

        let _ = app.handle_runtime_event(RuntimeEvent::LyricsLoaded {
            track_id: "prov1".into(),
            result: Ok(LyricsResult {
                lyrics: "[00:01.00]Hello\n[00:04.00]World".into(),
                provider: "LRCLIB".into(),
                manually_selected: false,
                songwriters: vec!["Alice".into()],
            }),
        });
        assert!(app.pending_manual_lyrics_provider.is_none());
        assert_eq!(
            app.custom_lyrics_providers_by_track
                .get("prov1")
                .map(String::as_str),
            Some("LRCLIB")
        );
        assert_eq!(
            app.custom_lyrics_songwriters_by_track
                .get("prov1")
                .map(Vec::as_slice),
            Some(&["Alice".to_string()][..])
        );
        assert_eq!(
            app.lyrics_result.as_ref().map(|r| r.provider.as_str()),
            Some("LRCLIB")
        );

        let _ = app.update(Message::ResetTrackLyricsProvider);
        assert!(!app.custom_lyrics_by_track.contains_key("prov1"));
        assert!(!app.custom_lyrics_providers_by_track.contains_key("prov1"));
    }

    #[test]
    fn trim_artwork_cache_enforces_byte_budget_while_protecting_active_urls() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.route = Route::Profile;
        app.current_track = Some(Track {
            id: "cur_bytes".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            artwork_url: Some("https://example.com/keep.jpg".into()),
            ..Track::default()
        });
        let h = ImageHandle::from_rgba(1, 1, vec![255; 4]);
        app.artwork_cache.insert(
            "https://example.com/keep.jpg".into(),
            CachedArtwork {
                handle: h.clone(),
                palette: [0.0; 64],
                accent_color: Color::WHITE,
                width: 544,
                height: 544,
                high_res: true,
                last_used_seq: 1,
            },
        );
        // 48 entries * (512 * 512 * 4 = 1 MiB) = 48 MiB; 52 entries = 52 MiB > 48 MiB budget.
        for i in 0..52_u64 {
            app.artwork_cache.insert(
                format!("https://example.com/old_{i}.jpg"),
                CachedArtwork {
                    handle: h.clone(),
                    palette: [0.0; 64],
                    accent_color: Color::WHITE,
                    width: 512,
                    height: 512,
                    high_res: true,
                    last_used_seq: 10 + i,
                },
            );
        }
        app.trim_artwork_cache();
        assert!(
            app.artwork_cache
                .contains_key("https://example.com/keep.jpg")
        );
        let total_bytes: usize = app
            .artwork_cache
            .values()
            .map(|c| (c.width as usize) * (c.height as usize) * 4)
            .sum();
        assert!(
            total_bytes <= 33 * 1024 * 1024,
            "expected byte trim <= ~32 MiB, got {total_bytes}"
        );
    }

    #[test]
    fn song_recognition_modal_auto_starts_and_cancels_on_close() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        assert!(!app.recognizing_busy);
        let _ = app.update(Message::OpenModal(ActiveModal::SongRecognition));
        assert!(matches!(
            app.active_modal,
            Some(ActiveModal::SongRecognition)
        ));
        assert!(app.recognizing_busy);

        let _ = app.update(Message::CancelMicRecognition);
        assert!(!app.recognizing_busy);

        let _ = app.update(Message::TriggerMicRecognition);
        assert!(app.recognizing_busy);
        let _ = app.update(Message::SelectRecognitionDevice(Some(
            rl_media::microphone::SYSTEM_LOOPBACK_DEVICE_ID.into(),
        )));
        assert_eq!(
            app.recognition_selected_device.as_deref(),
            Some(rl_media::microphone::SYSTEM_LOOPBACK_DEVICE_ID)
        );
        assert!(app.recognizing_busy);
        let _ = app.update(Message::CloseModal);
        assert!(app.active_modal.is_none());
        assert!(!app.recognizing_busy);
    }

    #[test]
    fn restored_playback_position_persists_across_idle_ticks_and_resumes_from_saved_ms() {
        assert_eq!(RecordLabsApp::sanitize_saved_position_ms(-50, 200_000), 0);
        assert_eq!(
            RecordLabsApp::sanitize_saved_position_ms(83_400, 200_000),
            83_400
        );
        assert_eq!(
            RecordLabsApp::sanitize_saved_position_ms(198_500, 200_000),
            0
        );

        let mut app = RecordLabsApp::boot_with_mode(true);
        let track = Track {
            id: "resume-track-1".into(),
            title: "Resume Song".into(),
            artist: "Resume Artist".into(),
            duration_ms: 200_000,
            ..Default::default()
        };
        app.current_track = Some(track.clone());
        app.queue = vec![track.clone()];
        app.queue_index = 0;
        app.playback.status = PlaybackStatus::Idle;
        app.playback.is_playing = false;
        app.playback.is_ready = false;
        app.playback.duration_ms = 200_000;
        app.playback.position_ms = 83_400;
        app.smooth_pos_ms = 83_400.0;
        app.restored_resume_position_ms = Some((track.id.clone(), 83_400));

        let _ = app.handle_tick();
        assert_eq!(app.effective_position_ms(), 83_400);
        assert_eq!(app.smooth_pos_ms, 83_400.0);

        app.persist_last_playback_to_prefs(false);
        let saved = app
            .prefs
            .last_playback()
            .expect("saved last playback in memory");
        assert_eq!(saved.track.id, "resume-track-1");
        assert_eq!(saved.position_ms, 83_400);

        let _ = app.update(Message::TogglePlayPause);
        assert!(app.playback_loading);
        assert_eq!(app.playback.status, PlaybackStatus::Buffering);
        assert_eq!(app.effective_position_ms(), 83_400);

        let _ = app.handle_tick();
        assert_eq!(app.effective_position_ms(), 83_400);

        // Seeking while Idle updates the saved resume position without sticking scrub_override.
        app.playback_loading = false;
        app.playback.status = PlaybackStatus::Idle;
        let _ = app.update(Message::SeekTo(0.5));
        assert!(app.scrub_override.is_none());
        assert_eq!(app.effective_position_ms(), 100_000);
        assert_eq!(
            app.restored_resume_position_ms,
            Some(("resume-track-1".to_string(), 100_000))
        );
    }

    #[test]
    fn restored_single_track_prefills_smart_ytm_radio_queue() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let seed = Track {
            id: "seed-track-1".into(),
            title: "Seed Song".into(),
            artist: "Seed Artist".into(),
            duration_ms: 210_000,
            ..Default::default()
        };
        let next_1 = Track {
            id: "rec-track-2".into(),
            title: "Smart Next 1".into(),
            artist: "Rec Artist".into(),
            duration_ms: 195_000,
            ..Default::default()
        };
        let next_2 = Track {
            id: "rec-track-3".into(),
            title: "Smart Next 2".into(),
            artist: "Rec Artist 2".into(),
            duration_ms: 188_000,
            ..Default::default()
        };

        app.autoplay = true;
        app.radio_prefill_in_flight = false;
        app.current_track = Some(seed.clone());
        app.queue = vec![seed.clone()];
        app.queue_index = 0;
        app.restored_resume_position_ms = Some((seed.id.clone(), 64_000));

        app.prefill_restored_queue_radio();
        assert!(app.radio_prefill_in_flight);

        let _ = app.handle_runtime_event(RuntimeEvent::RadioLoaded {
            seed_track: Box::new(seed.clone()),
            tracks: vec![next_1.clone(), next_2.clone()],
            append_mode: false,
        });
        assert!(!app.radio_prefill_in_flight);
        assert_eq!(app.queue.len(), 3);
        assert_eq!(app.queue_index, 0);
        assert_eq!(app.queue[0].id, seed.id);
        assert_eq!(app.queue[1].id, next_1.id);
        assert_eq!(app.queue[2].id, next_2.id);
        assert_eq!(app.restored_resume_position_ms, Some((seed.id, 64_000)));
    }

    #[test]
    fn browser_login_switch_clears_stale_account_profile_and_shelves() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.account_signed_in = true;
        app.recap_auto_synced = true;
        app.account_profile = Some(GoogleAccountProfile {
            name: "Account A".into(),
            photo_url: Some("https://example.com/a.jpg".into()),
            email: Some("a@example.com".into()),
            channel_handle: Some("@acctA".into()),
        });
        app.home_server_shelves.push(HomeShelf::new(
            "Account A Picks",
            Vec::new(),
            rl_ytm::models::HomeShelfLayout::Cards,
        ));

        let sess_b = rl_ytm::auth::GoogleSession {
            cookie: "SAPISID=b_cookie; LOGIN_INFO=acct_b".into(),
            visitor_data: "vd_b".into(),
            data_sync_id: "ds_b".into(),
        };
        let _ = app.handle_runtime_event(RuntimeEvent::BrowserLoginFinished { result: Ok(sess_b) });
        assert!(app.account_signed_in);
        assert!(app.account_profile.is_none());
        assert!(app.home_server_shelves.is_empty());
        assert!(!app.recap_auto_synced);

        let _ = app.handle_runtime_event(RuntimeEvent::AccountValidated {
            signed_in: true,
            transient_error: false,
            from_apply_session: true,
            profile: Some(GoogleAccountProfile {
                name: "Account B".into(),
                photo_url: None,
                email: None,
                channel_handle: None,
            }),
            use_page_id: true,
            rotated_cookie: None,
        });
        let active = app
            .account_profile
            .as_ref()
            .expect("Account B profile stored");
        assert_eq!(active.name, "Account B");
        assert_eq!(active.email, None);
        assert_eq!(active.channel_handle, None);
    }

    #[test]
    fn mini_player_drag_begin_uses_live_cursor_without_stale_flash_glitch() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(1280.0, 820.0);
        app.current_track = Some(Track {
            id: "v_drag_glitch".into(),
            title: "Glitch Check".into(),
            artist: "Tester".into(),
            duration_ms: 180_000,
            ..Track::default()
        });
        app.overlay = Overlay::None;
        app.overlay_anim = 0.0;

        // Simulate stale pointer left near top-of-screen from an earlier closed overlay.
        app.last_cursor = Point::new(500.0, 40.0);

        let _ = app.update(Message::MiniPlayerDragBegin {
            start_y: 770.0,
            current_y: 761.0,
        });
        let total = app.overlay_drag_open_travel(Overlay::Player);
        let expected_anim = (9.0 / total).clamp(0.0, 1.0);
        assert!(
            (app.overlay_anim - expected_anim).abs() < 1e-4,
            "expected smooth ~9px drag progress {expected_anim}, got {} (would flash if stale last_cursor was used)",
            app.overlay_anim
        );
        assert!((app.last_cursor.y - 761.0).abs() < 1e-4);
    }

    #[test]
    fn smooth_playback_clock_stays_monotonic_across_coarse_linux_audio_callbacks() {
        let mut smooth_ms = 1_000.0_f64;
        let mut last_reported = 1_000_i64;
        let mut prev_smooth = smooth_ms;

        // Simulate 45 frames at 16ms (720ms) while ALSA reports position only every 240ms.
        for frame in 1..=45 {
            let reported = 1_000 + ((frame * 16) / 240) * 240;
            let next = advance_smooth_playback_pos_ms(
                smooth_ms,
                reported,
                last_reported,
                0.016,
                1.0,
                true,
                false,
            );
            let step = next - prev_smooth;
            assert!(
                step > 8.0 && step < 26.0,
                "frame {frame} (reported={reported}) should progress smoothly without braking or snapping: prev={prev_smooth}, next={next}, step={step}"
            );
            prev_smooth = next;
            smooth_ms = next;
            last_reported = reported;
        }

        // Seeking snaps immediately.
        let snapped = advance_smooth_playback_pos_ms(
            smooth_ms,
            45_000,
            last_reported,
            0.016,
            1.0,
            true,
            false,
        );
        assert!((snapped - 45_000.0).abs() < 1e-6);

        // Pausing snaps immediately.
        let paused =
            advance_smooth_playback_pos_ms(45_120.0, 45_000, 45_000, 0.016, 1.0, false, false);
        assert!((paused - 45_000.0).abs() < 1e-6);
    }

    #[test]
    fn linux_pip_window_drives_high_fps_and_preserves_glyph_caches_when_minimized() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.overlay = Overlay::None;
        app.playback.is_playing = true;
        app.playback_loading = false;
        app.pip_window_id = Some(window::Id::unique());

        assert!(app.has_pip_open());
        assert!(app.needs_pip_high_fps());
        assert!(app.needs_high_fps_tick());
        assert!(!app.needs_ambient_fps_tick());

        // Even when the main window is minimized, PiP stays eligible for 60 FPS subscription ticks.
        app.main_window_minimized = true;
        assert!(app.has_pip_open());
        assert!(app.needs_pip_high_fps());
    }

    #[test]
    fn linux_native_pip_render_key_skips_redundant_redraws_and_suppresses_background_main_ticks() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.overlay = Overlay::None;
        app.playback.is_playing = true;
        app.playback_loading = false;
        app.pause_visuals_in_background = true;
        app.main_window_focused = true;
        app.pip_native_open = true;

        // While backgrounded, main-window FPS stays active on Windows and drops to Lite on Linux.
        app.main_window_focused = false;
        if cfg!(target_os = "linux") {
            assert!(!app.needs_high_fps_tick());
            assert!(!app.needs_ambient_fps_tick());
            assert!(!app.needs_medium_fps_tick());
        } else {
            assert!(
                app.needs_high_fps_tick()
                    || app.needs_ambient_fps_tick()
                    || app.needs_medium_fps_tick()
            );
        }

        // With identical track/position/camera, `compute_native_pip_render_key` stays stable so
        // Linux native X11 overlay skips redundant rasterization and X11 blits cleanly.
        let (k1, anim1) = crate::app::views_player::compute_native_pip_render_key(
            &app,
            720.0,
            175.0,
            1.0,
            Some(0.0),
        );
        let (k2, anim2) = crate::app::views_player::compute_native_pip_render_key(
            &app,
            720.0,
            175.0,
            1.0,
            Some(0.0),
        );
        assert_eq!(k1, k2);
        assert!(!anim1 && !anim2);

        app.pip_hovered = true;
        let (_k3, anim3) = crate::app::views_player::compute_native_pip_render_key(
            &app,
            720.0,
            175.0,
            1.0,
            Some(0.0),
        );
        assert!(anim3);

        // Toggling Play/Pause while hovered must immediately change the render key so the icon updates.
        app.pip_hover_alpha = 1.0;
        app.playback.is_playing = true;
        let (playing_key, _) = crate::app::views_player::compute_native_pip_render_key(
            &app,
            720.0,
            175.0,
            1.0,
            Some(0.0),
        );
        app.playback.is_playing = false;
        let (paused_key, _) = crate::app::views_player::compute_native_pip_render_key(
            &app,
            720.0,
            175.0,
            1.0,
            Some(0.0),
        );
        assert_ne!(
            playing_key, paused_key,
            "play/pause toggle must invalidate hovered PiP render key immediately"
        );
    }

    #[test]
    fn connect_remote_owner_prevents_local_takeover_on_track_or_queue_play() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let mk = |id: &str| Track {
            id: id.into(),
            title: id.into(),
            artist: "Artist".into(),
            duration_ms: 180_000,
            ..Track::default()
        };
        let t0 = mk("t0");
        let t1 = mk("t1");
        let t2 = mk("t2");

        app.connect_remote_owner_id = Some("device_a".into());
        app.handle_connect_remote_state(ConnectPlaybackState {
            owner_id: "device_a".into(),
            track: Some(t0.clone()),
            position_ms: 5_000,
            duration_ms: 180_000,
            is_playing: true,
            sent_at_ms: 0,
            queue: vec![t0.clone()],
            queue_index: 0,
            is_ready: true,
            volume_milli: None,
            muted: None,
        });
        assert_eq!(app.connect_remote_owner_id.as_deref(), Some("device_a"));
        assert!(app.connect_local_silenced);
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("t0")
        );

        let _ = app.update(Message::PlayTrack(t1.clone()));
        let _ = app.update(Message::PlayQueueList(vec![t1.clone(), t2.clone()], 1));
        let _ = app.update(Message::PlayTrackAndCloseSearch(t2.clone()));
        let _ = app.update(Message::OpenHomeItem(HomeItem {
            title: "t2".into(),
            subtitle: "Artist".into(),
            artwork_url: None,
            track: Some(t2.clone()),
            browse_id: None,
            kind: None,
            url: None,
        }));
        let _ = app.update(Message::StartRadio(t2.clone()));
        let _ = app.update(Message::ShufflePlayTracks(vec![t1, t2.clone()]));
        let _ = app.update(Message::EnqueueEnd(t2));

        assert_eq!(app.connect_remote_owner_id.as_deref(), Some("device_a"));
        assert!(app.connect_local_silenced);
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("t0"),
            "playing another song on Device B must forward to Device A without stealing local playback"
        );
    }

    #[test]
    fn detected_next_video_promotes_audio_fallback_track_to_video_mode() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.animated_artwork = true;
        app.video_mode = false;
        app.current_track = Some(Track {
            id: "vid_only".into(),
            title: "Video Without Official Audio".into(),
            artist: "Creator".into(),
            ..Track::default()
        });
        app.animated_stream_url = Some(("vid_only".into(), "https://example.com/a.mp4".into()));

        let _ = app.handle_runtime_event(RuntimeEvent::TrackCounterpartResolved {
            track_id: "vid_only".into(),
            counterpart: None,
            detected_music_video_type: Some("MUSIC_VIDEO_TYPE_UGC".into()),
        });

        assert!(
            app.video_mode,
            "video-only track detected via next must enter Video Mode automatically"
        );
        assert!(
            app.current_track
                .as_ref()
                .is_some_and(Track::has_music_video)
        );
        assert!(app.animated_stream_url.is_none());
    }

    #[test]
    fn video_to_audio_version_switch_clears_video_mode_and_marquee_respects_overlay() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.animated_artwork = true;
        app.video_mode = true;
        app.playback.is_playing = true;
        let mv_track = Track {
            id: "mv1".into(),
            title: "A Very Long Song Title That Normally Marquees In Mini Player".into(),
            artist: "Artist Name".into(),
            music_video_type: Some("MUSIC_VIDEO_TYPE_OMV".into()),
            ..Track::default()
        };
        let audio_track = Track {
            id: "song1".into(),
            title: "A Very Long Song Title That Normally Marquees In Mini Player".into(),
            artist: "Artist Name".into(),
            music_video_type: Some("MUSIC_VIDEO_TYPE_ATV".into()),
            is_official: true,
            ..Track::default()
        };
        app.queue = vec![mv_track.clone()];
        app.queue_index = 0;
        app.current_track = Some(mv_track);
        app.active_counterpart = Some(TrackCounterpart {
            track: audio_track,
            segments: Vec::new(),
        });
        app.counterpart_is_song_to_video = false;

        app.overlay = Overlay::Player;
        assert!(!app.has_active_mini_player_marquee());
        app.overlay = Overlay::None;
        assert!(app.has_active_mini_player_marquee());

        app.execute_track_version_switch(false);
        assert!(!app.video_mode);
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("song1")
        );
    }

    #[test]
    fn mini_player_reopen_triggers_animated_restart_attempt() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.animated_artwork = true;
        app.video_mode = false;
        app.overlay = Overlay::None;
        app.current_track = Some(Track {
            id: "song_anim".into(),
            title: "Song".into(),
            artist: "Artist".into(),
            music_video_type: Some("MUSIC_VIDEO_TYPE_ATV".into()),
            is_official: true,
            ..Track::default()
        });
        app.animated_stream_url = Some(("song_anim".into(), "invalid://not-a-real-file".into()));
        assert!(app.last_animated_restart_at.is_none());

        app.open_overlay(Overlay::Player);
        assert!(
            app.last_animated_restart_at.is_some(),
            "reopening Mini Player must attempt immediate animated decoder restart"
        );
    }

    #[test]
    fn mini_player_size_defaults_to_minimalist_and_persists_toggle() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        assert!(app.mini_player_minimalist);
        let _ = app.update(Message::ToggleMiniPlayerSize(false));
        assert!(!app.mini_player_minimalist);
        let _ = app.update(Message::ToggleMiniPlayerSize(true));
        assert!(app.mini_player_minimalist);
    }

    #[test]
    fn word_sync_lyrics_high_fps_pauses_during_instrumental_gap_and_wakes_for_active_word() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.playback.is_playing = true;
        app.overlay = Overlay::Lyrics;
        app.overlay_anim = 1.0;
        app.player_corners_idle_secs = 5.0;
        app.player_corners_alpha = 0.0;
        app.lyrics_controls_visible = false;
        app.lyrics_controls_anim = 0.0;
        app.lyrics_motion.settled = true;
        app.lyrics_motion.active_wait = None;
        app.lyrics_motion.is_animating = false;
        app.rich_lyrics = vec![rl_lyrics::RichLyricLine {
            start_ms: 5_000,
            end_ms: Some(8_000),
            text: "Active line".into(),
            words: vec![rl_lyrics::TimedLyricWord {
                text: "Active".into(),
                start_ms: 5_000,
                end_ms: 6_000,
                trailing_space: true,
            }],
            agent: None,
            is_background: false,
        }];

        // Far inside an instrumental gap (settled, well before start_ms - 350ms): no 60Hz tick needed.
        app.playback.position_ms = 1_000;
        app.smooth_pos_ms = 1_000.0;
        assert!(!app.has_active_word_sync_animation());
        assert!(!app.needs_high_fps_tick());
        assert!(app.needs_slow_ambient_fps_tick());

        // Wakes up <=350ms before first word and stays active throughout line highlight.
        app.playback.position_ms = 4_800;
        app.smooth_pos_ms = 4_800.0;
        assert!(app.has_active_word_sync_animation());
        assert!(app.needs_high_fps_tick());

        app.playback.position_ms = 6_000;
        app.smooth_pos_ms = 6_000.0;
        assert!(app.has_active_word_sync_animation());
        assert!(app.needs_high_fps_tick());
    }

    #[test]
    fn mini_player_shape_and_size_animate_smoothly_and_flat_mini_normalizes() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        assert!((app.mini_player_pill_anim - 1.0).abs() < 1e-4);
        assert!((app.mini_player_minimalist_anim - 1.0).abs() < 1e-4);

        let _ = app.update(Message::ToggleMiniPlayerShape(false));
        let _ = app.update(Message::ToggleMiniPlayerSize(false));
        assert!(app.needs_interactive_120hz_tick());
        // Not snapped instantaneously: starts easing cleanly across ticks.
        app.last_frame = Instant::now() - std::time::Duration::from_millis(80);
        let _ = app.handle_tick();
        assert!(app.mini_player_pill_anim > 0.05 && app.mini_player_pill_anim < 0.95);
        assert!(app.mini_player_minimalist_anim > 0.05 && app.mini_player_minimalist_anim < 0.95);

        for _ in 0..12 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(32);
            let _ = app.handle_tick();
        }
        assert!(app.mini_player_pill_anim.abs() < 1e-4);
        assert!(app.mini_player_minimalist_anim.abs() < 1e-4);

        // Legacy `flatMini` option normalizes cleanly to `accent` with flat_theme=false.
        let _ = app.update(Message::SetThemeStyle("flatMini".into()));
        assert_eq!(app.theme_style, "accent");
        assert!(!app.flat_theme);
    }

    #[test]
    fn flat_theme_transitions_smoothly_across_ticks() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.accent_color = Color::from_rgb(0.9, 0.2, 0.3);
        assert!(app.flat_theme_anim.abs() < 1e-4);

        let _ = app.update(Message::SetThemeStyle("flat".into()));
        assert!(app.flat_theme);
        assert!(app.needs_interactive_120hz_tick());
        // Not snapped immediately to white.
        assert!((app.effective_accent().r - 0.9).abs() < 1e-4);

        app.last_frame = Instant::now() - std::time::Duration::from_millis(90);
        let _ = app.handle_tick();
        assert!(app.flat_theme_anim > 0.05 && app.flat_theme_anim < 0.95);
        let mid_accent = app.effective_accent();
        assert!(mid_accent.g > 0.25 && mid_accent.g < 0.99);

        for _ in 0..14 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(32);
            let _ = app.handle_tick();
        }
        assert!((app.flat_theme_anim - 1.0).abs() < 1e-4);
        assert!((app.effective_accent().r - crate::theme::FLAT_ACCENT.r).abs() < 1e-4);
        assert!((app.effective_accent().g - crate::theme::FLAT_ACCENT.g).abs() < 1e-4);
        assert!(app.queue_tint().is_none());
    }

    #[test]
    fn queue_scrolled_near_bottom_triggers_radio_prefill() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.auto_load_more = true;
        app.queue = (0..30)
            .map(|i| rl_core::models::Track {
                id: format!("vid_{i:02}"),
                title: format!("Song {i}"),
                artist: "Artist".to_string(),
                ..Default::default()
            })
            .collect();
        app.queue_index = 0;

        let _ = app.update(Message::QueueScrolled {
            on_right: true,
            y: 1700.0,
            viewport_h: 500.0,
        });

        assert!(app.radio_prefill_in_flight);
        assert!(app.last_scroll_prefill_at.is_some());
    }

    #[test]
    fn open_modal_context_menu_anchors_right_edge_inside_viewport() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let _ = app.update(Message::GlobalCursorMoved(1840.0, 190.0));
        let trk = rl_core::models::Track {
            id: "ctx-track".to_string(),
            title: "Before".to_string(),
            artist: "NIKI".to_string(),
            ..Default::default()
        };
        let _ = app.update(Message::OpenContextMenuAtPointer(ActiveModal::TrackMenu(
            trk,
        )));
        assert_eq!(app.menu_anchor, Point::new(1840.0, 190.0));
        assert!(app.menu_at_pointer);
        let (x, y, _, _) = crate::app::modals::anchored_menu_origin(
            app.menu_anchor,
            iced::Size::new(1920.0, 1080.0),
            248.0,
            440.0,
            app.menu_at_pointer,
        );
        assert!(x >= 1500.0 && x + 248.0 <= 1910.0);
        assert!(y >= 10.0 && y + 440.0 <= 1070.0);
    }

    #[test]
    fn portrait_fast_drag_release_hands_off_overlay_anim_without_snapback() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(420.0, 840.0);
        assert!(app.is_compact_layout());

        app.overlay = Overlay::Player;
        app.overlay_anim = 1.0;
        let _ = app.update(Message::OverlayDragBegin {
            start_y: 120.0,
            from_pill: false,
        });
        let _ = app.update(Message::GlobalCursorMoved(210.0, 360.0));
        assert!(app.is_compact_sheet_flight_active());

        let _ = app.update(Message::GlobalMouseLeftReleased);
        assert_eq!(app.overlay, Overlay::None);
        assert_eq!(app.closing_overlay, Some(Overlay::Player));
        assert!(app.overlay_anim < 0.60);
        assert_eq!(app.overlay_drag_y, 0.0);
        assert!(app.overlay_spring_vel <= 0.0);

        for _ in 0..40 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(16);
            let _ = app.handle_tick();
        }
        assert!(app.closing_overlay.is_none());
        assert_eq!(app.overlay_anim, 0.0);
    }

    #[test]
    fn custom_theme_bg_and_accent_override_and_reset_cleanly() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.accent_color = Color::from_rgb(0.2, 0.8, 0.4);
        assert_eq!(app.custom_bg_color, None);
        assert_eq!(app.custom_accent_color, None);

        let _ = app.update(Message::SetThemeStyle("flat".into()));
        assert!(app.flat_theme);

        // Selecting a custom background stores clamped HSV & persists hex.
        let _ = app.update(Message::SetCustomBgHsv(215.0, 0.65, 0.30));
        let bg = app.custom_bg_color.expect("custom bg set");
        assert!(bg.b > bg.r);
        assert_eq!(
            app.prefs.get_string("customBgColor", ""),
            crate::theme::color_to_hex(bg)
        );

        // Selecting a custom accent overrides artwork accent and exits flat mode immediately.
        let picked_accent = Color::from_rgb(0.95, 0.25, 0.45);
        let _ = app.update(Message::SetCustomAccentColor(Some(picked_accent)));
        assert!(!app.flat_theme);
        assert_eq!(app.theme_style, "accent");
        assert!((app.effective_accent().r - 0.95).abs() < 1e-4);

        // Resetting restores default background & follows artwork accent again.
        let _ = app.update(Message::SetCustomBgColor(None));
        let _ = app.update(Message::SetCustomAccentColor(None));
        assert_eq!(app.custom_bg_color, None);
        assert_eq!(app.custom_accent_color, None);
        assert_eq!(app.prefs.get_string("customBgColor", ""), "");
        assert_eq!(app.prefs.get_string("customAccentColor", ""), "");
        assert!((app.effective_accent().g - 0.8).abs() < 1e-4);
    }

    #[test]
    fn library_visible_track_range_tracks_scrolled_viewport() {
        assert_eq!(library_visible_track_range(0.0, 800.0, 0), 0..0);
        let r0 = library_visible_track_range(0.0, 720.0, 200);
        assert_eq!(r0.start, 0);
        assert!(r0.end >= 20 && r0.end <= 30);

        let r1 = library_visible_track_range(3200.0, 720.0, 200);
        assert!(r1.start > 35 && r1.start < 50);
        assert!(r1.end > r1.start && r1.end <= 200);
    }

    #[test]
    fn collection_visible_track_range_and_shared_queue_work() {
        assert_eq!(collection_visible_track_range(0.0, 800.0, 480.0, 0), 0..0);
        let r0 = collection_visible_track_range(0.0, 875.0, 515.0, 120);
        assert_eq!(r0.start, 0);
        assert!(r0.end >= 15 && r0.end <= 24);

        let r1 = collection_visible_track_range(2400.0, 875.0, 515.0, 120);
        assert!(r1.start > 15 && r1.start < 30);
        assert!(r1.end > r1.start && r1.end <= 120);

        let mk = |id: &str| Track {
            id: id.to_string(),
            title: id.to_string(),
            artist: "A".to_string(),
            album: String::new(),
            streams: String::new(),
            artwork_url: None,
            duration_ms: 180_000,
            explicit: false,
            music_video_type: None,
            is_official: false,
            local_path: None,
        };
        let mut app = RecordLabsApp::boot_with_mode(true);
        let shared: std::sync::Arc<[Track]> = std::sync::Arc::from(vec![mk("s1"), mk("s2")]);
        let _ = app.update(Message::PlaySharedQueueList(
            std::sync::Arc::clone(&shared),
            1,
        ));
        assert_eq!(app.queue.len(), 2);
        assert_eq!(app.queue_index, 1);
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("s2")
        );
        let _ = app.update(Message::ShuffleSharedTracks(shared));
        assert!(app.shuffle_enabled);
        assert_eq!(app.queue.len(), 2);
    }

    #[test]
    fn trim_artwork_cache_protects_visible_local_and_downloaded_tracks() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(1280.0, 800.0);
        app.page_scroll_y = 0.0;
        let mk_entry = |seq: u64| CachedArtwork {
            handle: ImageHandle::from_rgba(1, 1, vec![0, 0, 0, 255]),
            palette: [0.0; 64],
            accent_color: Color::BLACK,
            width: 184,
            height: 184,
            high_res: false,
            last_used_seq: seq,
        };
        let local_url = "file:///C:/Music/local_cover.jpg".to_string();
        let dl_url = "https://example.com/dl_cover.jpg".to_string();
        app.local_tracks.push(Track {
            id: "local:abc".into(),
            title: "Local Song".into(),
            artist: "Local Artist".into(),
            artwork_url: Some(local_url.clone()),
            local_path: Some("C:/Music/song.mp3".into()),
            ..Track::default()
        });
        app.cached_downloaded_tracks.push(Track {
            id: "dl_1".into(),
            title: "Downloaded Song".into(),
            artist: "DL Artist".into(),
            artwork_url: Some(dl_url.clone()),
            ..Track::default()
        });
        app.artwork_cache.insert(local_url.clone(), mk_entry(1));
        app.artwork_cache.insert(dl_url.clone(), mk_entry(2));
        for i in 0..80_u64 {
            app.artwork_cache.insert(
                format!("https://example.com/stale_{i}.jpg"),
                mk_entry(10 + i),
            );
        }

        app.route = Route::Library(LibraryTab::Local);
        app.trim_artwork_cache();
        assert!(
            app.artwork_cache.contains_key(&local_url),
            "visible Local Music track artwork must not be evicted"
        );

        app.artwork_cache.insert(dl_url.clone(), mk_entry(200));
        for i in 80..160_u64 {
            app.artwork_cache.insert(
                format!("https://example.com/stale_{i}.jpg"),
                mk_entry(200 + i),
            );
        }
        app.route = Route::Library(LibraryTab::Downloaded);
        app.trim_artwork_cache();
        assert!(
            app.artwork_cache.contains_key(&dl_url),
            "visible Downloaded track artwork must not be evicted"
        );
    }

    #[test]
    fn track_downloaded_immediately_updates_list_and_clears_artwork_retry() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let url = "https://lh3.googleusercontent.com/dl_art=w240-h240-l90-rj".to_string();
        app.artwork_retries.insert(url.clone(), (3, Instant::now()));
        let tr = Track {
            id: "dl_new_1".into(),
            title: "Offline Track".into(),
            artist: "Offline Artist".into(),
            artwork_url: Some(url.clone()),
            ..Track::default()
        };

        let _ = app.handle_runtime_event(RuntimeEvent::TrackDownloaded {
            track: tr.clone(),
            result: Ok(()),
        });

        assert_eq!(
            app.cached_downloaded_tracks.first().map(|t| t.id.as_str()),
            Some("dl_new_1")
        );
        assert!(!app.artwork_retries.contains_key(&url));
        assert!(app.artwork_inflight.contains(&url));
    }

    #[test]
    fn flat_queue_theme_only_flattens_browse_queue_preserving_accent_and_player() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let target_acc = Color::from_rgb(0.85, 0.30, 0.40);
        app.accent_color = target_acc;
        app.accent_target = target_acc;
        app.route = Route::Home;

        let _ = app.update(Message::SetThemeStyle("flatQueue".into()));
        assert_eq!(app.theme_style, "flatQueue");
        assert!(!app.flat_theme);
        assert!(app.is_browse_queue_flat());
        assert!(app.mini_player_tint().is_some());
        assert!(app.needs_interactive_120hz_tick());

        for _ in 0..16 {
            app.last_frame = Instant::now() - std::time::Duration::from_millis(32);
            let _ = app.handle_tick();
        }
        assert!((app.browse_queue_flat_t() - 1.0).abs() < 1e-4);
        assert!(app.flat_theme_t() < 1e-4);
        assert!(app.queue_tint().is_none());
        assert!((app.effective_accent().r - 0.85).abs() < 1e-4);

        // Picking custom accent color preserves `flatQueue` instead of forcing full `accent`.
        let _ = app.update(Message::SetCustomAccentColor(Some(Color::from_rgb(
            0.2, 0.7, 0.9,
        ))));
        assert_eq!(app.theme_style, "flatQueue");
        assert!(!app.flat_theme);
        assert!((app.effective_accent().b - 0.9).abs() < 1e-4);
    }

    #[test]
    fn press_home_button_scrolls_to_top_first_then_refreshes_at_top() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.route = Route::Home;
        app.overlay = Overlay::None;
        app.home_loading = false;
        app.speed_dial_refresh_pending = false;
        app.page_scroll_y = 640.0;

        // First press while scrolled down: starts smooth scroll glide WITHOUT refreshing Home.
        let _ = app.update(Message::PressHomeButton);
        assert!(app.home_scroll_to_top.is_some());
        assert!(app.needs_interactive_120hz_tick());
        assert!(!app.speed_dial_refresh_pending);

        let mut prev_y = app.page_scroll_y;
        let mut saw_mid_glide = false;
        for _ in 0..40 {
            app.last_frame = Instant::now() - Duration::from_millis(16);
            let _ = app.handle_tick();
            assert!(app.page_scroll_y <= prev_y + 0.01);
            if app.page_scroll_y > 1.0 && app.page_scroll_y < 639.0 {
                saw_mid_glide = true;
            }
            prev_y = app.page_scroll_y;
            if app.home_scroll_to_top.is_none() {
                break;
            }
        }
        assert!(saw_mid_glide, "expected intermediate glide positions");
        assert!(app.home_scroll_to_top.is_none());
        assert_eq!(app.page_scroll_y, 0.0);
        assert!(!app.speed_dial_refresh_pending);

        // Second press when already at top: triggers Home refresh.
        let _ = app.update(Message::PressHomeButton);
        assert!(app.speed_dial_refresh_pending);
    }

    #[test]
    fn manual_downward_scroll_cancels_home_scroll_to_top_animation() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.route = Route::Home;
        app.overlay = Overlay::None;
        app.page_scroll_y = 800.0;

        let _ = app.update(Message::PressHomeButton);
        assert!(app.home_scroll_to_top.is_some());

        app.last_frame = Instant::now() - Duration::from_millis(16);
        let _ = app.handle_tick();
        let cur_expected = app.home_scroll_to_top.map(|(_, _, y)| y).unwrap_or(0.0);
        assert!(cur_expected < 800.0);

        let _ = app.update(Message::PageScrolled(cur_expected + 60.0));
        assert!(app.home_scroll_to_top.is_none());
        assert!((app.page_scroll_y - (cur_expected + 60.0)).abs() < 0.01);
    }

    #[test]
    fn connect_remote_takeover_after_force_close_same_track_does_not_loop() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let tr = Track {
            id: "trk_same".into(),
            title: "Same Track".into(),
            artist: "Artist".into(),
            duration_ms: 180_000,
            ..Track::default()
        };
        // Simulate reopened Android app that restored the same track while engine is Idle.
        app.current_track = Some(tr.clone());
        app.queue = vec![tr.clone()];
        app.queue_index = 0;
        app.restored_resume_position_ms = Some(("trk_same".into(), 12_000));
        app.playback = PlaybackSnapshot {
            status: PlaybackStatus::Idle,
            position_ms: 12_000,
            duration_ms: 180_000,
            is_playing: false,
            is_ready: false,
            ..PlaybackSnapshot::default()
        };

        app.connect_remote_owner_id = Some("laptop-1".into());
        app.handle_connect_remote_state(ConnectPlaybackState {
            owner_id: "laptop-1".into(),
            track: Some(tr.clone()),
            position_ms: 45_250,
            duration_ms: 180_000,
            is_playing: true,
            sent_at_ms: 0,
            queue: vec![tr],
            queue_index: 0,
            is_ready: true,
            volume_milli: None,
            muted: None,
        });

        assert!(app.restored_resume_position_ms.is_none());
        assert!(app.playback_loading);
        assert!(app.playback.is_playing);
        assert!(app.effective_position_ms() >= 45_000);
        assert_eq!(app.effective_duration_ms(), 180_000);

        for _ in 0..5 {
            app.last_frame = Instant::now() - Duration::from_millis(16);
            let _ = app.handle_tick();
            assert!(
                app.playback.is_playing,
                "remote play/pause button must not flicker back to paused while mirror loads"
            );
            assert!(
                app.effective_position_ms() >= 45_000,
                "remote timestamp must not reset to 0 or stale 12s restored resume"
            );
            assert_eq!(app.effective_duration_ms(), 180_000);
        }
    }

    #[test]
    fn manual_lyrics_candidate_persists_and_blocks_stale_auto_override() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let tr = Track {
            id: "trk_manual_lyr".into(),
            title: "Song".into(),
            artist: "Singer".into(),
            duration_ms: 120_000,
            ..Track::default()
        };
        app.current_track = Some(tr.clone());
        app.lyrics_source_track = Some(tr.clone());

        let manual_lrc = "[00:01.00]Picked line one\n[00:05.00]Picked line two";
        let _ = app.update(Message::SelectLyricsCandidate(LyricsCandidate {
            provider: "LRCLIB".into(),
            lyrics: manual_lrc.into(),
            songwriters: vec!["Writer Alpha".into()],
        }));
        assert_eq!(
            app.custom_lyrics_by_track
                .get("trk_manual_lyr")
                .map(String::as_str),
            Some(manual_lrc)
        );
        assert_eq!(
            app.custom_lyrics_providers_by_track
                .get("trk_manual_lyr")
                .map(String::as_str),
            Some("LRCLIB")
        );
        assert_eq!(
            app.custom_lyrics_songwriters_by_track
                .get("trk_manual_lyr")
                .cloned(),
            Some(vec!["Writer Alpha".to_string()])
        );
        assert!(app.prefs.get("customLyricsByTrack").is_some());
        assert!(app.prefs.get("customLyricsProvidersByTrack").is_some());
        assert!(app.prefs.get("customLyricsSongwritersByTrack").is_some());

        // Reloading from prefs restores custom lyrics, provider name, and songwriters.
        app.custom_lyrics_by_track.clear();
        app.custom_lyrics_providers_by_track.clear();
        app.custom_lyrics_songwriters_by_track.clear();
        app.load_synced_maps_from_prefs();
        assert_eq!(
            app.custom_lyrics_by_track
                .get("trk_manual_lyr")
                .map(String::as_str),
            Some(manual_lrc)
        );
        app.fetch_lyrics_for(&tr);
        assert!(app.lyrics_result.as_ref().is_some_and(|r| {
            r.manually_selected
                && r.lyrics == manual_lrc
                && r.provider == "LRCLIB"
                && r.songwriters == vec!["Writer Alpha".to_string()]
        }));
        assert_eq!(
            super::super::lyrics_canvas::lyrics_provider_label(&app).as_deref(),
            Some("Lyrics from LRCLIB")
        );

        // Background songwriter resolution enriches empty manual songwriters and persists them.
        app.custom_lyrics_songwriters_by_track
            .remove("trk_manual_lyr");
        app.lyrics_songwriters.clear();
        if let Some(ref mut r) = app.lyrics_result {
            r.songwriters.clear();
        }
        let _ = app.handle_runtime_event(RuntimeEvent::LyricsSongwritersLoaded {
            track_id: "trk_manual_lyr".into(),
            songwriters: vec!["Resolved Writer".into()],
        });
        assert_eq!(app.lyrics_songwriters, vec!["Resolved Writer".to_string()]);
        assert_eq!(
            app.custom_lyrics_songwriters_by_track
                .get("trk_manual_lyr")
                .cloned(),
            Some(vec!["Resolved Writer".to_string()])
        );

        // A stale in-flight auto-fetched result must not overwrite the manually chosen lyrics.
        let _ = app.handle_runtime_event(RuntimeEvent::LyricsLoaded {
            track_id: "trk_manual_lyr".into(),
            result: Ok(LyricsResult {
                lyrics: "[00:01.00]Auto fetched wrong lyrics".into(),
                provider: "Musixmatch".into(),
                manually_selected: false,
                songwriters: Vec::new(),
            }),
        });
        assert_eq!(
            app.lyrics_result.as_ref().map(|r| r.lyrics.as_str()),
            Some(manual_lrc)
        );
    }

    #[test]
    fn page_transition_finished_settles_and_ignores_stale_ids() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.page_scroll_y = 420.0;
        app.navigate_to(Route::SettingsMenu);
        let active_id = app.page_transition_id;
        assert_eq!(app.previous_page_scroll_y, 420.0);
        assert_eq!(app.page_anim, 0.0);
        assert_eq!(app.previous_route, Some(Route::Home));
        assert!(app.page_transition_started_at.is_some());
        assert!(!app.needs_interactive_120hz_tick());

        // Stale id must be ignored.
        let _ = app.update(Message::PageTransitionFinished(active_id.wrapping_sub(1)));
        assert_eq!(app.page_anim, 0.0);
        assert_eq!(app.previous_route, Some(Route::Home));

        // Matching id settles transition cleanly.
        let _ = app.update(Message::PageTransitionFinished(active_id));
        assert_eq!(app.page_anim, 1.0);
        assert_eq!(app.page_transition, PageTransitionKind::None);
        assert!(app.previous_route.is_none());
        assert!(app.page_transition_started_at.is_none());
    }

    #[test]
    fn hero_artwork_rgba_retains_capped_active_covers_separately() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let hero_url = "https://example.com/album-hero.jpg";
        app.route = Route::Catalog {
            browse_id: "MPREb_test".into(),
            kind: "Album".into(),
            title: "Test Album".into(),
            params: None,
        };
        app.catalog_pages.insert(
            catalog_cache_key("MPREb_test", None),
            CatalogPageData {
                artwork_url: Some(hero_url.into()),
                ..CatalogPageData::default()
            },
        );
        // 800x800 hero cover must be downscaled to <= 640 and retained in hero_artwork_rgba
        let _ = app.handle_runtime_event(RuntimeEvent::ArtworkLoaded {
            url: hero_url.into(),
            rgba: vec![128u8; 800 * 800 * 4],
            width: 800,
            height: 800,
            high_res: true,
            palette: [0.0; 64],
            accent_argb: 0xFFFFFFFF,
        });
        assert!(app.recent_artwork_rgba.is_empty());
        let (hw, hh, _buf) = app
            .lookup_artwork_rgba(hero_url)
            .expect("hero RGBA must be retrievable via lookup_artwork_rgba");
        assert!(hw <= 640 && hh <= 640);
        assert_eq!(app.hero_artwork_rgba.len(), 1);

        // Retaining 2 more high-res heroes evicts the oldest so cache stays bounded at 2.
        for i in 0..2 {
            let _ = app.handle_runtime_event(RuntimeEvent::ArtworkLoaded {
                url: format!("https://example.com/hero-{i}.jpg"),
                rgba: vec![64u8; 16 * 16 * 4],
                width: 16,
                height: 16,
                high_res: true,
                palette: [0.0; 64],
                accent_argb: 0xFFFFFFFF,
            });
        }
        assert_eq!(app.hero_artwork_rgba.len(), 2);
        assert!(app.lookup_artwork_rgba(hero_url).is_none());
    }

    #[test]
    fn restored_track_opening_player_dispatches_animated_artwork_fetch_once() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.animated_artwork = true;
        app.video_mode = false;
        app.current_track = Some(Track {
            id: "restored_anim_1".into(),
            title: "Midnight City".into(),
            artist: "M83".into(),
            ..Track::default()
        });
        assert!(app.animated_stream_url.is_none());
        assert!(app.animated_fetch_dispatched_id.is_none());

        app.open_overlay(Overlay::Player);
        assert_eq!(
            app.animated_fetch_dispatched_id.as_deref(),
            Some("restored_anim_1")
        );
    }

    #[test]
    fn desktop_search_box_click_preserves_cursor_when_focused() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.window_size = iced::Size::new(1280.0, 820.0);
        app.search_query = "coldply".into();
        app.search_dropdown_open = true;
        app.pending_search_focus = false;

        let _ = app.update(Message::SearchBoxClicked);
        assert!(!app.pending_search_focus);
        assert!(!app.pending_search_select_all);
        // Focused = true must be a no-op (doesn't clobber mid-word caret).
        let _ = app.update(Message::FocusSearchIfUnfocused(true));
        let _ = app.update(Message::FocusSearchIfUnfocused(false));
    }

    #[test]
    fn submit_search_on_search_page_clears_stale_results_and_ignores_old_generation() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.route = Route::Search;
        app.search_query = "adele".into();
        let _ = app.update(Message::SubmitSearch);
        let gen1 = app.search_generation;
        assert!(app.search_loading);
        assert_eq!(app.search_active_query, "adele");

        let _ = app.handle_runtime_event(RuntimeEvent::SearchLoaded {
            query: "adele".into(),
            generation: gen1,
            results: Ok(SearchResults {
                tracks: vec![Track {
                    id: "t_adele".into(),
                    title: "Hello".into(),
                    artist: "Adele".into(),
                    ..Track::default()
                }],
                ..SearchResults::default()
            }),
        });
        assert!(!app.search_loading);
        assert_eq!(app.search_results.tracks.len(), 1);

        // Now submit a second query while already on Route::Search.
        app.search_query = "coldplay".into();
        app.page_scroll_y = 420.0;
        let _ = app.update(Message::SubmitSearch);
        let gen2 = app.search_generation;
        assert!(gen2 > gen1);
        assert!(app.search_loading);
        assert_eq!(app.search_active_query, "coldplay");
        assert!(app.search_results.tracks.is_empty());
        assert_eq!(app.page_scroll_y, 0.0);

        // Stale response from gen1 must be ignored.
        let _ = app.handle_runtime_event(RuntimeEvent::SearchLoaded {
            query: "adele".into(),
            generation: gen1,
            results: Ok(SearchResults {
                tracks: vec![Track {
                    id: "t_stale".into(),
                    title: "Stale".into(),
                    artist: "Adele".into(),
                    ..Track::default()
                }],
                ..SearchResults::default()
            }),
        });
        assert!(app.search_loading);
        assert!(app.search_results.tracks.is_empty());

        // Fresh response from gen2 succeeds.
        let _ = app.handle_runtime_event(RuntimeEvent::SearchLoaded {
            query: "coldplay".into(),
            generation: gen2,
            results: Ok(SearchResults {
                tracks: vec![Track {
                    id: "t_cp".into(),
                    title: "Yellow".into(),
                    artist: "Coldplay".into(),
                    ..Track::default()
                }],
                ..SearchResults::default()
            }),
        });
        assert!(!app.search_loading);
        assert_eq!(app.search_results.tracks[0].title, "Yellow");
    }

    #[test]
    fn back_and_forward_preserve_page_scroll_position() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.route = Route::Home;
        app.page_scroll_y = 1420.0;
        let home_tok = app.current_route_scroll_id;
        super::super::views_browse::set_live_page_scroll_y(home_tok, 1420.0);

        app.navigate_to(Route::Catalog {
            browse_id: "VLPL_test".into(),
            kind: "Playlist".into(),
            title: "Test Playlist".into(),
            params: None,
        });
        assert_eq!(app.page_scroll_y, 0.0);
        assert_eq!(app.back_scroll_stack.last().copied(), Some(1420.0));

        // Scroll inside catalog page before going back.
        app.page_scroll_y = 320.0;
        super::super::views_browse::set_live_page_scroll_y(app.current_route_scroll_id, 320.0);

        let _ = app.update(Message::NavigateBack);
        assert_eq!(app.route, Route::Home);
        assert_eq!(app.page_scroll_y, 1420.0);
        assert_eq!(app.pending_page_scroll_restore.map(|t| t.1), Some(1420.0));

        // Simulate initial y=0 event emitted by fresh Scrollable before scroll_to lands.
        let _ = app.update(Message::PageScrolled(0.0));
        assert_eq!(app.page_scroll_y, 1420.0);

        // Transition finish must re-arm scroll restore and keep page_scroll_y intact.
        let tid = app.page_transition_id;
        let _ = app.update(Message::PageTransitionFinished(tid));
        assert_eq!(app.page_scroll_y, 1420.0);
        assert_eq!(app.pending_page_scroll_restore.map(|t| t.1), Some(1420.0));

        let _ = app.update(Message::NavigateForward);
        assert!(matches!(app.route, Route::Catalog { .. }));
        assert_eq!(app.page_scroll_y, 320.0);
    }

    #[test]
    fn recap_route_protects_top_track_and_album_artworks_from_trim() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.route = Route::Recap;
        let track_url =
            "https://yt3.googleusercontent.com/recap-track=w544-h544-l90-rj".to_string();
        let album_url =
            "https://yt3.googleusercontent.com/recap-album=w544-h544-l90-rj".to_string();
        let other_url = "https://yt3.googleusercontent.com/unrelated=w544-h544-l90-rj".to_string();
        app.recap_summary.top_tracks = vec![rl_store::recap::RecapTrackStat {
            track: Track {
                id: "r1".into(),
                title: "Housewife".into(),
                artist: "Tate McRae".into(),
                artwork_url: Some(track_url.clone()),
                ..Track::default()
            },
            play_time_ms: 120_000,
            play_count: 10,
        }];
        app.recap_summary.top_albums = vec![rl_store::recap::RecapAlbumStat {
            title: "Pylon".into(),
            artist: "beabadoobee".into(),
            artwork_url: Some(album_url.clone()),
            play_time_ms: 240_000,
            play_count: 12,
            unique_tracks: 4,
        }];

        let insert_big = |app: &mut RecordLabsApp, url: &str, seq: u64| {
            app.artwork_cache.insert(
                url.to_string(),
                CachedArtwork {
                    handle: ImageHandle::from_rgba(1, 1, vec![0, 0, 0, 255]),
                    palette: [0.0; 64],
                    accent_color: iced::Color::WHITE,
                    width: 600,
                    height: 600,
                    high_res: true,
                    last_used_seq: seq,
                },
            );
        };
        insert_big(&mut app, &track_url, 1);
        insert_big(&mut app, &album_url, 2);
        for i in 0..80 {
            insert_big(
                &mut app,
                &format!("https://yt3.googleusercontent.com/noise-{i}=w544-h544-l90-rj"),
                10 + i,
            );
        }
        insert_big(&mut app, &other_url, 3);

        app.trim_artwork_cache();
        assert!(app.artwork_cache.contains_key(&track_url));
        assert!(app.artwork_cache.contains_key(&album_url));
        assert!(!app.artwork_cache.contains_key(&other_url));
    }

    #[test]
    fn line_sync_transition_window_wakes_high_fps_before_next_line() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.overlay = Overlay::Lyrics;
        app.playback.is_playing = true;
        app.playback_loading = false;
        app.lyrics_motion.settled = true;
        app.lyrics_motion.is_animating = false;
        app.rich_lyrics = vec![
            rl_lyrics::RichLyricLine {
                start_ms: 1_000,
                end_ms: Some(3_000),
                text: "First line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
            },
            rl_lyrics::RichLyricLine {
                start_ms: 8_000,
                end_ms: Some(11_000),
                text: "Second line".into(),
                words: Vec::new(),
                agent: None,
                is_background: false,
            },
        ];

        app.playback.duration_ms = 20_000;
        app.playback.position_ms = 5_000;
        assert!(!app.has_upcoming_line_sync_transition());

        // 250 ms before line 2 starts must wake high-FPS ticking so the transition is silky smooth.
        app.playback.position_ms = 7_750;
        assert!(app.has_upcoming_line_sync_transition());
        assert!(app.needs_high_fps_tick());
    }

    #[test]
    fn google_account_survives_transient_error_and_requires_double_strike() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.prefs
            .save_google_session("SAPISID=test; SID=test", "visitor-1", "sync-1");
        app.account_signed_in = true;
        app.account_profile = Some(GoogleAccountProfile {
            name: "Hasbi".into(),
            photo_url: None,
            email: Some("hasbi@example.com".into()),
            channel_handle: None,
        });

        let _ = app.handle_runtime_event(RuntimeEvent::AccountValidated {
            signed_in: false,
            transient_error: true,
            from_apply_session: false,
            profile: None,
            use_page_id: true,
            rotated_cookie: None,
        });
        assert!(app.account_signed_in);
        assert!(app.account_profile.is_some());
        assert!(app.account_revalidate_after.is_some());

        // First explicit passive rejection schedules a confirmation check instead of logging out.
        let _ = app.handle_runtime_event(RuntimeEvent::AccountValidated {
            signed_in: false,
            transient_error: false,
            from_apply_session: false,
            profile: None,
            use_page_id: true,
            rotated_cookie: None,
        });
        assert!(app.account_signed_in);
        assert!(app.account_profile.is_some());
        assert_eq!(app.account_invalid_strikes, 1);

        // Second consecutive explicit rejection drops runtime signed-in state.
        let _ = app.handle_runtime_event(RuntimeEvent::AccountValidated {
            signed_in: false,
            transient_error: false,
            from_apply_session: false,
            profile: None,
            use_page_id: true,
            rotated_cookie: None,
        });
        assert!(!app.account_signed_in);
        assert!(app.account_profile.is_none());
    }

    #[test]
    fn connect_modal_triggers_cast_discovery_and_routes_playback() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        let track = Track {
            id: "cast-track-1".into(),
            title: "Night Drive".into(),
            artist: "Tester".into(),
            duration_ms: 185_000,
            ..Default::default()
        };
        app.current_track = Some(track.clone());
        app.playback.is_playing = true;
        app.playback.position_ms = 42_000;

        // Opening Devices Connect arms Cast discovery.
        let _ = app.update(Message::OpenModal(ActiveModal::ConnectDevices));
        assert!(app.cast_discovering);

        // Discovery completion clears flag and stores devices.
        let dev = CastDevice {
            id: "cast-tv-1".into(),
            name: "Living Room TV".into(),
            model: "Chromecast".into(),
            ip: std::net::Ipv4Addr::new(192, 168, 1, 50),
            port: 8009,
            protocol: rl_connect::cast::CastProtocol::GoogleCast,
            supports_video: true,
            location_url: None,
            control_url: None,
            rendering_control_url: None,
        };
        let _ = app.handle_runtime_event(RuntimeEvent::CastDevicesUpdated(vec![dev]));
        assert!(!app.cast_discovering);
        assert_eq!(app.cast_devices.len(), 1);

        // Selecting the Cast device mirrors position & closes modal.
        let _ = app.update(Message::SelectCastDevice("cast-tv-1".into()));
        assert!(app.active_modal.is_none());
        let active = app.cast_active_session.as_ref().unwrap();
        assert_eq!(active.device_id, "cast-tv-1");
        assert_eq!(app.effective_position_ms(), 42_000);
        assert_eq!(app.effective_duration_ms(), 185_000);

        // Toggle play/pause and seek mutate the active Cast session directly.
        let _ = app.update(Message::TogglePlayPause);
        assert!(!app.cast_active_session.as_ref().unwrap().is_playing);
        let _ = app.update(Message::SeekTo(0.5));
        assert_eq!(app.effective_position_ms(), 92_500);

        // Disconnect clears Cast session cleanly.
        let _ = app.update(Message::DisconnectCast);
        assert!(app.cast_active_session.is_none());
    }

    #[test]
    fn rapid_next_track_spam_advances_cleanly_and_defers_animated_decoder() {
        let mut app = RecordLabsApp::boot_with_mode(true);
        app.queue = (0..60)
            .map(|i| Track {
                id: format!("spam-track-{i}"),
                title: format!("Track {i}"),
                artist: "Artist".into(),
                duration_ms: 180_000,
                ..Default::default()
            })
            .collect();
        app.queue_index = 0;
        app.current_track = Some(app.queue[0].clone());
        app.overlay = Overlay::Player;
        app.animated_artwork = true;
        app.video_mode = false;

        let gen_before = app.runtime.current_play_generation();
        for _ in 0..50 {
            app.advance_queue(1);
        }
        assert_eq!(app.queue_index, 50);
        assert_eq!(
            app.current_track.as_ref().map(|t| t.id.as_str()),
            Some("spam-track-50")
        );
        assert!(app.runtime.current_play_generation() >= gen_before + 50);
        assert!(
            app.last_track_switch_at.is_some(),
            "last_track_switch_at must be stamped on skip"
        );
        // Immediate AnimatedArtworkReady must defer decoder launch while switch is fresh.
        let _ = app.handle_runtime_event(RuntimeEvent::AnimatedArtworkReady {
            track_id: "spam-track-50".into(),
            stream_url: "https://example.invalid/anim.mp4".into(),
        });
        assert!(
            !app.runtime
                .has_active_animated_decoder_for("spam-track-50")
        );
    }
}
