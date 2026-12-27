//! Background worker runtime bridging Iced UI (`RecordLabsApp`) to Pure Rust core crates:
//! `rl-ytm`, `rl-stream`, `rl-cache`, `rl-media`, `rl-lyrics`, `rl-store`,
//! `rl-social`, `rl-connect`, `rl-recognize`, `rl-update`, and `rl-platform`.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Read as _, Write as _};
#[cfg(windows)]
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use image::GenericImageView as _;
use rl_cache::artwork_cache::OfflineArtworkCache;
use rl_cache::audio_cache::AudioCache;
use rl_cache::range::{DEFAULT_USER_AGENT, high_res_artwork_url};
use rl_connect::cast::{
    CastDevice, CastEngine, CastEvent, CastMediaItem, CastMediaSource, CastSessionState,
};
use rl_connect::lan::{
    ConnectDevice, ConnectDiscoveryStatus, ConnectEvent, ConnectPlaybackState, LanConnectEngine,
};
use rl_connect::listen_together::{ListenTogetherClient, ListenTogetherSnapshot};
use rl_connect::pairing::{PairingHandoffPayload, run_pairing_receiver, send_pairing_handoff};
use rl_core::color::{extract_ambient_palette, extract_vibrant_argb};
use rl_core::models::{CounterpartSegment, Track, TrackCounterpart};
use rl_core::search_ranking::{RankTrack, rank_songs_for_query, search_name_matches};
use rl_lyrics::providers::{
    AppleLyricsCandidate, LrcRedHit, LyricsCandidate, LyricsResult, artists_refer_to_same_artist,
    cache_filename, canonical_artist, canonical_title, clean_musixmatch_plain_lyrics,
    decode_kugou_download, extract_better_lyrics_songwriters, extract_paxsenix_songwriters,
    extract_title_metadata, find_web_token, format_cache_entry, han_to_traditional,
    has_all_zero_timestamps, lyrics_quality_tier, lyrics_query_variants, lyrics_timing_priority,
    musixmatch_richsync_to_lrc, parse_better_lyrics_response, parse_cache_entry,
    parse_kugou_search_candidates, parse_lrc_red_hits, parse_lrc_red_lyrics_payload,
    parse_lrclib_get, parse_lrclib_search, parse_musixmatch_message, parse_musixmatch_track_match,
    parse_paxsenix_response, paxsenix_replaces, score_candidate, titles_refer_to_same_song,
    valid_musixmatch_token,
};
use rl_lyrics::translate::{
    PROVIDER_GENIUS, align_genius_translation_lines, assemble_translations, batches,
    cache_key_for_provider, casual, dominant_source_language, filter_distinct_lines,
    genius_language_matches, my_memory_code, needs_source_lang_retry, normalize_provider,
    parse_genius_embed_lyrics, parse_google_response, parse_google_single_response,
    parse_mymemory_response, read_disk_cache, write_disk_cache,
};
use rl_media::alignment::{SAMPLE_RATE as ALIGN_SAMPLE_RATE, align as align_pcm_counterparts};
use rl_media::captions::{MusicVideoCaptionCue, parse_caption_cues};
use rl_media::decoder::{AudioSource, decode_audio_to_8khz_mono, probe_file_duration_ms};
#[cfg(not(target_os = "android"))]
use rl_media::microphone::DesktopMicrophone;
use rl_media::microphone::{
    MIC_SPECTRUM_BARS, MicDeviceInfo, amplify_quiet_samples, list_input_devices,
};
use rl_media::player::{AudioPlayer, PlaybackSnapshot, TrackRequest};
use rl_media::video::{
    FfmpegVideoDecoder, VideoDecoderConfig, VideoSyncAction, compute_video_sync_action_paced,
    find_ffmpeg_binary, fit_video_dimensions,
};
use rl_platform::MediaCommand;
use rl_platform::env::{PlatformCapabilities, detect_current_platform};
#[cfg(not(target_os = "android"))]
use rl_platform::login::{
    BrowserEngine, CdpClient, GOOGLE_ACCOUNT_CHOOSER_LOGIN_URL, build_chromium_login_args,
    build_firefox_login_args, clear_firefox_youtube_cookies, extract_youtube_cookie_delete_targets,
    extract_youtube_cookies_from_cdp, fetch_ytm_page_session_config,
    has_firefox_profile_process_running, is_music_youtube_origin_url, read_firefox_youtube_cookies,
    terminate_firefox_profile_processes, write_firefox_login_prefs,
};
use rl_platform::login::{DetectedBrowser, discover_browsers};
#[cfg(not(any(target_os = "android", target_os = "ios")))]
use rl_social::discord::{
    APPLICATION_ID, DiscordIpcClient, DiscordPlayback, DiscordReadyUser, DiscordSettings,
    build_content, payload_for, status_display_type,
};
#[cfg(any(target_os = "android", target_os = "ios"))]
use rl_social::discord::{DiscordPlayback, DiscordReadyUser, DiscordSettings};
#[cfg(any(target_os = "android", target_os = "ios"))]
use rl_social::discord_oauth::{
    DiscordGatewayEvent, DiscordGatewayHandle, DiscordTokenBundle, build_http_agent,
    create_pkce_request, exchange_authorization_code,
};
use rl_social::lastfm::{
    API_URL as LASTFM_API_URL, USER_AGENT as LASTFM_USER_AGENT,
    error_message as lastfm_error_message, signature as lastfm_signature,
    track_params as lastfm_track_params,
};
use rl_store::backup::{export_backup, read_backup_library, restore_backup};
use rl_store::library::{WindowsLibrarySnapshot, WindowsPlaylist};
use rl_store::local_library::{
    add_folder as add_local_folder, configured_folders, remove_folder as remove_local_folder,
    scan_folders_with_cache,
};
use rl_store::playlist_migration::{
    MigrationSource, MigrationTrack, export_csv, export_file_name, export_text,
    extract_deezer_playlist_id, extract_spotify_playlist_id, extract_youtube_playlist_id,
    match_score, parse_apple_music_html, parse_deezer_playlist_json, parse_pasted_list,
    parse_spotify_embed_html, service_of,
};
use rl_store::prefs::{PreferencesStore, migrate_legacy_java_prefs};
use rl_store::recap::{RecapSummary, parse_google_takeout_watch_history};
use rl_store::storage::{StoragePaths, atomic_write};
use rl_stream::cipher::engine::CipherDeobfuscator;
use rl_stream::music_video::{MusicVideoStream, MusicVideoStreamServer};
use rl_stream::resolver::StreamResolver;
#[cfg(all(
    not(target_os = "windows"),
    not(target_os = "macos"),
    not(target_os = "android"),
    not(target_os = "ios")
))]
use rl_update::render_linux_install_script;
#[cfg(target_os = "macos")]
use rl_update::render_mac_install_script;
#[cfg(target_os = "windows")]
use rl_update::render_windows_install_script;
use rl_update::{
    DESKTOP_GITHUB_REPO, DesktopRelease, compare_versions, format_install_problem,
    select_desktop_release, sha256_file, verify_existing_download, version_of_file_with_dmg,
};
use rl_ytm::artist_logo::{
    ArtistLogoEntry, FOUND_TTL_MS, MISSING_TTL_MS, extract_logo_url, find_matching_artist_id,
    load_index as load_logo_index, name_key as logo_name_key, save_index as save_logo_index,
};
use rl_ytm::artwork::{
    build_query_candidates_offline, cache_key as artwork_cache_key, clean_metadata_string,
    clean_video_noise, extract_version_tags, first_apple_hevc_playlist, first_apple_mp4_path,
    hls_playlist_seconds, is_allowed_apple_video_url, metadata_matches, primary_artist,
    select_best_itunes_album, select_compatible_apple_avc_playlist,
};
use rl_ytm::auth::GoogleSession as YtmGoogleSession;
use rl_ytm::client::{API_KEY, DatedHistoryEntry, InnerTubeClient, browse_body, client_context};
use rl_ytm::models::{
    CatalogItem, CatalogPageData, GoogleAccountProfile, HomeFeed, HomeItem, HomeShelf,
    HomeShelfLayout, SearchResults, SearchTopResult,
};
use rl_ytm::parse::{
    all_run_text, catalog_items, counterpart_from_wrapper, extract_next_continuation, find_objects,
    find_string, is_album_browse_id, track_from_playlist_panel_item, track_from_search_item,
};
use serde_json::{Value, json};

pub const APP_VERSION: &str = "3.0.0";

pub fn app_user_agent() -> &'static str {
    if cfg!(target_os = "windows") {
        "RecordLabs-Windows/3.0.0"
    } else if cfg!(target_os = "macos") {
        "RecordLabs-macOS/3.0.0"
    } else if cfg!(target_os = "android") {
        "RecordLabs-Android/3.0.0"
    } else if cfg!(target_os = "ios") {
        "RecordLabs-iOS/3.0.0"
    } else {
        "RecordLabs-Linux/3.0.0"
    }
}

pub fn app_os_display_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "Windows"
    } else if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "android") {
        "Android"
    } else if cfg!(target_os = "ios") {
        "iOS"
    } else {
        "Linux"
    }
}

pub type BackupRestorePayload = (
    Option<rl_store::library::WindowsLibrarySnapshot>,
    Option<Vec<String>>,
    usize,
);

#[derive(Debug, Clone)]
pub struct MigrationMatchItem {
    pub source_title: String,
    pub source_artist: String,
    pub track: Option<Track>,
}

#[derive(Debug, Clone)]
pub struct RecognizedSongCandidate {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub confidence_pct: u8,
    pub track: Option<Track>,
}

#[derive(Debug, Clone)]
pub struct RecognizedSongMatch {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork_url: Option<String>,
    pub shazam_url: Option<String>,
    pub track: Option<Track>,
    pub summary: String,
    pub source: String,
    pub confidence_pct: Option<u8>,
    pub candidates: Vec<RecognizedSongCandidate>,
}

#[derive(Debug, Clone)]
pub enum RuntimeCmd {
    LoadHome {
        params: Option<String>,
        continuation: Option<String>,
        with_account: bool,
    },
    LoadHomeSupplemental {
        account_home: bool,
        local_history: Vec<Track>,
        local_liked: Vec<Track>,
    },
    Search {
        query: String,
        filter: Option<String>,
        generation: u64,
    },
    SearchSuggestions {
        query: String,
    },
    LoadCatalog {
        browse_id: String,
        kind: String,
        params: Option<String>,
        cache_key: String,
    },
    FetchArtistLogo {
        artist_id: String,
        artist_name: String,
    },
    ExpandArtistTopSongs {
        cache_key: String,
        browse_id: String,
        params: Option<String>,
    },
    ResolveAlbumOfficialAudio {
        cache_key: String,
        tracks: Vec<Track>,
    },
    ResolveTrackArtist {
        track_id: String,
        artist: String,
    },
    ResolveTrackAlbum {
        track_id: String,
        title: String,
        artist: String,
        album: String,
    },
    StartRadio {
        track: Box<Track>,
        append_mode: bool,
        excluded_ids: Vec<String>,
        recent_suggestions: Vec<String>,
    },
    SyncAccountLibrary,
    VerifyAccountPlaylists {
        candidates: Vec<(String, String)>,
    },
    UploadLocalPlaylists {
        playlists: Vec<WindowsPlaylist>,
    },
    CreateAccountPlaylist {
        local_name: String,
        title: String,
        description: String,
        privacy: String,
        video_ids: Vec<String>,
    },
    EditAccountPlaylist {
        browse_id: String,
        title: String,
        description: String,
        privacy: String,
    },
    DeleteAccountPlaylist {
        browse_id: String,
    },
    AddTrackToAccountPlaylist {
        browse_id: Option<String>,
        playlist_name: String,
        description: String,
        privacy: String,
        seed_video_ids: Vec<String>,
        video_id: String,
    },
    PickAndUploadPlaylistCover {
        playlist_name: String,
        browse_id: Option<String>,
        description: String,
        privacy: String,
        video_ids: Vec<String>,
    },
    RemoveAccountPlaylistCover {
        playlist_name: String,
        browse_id: String,
    },
    SharePlaylistLink {
        playlist_name: String,
        browse_id: Option<String>,
        description: String,
        privacy: String,
        video_ids: Vec<String>,
    },
    InvitePlaylistCollaborators {
        playlist_name: String,
        browse_id: Option<String>,
        description: String,
        privacy: String,
        video_ids: Vec<String>,
    },
    StopPlaylistCollaboration {
        playlist_name: String,
        browse_id: String,
    },
    RefreshLibraryAudioLists {
        known_tracks: Vec<Track>,
    },
    SyncRemoteLike {
        video_id: String,
        liked: bool,
    },
    SearchLyricsCandidates {
        track: Box<Track>,
        title: String,
        artist: String,
    },
    ResolveLyricsSongwriters {
        track: Box<Track>,
    },
    ClearAudioCache {
        keep_id: Option<String>,
        known_tracks: Vec<Track>,
    },
    ClearArtworkCache,
    ClearLyricsCache,
    ComputeStorageSizes,
    PickLocalMusicFolder,
    RemoveLocalMusicFolder(PathBuf),
    OpenDataFolder,
    OpenExternalUrl(String),
    DeleteAllDownloads {
        keep_id: Option<String>,
        known_tracks: Vec<Track>,
    },
    ApplySongCacheLimit {
        limit_mb: i32,
        keep_id: Option<String>,
        known_tracks: Vec<Track>,
    },
    LastFmSignIn {
        api_key: String,
        api_secret: String,
        username: String,
        password: String,
    },
    LastFmSubmit {
        method: String,
        track_id: String,
        started_sec: i64,
        params: std::collections::BTreeMap<String, String>,
        api_key: String,
        api_secret: String,
        session_key: String,
    },
    LastFmLove {
        title: String,
        artist: String,
        loved: bool,
        api_key: String,
        api_secret: String,
        session_key: String,
    },
    ResolveMigrationInput {
        input: String,
    },
    ExportPlaylistAction {
        playlist: WindowsPlaylist,
        as_csv: bool,
        save_to_disk: bool,
    },
    ResolveAndPlay {
        track: Box<Track>,
        generation: u64,
        low_quality: bool,
        enabled_sources: HashSet<String>,
        start_position_ms: i64,
    },
    ResolveAndPlayStoryPreview {
        track: Box<Track>,
        generation: u64,
        low_quality: bool,
        enabled_sources: HashSet<String>,
        start_position_ms: i64,
        volume: f32,
    },
    ResolveTrackCounterpart {
        track: Box<Track>,
        generation: Option<u64>,
    },
    AlignCounterpart {
        song_id: String,
        video_id: String,
    },
    ResolveMusicVideo {
        track_id: String,
        preferred_height: Option<i32>,
        generation: Option<u64>,
    },
    PrefetchNextTrack {
        track: Box<Track>,
        generation: u64,
        enabled_sources: HashSet<String>,
    },
    FetchArtwork {
        url: String,
        high_res: bool,
        priority: bool,
    },
    FetchAnimatedArtwork {
        track: Box<Track>,
        generation: Option<u64>,
    },
    FetchLyrics {
        track: Box<Track>,
        enabled_providers: Vec<String>,
        generation: Option<u64>,
    },
    TranslateLyrics {
        track_id: String,
        track_title: String,
        track_artist: String,
        lines: Vec<String>,
        target_lang: String,
        provider: String,
    },
    DownloadTrack {
        track: Box<Track>,
        low_quality: bool,
        enabled_sources: HashSet<String>,
        enabled_lyrics_providers: Vec<String>,
    },
    DeleteDownloadedTrack {
        track: Box<Track>,
    },
    ValidateAccount,
    RotateCookies,
    ApplySession {
        cookie: String,
        visitor_data: String,
        data_sync_id: String,
    },
    LaunchBrowserLogin {
        browser_index: usize,
    },
    CancelBrowserLogin,
    ScanLocalMusic {
        extra_folder: Option<String>,
    },
    ExportBackup {
        include_accounts: bool,
        prefs_snapshot: Box<PreferencesStore>,
    },
    PickAndRestoreBackup {
        prefs_snapshot: Box<PreferencesStore>,
    },
    RestoreBackup {
        path: PathBuf,
        prefs_snapshot: Box<PreferencesStore>,
    },
    CheckUpdates,
    DownloadUpdate(DesktopRelease),
    CancelUpdateDownload,
    InstallUpdate {
        release: DesktopRelease,
        installer_path: PathBuf,
        relaunch: bool,
    },
    ListenCreateRoom {
        username: String,
    },
    ListenJoinRoom {
        room_code: String,
        username: String,
    },
    ListenLeaveRoom,
    ListenApproveJoin(String),
    ListenRejectJoin {
        user_id: String,
        reason: String,
    },
    ListenApproveSuggestion(String),
    ListenRejectSuggestion {
        suggestion_id: String,
        reason: String,
    },
    ListenSuggestTrack(Box<Track>),
    ListenSendGuestCommand(String),
    ListenSendGuestTrackCommand {
        action: String,
        track: Box<Track>,
    },
    ListenBroadcastPlayback {
        action: String,
        track: Box<Option<Track>>,
        position_ms: i64,
        queue: Vec<Track>,
        queue_title: Option<String>,
        guest_controls: bool,
    },
    ListenSendBufferReady(String),
    ListenKickUser(String),
    ListenTransferHost(String),
    ListenRequestSync,
    RecognizeMic {
        preferred_device: Option<String>,
    },
    CancelRecognition,
    RefreshConnect,
    StartConnect {
        email: String,
        channel_handle: String,
        data_sync_id: String,
        signed_in: bool,
    },
    StopConnect,
    SetConnectStandaloneMode(bool),
    UpdateConnectPlayback(Box<ConnectPlaybackState>),
    SelectConnectDevice(String),
    SendConnectCommand {
        command: String,
        position_ms: Option<i64>,
    },
    SendConnectPlayTrack(Box<Track>),
    SendConnectQueueNext(Box<Track>),
    SendConnectPlayQueueIndex(usize),
    SendConnectQueueMove {
        track_id: String,
        to_index: usize,
    },
    SendConnectTrackReady {
        owner_id: String,
        track_id: String,
    },
    SendConnectRecapSync {
        target: Option<String>,
        payload_json: String,
    },
    ConnectTakeOwnership(bool),
    ConnectClaimLocalPlay,
    ConnectNotifyPlayerReady,
    SyncDiscord {
        enabled: bool,
        settings: Box<DiscordSettings>,
        track: Box<Option<Track>>,
        is_playing: bool,
        position_ms: i64,
        duration_ms: i64,
        speed: f32,
    },
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    DiscordOAuthStart,
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    DiscordOAuthLogout,
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    DiscordOAuthRestore {
        access_token: String,
        refresh_token: String,
        expires_at_sec: i64,
        vendor_id: String,
        client_uuid: String,
    },
    ExpandHomeShelves {
        targets: Vec<(String, String, Option<String>)>,
    },
    ReportYtmPlayback {
        video_id: String,
        playlist_id: Option<String>,
        watched_secs: f64,
        duration_secs: f64,
    },
    SyncRecapYtmHistory {
        silent: bool,
    },
    PickAndMergeKmpBackup,
    PickAndImportTakeout,
    FetchRecapArtistAvatars {
        names: Vec<String>,
    },
    ExportRecapCardPng {
        summary: Box<RecapSummary>,
        target: super::views_recap::RecapExportTarget,
        format: super::views_recap::RecapCardFormat,
        theme_idx: usize,
        artist_avatars: HashMap<String, String>,
        default_name: String,
    },
    ClearSavedLoginProfiles,
    StartPairingLogin {
        code: String,
    },
    CancelPairingLogin,
    SendPairingHandoff {
        code: String,
        payload: Box<PairingHandoffPayload>,
    },
    SendConnectProfileSync {
        target: Option<String>,
        payload_json: String,
    },
    SendConnectVolume {
        volume: f32,
        muted: bool,
    },
    RefreshCastDevices,
    CastConnect {
        device_id: String,
        track: Option<Box<Track>>,
        position_ms: i64,
        low_quality: bool,
        enabled_sources: HashSet<String>,
    },
    CastResolveAndPlay {
        track: Box<Track>,
        generation: u64,
        low_quality: bool,
        enabled_sources: HashSet<String>,
        start_position_ms: i64,
    },
    CastSetPlaying(bool),
    CastSeek(i64),
    CastSetVolume {
        volume: f32,
        muted: bool,
    },
    CastDisconnect,
}

#[derive(Debug, Clone)]
pub enum RuntimeEvent {
    HomeLoaded {
        append: bool,
        feed: Result<HomeFeed, String>,
    },
    SearchLoaded {
        query: String,
        generation: u64,
        results: Result<SearchResults, String>,
    },
    SearchSuggestionsLoaded {
        query: String,
        suggestions: Vec<String>,
        top_result: Option<SearchTopResult>,
        tracks: Vec<Track>,
        artists: Vec<CatalogItem>,
        albums: Vec<CatalogItem>,
        loading_more: bool,
    },
    HomeSupplementalLoaded {
        personalized: Vec<HomeShelf>,
        supplemental: Vec<HomeShelf>,
    },
    HomeShelvesExpanded {
        updates: Vec<(String, Vec<HomeItem>)>,
    },
    CatalogLoaded {
        cache_key: String,
        browse_id: String,
        kind: String,
        page: Result<CatalogPageData, String>,
    },
    ArtistLogoLoaded {
        artist_id: String,
        rgba: Option<(Vec<u8>, u32, u32)>,
    },
    ArtistTopSongsLoaded {
        cache_key: String,
        tracks: Vec<Track>,
    },
    AlbumOfficialAudioResolved {
        cache_key: String,
        replacements: HashMap<String, Track>,
    },
    TrackArtistResolved {
        artist: String,
        browse_id: Option<String>,
        title: String,
    },
    TrackAlbumResolved {
        query: String,
        browse_id: Option<String>,
        title: String,
    },
    RadioLoaded {
        seed_track: Box<Track>,
        tracks: Vec<Track>,
        append_mode: bool,
    },
    AccountLibrarySynced {
        liked: Vec<Track>,
        playlists: Vec<WindowsPlaylist>,
        history: Vec<Track>,
        complete: bool,
        account_view: bool,
        error: Option<String>,
    },
    AccountPlaylistsVerified {
        deleted_names: Vec<String>,
    },
    AccountPlaylistLinked {
        local_name: String,
        browse_id: String,
        release_tracks: bool,
    },
    PlaylistCoverUpdated {
        playlist_name: String,
        browse_id: String,
        cover_url: Option<String>,
        error: Option<String>,
    },
    PlaylistCoverRemoved {
        playlist_name: String,
        error: Option<String>,
    },
    PlaylistShareReady {
        playlist_name: String,
        browse_id: Option<String>,
        url: Result<String, String>,
        is_private: bool,
    },
    PlaylistCollabReady {
        playlist_name: String,
        browse_id: Option<String>,
        invite_url: Result<String, String>,
    },
    PlaylistCollabStopped {
        playlist_name: String,
        result: Result<(), String>,
    },
    LibraryAudioListsLoaded {
        downloaded: Vec<Track>,
        cached: Vec<Track>,
        cache_bytes: u64,
    },
    LyricsCandidatesLoaded {
        cache_key: String,
        track_id: String,
        candidates: Vec<LyricsCandidate>,
    },
    LyricsSongwritersLoaded {
        track_id: String,
        songwriters: Vec<String>,
    },
    TrackCounterpartResolved {
        track_id: String,
        counterpart: Option<TrackCounterpart>,
        detected_music_video_type: Option<String>,
    },
    CounterpartAligned {
        song_id: String,
        video_id: String,
        segments: Vec<CounterpartSegment>,
    },
    MusicVideoResolved {
        track_id: String,
        video_url: String,
        user_agent: String,
        natural_width: u32,
        natural_height: u32,
        heights: Vec<i32>,
        selected_height: Option<i32>,
        captions: Vec<MusicVideoCaptionCue>,
    },
    MusicVideoResolveFailed {
        track_id: String,
    },
    StorageCleared {
        kind: &'static str,
        message: String,
    },
    LastFmSignedIn {
        result: Result<(String, String), String>,
    },
    LastFmStatus {
        status: String,
        session_expired: bool,
        failed_scrobble: Option<(String, i64)>,
    },
    DiscordStatusUpdated {
        status: String,
        user: Option<DiscordReadyUser>,
        error: Option<String>,
    },
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    DiscordOAuthTokensUpdated {
        access_token: Option<String>,
        refresh_token: Option<String>,
        expires_at_sec: i64,
    },
    BrowserLoginStatus(String),
    ListenTogetherUpdated(Box<ListenTogetherSnapshot>),
    MigrationProgress {
        status: String,
        done: usize,
        total: usize,
    },
    MigrationResolved {
        service: String,
        name: String,
        matches: Vec<MigrationMatchItem>,
        error: Option<String>,
    },
    PlaylistExportReady {
        playlist_name: String,
        count: usize,
        clipboard_text: Option<String>,
        saved_path: Option<String>,
        error: Option<String>,
    },
    StreamPlaybackStarted {
        track_id: String,
        source_label: String,
        duration_ms: i64,
    },
    PlaybackFailed {
        track_id: String,
        message: String,
    },
    ArtworkLoaded {
        url: String,
        rgba: Vec<u8>,
        width: u32,
        height: u32,
        high_res: bool,
        palette: [f32; 64],
        accent_argb: u32,
    },
    ArtworkFailed {
        url: String,
    },
    AnimatedArtworkReady {
        track_id: String,
        stream_url: String,
    },
    LyricsLoaded {
        track_id: String,
        result: Result<LyricsResult, String>,
    },
    LyricsTranslated {
        track_id: String,
        target_lang: String,
        provider: String,
        translations: HashMap<String, String>,
    },
    StoryPreviewStarted {
        track_id: String,
        generation: u64,
    },
    StoryPreviewFailed {
        track_id: String,
        generation: u64,
    },
    TrackDownloaded {
        track: Track,
        result: Result<(), String>,
    },
    TrackDownloadRemoved {
        track_id: String,
        title: String,
    },
    AccountValidated {
        signed_in: bool,
        transient_error: bool,
        from_apply_session: bool,
        profile: Option<GoogleAccountProfile>,
        use_page_id: bool,
        rotated_cookie: Option<String>,
    },
    CookieRotated {
        cookie: String,
    },
    BrowserLoginFinished {
        result: Result<YtmGoogleSession, String>,
    },
    LocalMusicScanned {
        tracks: Vec<Track>,
    },
    LocalMusicFoldersUpdated {
        folders: Vec<String>,
        tracks: Vec<Track>,
    },
    StorageSizesLoaded {
        audio_mb: f64,
        artwork_mb: f64,
        lyrics_mb: f64,
    },
    BackupCompleted {
        message: Result<String, String>,
    },
    BackupRestored {
        result: Result<BackupRestorePayload, String>,
    },
    UpdateChecked {
        result: Result<Option<DesktopRelease>, String>,
    },
    UpdateDownloadProgress {
        version: String,
        progress: f32,
    },
    UpdateReady {
        release: DesktopRelease,
        installer_path: PathBuf,
    },
    UpdateDownloadFailed(String),
    RecognitionProgress {
        seconds: f32,
        level: f32,
        spectrum: [f32; MIC_SPECTRUM_BARS],
        device_name: String,
        detected_note: Option<String>,
        hum_confidence: f32,
    },
    RecognitionFinished {
        result: Result<RecognizedSongMatch, String>,
    },
    ConnectStateUpdated {
        devices: Vec<ConnectDevice>,
        remote_owner_id: Option<String>,
        status: ConnectDiscoveryStatus,
    },
    ConnectRemoteState(Box<ConnectPlaybackState>),
    ConnectCommand {
        command: String,
        position_ms: Option<i64>,
        track: Option<Track>,
    },
    ConnectLocalOwnership {
        handed_track_id: Option<String>,
        handed_position_ms: Option<i64>,
    },
    ConnectTakeoverPrepare(Box<ConnectPlaybackState>),
    ConnectTransferStalled(String),
    ConnectRecapSync {
        sender: String,
        payload_json: String,
    },
    CastDevicesUpdated(Vec<CastDevice>),
    CastSessionUpdated(Option<CastSessionState>),
    CastTrackFinished {
        device_id: String,
        track_id: String,
    },
    CarPlayMediaId(String),
    CarPlaySearch(String),
    CarSkipQueueIndex(usize),
    CarConnected(bool),
    CastError(String),
    DataSyncIdRecovered(String),
    MediaKeyReceived(MediaCommand),
    PipOverlay(rl_platform::PipOverlayEvent),
    RecapYtmHistoryLoaded {
        entries: Vec<DatedHistoryEntry>,
        error: Option<String>,
        silent: bool,
    },
    KmpBackupMerged {
        result: Result<WindowsLibrarySnapshot, String>,
    },
    TakeoutImported {
        result: Result<Vec<(Track, i64, i64)>, String>,
    },
    RecapCardExported {
        result: Result<String, String>,
    },
    RecapArtistAvatarsLoaded(HashMap<String, Option<String>>),
    PairingLoginStatus(String),
    PairingLoginFinished {
        result: Result<Box<PairingHandoffPayload>, String>,
    },
    PairingSendFinished(Result<String, String>),
    ConnectProfileSync {
        sender: String,
        payload_json: String,
    },
    ConnectVolumeSync {
        volume: f32,
        muted: bool,
    },
    SavedLoginProfilesCleared(Result<(), String>),
    AndroidSeekTo(i64),
    AndroidAudioFocus(rl_platform::android_os::AndroidAudioFocus),
    AndroidTaskRemoved,
    AndroidBackPressed,
    QrCodeScanned(String),
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    MacMenuAction(rl_platform::macos_os::MacMenuAction),
}

enum VideoDecoderBackend {
    #[cfg_attr(any(target_os = "android", target_os = "ios"), allow(dead_code))]
    Desktop(FfmpegVideoDecoder),
    #[cfg(target_os = "windows")]
    WindowsMf(rl_platform::windows_os::WindowsMfVideoDecoder),
    #[cfg(target_os = "android")]
    Android {
        inner: rl_platform::android_os::AndroidMediaCodecDecoder,
        peeked: Mutex<Option<rl_media::video::VideoFrameRgba>>,
    },
    #[cfg(target_os = "ios")]
    Ios {
        inner: rl_platform::ios_os::IosAvFoundationDecoder,
        peeked: Mutex<Option<rl_media::video::VideoFrameRgba>>,
    },
}

impl VideoDecoderBackend {
    fn set_paused(&self, paused: bool) {
        match self {
            Self::Desktop(d) => d.set_paused(paused),
            #[cfg(target_os = "windows")]
            Self::WindowsMf(d) => d.set_paused(paused),
            #[cfg(target_os = "android")]
            Self::Android { inner, .. } => inner.set_paused(paused),
            #[cfg(target_os = "ios")]
            Self::Ios { inner, .. } => inner.set_paused(paused),
        }
    }

    fn is_eof(&self) -> bool {
        match self {
            Self::Desktop(d) => d.is_eof(),
            #[cfg(target_os = "windows")]
            Self::WindowsMf(d) => d.is_eof(),
            #[cfg(target_os = "android")]
            Self::Android { inner, peeked } => {
                peeked.lock().is_ok_and(|g| g.is_none()) && inner.is_eof()
            }
            #[cfg(target_os = "ios")]
            Self::Ios { inner, peeked } => {
                peeked.lock().is_ok_and(|g| g.is_none()) && inner.is_eof()
            }
        }
    }

    fn peek_pts_ms(&self) -> Option<i64> {
        match self {
            Self::Desktop(d) => d.peek_pts_ms(),
            #[cfg(target_os = "windows")]
            Self::WindowsMf(d) => d.peek_pts_ms(),
            #[cfg(target_os = "android")]
            Self::Android { inner, peeked } => {
                let mut guard = peeked.lock().ok()?;
                if guard.is_none()
                    && let Some((w, h, pts_ms, rgba)) = inner.poll_frame()
                {
                    *guard = Some(rl_media::video::VideoFrameRgba {
                        width: w,
                        height: h,
                        pts_ms,
                        rgba,
                    });
                }
                guard.as_ref().map(|f| f.pts_ms)
            }
            #[cfg(target_os = "ios")]
            Self::Ios { inner, peeked } => {
                let mut guard = peeked.lock().ok()?;
                if guard.is_none()
                    && let Some((w, h, pts_ms, rgba)) = inner.poll_frame()
                {
                    *guard = Some(rl_media::video::VideoFrameRgba {
                        width: w,
                        height: h,
                        pts_ms,
                        rgba,
                    });
                }
                guard.as_ref().map(|f| f.pts_ms)
            }
        }
    }

    fn buffered_frames(&self) -> usize {
        match self {
            Self::Desktop(d) => d.buffered_frames(),
            #[cfg(target_os = "windows")]
            Self::WindowsMf(d) => d.buffered_frames(),
            #[cfg(target_os = "android")]
            Self::Android { peeked, .. } => usize::from(peeked.lock().is_ok_and(|g| g.is_some())),
            #[cfg(target_os = "ios")]
            Self::Ios { peeked, .. } => usize::from(peeked.lock().is_ok_and(|g| g.is_some())),
        }
    }

    fn pop_frame(&self) -> Option<rl_media::video::VideoFrameRgba> {
        match self {
            Self::Desktop(d) => d.pop_frame(),
            #[cfg(target_os = "windows")]
            Self::WindowsMf(d) => d.pop_frame(),
            #[cfg(target_os = "android")]
            Self::Android { inner, peeked } => {
                if let Ok(mut guard) = peeked.lock()
                    && let Some(frame) = guard.take()
                {
                    return Some(frame);
                }
                let (w, h, pts_ms, rgba) = inner.poll_frame()?;
                Some(rl_media::video::VideoFrameRgba {
                    width: w,
                    height: h,
                    pts_ms,
                    rgba,
                })
            }
            #[cfg(target_os = "ios")]
            Self::Ios { inner, peeked } => {
                if let Ok(mut guard) = peeked.lock()
                    && let Some(frame) = guard.take()
                {
                    return Some(frame);
                }
                let (w, h, pts_ms, rgba) = inner.poll_frame()?;
                Some(rl_media::video::VideoFrameRgba {
                    width: w,
                    height: h,
                    pts_ms,
                    rgba,
                })
            }
        }
    }

    fn recycle_buffer(&self, buf: Vec<u8>) {
        match self {
            Self::Desktop(d) => d.recycle_buffer(buf),
            #[cfg(target_os = "windows")]
            Self::WindowsMf(d) => d.recycle_buffer(buf),
            #[cfg(target_os = "android")]
            Self::Android { .. } => {
                let _ = buf;
            }
            #[cfg(target_os = "ios")]
            Self::Ios { .. } => {
                let _ = buf;
            }
        }
    }

    fn start_animated(stream_url: &str, cfg: VideoDecoderConfig) -> Result<Self, String> {
        #[cfg(target_os = "android")]
        {
            rl_platform::android_os::AndroidMediaCodecDecoder::start_with_options(
                stream_url,
                cfg.user_agent.as_deref(),
                cfg.max_width,
                cfg.max_height,
                0,
                0,
                false,
                cfg.target_fps,
                cfg.loop_playback,
            )
            .map(|inner| Self::Android {
                inner,
                peeked: Mutex::new(None),
            })
        }
        #[cfg(target_os = "windows")]
        {
            let force_mf = std::env::var("RL_VIDEO_DECODER")
                .ok()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("mf"));
            if force_mf || find_ffmpeg_binary().is_none() {
                return rl_platform::windows_os::WindowsMfVideoDecoder::start(stream_url, cfg)
                    .map(Self::WindowsMf);
            }
            match FfmpegVideoDecoder::start(stream_url, cfg.clone()) {
                Ok(dec) => Ok(Self::Desktop(dec)),
                Err(ffmpeg_err) => {
                    rl_platform::windows_os::WindowsMfVideoDecoder::start(stream_url, cfg)
                        .map(Self::WindowsMf)
                        .map_err(|mf_err| format!("{ffmpeg_err}; mf fallback: {mf_err}"))
                }
            }
        }
        #[cfg(target_os = "ios")]
        {
            rl_platform::ios_os::IosAvFoundationDecoder::start_with_options(
                stream_url,
                cfg.user_agent.as_deref(),
                cfg.max_width,
                cfg.max_height,
                0,
                0,
                false,
                cfg.target_fps,
                cfg.loop_playback,
            )
            .map(|inner| Self::Ios {
                inner,
                peeked: Mutex::new(None),
            })
        }
        #[cfg(all(
            not(target_os = "android"),
            not(target_os = "windows"),
            not(target_os = "ios")
        ))]
        {
            FfmpegVideoDecoder::start(stream_url, cfg)
                .map(Self::Desktop)
                .map_err(|e| e.to_string())
        }
    }

    fn start_mv(
        url: &str,
        base_ms: i64,
        target_ms: i64,
        seek_keyframe: bool,
        cfg: VideoDecoderConfig,
    ) -> Result<Self, String> {
        #[cfg(target_os = "android")]
        {
            rl_platform::android_os::AndroidMediaCodecDecoder::start_with_options(
                url,
                cfg.user_agent.as_deref(),
                cfg.max_width,
                cfg.max_height,
                base_ms,
                target_ms,
                seek_keyframe,
                cfg.target_fps,
                cfg.loop_playback,
            )
            .map(|inner| Self::Android {
                inner,
                peeked: Mutex::new(None),
            })
        }
        #[cfg(target_os = "windows")]
        {
            let force_mf = std::env::var("RL_VIDEO_DECODER")
                .ok()
                .is_some_and(|v| v.trim().eq_ignore_ascii_case("mf"));
            if force_mf || find_ffmpeg_binary().is_none() {
                return rl_platform::windows_os::WindowsMfVideoDecoder::start_with_options(
                    url,
                    base_ms,
                    target_ms,
                    seek_keyframe,
                    cfg,
                )
                .map(Self::WindowsMf);
            }
            match FfmpegVideoDecoder::start_with_options(
                url,
                base_ms,
                target_ms,
                seek_keyframe,
                cfg.clone(),
            ) {
                Ok(dec) => Ok(Self::Desktop(dec)),
                Err(ffmpeg_err) => {
                    rl_platform::windows_os::WindowsMfVideoDecoder::start_with_options(
                        url,
                        base_ms,
                        target_ms,
                        seek_keyframe,
                        cfg,
                    )
                    .map(Self::WindowsMf)
                    .map_err(|mf_err| format!("{ffmpeg_err}; mf fallback: {mf_err}"))
                }
            }
        }
        #[cfg(target_os = "ios")]
        {
            rl_platform::ios_os::IosAvFoundationDecoder::start_with_options(
                url,
                cfg.user_agent.as_deref(),
                cfg.max_width,
                cfg.max_height,
                base_ms,
                target_ms,
                seek_keyframe,
                cfg.target_fps,
                cfg.loop_playback,
            )
            .map(|inner| Self::Ios {
                inner,
                peeked: Mutex::new(None),
            })
        }
        #[cfg(all(
            not(target_os = "android"),
            not(target_os = "windows"),
            not(target_os = "ios")
        ))]
        {
            FfmpegVideoDecoder::start_with_options(url, base_ms, target_ms, seek_keyframe, cfg)
                .map(Self::Desktop)
                .map_err(|e| e.to_string())
        }
    }
}

#[derive(Debug)]
pub enum MvPollOutcome {
    None,
    Frame {
        track_id: String,
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    NeedReResolve {
        track_id: String,
    },
}

struct ActiveMvDecoder {
    track_id: String,
    fallback_url: String,
    user_agent: Option<String>,
    dimensions: (u32, u32),
    decoder: VideoDecoderBackend,
    last_emit: Instant,
    last_frame_at: Instant,
    start_requested_at: Instant,
    last_restart_at: Option<Instant>,
    startup_lead_ms: i64,
    start_target_ms: i64,
    restart_count: u32,
    waiting_for_audio: bool,
    first_frame_sent: bool,
    first_frame_measured: bool,
    was_playing: bool,
    awaiting_while_playing: Duration,
    awaiting_tick_at: Instant,
    re_resolve_requested: bool,
    re_resolve_requested_at: Option<Instant>,
    stream_duration_ms: i64,
    last_prefetched_frag: Option<usize>,
}

struct ActiveAnimatedDecoder {
    track_id: String,
    stream_url: String,
    decoder: VideoDecoderBackend,
    started_at: Option<Instant>,
    restart_count: u8,
    last_restart_at: Option<Instant>,
}

type MvStreamSlot = Arc<Mutex<Option<(String, Arc<MusicVideoStream>, (u32, u32))>>>;
type MvDecoderSlot = Arc<Mutex<Option<ActiveMvDecoder>>>;

pub struct DesktopRuntime {
    pub headless: bool,
    pub paths: StoragePaths,
    pub platform: PlatformCapabilities,
    pub browsers: Vec<DetectedBrowser>,
    pub mic_devices: Vec<MicDeviceInfo>,
    pub player: Arc<AudioPlayer>,
    pub audio_cache: Arc<AudioCache>,
    pub ytm: Arc<InnerTubeClient>,
    pub resolver: Arc<StreamResolver>,
    pub lan_connect: Arc<LanConnectEngine>,
    pub cast_engine: Arc<CastEngine>,
    pub connect_playback: Arc<Mutex<Option<ConnectPlaybackState>>>,
    pub listen_together: ListenTogetherClient,
    pub last_install_problem: Option<String>,
    login_cancel: Arc<AtomicBool>,
    pairing_cancel: Arc<AtomicBool>,
    update_cancel: Arc<AtomicBool>,
    recognition_cancel: Arc<AtomicBool>,
    animated_decoder: Arc<Mutex<Option<ActiveAnimatedDecoder>>>,
    mv_server: Arc<Mutex<Option<MusicVideoStreamServer>>>,
    mv_stream: MvStreamSlot,
    mv_decoder: MvDecoderSlot,
    play_generation: Arc<AtomicU64>,
    story_player: Arc<Mutex<Option<Arc<AudioPlayer>>>>,
    story_play_generation: Arc<AtomicU64>,
    event_rx: Receiver<RuntimeEvent>,
    cmd_tx: Sender<RuntimeCmd>,
    #[cfg(target_os = "windows")]
    smtc: Mutex<Option<rl_platform::windows_os::WindowsSmtcBridge>>,
    #[cfg(target_os = "windows")]
    smtc_attempted: AtomicBool,
    #[cfg(target_os = "windows")]
    smtc_mk_tx: Option<Sender<MediaCommand>>,
    #[cfg(target_os = "windows")]
    keep_awake: rl_platform::windows_os::WindowsKeepAwake,
    #[cfg(target_os = "windows")]
    _media_hook: Option<rl_platform::windows_os::WindowsMediaKeyHook>,
    #[cfg(target_os = "windows")]
    win_pip: Mutex<Option<rl_platform::windows_os::WindowsLayeredOverlay>>,
    #[cfg(target_os = "windows")]
    win_pip_attempted: AtomicBool,
    #[cfg(target_os = "windows")]
    win_pip_event_tx: Option<Sender<RuntimeEvent>>,
    #[cfg(target_os = "linux")]
    mpris: Option<rl_platform::linux_os::LinuxMprisBridge>,
    #[cfg(target_os = "linux")]
    keep_awake: rl_platform::linux_os::LinuxKeepAwake,
    #[cfg(target_os = "linux")]
    linux_pip: Option<rl_platform::linux_os::LinuxX11LayeredOverlay>,
    #[cfg(target_os = "macos")]
    mac_now_playing: Option<rl_platform::macos_os::MacNowPlayingBridge>,
}

fn detect_install_root() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    let mut prev_is_target = false;
    for comp in dir.components() {
        let s = comp.as_os_str().to_string_lossy();
        if prev_is_target
            && matches!(
                s.to_ascii_lowercase().as_str(),
                "debug" | "release" | "deps"
            )
        {
            return None;
        }
        prev_is_target = s.eq_ignore_ascii_case("target");
    }
    #[cfg(target_os = "windows")]
    let clean = {
        let raw = dir.to_string_lossy();
        if let Some(stripped) = raw.strip_prefix(r"\\?\") {
            PathBuf::from(stripped)
        } else {
            dir
        }
    };
    #[cfg(not(target_os = "windows"))]
    let clean = dir;
    Some(clean)
}

impl DesktopRuntime {
    pub fn boot(headless: bool) -> Self {
        static NEXT_HEADLESS_DIR_ID: AtomicU64 = AtomicU64::new(1);
        let paths = if headless {
            let seq = NEXT_HEADLESS_DIR_ID.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir()
                .join(format!("record-labs-headless-{}-{seq}", std::process::id()));
            StoragePaths {
                install_id: format!("headless-{seq}"),
                data_dir: root.join("data"),
                cache_dir: root.join("cache"),
                legacy_dirs: Vec::new(),
            }
        } else {
            let install_root = detect_install_root();
            StoragePaths::resolve(install_root.as_deref())
        };
        let _ = fs::create_dir_all(&paths.data_dir);
        let _ = fs::create_dir_all(&paths.cache_dir);

        let platform = detect_current_platform();
        let browsers = discover_browsers();
        let mic_devices = if headless || cfg!(target_os = "android") {
            Vec::new()
        } else {
            list_input_devices()
        };
        let player = if headless {
            Arc::new(AudioPlayer::start_headless(48_000))
        } else {
            #[cfg(target_os = "android")]
            {
                static ANDROID_SHARED_PLAYER: OnceLock<Arc<AudioPlayer>> = OnceLock::new();
                Arc::clone(ANDROID_SHARED_PLAYER.get_or_init(|| Arc::new(AudioPlayer::start())))
            }
            #[cfg(not(target_os = "android"))]
            {
                Arc::new(AudioPlayer::start())
            }
        };

        let audio_cache = Arc::new(AudioCache::new(&paths.data_dir));
        let ytm = Arc::new(InnerTubeClient::new());
        let cipher = Arc::new(CipherDeobfuscator::new());
        let resolver = Arc::new(StreamResolver::new(cipher, false));

        let dev_id = if headless {
            format!("rl-headless-{}", std::process::id())
        } else {
            PreferencesStore::load(paths.data_dir.join("preferences.json")).connect_device_id()
        };
        let lan_connect = Arc::new(LanConnectEngine::new(dev_id));
        let connect_playback = Arc::new(Mutex::new(None));

        let (event_tx, event_rx) = mpsc::channel::<RuntimeEvent>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<RuntimeCmd>();

        #[cfg(target_os = "windows")]
        let (smtc_init, smtc_attempted_init, smtc_mk_tx, keep_awake, media_hook, win_pip_event_tx) =
            if headless {
                (
                    None,
                    false,
                    None,
                    rl_platform::windows_os::WindowsKeepAwake::new(),
                    None,
                    None,
                )
            } else {
                let (mk_tx, mk_rx) = mpsc::channel::<MediaCommand>();
                let hook = rl_platform::windows_os::WindowsMediaKeyHook::start(mk_tx.clone()).ok();
                let eager_smtc =
                    rl_platform::windows_os::WindowsSmtcBridge::start(mk_tx.clone()).ok();
                let eager_ok = eager_smtc.is_some();
                let ev_tx = event_tx.clone();
                let _ = thread::Builder::new()
                    .name("rl-media-key-fwd".into())
                    .spawn(move || {
                        while let Ok(cmd) = mk_rx.recv() {
                            if ev_tx.send(RuntimeEvent::MediaKeyReceived(cmd)).is_err() {
                                break;
                            }
                        }
                    });
                (
                    eager_smtc,
                    eager_ok,
                    Some(mk_tx),
                    rl_platform::windows_os::WindowsKeepAwake::new(),
                    hook,
                    Some(event_tx.clone()),
                )
            };

        #[cfg(target_os = "linux")]
        let (mpris, keep_awake, linux_pip) = if headless {
            (None, rl_platform::linux_os::LinuxKeepAwake::new(), None)
        } else {
            let (mk_tx, mk_rx) = mpsc::channel::<MediaCommand>();
            let mpris = rl_platform::linux_os::LinuxMprisBridge::start(mk_tx).ok();
            let ev_tx = event_tx.clone();
            let _ = thread::Builder::new()
                .name("rl-media-key-fwd".into())
                .spawn(move || {
                    while let Ok(cmd) = mk_rx.recv() {
                        if ev_tx.send(RuntimeEvent::MediaKeyReceived(cmd)).is_err() {
                            break;
                        }
                    }
                });
            let (pip_tx, pip_rx) = mpsc::channel::<rl_platform::PipOverlayEvent>();
            let linux_pip = rl_platform::linux_os::LinuxX11LayeredOverlay::new(pip_tx).ok();
            let pip_ev_tx = event_tx.clone();
            let _ = thread::Builder::new()
                .name("rl-pip-ev-fwd".into())
                .spawn(move || {
                    while let Ok(ev) = pip_rx.recv() {
                        if pip_ev_tx.send(RuntimeEvent::PipOverlay(ev)).is_err() {
                            break;
                        }
                    }
                });
            (
                mpris,
                rl_platform::linux_os::LinuxKeepAwake::new(),
                linux_pip,
            )
        };

        #[cfg(target_os = "macos")]
        let mac_now_playing = if headless {
            None
        } else {
            let (mk_tx, mk_rx) = mpsc::channel::<MediaCommand>();
            let bridge = rl_platform::macos_os::MacNowPlayingBridge::start(mk_tx).ok();
            let ev_tx = event_tx.clone();
            let _ = thread::Builder::new()
                .name("rl-media-key-fwd".into())
                .spawn(move || {
                    while let Ok(cmd) = mk_rx.recv() {
                        if ev_tx.send(RuntimeEvent::MediaKeyReceived(cmd)).is_err() {
                            break;
                        }
                    }
                });
            let menu_ev_tx = event_tx.clone();
            let _ = thread::Builder::new()
                .name("rl-mac-menu".into())
                .spawn(move || {
                    while let Some(action) = rl_platform::macos_os::wait_menu_action() {
                        if menu_ev_tx
                            .send(RuntimeEvent::MacMenuAction(action))
                            .is_err()
                        {
                            break;
                        }
                    }
                });
            bridge
        };

        #[cfg(target_os = "android")]
        if !headless {
            let ev_tx = event_tx.clone();
            let player_ref = Arc::clone(&player);
            let _ = thread::Builder::new()
                .name("rl-android-events".into())
                .spawn(move || {
                    loop {
                        let media_events = rl_platform::android_os::drain_media_events();
                        for mev in media_events {
                            let mapped = match mev {
                                rl_platform::android_os::AndroidMediaEvent::Command(cmd) => {
                                    Some(RuntimeEvent::MediaKeyReceived(cmd))
                                }
                                rl_platform::android_os::AndroidMediaEvent::SeekTo(pos) => {
                                    Some(RuntimeEvent::AndroidSeekTo(pos))
                                }
                                rl_platform::android_os::AndroidMediaEvent::AudioFocus(focus) => {
                                    Some(RuntimeEvent::AndroidAudioFocus(focus))
                                }
                                rl_platform::android_os::AndroidMediaEvent::AudioRouteChanged => {
                                    player_ref.request_stream_reopen();
                                    None
                                }
                                rl_platform::android_os::AndroidMediaEvent::TaskRemoved => {
                                    player_ref.pause();
                                    player_ref.stop();
                                    Some(RuntimeEvent::AndroidTaskRemoved)
                                }
                                rl_platform::android_os::AndroidMediaEvent::BackPressed => {
                                    Some(RuntimeEvent::AndroidBackPressed)
                                }
                                rl_platform::android_os::AndroidMediaEvent::QrScanned(code) => {
                                    Some(RuntimeEvent::QrCodeScanned(code))
                                }
                                rl_platform::android_os::AndroidMediaEvent::PlayCarMediaId(mid) => {
                                    Some(RuntimeEvent::CarPlayMediaId(mid))
                                }
                                rl_platform::android_os::AndroidMediaEvent::PlayCarSearch(q) => {
                                    Some(RuntimeEvent::CarPlaySearch(q))
                                }
                                rl_platform::android_os::AndroidMediaEvent::SkipToQueueIndex(
                                    idx,
                                ) => Some(RuntimeEvent::CarSkipQueueIndex(idx)),
                                rl_platform::android_os::AndroidMediaEvent::CarConnected(conn) => {
                                    Some(RuntimeEvent::CarConnected(conn))
                                }
                            };
                            if let Some(ev) = mapped
                                && ev_tx.send(ev).is_err()
                            {
                                return;
                            }
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                });
        }

        #[cfg(target_os = "ios")]
        if !headless {
            rl_platform::ios_os::init_media_controls();
            let ev_tx = event_tx.clone();
            let player_ref = Arc::clone(&player);
            let _ = thread::Builder::new()
                .name("rl-ios-media-events".into())
                .spawn(move || {
                    loop {
                        let media_events = rl_platform::ios_os::drain_media_events();
                        for mev in media_events {
                            let mapped = match mev {
                                rl_platform::ios_os::IosMediaEvent::Command(cmd) => {
                                    Some(RuntimeEvent::MediaKeyReceived(cmd))
                                }
                                rl_platform::ios_os::IosMediaEvent::SeekTo(pos) => {
                                    player_ref.seek_ms(pos);
                                    Some(RuntimeEvent::AndroidSeekTo(pos))
                                }
                                rl_platform::ios_os::IosMediaEvent::PlayCarMediaId(mid) => {
                                    Some(RuntimeEvent::CarPlayMediaId(mid))
                                }
                                rl_platform::ios_os::IosMediaEvent::SkipToQueueIndex(idx) => {
                                    Some(RuntimeEvent::CarSkipQueueIndex(idx))
                                }
                                rl_platform::ios_os::IosMediaEvent::CarConnected(conn) => {
                                    Some(RuntimeEvent::CarConnected(conn))
                                }
                            };
                            if let Some(ev) = mapped
                                && ev_tx.send(ev).is_err()
                            {
                                return;
                            }
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                });
        }

        let artwork_queue = Arc::new(ArtworkQueue::new());
        let artwork_cache = Arc::new(OfflineArtworkCache::new(&paths.data_dir));
        let artwork_agent = Arc::new(http_artwork_agent());
        for idx in 0..2 {
            let queue = Arc::clone(&artwork_queue);
            let cache = Arc::clone(&artwork_cache);
            let agent = Arc::clone(&artwork_agent);
            let ev_tx = event_tx.clone();
            let _ = thread::Builder::new()
                .name(format!("rl-artwork-{idx}"))
                .spawn(move || {
                    while let Some(job) = queue.pop() {
                        if let Some((rgba, width, height, palette, accent_argb)) =
                            fetch_and_decode_artwork(&job.url, job.high_res, &agent, &cache)
                        {
                            let _ = ev_tx.send(RuntimeEvent::ArtworkLoaded {
                                url: job.url,
                                rgba,
                                width,
                                height,
                                high_res: job.high_res,
                                palette,
                                accent_argb,
                            });
                        } else {
                            let _ = ev_tx.send(RuntimeEvent::ArtworkFailed { url: job.url });
                        }
                    }
                });
        }

        let lt_tx = event_tx.clone();
        let listen_together = ListenTogetherClient::start(Arc::new(move |snap| {
            let _ = lt_tx.send(RuntimeEvent::ListenTogetherUpdated(Box::new(snap)));
        }));
        let (cast_ev_tx, cast_ev_rx) = mpsc::channel::<CastEvent>();
        let cast_engine = Arc::new(CastEngine::new(cast_ev_tx));
        {
            let ev_tx = event_tx.clone();
            let _ = thread::Builder::new()
                .name("rl-cast-fwd".into())
                .spawn(move || {
                    while let Ok(ev) = cast_ev_rx.recv() {
                        let mapped = match ev {
                            CastEvent::DevicesChanged(devs) => {
                                RuntimeEvent::CastDevicesUpdated(devs)
                            }
                            CastEvent::SessionUpdated(st) => RuntimeEvent::CastSessionUpdated(st),
                            CastEvent::TrackFinished {
                                device_id,
                                track_id,
                            } => RuntimeEvent::CastTrackFinished {
                                device_id,
                                track_id,
                            },
                            CastEvent::StatusToast(msg) => RuntimeEvent::CastError(msg),
                            CastEvent::Error(err) => RuntimeEvent::CastError(err),
                        };
                        if ev_tx.send(mapped).is_err() {
                            break;
                        }
                    }
                });
        }
        let login_cancel = Arc::new(AtomicBool::new(false));
        let discord_oauth_cancel = Arc::new(AtomicBool::new(false));
        #[cfg(any(target_os = "android", target_os = "ios"))]
        let discord_gateway = if headless {
            None
        } else {
            let gw_ev_tx = event_tx.clone();
            Some(DiscordGatewayHandle::spawn(move |ev| match ev {
                DiscordGatewayEvent::Status {
                    status,
                    user,
                    error,
                } => {
                    let _ = gw_ev_tx.send(RuntimeEvent::DiscordStatusUpdated {
                        status,
                        user,
                        error,
                    });
                }
                DiscordGatewayEvent::TokensUpdated(tokens) => {
                    let _ = gw_ev_tx.send(RuntimeEvent::DiscordOAuthTokensUpdated {
                        access_token: Some(tokens.access_token),
                        refresh_token: Some(tokens.refresh_token),
                        expires_at_sec: tokens.expires_at_sec,
                    });
                }
                DiscordGatewayEvent::LoggedOut => {
                    let _ = gw_ev_tx.send(RuntimeEvent::DiscordOAuthTokensUpdated {
                        access_token: None,
                        refresh_token: None,
                        expires_at_sec: 0,
                    });
                }
            }))
        };
        let pairing_cancel = Arc::new(AtomicBool::new(false));
        let update_cancel = Arc::new(AtomicBool::new(false));
        let recognition_cancel = Arc::new(AtomicBool::new(false));
        let updates_dir = paths.cache_dir.join("updates");
        let last_install_problem = {
            let result_file = updates_dir.join("last-install.txt");
            let parsed = fs::read_to_string(&result_file)
                .ok()
                .and_then(|txt| format_install_problem(&txt, APP_VERSION));
            if result_file.is_file() {
                let _ = fs::remove_file(&result_file);
            }
            if let Ok(entries) = fs::read_dir(&updates_dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !path.is_file() {
                        continue;
                    }
                    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if name.ends_with(".part") {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if let Some(ver) = version_of_file_with_dmg(name)
                        && compare_versions(&ver, APP_VERSION) <= 0
                    {
                        let _ = fs::remove_file(&path);
                        let _ = fs::remove_file(updates_dir.join(format!("{name}.sha256")));
                    }
                }
            }
            parsed
        };

        let play_generation = Arc::new(AtomicU64::new(0));
        let story_player = Arc::new(Mutex::new(None));
        let story_play_generation = Arc::new(AtomicU64::new(0));
        let mv_server = Arc::new(Mutex::new(None));
        let mv_stream = Arc::new(Mutex::new(None));
        let mv_decoder = Arc::new(Mutex::new(None));
        let ctx = WorkerContext {
            paths: paths.clone(),
            ytm: Arc::clone(&ytm),
            resolver: Arc::clone(&resolver),
            audio_cache: Arc::clone(&audio_cache),
            artwork_queue,
            player: Arc::clone(&player),
            lan_connect: Arc::clone(&lan_connect),
            cast_engine: Arc::clone(&cast_engine),
            connect_playback: Arc::clone(&connect_playback),
            listen_together: listen_together.clone(),
            login_cancel: Arc::clone(&login_cancel),
            discord_oauth_cancel,
            pairing_cancel: Arc::clone(&pairing_cancel),
            update_cancel: Arc::clone(&update_cancel),
            recognition_cancel: Arc::clone(&recognition_cancel),
            browsers: browsers.clone(),
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            discord_client: Arc::new(Mutex::new(None)),
            #[cfg(any(target_os = "android", target_os = "ios"))]
            discord_gateway,
            mv_server: Arc::clone(&mv_server),
            mv_stream: Arc::clone(&mv_stream),
            play_generation: Arc::clone(&play_generation),
            story_player: Arc::clone(&story_player),
            story_play_generation: Arc::clone(&story_play_generation),
            headless,
            event_tx,
        };
        spawn_worker_dispatcher(cmd_rx, ctx);

        Self {
            headless,
            paths,
            platform,
            browsers,
            mic_devices,
            player,
            audio_cache,
            ytm,
            resolver,
            lan_connect,
            cast_engine,
            connect_playback,
            listen_together,
            last_install_problem,
            login_cancel,
            pairing_cancel,
            update_cancel,
            recognition_cancel,
            animated_decoder: Arc::new(Mutex::new(None)),
            mv_server,
            mv_stream,
            mv_decoder,
            play_generation,
            story_player,
            story_play_generation,
            event_rx,
            cmd_tx,
            #[cfg(target_os = "windows")]
            smtc: Mutex::new(smtc_init),
            #[cfg(target_os = "windows")]
            smtc_attempted: AtomicBool::new(smtc_attempted_init),
            #[cfg(target_os = "windows")]
            smtc_mk_tx,
            #[cfg(target_os = "windows")]
            keep_awake,
            #[cfg(target_os = "windows")]
            _media_hook: media_hook,
            #[cfg(target_os = "windows")]
            win_pip: Mutex::new(None),
            #[cfg(target_os = "windows")]
            win_pip_attempted: AtomicBool::new(false),
            #[cfg(target_os = "windows")]
            win_pip_event_tx,
            #[cfg(target_os = "linux")]
            mpris,
            #[cfg(target_os = "linux")]
            keep_awake,
            #[cfg(target_os = "linux")]
            linux_pip,
            #[cfg(target_os = "macos")]
            mac_now_playing,
        }
    }

    pub fn load_preferences(&self) -> PreferencesStore {
        let prefs_path = self.paths.data_dir.join("preferences.json");
        let mut store = PreferencesStore::load(prefs_path);
        if !self.headless {
            let _ = migrate_legacy_java_prefs(&self.paths.install_id, &mut store);
        }
        if let Some(sess) = store.google_session() {
            self.ytm.set_session(Some(YtmGoogleSession {
                cookie: sess.cookie,
                visitor_data: sess.visitor_data,
                data_sync_id: sess.data_sync_id,
            }));
            self.ytm.set_use_page_id(store.google_use_page_id());
        }
        let region = store.get_string("contentRegion", "US");
        self.ytm.set_content_region(&region);
        store
    }

    pub fn bump_play_generation(&self) -> u64 {
        self.play_generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn bump_story_play_generation(&self) -> u64 {
        self.story_play_generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn stop_story_preview(&self) {
        self.bump_story_play_generation();
        let taken = self.story_player.lock().ok().and_then(|mut g| g.take());
        if let Some(sp) = taken {
            sp.stop();
        }
    }

    pub fn pause_story_preview(&self) {
        if let Ok(guard) = self.story_player.lock()
            && let Some(ref sp) = *guard
        {
            sp.pause();
        }
    }

    pub fn resume_story_preview(&self) {
        if let Ok(guard) = self.story_player.lock()
            && let Some(ref sp) = *guard
        {
            sp.play();
        }
    }

    pub fn set_story_preview_volume(&self, volume: f32) {
        if let Ok(guard) = self.story_player.lock()
            && let Some(ref sp) = *guard
        {
            sp.set_volume(volume);
        }
    }

    pub fn story_player_is_playing(&self) -> bool {
        self.story_player
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|sp| sp.snapshot().is_playing))
            .unwrap_or(false)
    }

    pub fn current_play_generation(&self) -> u64 {
        self.play_generation.load(Ordering::Acquire)
    }

    pub fn send(&self, cmd: RuntimeCmd) {
        match &cmd {
            RuntimeCmd::CancelBrowserLogin => {
                self.login_cancel.store(true, Ordering::Release);
                #[cfg(target_os = "macos")]
                rl_platform::macos_os::cancel_google_login();
            }
            RuntimeCmd::CancelPairingLogin => {
                self.pairing_cancel.store(true, Ordering::Release);
            }
            RuntimeCmd::CancelUpdateDownload => {
                self.update_cancel.store(true, Ordering::Release);
            }
            RuntimeCmd::RecognizeMic { .. } => {
                self.recognition_cancel.store(false, Ordering::Release);
            }
            RuntimeCmd::CancelRecognition => {
                self.recognition_cancel.store(true, Ordering::Release);
            }
            _ => {}
        }
        let _ = self.cmd_tx.send(cmd);
    }

    #[cfg(target_os = "windows")]
    fn ensure_win_pip_started(&self) {
        if let Some(ref pip_ev_tx) = self.win_pip_event_tx
            && !self.win_pip_attempted.swap(true, Ordering::AcqRel)
        {
            let (pip_tx, pip_rx) = mpsc::channel::<rl_platform::PipOverlayEvent>();
            let pip = rl_platform::windows_os::WindowsLayeredOverlay::new(pip_tx).ok();
            if pip.is_some() {
                let fwd_tx = pip_ev_tx.clone();
                let _ = thread::Builder::new()
                    .name("rl-pip-ev-fwd".into())
                    .spawn(move || {
                        while let Ok(ev) = pip_rx.recv() {
                            if fwd_tx.send(RuntimeEvent::PipOverlay(ev)).is_err() {
                                break;
                            }
                        }
                    });
            }
            if let Ok(mut guard) = self.win_pip.lock() {
                *guard = pip;
            }
        }
    }

    pub fn attach_windows_taskbar_controls(
        &self,
        hwnd_raw: isize,
        has_track: bool,
        is_playing: bool,
    ) {
        #[cfg(target_os = "windows")]
        if !self.headless
            && let Some(ref mk_tx) = self.smtc_mk_tx
        {
            rl_platform::windows_os::attach_taskbar_playback_controls(
                hwnd_raw,
                mk_tx.clone(),
                has_track,
                is_playing,
            );
        }
        #[cfg(not(target_os = "windows"))]
        let _ = (hwnd_raw, has_track, is_playing);
    }

    pub fn publish_os_now_playing(&self, track: Option<&Track>, is_playing: bool) {
        #[cfg(target_os = "windows")]
        {
            self.keep_awake.set_playing(is_playing);
            rl_platform::windows_os::update_taskbar_playback_controls(track.is_some(), is_playing);
            if (is_playing || track.is_some())
                && let Some(ref mk_tx) = self.smtc_mk_tx
                && !self.smtc_attempted.swap(true, Ordering::AcqRel)
            {
                let bridge = rl_platform::windows_os::WindowsSmtcBridge::start(mk_tx.clone()).ok();
                if let Ok(mut guard) = self.smtc.lock() {
                    *guard = bridge;
                }
            }
            if let Ok(guard) = self.smtc.lock()
                && let Some(ref bridge) = *guard
            {
                let meta = track.map(|t| rl_platform::MediaMetadata {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    artist: t.artist.clone(),
                    album: t.album.clone(),
                    duration_ms: t.duration_ms.max(0),
                    artwork_url: t.artwork_url.clone(),
                });
                let state = rl_platform::windows_os::WindowsSmtcState::from_playback(
                    meta.as_ref(),
                    is_playing,
                );
                let _ = bridge.publish(&state);
            }
        }
        #[cfg(target_os = "linux")]
        {
            self.keep_awake.set_playing(is_playing);
            if let Some(ref bridge) = self.mpris {
                let meta = track.map(|t| rl_platform::MediaMetadata {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    artist: t.artist.clone(),
                    album: t.album.clone(),
                    duration_ms: t.duration_ms.max(0),
                    artwork_url: t.artwork_url.clone(),
                });
                let duration_ms = meta.as_ref().map_or(0, |m| m.duration_ms);
                bridge.publish(meta.as_ref(), is_playing, duration_ms);
            }
        }
        #[cfg(target_os = "android")]
        {
            let snap = self.player.snapshot();
            let meta = track.map(|t| rl_platform::MediaMetadata {
                id: t.id.clone(),
                title: t.title.clone(),
                artist: t.artist.clone(),
                album: t.album.clone(),
                duration_ms: t.duration_ms.max(0),
                artwork_url: t.artwork_url.clone(),
            });
            let artwork_bytes = track.and_then(|t| {
                let art_cache = OfflineArtworkCache::new(&self.paths.data_dir);
                let offline_path = art_cache.file(&t.id);
                if let Ok(data) = fs::read(&offline_path)
                    && !data.is_empty()
                    && data.len() <= 2 * 1024 * 1024
                {
                    return Some(data);
                }
                if let Some(ref url) = t.artwork_url {
                    let hi = high_res_artwork_url(url);
                    for cand in [hi.as_str(), url.as_str()] {
                        let trimmed = rl_store::prefs::sanitize_migrated_url(cand);
                        if rl_jvm::is_blank(&trimmed) {
                            continue;
                        }
                        let cache_key =
                            format!("{:x}", rl_jvm::java_string_hash_code(&trimmed) as u32);
                        if let Ok(data) = fs::read(art_cache.file(&cache_key))
                            && !data.is_empty()
                            && data.len() <= 2 * 1024 * 1024
                        {
                            return Some(data);
                        }
                    }
                }
                None
            });
            rl_platform::android_os::publish_now_playing(
                meta.as_ref(),
                is_playing,
                snap.position_ms,
                snap.tempo,
                artwork_bytes.as_deref(),
            );
        }
        #[cfg(target_os = "ios")]
        {
            let snap = self.player.snapshot();
            let meta = track.map(|t| rl_platform::MediaMetadata {
                id: t.id.clone(),
                title: t.title.clone(),
                artist: t.artist.clone(),
                album: t.album.clone(),
                duration_ms: t.duration_ms.max(0),
                artwork_url: t.artwork_url.clone(),
            });
            let artwork_bytes = track.and_then(|t| {
                let art_cache = OfflineArtworkCache::new(&self.paths.data_dir);
                let offline_path = art_cache.file(&t.id);
                if let Ok(data) = fs::read(&offline_path)
                    && !data.is_empty()
                    && data.len() <= 2 * 1024 * 1024
                {
                    return Some(data);
                }
                if let Some(ref url) = t.artwork_url {
                    let hi = high_res_artwork_url(url);
                    for cand in [hi.as_str(), url.as_str()] {
                        let trimmed = rl_store::prefs::sanitize_migrated_url(cand);
                        if rl_jvm::is_blank(&trimmed) {
                            continue;
                        }
                        let cache_key =
                            format!("{:x}", rl_jvm::java_string_hash_code(&trimmed) as u32);
                        if let Ok(data) = fs::read(art_cache.file(&cache_key))
                            && !data.is_empty()
                            && data.len() <= 2 * 1024 * 1024
                        {
                            return Some(data);
                        }
                    }
                }
                None
            });
            rl_platform::ios_os::publish_now_playing(
                meta.as_ref(),
                is_playing,
                snap.position_ms,
                snap.tempo,
                artwork_bytes.as_deref(),
            );
        }
        #[cfg(target_os = "macos")]
        {
            if let Some(ref bridge) = self.mac_now_playing {
                let snap = self.player.snapshot();
                let meta = track.map(|t| rl_platform::MediaMetadata {
                    id: t.id.clone(),
                    title: t.title.clone(),
                    artist: t.artist.clone(),
                    album: t.album.clone(),
                    duration_ms: t.duration_ms.max(0),
                    artwork_url: t.artwork_url.clone(),
                });
                bridge.publish(meta.as_ref(), is_playing, snap.position_ms);
            }
        }
        #[cfg(not(any(
            target_os = "windows",
            target_os = "linux",
            target_os = "macos",
            target_os = "android",
            target_os = "ios"
        )))]
        let _ = (track, is_playing);
    }

    pub fn has_win_pip(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.win_pip_event_tx.is_some()
        }
        #[cfg(target_os = "linux")]
        {
            self.linux_pip.is_some()
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            false
        }
    }

    pub fn win_pip_scale(&self) -> f32 {
        #[cfg(target_os = "windows")]
        {
            self.win_pip
                .lock()
                .ok()
                .and_then(|g| g.as_ref().map(|w| w.scale_factor()))
                .unwrap_or(1.0)
        }
        #[cfg(target_os = "linux")]
        {
            self.linux_pip
                .as_ref()
                .map(|w| w.scale_factor())
                .unwrap_or(1.0)
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        {
            1.0
        }
    }

    pub fn show_win_pip(&self, x_dip: Option<i32>, y_dip: Option<i32>, w_dip: f32, h_dip: f32) {
        #[cfg(target_os = "windows")]
        {
            self.ensure_win_pip_started();
            if let Ok(guard) = self.win_pip.lock()
                && let Some(ref pip) = *guard
            {
                pip.show(x_dip, y_dip, w_dip, h_dip);
            }
        }
        #[cfg(target_os = "linux")]
        if let Some(ref pip) = self.linux_pip {
            pip.show(x_dip, y_dip, w_dip, h_dip);
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        let _ = (x_dip, y_dip, w_dip, h_dip);
    }

    pub fn hide_win_pip(&self) {
        #[cfg(target_os = "windows")]
        if let Ok(guard) = self.win_pip.lock()
            && let Some(ref pip) = *guard
        {
            pip.hide();
        }
        #[cfg(target_os = "linux")]
        if let Some(ref pip) = self.linux_pip {
            pip.hide();
        }
    }

    pub fn present_win_pip(&self, w_px: u32, h_px: u32, premul_rgba: Vec<u8>) {
        #[cfg(target_os = "windows")]
        if let Ok(guard) = self.win_pip.lock()
            && let Some(ref pip) = *guard
        {
            pip.present(w_px, h_px, premul_rgba);
        }
        #[cfg(target_os = "linux")]
        if let Some(ref pip) = self.linux_pip {
            pip.present(w_px, h_px, premul_rgba);
        }
        #[cfg(not(any(target_os = "windows", target_os = "linux")))]
        let _ = (w_px, h_px, premul_rgba);
    }

    pub fn drain_events(&self) -> Vec<RuntimeEvent> {
        let mut out = Vec::new();
        while let Ok(ev) = self.event_rx.try_recv() {
            out.push(ev);
        }
        out
    }

    pub fn playback_snapshot(&self) -> PlaybackSnapshot {
        self.player.snapshot()
    }

    pub fn has_active_animated_decoder_for(&self, track_id: &str) -> bool {
        self.animated_decoder
            .lock()
            .ok()
            .and_then(|guard| {
                guard
                    .as_ref()
                    .map(|cur| cur.track_id == track_id && !cur.decoder.is_eof())
            })
            .unwrap_or(false)
    }

    pub fn start_animated_decoder(&self, track_id: &str, stream_url: &str) {
        if let Ok(mut guard) = self.animated_decoder.lock() {
            if let Some(cur) = guard.as_ref()
                && cur.track_id == track_id
                && !cur.decoder.is_eof()
            {
                return;
            }
            *guard = None;
            let cfg = Self::animated_decoder_config();
            if let Ok(dec) = VideoDecoderBackend::start_animated(stream_url, cfg) {
                *guard = Some(ActiveAnimatedDecoder {
                    track_id: track_id.to_string(),
                    stream_url: stream_url.to_string(),
                    decoder: dec,
                    started_at: None,
                    restart_count: 0,
                    last_restart_at: None,
                });
            }
        }
    }

    fn animated_decoder_config() -> VideoDecoderConfig {
        if cfg!(target_os = "android") {
            VideoDecoderConfig {
                max_width: 480,
                max_height: 480,
                target_fps: 24,
                loop_playback: true,
                max_memory_bytes: 2_400_000,
                max_frames: 2,
                user_agent: Some(app_user_agent().to_string()),
            }
        } else if cfg!(target_os = "linux") {
            VideoDecoderConfig {
                max_width: 640,
                max_height: 640,
                target_fps: 24,
                loop_playback: true,
                max_memory_bytes: 3_600_000,
                max_frames: 2,
                user_agent: Some(app_user_agent().to_string()),
            }
        } else {
            VideoDecoderConfig {
                max_width: 640,
                max_height: 640,
                target_fps: 30,
                loop_playback: true,
                max_memory_bytes: 3_600_000,
                max_frames: 2,
                user_agent: Some(app_user_agent().to_string()),
            }
        }
    }

    pub fn clear_animated_artwork_misses(&self) {
        clear_animated_artwork_negative_cache();
    }

    pub fn stop_animated_decoder(&self) {
        if let Ok(mut guard) = self.animated_decoder.lock() {
            *guard = None;
        }
    }

    pub fn poll_animated_frame(&self) -> Option<(String, u32, u32, Vec<u8>)> {
        let mut guard = self.animated_decoder.lock().ok()?;
        let active = guard.as_mut()?;
        if active.decoder.peek_pts_ms().is_none() && active.decoder.is_eof() {
            let can_restart = active.restart_count < 6
                && active
                    .last_restart_at
                    .is_none_or(|t| t.elapsed() >= Duration::from_millis(500));
            if can_restart {
                let cfg = Self::animated_decoder_config();
                if let Ok(new_dec) = VideoDecoderBackend::start_animated(&active.stream_url, cfg) {
                    active.decoder = new_dec;
                    active.started_at = None;
                    active.restart_count = active.restart_count.saturating_add(1);
                    active.last_restart_at = Some(Instant::now());
                }
            }
            return None;
        }
        let mut next_pts = active.decoder.peek_pts_ms()?.max(0);
        let now = Instant::now();
        let started = match active.started_at {
            Some(s) => s,
            None => {
                let s = now - Duration::from_millis(next_pts as u64);
                active.started_at = Some(s);
                s
            }
        };
        let elapsed_ms = now.duration_since(started).as_millis() as i64;
        if elapsed_ms + 4 < next_pts {
            return None;
        }
        // If UI paused/minimized and clock jumped ahead, rebase wall-clock instead of fast-forwarding.
        if elapsed_ms - next_pts > 180 {
            active.started_at = Some(now - Duration::from_millis(next_pts as u64));
        } else if elapsed_ms - next_pts > 40 {
            // Drop at most 1 stale buffered frame when a newer frame is already decoded and ready.
            if active.decoder.buffered_frames() > 1
                && let Some(stale) = active.decoder.pop_frame()
            {
                active.decoder.recycle_buffer(stale.rgba);
                if let Some(newer_pts) = active.decoder.peek_pts_ms() {
                    next_pts = newer_pts.max(0);
                    if elapsed_ms + 4 < next_pts {
                        return None;
                    }
                }
            }
        }
        let frame = active.decoder.pop_frame()?;
        Some((
            active.track_id.clone(),
            frame.width,
            frame.height,
            frame.rgba,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_mv_decoder_for_position(
        &self,
        track_id: &str,
        fallback_url: &str,
        user_agent: Option<&str>,
        dimensions: (u32, u32),
        target_ms: i64,
        tempo: f32,
        startup_lead_ms: i64,
        restart_count: u32,
        last_restart_at: Option<Instant>,
        use_next_boundary: bool,
    ) -> Option<ActiveMvDecoder> {
        let (max_w, max_h) = if cfg!(target_os = "android") {
            if dimensions.1 >= 720 {
                (854, 480)
            } else {
                (640, 360)
            }
        } else if dimensions.1 >= 1080 {
            (1920, 1080)
        } else {
            (1280, 720)
        };
        let (out_w, out_h) = rl_media::video::fit_video_dimensions(
            dimensions.0.max(64),
            dimensions.1.max(64),
            max_w,
            max_h,
        );
        let frame_bytes = (out_w as usize)
            .saturating_mul(out_h as usize)
            .saturating_mul(4);
        let cfg = VideoDecoderConfig {
            max_width: out_w,
            max_height: out_h,
            target_fps: 24,
            loop_playback: false,
            max_memory_bytes: (3 * frame_bytes).max(12 * 1024 * 1024),
            max_frames: 3,
            user_agent: user_agent.map(ToString::to_string),
        };
        let stream_opt = self.mv_stream.lock().ok().and_then(|g| {
            g.as_ref()
                .filter(|(tid, _, _)| tid == track_id)
                .map(|(_, s, _)| Arc::clone(s))
        });
        let (dec, stream_duration_ms, waiting_for_audio, initial_frag_idx) = if let Some(stream) =
            stream_opt
            && let Ok(srv_guard) = self.mv_server.lock()
            && let Some(ref srv) = *srv_guard
        {
            let cur_idx = stream.fragment_index_for(target_ms.max(0));
            let frag_idx = if use_next_boundary && target_ms > 0 && !stream.fragments.is_empty() {
                let next_idx = (cur_idx + 1).min(stream.fragments.len() - 1);
                let _ = startup_lead_ms;
                let _ = tempo;
                next_idx
            } else {
                cur_idx
            };
            srv.prefetch_range(Arc::clone(&stream), frag_idx, 4);
            let frag_base_ms = stream
                .fragments
                .get(frag_idx)
                .map_or(0, |f| f.start_ms.max(0));
            let target_start = if use_next_boundary && frag_base_ms > target_ms {
                frag_base_ms
            } else {
                target_ms.max(frag_base_ms)
            };
            let local_url = if cfg!(any(target_os = "android", target_os = "ios")) {
                srv.url_for(Arc::clone(&stream), frag_idx)
            } else {
                srv.stream_url_for(Arc::clone(&stream), frag_idx)
            };
            let remote_url = if fallback_url.starts_with("http") && fallback_url != local_url {
                fallback_url
            } else {
                stream.remote_url.as_str()
            };
            if let Ok(dec) = VideoDecoderBackend::start_mv(
                &local_url,
                frag_base_ms,
                target_start,
                false,
                cfg.clone(),
            ) {
                (
                    dec,
                    stream.total_duration_ms(),
                    frag_base_ms > target_ms + 120,
                    Some(frag_idx),
                )
            } else {
                let dec = VideoDecoderBackend::start_mv(
                    remote_url,
                    target_ms.max(0),
                    target_ms.max(0),
                    true,
                    cfg,
                )
                .ok()?;
                (dec, 0, false, None)
            }
        } else {
            let dec = VideoDecoderBackend::start_mv(
                fallback_url,
                target_ms.max(0),
                target_ms.max(0),
                true,
                cfg,
            )
            .ok()?;
            (dec, 0, false, None)
        };
        let now = Instant::now();
        Some(ActiveMvDecoder {
            track_id: track_id.to_string(),
            fallback_url: fallback_url.to_string(),
            user_agent: user_agent.map(ToString::to_string),
            dimensions: (out_w, out_h),
            decoder: dec,
            last_emit: now - Duration::from_millis(42),
            last_frame_at: now,
            start_requested_at: now,
            last_restart_at,
            startup_lead_ms: startup_lead_ms.clamp(200, 2_500),
            start_target_ms: target_ms.max(0),
            restart_count,
            waiting_for_audio,
            first_frame_sent: false,
            first_frame_measured: false,
            was_playing: true,
            awaiting_while_playing: Duration::ZERO,
            awaiting_tick_at: now,
            re_resolve_requested: false,
            re_resolve_requested_at: None,
            stream_duration_ms,
            last_prefetched_frag: initial_frag_idx,
        })
    }

    pub fn start_mv_decoder(
        &self,
        track_id: &str,
        stream_url: &str,
        user_agent: Option<&str>,
        dimensions: (u32, u32),
        start_ms: i64,
    ) {
        if let Ok(mut guard) = self.mv_decoder.lock() {
            *guard = None;
        }
        let active = self.spawn_mv_decoder_for_position(
            track_id, stream_url, user_agent, dimensions, start_ms, 1.0, 700, 0, None, false,
        );
        if let Ok(mut guard) = self.mv_decoder.lock() {
            *guard = active;
        }
    }

    pub fn stop_mv_decoder(&self) {
        if let Ok(mut guard) = self.mv_decoder.lock() {
            *guard = None;
        }
    }

    pub fn has_active_mv_decoder_for(&self, track_id: &str) -> bool {
        self.mv_decoder.lock().is_ok_and(|g| {
            g.as_ref()
                .is_some_and(|act| act.track_id == track_id && !act.decoder.is_eof())
        })
    }

    pub fn set_mv_paused(&self, paused: bool) {
        if let Ok(guard) = self.mv_decoder.lock()
            && let Some(active) = guard.as_ref()
        {
            active.decoder.set_paused(paused);
        }
    }

    fn should_use_next_fragment_boundary(&self, track_id: &str, audio_pos_ms: i64) -> bool {
        let Ok(guard) = self.mv_stream.lock() else {
            return false;
        };
        let Some((tid, stream, _)) = guard.as_ref() else {
            return false;
        };
        if tid != track_id || stream.fragments.is_empty() {
            return false;
        }
        let idx = stream.fragment_index_for(audio_pos_ms.max(0));
        let frag_start = stream.fragments[idx].start_ms;
        let frag_end = stream
            .fragments
            .get(idx + 1)
            .map_or(stream.total_duration_ms(), |next| next.start_ms);
        let remaining_ms = frag_end - audio_pos_ms;
        frag_end > frag_start && remaining_ms > 0 && remaining_ms <= 1_500
    }

    pub fn poll_mv_frame(
        &self,
        audio_pos_ms: i64,
        duration_ms: i64,
        is_playing: bool,
        tempo: f32,
    ) -> MvPollOutcome {
        let Ok(mut guard) = self.mv_decoder.lock() else {
            return MvPollOutcome::None;
        };
        let Some(active) = guard.as_mut() else {
            return MvPollOutcome::None;
        };
        active.decoder.set_paused(!is_playing);
        let now = Instant::now();
        if !active.was_playing && is_playing {
            active.last_frame_at = now;
        }
        let elapsed_since_tick = now
            .saturating_duration_since(active.awaiting_tick_at)
            .min(Duration::from_millis(250));
        active.awaiting_tick_at = now;
        if is_playing && !active.first_frame_sent {
            active.awaiting_while_playing += elapsed_since_tick;
        }
        active.was_playing = is_playing;
        if active.re_resolve_requested
            && active
                .re_resolve_requested_at
                .is_some_and(|t| t.elapsed() >= Duration::from_secs(10))
        {
            active.re_resolve_requested = false;
            active.re_resolve_requested_at = None;
        }
        let effective_dur = if active.stream_duration_ms > 0 {
            active.stream_duration_ms
        } else {
            duration_ms
        };
        if effective_dur > 0 && audio_pos_ms >= effective_dur.saturating_sub(150) {
            return MvPollOutcome::None;
        }

        let restart_ready = |act: &ActiveMvDecoder| -> bool {
            let settle_ok = act
                .last_restart_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(600));
            if !settle_ok {
                return false;
            }
            if act
                .last_restart_at
                .is_none_or(|t| t.elapsed() > Duration::from_secs(8))
                || act.restart_count < 4
            {
                return true;
            }
            let backoff_ms = (2_000_u64 << (act.restart_count - 4).min(3)).min(10_000);
            act.last_restart_at
                .is_none_or(|t| t.elapsed() >= Duration::from_millis(backoff_ms))
        };

        let do_restart = |guard: &mut Option<ActiveMvDecoder>, target: i64, next_boundary: bool| {
            let Some(act) = guard.as_ref() else {
                return;
            };
            let tid_c = act.track_id.clone();
            let url_c = act.fallback_url.clone();
            let ua_c = act.user_agent.clone();
            let dims_c = act.dimensions;
            let lead_c = act.startup_lead_ms;
            let count_c = if act
                .last_restart_at
                .is_none_or(|t| t.elapsed() > Duration::from_secs(8))
            {
                1
            } else {
                act.restart_count.saturating_add(1)
            };
            *guard = None;
            if let Some(next_active) = self.spawn_mv_decoder_for_position(
                &tid_c,
                &url_c,
                ua_c.as_deref(),
                dims_c,
                target,
                tempo,
                lead_c,
                count_c,
                Some(Instant::now()),
                next_boundary,
            ) {
                *guard = Some(next_active);
            }
        };

        if !active.first_frame_sent {
            if let Some(peek_pts) = active.decoder.peek_pts_ms() {
                if !active.first_frame_measured {
                    active.first_frame_measured = true;
                    let measured =
                        (active.start_requested_at.elapsed().as_millis() as i64).clamp(200, 2_500);
                    active.startup_lead_ms =
                        ((active.startup_lead_ms + measured) / 2).clamp(200, 2_500);
                }
                if active.waiting_for_audio && is_playing {
                    let backward_seek = audio_pos_ms + 1_500 < active.start_target_ms;
                    if peek_pts - audio_pos_ms > 2_500 || backward_seek {
                        if restart_ready(active) {
                            do_restart(&mut guard, audio_pos_ms, false);
                        }
                        return MvPollOutcome::None;
                    }
                    if audio_pos_ms + 40 < peek_pts {
                        active.last_frame_at = Instant::now();
                        return MvPollOutcome::None;
                    }
                }
                if let Some(popped) = active.decoder.pop_frame() {
                    active.waiting_for_audio = false;
                    active.first_frame_sent = true;
                    active.last_emit = Instant::now();
                    active.last_frame_at = Instant::now();
                    return MvPollOutcome::Frame {
                        track_id: active.track_id.clone(),
                        width: popped.width,
                        height: popped.height,
                        rgba: popped.rgba,
                    };
                }
            } else {
                if (active.decoder.is_eof()
                    || active.awaiting_while_playing >= Duration::from_millis(8_000))
                    && !active.re_resolve_requested
                {
                    active.re_resolve_requested = true;
                    active.re_resolve_requested_at = Some(Instant::now());
                    return MvPollOutcome::NeedReResolve {
                        track_id: active.track_id.clone(),
                    };
                }
                return MvPollOutcome::None;
            }
        }

        // Continuously keep upcoming 4 fragments warming whenever playback enters a new fragment.
        if let Ok(sg) = self.mv_stream.lock()
            && let Some((tid, stream, _)) = sg.as_ref()
            && tid == &active.track_id
            && !stream.fragments.is_empty()
        {
            let cur_frag = stream.fragment_index_for(audio_pos_ms.max(0));
            if active.last_prefetched_frag != Some(cur_frag)
                && let Ok(srv_guard) = self.mv_server.lock()
                && let Some(ref srv) = *srv_guard
            {
                active.last_prefetched_frag = Some(cur_frag);
                let next_idx = (cur_frag + 1).min(stream.fragments.len() - 1);
                srv.prefetch_range(Arc::clone(stream), next_idx, 4);
            }
        }

        if active.last_emit.elapsed() < Duration::from_millis(14) {
            return MvPollOutcome::None;
        }
        let Some(next_pts) = active.decoder.peek_pts_ms() else {
            let need_recover = active.decoder.is_eof()
                || (is_playing && active.last_frame_at.elapsed() >= Duration::from_millis(4_500));
            if need_recover && (effective_dur == 0 || audio_pos_ms + 500 < effective_dur) {
                if active.restart_count >= 4
                    && active
                        .last_restart_at
                        .is_some_and(|t| t.elapsed() <= Duration::from_secs(8))
                    && !active.re_resolve_requested
                {
                    active.re_resolve_requested = true;
                    active.re_resolve_requested_at = Some(Instant::now());
                    return MvPollOutcome::NeedReResolve {
                        track_id: active.track_id.clone(),
                    };
                }
                if restart_ready(active) {
                    let next_b =
                        self.should_use_next_fragment_boundary(&active.track_id, audio_pos_ms);
                    do_restart(&mut guard, audio_pos_ms, next_b);
                }
            }
            return MvPollOutcome::None;
        };

        match compute_video_sync_action_paced(audio_pos_ms, next_pts, effective_dur, is_playing) {
            VideoSyncAction::HoldFrame | VideoSyncAction::EndOfStream => {
                active.last_frame_at = Instant::now();
                MvPollOutcome::None
            }
            VideoSyncAction::SeekToFragmentMs(target) => {
                if restart_ready(active) {
                    let next_b = self.should_use_next_fragment_boundary(&active.track_id, target);
                    do_restart(&mut guard, target, next_b);
                }
                MvPollOutcome::None
            }
            VideoSyncAction::AdvanceFrame => {
                let Some(mut popped) = active.decoder.pop_frame() else {
                    return MvPollOutcome::None;
                };
                // Catch up cleanly across buffered frames without restarting FFmpeg.
                let mut skips = 0_u8;
                while skips < 6
                    && let Some(peek) = active.decoder.peek_pts_ms()
                    && peek + 24 < audio_pos_ms
                    && let Some(newer) = active.decoder.pop_frame()
                {
                    active.decoder.recycle_buffer(popped.rgba);
                    popped = newer;
                    skips += 1;
                }
                active.first_frame_sent = true;
                active.last_emit = Instant::now();
                active.last_frame_at = Instant::now();
                MvPollOutcome::Frame {
                    track_id: active.track_id.clone(),
                    width: popped.width,
                    height: popped.height,
                    rgba: popped.rgba,
                }
            }
        }
    }
}

#[derive(Debug, Clone)]
struct ArtworkJob {
    url: String,
    high_res: bool,
}

struct ArtworkQueueState {
    high: VecDeque<ArtworkJob>,
    normal: VecDeque<ArtworkJob>,
    closed: bool,
}

struct ArtworkQueue {
    state: Mutex<ArtworkQueueState>,
    cv: Condvar,
}

impl ArtworkQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(ArtworkQueueState {
                high: VecDeque::new(),
                normal: VecDeque::new(),
                closed: false,
            }),
            cv: Condvar::new(),
        }
    }

    fn push(&self, url: String, high_res: bool, priority: bool) {
        if let Ok(mut guard) = self.state.lock() {
            let mut merged_high_res = high_res;
            guard.normal.retain(|j| {
                if j.url == url {
                    merged_high_res |= j.high_res;
                    false
                } else {
                    true
                }
            });
            guard.high.retain(|j| {
                if j.url == url {
                    merged_high_res |= j.high_res;
                    false
                } else {
                    true
                }
            });
            let job = ArtworkJob {
                url,
                high_res: merged_high_res,
            };
            if priority || merged_high_res {
                if priority && !merged_high_res && guard.high.len() >= 16 {
                    guard.high.push_front(job);
                } else {
                    guard.high.push_back(job);
                }
            } else {
                guard.normal.push_back(job);
            }
            self.cv.notify_one();
        }
    }

    fn pop(&self) -> Option<ArtworkJob> {
        let Ok(mut guard) = self.state.lock() else {
            return None;
        };
        loop {
            if let Some(job) = guard.high.pop_front() {
                return Some(job);
            }
            if let Some(job) = guard.normal.pop_front() {
                return Some(job);
            }
            if guard.closed {
                return None;
            }
            guard = match self.cv.wait(guard) {
                Ok(g) => g,
                Err(_) => return None,
            };
        }
    }
}

#[derive(Clone)]
struct WorkerContext {
    paths: StoragePaths,
    ytm: Arc<InnerTubeClient>,
    resolver: Arc<StreamResolver>,
    audio_cache: Arc<AudioCache>,
    artwork_queue: Arc<ArtworkQueue>,
    player: Arc<AudioPlayer>,
    lan_connect: Arc<LanConnectEngine>,
    cast_engine: Arc<CastEngine>,
    connect_playback: Arc<Mutex<Option<ConnectPlaybackState>>>,
    listen_together: ListenTogetherClient,
    login_cancel: Arc<AtomicBool>,
    #[cfg_attr(not(any(target_os = "android", target_os = "ios")), allow(dead_code))]
    discord_oauth_cancel: Arc<AtomicBool>,
    pairing_cancel: Arc<AtomicBool>,
    update_cancel: Arc<AtomicBool>,
    recognition_cancel: Arc<AtomicBool>,
    browsers: Vec<DetectedBrowser>,
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    discord_client: Arc<Mutex<Option<DiscordIpcClient>>>,
    #[cfg(any(target_os = "android", target_os = "ios"))]
    discord_gateway: Option<DiscordGatewayHandle>,
    mv_server: Arc<Mutex<Option<MusicVideoStreamServer>>>,
    mv_stream: MvStreamSlot,
    play_generation: Arc<AtomicU64>,
    story_player: Arc<Mutex<Option<Arc<AudioPlayer>>>>,
    story_play_generation: Arc<AtomicU64>,
    headless: bool,
    event_tx: Sender<RuntimeEvent>,
}

fn is_long_running_cmd(cmd: &RuntimeCmd) -> bool {
    matches!(
        cmd,
        RuntimeCmd::ResolveAndPlayStoryPreview { .. }
            | RuntimeCmd::AlignCounterpart { .. }
            | RuntimeCmd::DownloadTrack { .. }
            | RuntimeCmd::LaunchBrowserLogin { .. }
            | RuntimeCmd::ExportBackup { .. }
            | RuntimeCmd::PickAndRestoreBackup { .. }
            | RuntimeCmd::RestoreBackup { .. }
            | RuntimeCmd::DownloadUpdate(..)
            | RuntimeCmd::RecognizeMic { .. }
            | RuntimeCmd::PickAndMergeKmpBackup
            | RuntimeCmd::PickAndImportTakeout
            | RuntimeCmd::ExportPlaylistAction { .. }
            | RuntimeCmd::ExportRecapCardPng { .. }
            | RuntimeCmd::StartPairingLogin { .. }
            | RuntimeCmd::DiscordOAuthStart
            | RuntimeCmd::CastConnect { .. }
            | RuntimeCmd::CastResolveAndPlay { .. }
    )
}

fn spawn_worker_dispatcher(cmd_rx: Receiver<RuntimeCmd>, ctx: WorkerContext) {
    let _ = thread::Builder::new()
        .name("rl-desktop-dispatcher".into())
        .spawn(move || {
            let play_slot: Arc<(Mutex<Option<RuntimeCmd>>, Condvar)> =
                Arc::new((Mutex::new(None), Condvar::new()));
            let play_slot_worker = Arc::clone(&play_slot);
            let play_ctx = ctx.clone();
            let _ = thread::Builder::new()
                .name("rl-play-resolver".into())
                .stack_size(2 * 1024 * 1024)
                .spawn(move || {
                    loop {
                        let cmd = {
                            let (lock, cv) = &*play_slot_worker;
                            let Ok(mut guard) = lock.lock() else {
                                break;
                            };
                            while guard.is_none() {
                                guard = match cv.wait(guard) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                            }
                            guard.take()
                        };
                        if let Some(c) = cmd {
                            handle_cmd(c, play_ctx.clone());
                        }
                    }
                });

            let (pool_tx, pool_rx) = mpsc::channel::<RuntimeCmd>();
            let pool_rx = Arc::new(Mutex::new(pool_rx));
            for idx in 0..6_usize {
                let rx = Arc::clone(&pool_rx);
                let c = ctx.clone();
                let _ = thread::Builder::new()
                    .name(format!("rl-worker-{idx}"))
                    .stack_size(1024 * 1024)
                    .spawn(move || {
                        loop {
                            let next = rx.lock().ok().and_then(|guard| guard.recv().ok());
                            let Some(cmd) = next else {
                                break;
                            };
                            handle_cmd(cmd, c.clone());
                        }
                    });
            }

            while let Ok(cmd) = cmd_rx.recv() {
                if let RuntimeCmd::FetchArtwork {
                    url,
                    high_res,
                    priority,
                } = cmd
                {
                    ctx.artwork_queue.push(url, high_res, priority);
                } else if matches!(cmd, RuntimeCmd::ResolveAndPlay { .. }) {
                    let (lock, cv) = &*play_slot;
                    if let Ok(mut guard) = lock.lock() {
                        *guard = Some(cmd);
                        cv.notify_one();
                    }
                } else if is_long_running_cmd(&cmd) {
                    let c = ctx.clone();
                    let _ = thread::Builder::new()
                        .name("rl-task-worker".into())
                        .stack_size(1024 * 1024)
                        .spawn(move || handle_cmd(cmd, c));
                } else if let Err(mpsc::SendError(cmd)) = pool_tx.send(cmd) {
                    let c = ctx.clone();
                    let _ = thread::Builder::new()
                        .name("rl-fallback-worker".into())
                        .spawn(move || handle_cmd(cmd, c));
                }
            }
        });
}

fn http_agent() -> ureq::Agent {
    static SHARED_AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    SHARED_AGENT
        .get_or_init(|| {
            ureq::Agent::config_builder()
                .ip_family(ureq::config::IpFamily::Ipv4Only)
                .timeout_connect(Some(Duration::from_secs(8)))
                .timeout_recv_body(Some(Duration::from_secs(15)))
                .http_status_as_error(false)
                .build()
                .into()
        })
        .clone()
}

fn http_artwork_agent() -> ureq::Agent {
    static SHARED_ARTWORK_AGENT: OnceLock<ureq::Agent> = OnceLock::new();
    SHARED_ARTWORK_AGENT
        .get_or_init(|| {
            ureq::Agent::config_builder()
                .ip_family(ureq::config::IpFamily::Ipv4Only)
                .timeout_connect(Some(Duration::from_secs(5)))
                .timeout_recv_body(Some(Duration::from_secs(12)))
                .http_status_as_error(false)
                .build()
                .into()
        })
        .clone()
}

fn http_artwork_agent_any() -> ureq::Agent {
    static SHARED_ARTWORK_AGENT_ANY: OnceLock<ureq::Agent> = OnceLock::new();
    SHARED_ARTWORK_AGENT_ANY
        .get_or_init(|| {
            ureq::Agent::config_builder()
                .ip_family(ureq::config::IpFamily::Any)
                .timeout_connect(Some(Duration::from_secs(5)))
                .timeout_recv_body(Some(Duration::from_secs(10)))
                .http_status_as_error(false)
                .build()
                .into()
        })
        .clone()
}

fn handle_cmd(cmd: RuntimeCmd, ctx: WorkerContext) {
    match cmd {
        RuntimeCmd::LoadHome {
            params,
            continuation,
            with_account,
        } => {
            let append = continuation.is_some();
            let mut feed = Err(String::from("YouTube Music home request failed"));
            for attempt in 0_u32..3 {
                let res = match continuation.as_deref() {
                    Some(tok) => ctx.ytm.browse_continuation_with_account(tok, with_account),
                    None => ctx
                        .ytm
                        .browse_home_with_account(params.as_deref(), with_account),
                };
                match res {
                    Ok(f) if !f.shelves.is_empty() || attempt == 2 => {
                        feed = Ok(f);
                        break;
                    }
                    Ok(f) => feed = Ok(f),
                    Err(e) => feed = Err(e),
                }
                thread::sleep(Duration::from_millis(250 * u64::from(attempt + 1)));
            }
            let _ = ctx.event_tx.send(RuntimeEvent::HomeLoaded { append, feed });
        }
        RuntimeCmd::LoadHomeSupplemental {
            account_home,
            local_history,
            local_liked,
        } => {
            let (personalized, supplemental) =
                build_kmp_home_supplemental(&ctx.ytm, account_home, &local_history, &local_liked);
            let _ = ctx.event_tx.send(RuntimeEvent::HomeSupplementalLoaded {
                personalized,
                supplemental,
            });
        }
        RuntimeCmd::ExpandHomeShelves { targets } => {
            let updates = thread::scope(|s| {
                let handles: Vec<_> = targets
                    .into_iter()
                    .map(|(title, browse_id, params)| {
                        let ytm = &ctx.ytm;
                        s.spawn(move || {
                            ytm.expand_home_shelf(&browse_id, params.as_deref(), 60)
                                .map(|items| (title, items))
                        })
                    })
                    .collect();
                handles
                    .into_iter()
                    .filter_map(|h| h.join().ok().flatten())
                    .collect::<Vec<_>>()
            });
            if !updates.is_empty() {
                let _ = ctx
                    .event_tx
                    .send(RuntimeEvent::HomeShelvesExpanded { updates });
            }
        }
        RuntimeCmd::ReportYtmPlayback {
            video_id,
            playlist_id,
            watched_secs,
            duration_secs,
        } => {
            let ytm = Arc::clone(&ctx.ytm);
            let _ = thread::Builder::new()
                .name("rl-ytm-telemetry".into())
                .spawn(move || {
                    let _ = ytm.register_playback(
                        &video_id,
                        playlist_id.as_deref(),
                        watched_secs,
                        duration_secs,
                    );
                });
        }
        RuntimeCmd::Search {
            query,
            filter,
            generation,
        } => {
            let results = execute_search_with_cache(&ctx.ytm, &query, filter.as_deref());
            let _ = ctx.event_tx.send(RuntimeEvent::SearchLoaded {
                query,
                generation,
                results,
            });
        }
        RuntimeCmd::LoadCatalog {
            browse_id,
            kind,
            params,
            cache_key,
        } => {
            let page =
                ctx.ytm
                    .browse_catalog_page_with_params(&browse_id, &kind, params.as_deref());
            let _ = ctx.event_tx.send(RuntimeEvent::CatalogLoaded {
                cache_key,
                browse_id,
                kind,
                page,
            });
        }
        RuntimeCmd::FetchArtistLogo {
            artist_id,
            artist_name,
        } => {
            let rgba = fetch_artist_logo_rgba(&http_agent(), &ctx.paths.data_dir, &artist_name);
            let _ = ctx
                .event_tx
                .send(RuntimeEvent::ArtistLogoLoaded { artist_id, rgba });
        }
        RuntimeCmd::ExpandArtistTopSongs {
            cache_key,
            browse_id,
            params,
        } => {
            let tracks = fetch_artist_top_songs_cached(
                &ctx.ytm,
                &ctx.paths.data_dir,
                &browse_id,
                params.as_deref(),
            );
            if !tracks.is_empty() {
                let _ = ctx
                    .event_tx
                    .send(RuntimeEvent::ArtistTopSongsLoaded { cache_key, tracks });
            }
        }
        RuntimeCmd::ResolveAlbumOfficialAudio { cache_key, tracks } => {
            let replacements = resolve_album_official_audio(&ctx.ytm, &tracks);
            if !replacements.is_empty() {
                let _ = ctx.event_tx.send(RuntimeEvent::AlbumOfficialAudioResolved {
                    cache_key,
                    replacements,
                });
            }
        }
        RuntimeCmd::ResolveTrackArtist { track_id, artist } => {
            let trimmed = rl_jvm::trim(&artist);
            let clean_query = trimmed
                .split(['•', '·'])
                .next()
                .map(rl_jvm::trim)
                .unwrap_or(trimmed);
            let next_hit = if !rl_jvm::is_blank(&track_id) {
                ctx.ytm.artist_browse_id_for_track(&track_id, clean_query)
            } else {
                None
            };
            let (browse_id, title) = if let Some((bid, label)) = next_hit {
                let resolved_title = if !rl_jvm::is_blank(&label) {
                    label
                } else {
                    clean_query.to_string()
                };
                (Some(bid), resolved_title)
            } else {
                let found = if !rl_jvm::is_blank(clean_query) {
                    ctx.ytm
                        .search(clean_query, Some("artists"))
                        .ok()
                        .and_then(|res| {
                            let lower = clean_query.to_lowercase();
                            res.artists
                                .iter()
                                .find(|a| a.title.trim().eq_ignore_ascii_case(&lower))
                                .or_else(|| res.artists.first())
                                .cloned()
                        })
                } else {
                    None
                };
                (
                    found.as_ref().map(|a| a.browse_id.clone()),
                    found
                        .as_ref()
                        .map_or_else(|| clean_query.to_string(), |a| a.title.clone()),
                )
            };
            let _ = ctx.event_tx.send(RuntimeEvent::TrackArtistResolved {
                artist: clean_query.to_string(),
                browse_id,
                title,
            });
        }
        RuntimeCmd::ResolveTrackAlbum {
            track_id,
            title: track_title,
            artist,
            album,
        } => {
            let trimmed_alb = rl_jvm::trim(&album);
            let trimmed_title = rl_jvm::trim(&track_title);
            let trimmed_artist = rl_jvm::trim(&artist)
                .split(['•', '·'])
                .next()
                .map(rl_jvm::trim)
                .unwrap_or("");
            let next_hit = if !rl_jvm::is_blank(&track_id) {
                ctx.ytm.album_browse_id_for_track(&track_id)
            } else {
                None
            };
            let fallback_query = if !rl_jvm::is_blank(trimmed_alb) {
                if rl_jvm::is_blank(trimmed_artist) {
                    trimmed_alb.to_string()
                } else {
                    format!("{trimmed_alb} {trimmed_artist}")
                }
            } else if rl_jvm::is_blank(trimmed_artist) {
                trimmed_title.to_string()
            } else {
                format!("{trimmed_title} {trimmed_artist}")
            };
            let (browse_id, resolved_title) = if let Some((bid, label)) = next_hit {
                let out_title = if !rl_jvm::is_blank(&label) {
                    label
                } else if !rl_jvm::is_blank(trimmed_alb) {
                    trimmed_alb.to_string()
                } else {
                    trimmed_title.to_string()
                };
                (Some(bid), out_title)
            } else {
                let found = if !rl_jvm::is_blank(&fallback_query) {
                    ctx.ytm
                        .search(&fallback_query, Some("albums"))
                        .ok()
                        .and_then(|res| {
                            let lower = if !rl_jvm::is_blank(trimmed_alb) {
                                trimmed_alb.to_lowercase()
                            } else {
                                trimmed_title.to_lowercase()
                            };
                            res.albums
                                .iter()
                                .find(|a| a.title.trim().eq_ignore_ascii_case(&lower))
                                .or_else(|| res.albums.first())
                                .cloned()
                        })
                } else {
                    None
                };
                let out_title = found.as_ref().map_or_else(
                    || {
                        if !rl_jvm::is_blank(trimmed_alb) {
                            trimmed_alb.to_string()
                        } else {
                            trimmed_title.to_string()
                        }
                    },
                    |a| a.title.clone(),
                );
                (found.map(|a| a.browse_id), out_title)
            };
            let _ = ctx.event_tx.send(RuntimeEvent::TrackAlbumResolved {
                query: fallback_query,
                browse_id,
                title: resolved_title,
            });
        }
        RuntimeCmd::SearchSuggestions { query } => {
            emit_live_search_suggestions(&ctx.ytm, &query, &ctx.event_tx);
        }
        RuntimeCmd::StartRadio {
            track,
            append_mode,
            excluded_ids,
            recent_suggestions,
        } => {
            let radio_dir = (!ctx.paths.install_id.starts_with("headless-"))
                .then_some(ctx.paths.data_dir.as_path());
            let tracks = fetch_radio_tracks_kmp(
                &ctx.ytm,
                &track,
                &excluded_ids,
                &recent_suggestions,
                radio_dir,
            );
            let _ = ctx.event_tx.send(RuntimeEvent::RadioLoaded {
                seed_track: track,
                tracks,
                append_mode,
            });
        }
        RuntimeCmd::SyncAccountLibrary => {
            if ctx.ytm.session().is_none() {
                let _ = ctx.event_tx.send(RuntimeEvent::AccountLibrarySynced {
                    liked: Vec::new(),
                    playlists: Vec::new(),
                    history: Vec::new(),
                    complete: false,
                    account_view: false,
                    error: Some("Sign in with Google to sync your library".into()),
                });
            } else {
                let (liked, playlists, history, complete, account_view) =
                    sync_account_library(&ctx.ytm);
                let error = if !complete
                    && playlists.is_empty()
                    && liked.is_empty()
                    && history.is_empty()
                {
                    Some("Could not refresh your YouTube Music library right now".into())
                } else {
                    None
                };
                let _ = ctx.event_tx.send(RuntimeEvent::AccountLibrarySynced {
                    liked,
                    playlists,
                    history,
                    complete,
                    account_view,
                    error,
                });
            }
        }
        RuntimeCmd::VerifyAccountPlaylists { candidates } => {
            let mut deleted_names = Vec::new();
            for (name, browse_id) in candidates {
                if ctx.ytm.account_playlist_exists(&browse_id) == Some(false) {
                    deleted_names.push(name);
                }
            }
            if !deleted_names.is_empty() {
                let _ = ctx
                    .event_tx
                    .send(RuntimeEvent::AccountPlaylistsVerified { deleted_names });
            }
        }
        RuntimeCmd::UploadLocalPlaylists { playlists } => {
            let _lock = playlist_sync_mutex().lock().ok();
            if ctx.ytm.session().is_none() {
                return;
            }
            for pl in playlists {
                let ids: Vec<String> = pl.tracks.iter().map(|t| t.id.clone()).collect();
                if let Ok(bid) =
                    ctx.ytm
                        .create_account_playlist(&pl.name, &ids, &pl.description, &pl.privacy)
                {
                    let _ = ctx.event_tx.send(RuntimeEvent::AccountPlaylistLinked {
                        local_name: pl.name,
                        browse_id: bid,
                        release_tracks: true,
                    });
                }
            }
        }
        RuntimeCmd::CreateAccountPlaylist {
            local_name,
            title,
            description,
            privacy,
            video_ids,
        } => {
            let _lock = playlist_sync_mutex().lock().ok();
            if let Ok(bid) =
                ctx.ytm
                    .create_account_playlist(&title, &video_ids, &description, &privacy)
            {
                let _ = ctx.event_tx.send(RuntimeEvent::AccountPlaylistLinked {
                    local_name,
                    browse_id: bid,
                    release_tracks: true,
                });
            }
        }
        RuntimeCmd::EditAccountPlaylist {
            browse_id,
            title,
            description,
            privacy,
        } => {
            let _lock = playlist_sync_mutex().lock().ok();
            let _ = ctx.ytm.edit_account_playlist(
                &browse_id,
                Some(&title),
                Some(&description),
                Some(&privacy),
            );
        }
        RuntimeCmd::DeleteAccountPlaylist { browse_id } => {
            let _lock = playlist_sync_mutex().lock().ok();
            let _ = ctx.ytm.delete_account_playlist(&browse_id);
        }
        RuntimeCmd::AddTrackToAccountPlaylist {
            browse_id,
            playlist_name,
            description,
            privacy,
            seed_video_ids,
            video_id,
        } => {
            let _lock = playlist_sync_mutex().lock().ok();
            if ctx.ytm.session().is_none() {
                return;
            }
            if let Some(bid) = browse_id {
                let _ = ctx.ytm.add_to_account_playlist(&bid, &[video_id]);
            } else if let Ok(bid) = ctx.ytm.create_account_playlist(
                &playlist_name,
                &seed_video_ids,
                &description,
                &privacy,
            ) {
                let _ = ctx.event_tx.send(RuntimeEvent::AccountPlaylistLinked {
                    local_name: playlist_name,
                    browse_id: bid,
                    release_tracks: true,
                });
            }
        }
        RuntimeCmd::PickAndUploadPlaylistCover {
            playlist_name,
            browse_id,
            description,
            privacy,
            video_ids,
        } => {
            let Some(path) = pick_image_file_dialog() else {
                return;
            };
            let Ok(bytes) = fs::read(&path) else {
                let _ = ctx.event_tx.send(RuntimeEvent::PlaylistCoverUpdated {
                    playlist_name,
                    browse_id: browse_id.unwrap_or_default(),
                    cover_url: None,
                    error: Some("Could not read selected image file".into()),
                });
                return;
            };
            let _lock = playlist_sync_mutex().lock().ok();
            if ctx.ytm.session().is_none() {
                let _ = ctx.event_tx.send(RuntimeEvent::PlaylistCoverUpdated {
                    playlist_name,
                    browse_id: browse_id.unwrap_or_default(),
                    cover_url: None,
                    error: Some("Sign in with Google to change the cover".into()),
                });
                return;
            }
            let resolved_bid = match browse_id {
                Some(b) => Ok(b),
                None => {
                    match ctx.ytm.create_account_playlist(
                        &playlist_name,
                        &video_ids,
                        &description,
                        &privacy,
                    ) {
                        Ok(b) => {
                            let _ = ctx.event_tx.send(RuntimeEvent::AccountPlaylistLinked {
                                local_name: playlist_name.clone(),
                                browse_id: b.clone(),
                                release_tracks: true,
                            });
                            Ok(b)
                        }
                        Err(e) => Err(e),
                    }
                }
            };
            match resolved_bid {
                Ok(bid) => {
                    let err = ctx.ytm.set_account_playlist_cover(&bid, &bytes);
                    let cover_url = if err.is_none() {
                        ctx.ytm
                            .browse_catalog_page(&bid, "Playlist")
                            .ok()
                            .and_then(|p| p.artwork_url)
                    } else {
                        None
                    };
                    let _ = ctx.event_tx.send(RuntimeEvent::PlaylistCoverUpdated {
                        playlist_name,
                        browse_id: bid,
                        cover_url,
                        error: err,
                    });
                }
                Err(e) => {
                    let _ = ctx.event_tx.send(RuntimeEvent::PlaylistCoverUpdated {
                        playlist_name,
                        browse_id: String::new(),
                        cover_url: None,
                        error: Some(e),
                    });
                }
            }
        }
        RuntimeCmd::RemoveAccountPlaylistCover {
            playlist_name,
            browse_id,
        } => {
            let _lock = playlist_sync_mutex().lock().ok();
            let err = ctx.ytm.remove_account_playlist_cover(&browse_id);
            let _ = ctx.event_tx.send(RuntimeEvent::PlaylistCoverRemoved {
                playlist_name,
                error: err,
            });
        }
        RuntimeCmd::SharePlaylistLink {
            playlist_name,
            browse_id,
            description,
            privacy,
            video_ids,
        } => {
            let _lock = playlist_sync_mutex().lock().ok();
            let is_private = privacy == "PRIVATE";
            let bid_res = if let Some(b) = browse_id {
                Ok(b)
            } else if ctx.ytm.session().is_some() {
                match ctx.ytm.create_account_playlist(
                    &playlist_name,
                    &video_ids,
                    &description,
                    &privacy,
                ) {
                    Ok(b) => {
                        let _ = ctx.event_tx.send(RuntimeEvent::AccountPlaylistLinked {
                            local_name: playlist_name.clone(),
                            browse_id: b.clone(),
                            release_tracks: true,
                        });
                        Ok(b)
                    }
                    Err(e) => Err(e),
                }
            } else {
                Err("Sign in with Google to share a playlist link".into())
            };
            let (out_bid, url_res) = match bid_res {
                Ok(b) => {
                    let clean = b.strip_prefix("VL").unwrap_or(&b).to_string();
                    (
                        Some(b),
                        Ok(format!("https://music.youtube.com/playlist?list={clean}")),
                    )
                }
                Err(e) => (None, Err(e)),
            };
            let _ = ctx.event_tx.send(RuntimeEvent::PlaylistShareReady {
                playlist_name,
                browse_id: out_bid,
                url: url_res,
                is_private,
            });
        }
        RuntimeCmd::InvitePlaylistCollaborators {
            playlist_name,
            browse_id,
            description,
            privacy,
            video_ids,
        } => {
            let _lock = playlist_sync_mutex().lock().ok();
            if ctx.ytm.session().is_none() {
                let _ = ctx.event_tx.send(RuntimeEvent::PlaylistCollabReady {
                    playlist_name,
                    browse_id,
                    invite_url: Err("Sign in with Google to collaborate".into()),
                });
                return;
            }
            let target_privacy = if privacy == "PRIVATE" {
                "UNLISTED"
            } else {
                privacy.as_str()
            };
            let bid_res = if let Some(b) = browse_id {
                if privacy == "PRIVATE" {
                    let _ = ctx
                        .ytm
                        .edit_account_playlist(&b, None, None, Some("UNLISTED"));
                }
                Ok(b)
            } else {
                match ctx.ytm.create_account_playlist(
                    &playlist_name,
                    &video_ids,
                    &description,
                    target_privacy,
                ) {
                    Ok(b) => {
                        let _ = ctx.event_tx.send(RuntimeEvent::AccountPlaylistLinked {
                            local_name: playlist_name.clone(),
                            browse_id: b.clone(),
                            release_tracks: true,
                        });
                        Ok(b)
                    }
                    Err(e) => Err(e),
                }
            };
            let (out_bid, invite_url) = match bid_res {
                Ok(b) => {
                    let link = ctx.ytm.invite_collaborators(&b);
                    (Some(b), link)
                }
                Err(e) => (None, Err(e)),
            };
            let _ = ctx.event_tx.send(RuntimeEvent::PlaylistCollabReady {
                playlist_name,
                browse_id: out_bid,
                invite_url,
            });
        }
        RuntimeCmd::StopPlaylistCollaboration {
            playlist_name,
            browse_id,
        } => {
            let _lock = playlist_sync_mutex().lock().ok();
            let result = ctx.ytm.stop_collaboration(&browse_id);
            let _ = ctx.event_tx.send(RuntimeEvent::PlaylistCollabStopped {
                playlist_name,
                result,
            });
        }
        RuntimeCmd::RefreshLibraryAudioLists { known_tracks } => {
            let (downloaded, cached) = compute_library_audio_lists(&ctx.audio_cache, &known_tracks);
            let cache_bytes = ctx.audio_cache.cache_bytes();
            let _ = ctx.event_tx.send(RuntimeEvent::LibraryAudioListsLoaded {
                downloaded,
                cached,
                cache_bytes,
            });
        }
        RuntimeCmd::SyncRemoteLike { video_id, liked } => {
            sync_remote_like(&ctx.ytm, &video_id, liked);
        }
        RuntimeCmd::SearchLyricsCandidates {
            track,
            title,
            artist,
        } => {
            let cache_key = lyrics_search_cache_key(&title, &artist);
            let candidates =
                search_lyrics_candidates(&track, &title, &artist, &ctx.paths.data_dir, &ctx.ytm);
            let _ = ctx.event_tx.send(RuntimeEvent::LyricsCandidatesLoaded {
                cache_key,
                track_id: track.id,
                candidates,
            });
        }
        RuntimeCmd::ResolveLyricsSongwriters { track } => {
            let lyrics_dir = ctx.paths.data_dir.join("lyrics");
            let cache_path = lyrics_dir.join(cache_filename(&track.id));
            let mut writers = fs::read_to_string(&cache_path)
                .ok()
                .and_then(|raw| parse_cache_entry(&raw))
                .map(|c| c.songwriters)
                .unwrap_or_default();
            if writers.is_empty() {
                let agent = http_agent();
                writers = resolve_songwriters_fallback(&agent, &ctx.paths.data_dir, &track);
                if writers.is_empty()
                    && let Some(alt) = build_alphabetical_query_track(&agent, &track)
                {
                    writers = resolve_songwriters_fallback(&agent, &ctx.paths.data_dir, &alt);
                }
            }
            if !writers.is_empty() {
                let _ = ctx.event_tx.send(RuntimeEvent::LyricsSongwritersLoaded {
                    track_id: track.id,
                    songwriters: writers,
                });
            }
        }
        RuntimeCmd::ClearAudioCache {
            keep_id,
            known_tracks,
        } => {
            let mut keep = HashSet::new();
            if let Some(id) = keep_id {
                keep.insert(id);
            }
            let freed = ctx.audio_cache.trim_cache(0, &keep, &HashSet::new());
            let mb = (freed as f64) / (1024.0 * 1024.0);
            let _ = ctx.event_tx.send(RuntimeEvent::StorageCleared {
                kind: "cache",
                message: format!("Cleared {mb:.1} MB audio cache"),
            });
            let (audio_mb, artwork_mb, lyrics_mb) =
                compute_storage_sizes_mb(&ctx.audio_cache, &ctx.paths.data_dir);
            let _ = ctx.event_tx.send(RuntimeEvent::StorageSizesLoaded {
                audio_mb,
                artwork_mb,
                lyrics_mb,
            });
            let (downloaded, cached) = compute_library_audio_lists(&ctx.audio_cache, &known_tracks);
            let cache_bytes = ctx.audio_cache.cache_bytes();
            let _ = ctx.event_tx.send(RuntimeEvent::LibraryAudioListsLoaded {
                downloaded,
                cached,
                cache_bytes,
            });
        }
        RuntimeCmd::ClearArtworkCache => {
            let freed = clear_dir_files(&ctx.paths.data_dir.join("local-artwork"))
                + clear_dir_files(&ctx.paths.data_dir.join("artist-logos"));
            let mb = (freed as f64) / (1024.0 * 1024.0);
            let _ = ctx.event_tx.send(RuntimeEvent::StorageCleared {
                kind: "artwork",
                message: format!("Cleared {mb:.1} MB artwork cache"),
            });
            let (audio_mb, artwork_mb, lyrics_mb) =
                compute_storage_sizes_mb(&ctx.audio_cache, &ctx.paths.data_dir);
            let _ = ctx.event_tx.send(RuntimeEvent::StorageSizesLoaded {
                audio_mb,
                artwork_mb,
                lyrics_mb,
            });
        }
        RuntimeCmd::ClearLyricsCache => {
            let freed = clear_dir_files(&ctx.paths.data_dir.join("lyrics"));
            let mb = (freed as f64) / (1024.0 * 1024.0);
            let _ = ctx.event_tx.send(RuntimeEvent::StorageCleared {
                kind: "lyrics",
                message: format!("Cleared {mb:.1} MB lyrics cache"),
            });
            let (audio_mb, artwork_mb, lyrics_mb) =
                compute_storage_sizes_mb(&ctx.audio_cache, &ctx.paths.data_dir);
            let _ = ctx.event_tx.send(RuntimeEvent::StorageSizesLoaded {
                audio_mb,
                artwork_mb,
                lyrics_mb,
            });
        }
        RuntimeCmd::ComputeStorageSizes => {
            let (audio_mb, artwork_mb, lyrics_mb) =
                compute_storage_sizes_mb(&ctx.audio_cache, &ctx.paths.data_dir);
            let _ = ctx.event_tx.send(RuntimeEvent::StorageSizesLoaded {
                audio_mb,
                artwork_mb,
                lyrics_mb,
            });
        }
        RuntimeCmd::PickLocalMusicFolder => {
            if let Some(selected) = pick_folder_dialog() {
                let home = home_dir();
                let _ = add_local_folder(&ctx.paths.data_dir, &home, &selected);
                let folders = configured_folders(&ctx.paths.data_dir, &home);
                let tracks = scan_folders_with_cache(&ctx.paths.data_dir, &folders);
                let folder_strings = folders
                    .into_iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                let _ = ctx.event_tx.send(RuntimeEvent::LocalMusicFoldersUpdated {
                    folders: folder_strings,
                    tracks,
                });
            }
        }
        RuntimeCmd::RemoveLocalMusicFolder(folder) => {
            let home = home_dir();
            remove_local_folder(&ctx.paths.data_dir, &folder);
            let folders = configured_folders(&ctx.paths.data_dir, &home);
            let tracks = scan_folders_with_cache(&ctx.paths.data_dir, &folders);
            let folder_strings = folders
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let _ = ctx.event_tx.send(RuntimeEvent::LocalMusicFoldersUpdated {
                folders: folder_strings,
                tracks,
            });
        }
        RuntimeCmd::OpenDataFolder => {
            open_folder_in_explorer(&ctx.paths.data_dir);
        }
        RuntimeCmd::OpenExternalUrl(url) => {
            open_external_url(&url);
        }
        RuntimeCmd::DeleteAllDownloads {
            keep_id,
            known_tracks,
        } => {
            let mut keep = HashSet::new();
            if let Some(id) = keep_id {
                keep.insert(id);
            }
            let removed = ctx.audio_cache.delete_all_downloads(&keep);
            let _ = ctx.event_tx.send(RuntimeEvent::StorageCleared {
                kind: "downloads",
                message: format!("Deleted {removed} offline download(s)"),
            });
            let (audio_mb, artwork_mb, lyrics_mb) =
                compute_storage_sizes_mb(&ctx.audio_cache, &ctx.paths.data_dir);
            let _ = ctx.event_tx.send(RuntimeEvent::StorageSizesLoaded {
                audio_mb,
                artwork_mb,
                lyrics_mb,
            });
            let (downloaded, cached) = compute_library_audio_lists(&ctx.audio_cache, &known_tracks);
            let cache_bytes = ctx.audio_cache.cache_bytes();
            let _ = ctx.event_tx.send(RuntimeEvent::LibraryAudioListsLoaded {
                downloaded,
                cached,
                cache_bytes,
            });
        }
        RuntimeCmd::ApplySongCacheLimit {
            limit_mb,
            keep_id,
            known_tracks,
        } => {
            if limit_mb > 0 {
                let mut keep = HashSet::new();
                if let Some(id) = keep_id {
                    keep.insert(id);
                }
                let max_bytes = (limit_mb as u64) * 1024 * 1024;
                let _ = ctx
                    .audio_cache
                    .trim_cache(max_bytes, &keep, &HashSet::new());
                let (audio_mb, artwork_mb, lyrics_mb) =
                    compute_storage_sizes_mb(&ctx.audio_cache, &ctx.paths.data_dir);
                let _ = ctx.event_tx.send(RuntimeEvent::StorageSizesLoaded {
                    audio_mb,
                    artwork_mb,
                    lyrics_mb,
                });
                let (downloaded, cached) =
                    compute_library_audio_lists(&ctx.audio_cache, &known_tracks);
                let cache_bytes = ctx.audio_cache.cache_bytes();
                let _ = ctx.event_tx.send(RuntimeEvent::LibraryAudioListsLoaded {
                    downloaded,
                    cached,
                    cache_bytes,
                });
            }
        }
        RuntimeCmd::LastFmSignIn {
            api_key,
            api_secret,
            username,
            password,
        } => {
            let result = lastfm_mobile_session(&api_key, &api_secret, &username, &password);
            let _ = ctx.event_tx.send(RuntimeEvent::LastFmSignedIn { result });
        }
        RuntimeCmd::LastFmSubmit {
            method,
            track_id,
            started_sec,
            params,
            api_key,
            api_secret,
            session_key,
        } => {
            let (res, session_expired) =
                lastfm_signed_call(&method, params, &api_key, &api_secret, &session_key);
            let (status, failed_scrobble) = match res {
                Ok(msg) => (msg, None),
                Err(err) => (
                    err,
                    (method == "track.scrobble").then_some((track_id, started_sec)),
                ),
            };
            let _ = ctx.event_tx.send(RuntimeEvent::LastFmStatus {
                status,
                session_expired,
                failed_scrobble,
            });
        }
        RuntimeCmd::LastFmLove {
            title,
            artist,
            loved,
            api_key,
            api_secret,
            session_key,
        } => {
            let method = if loved { "track.love" } else { "track.unlove" };
            let params = lastfm_track_params(&title, &artist, "", 0, None);
            let (res, session_expired) =
                lastfm_signed_call(method, params, &api_key, &api_secret, &session_key);
            let status = match res {
                Ok(_) => {
                    if loved {
                        format!("Loved '{title}' on Last.fm")
                    } else {
                        format!("Unloved '{title}' on Last.fm")
                    }
                }
                Err(err) => err,
            };
            let _ = ctx.event_tx.send(RuntimeEvent::LastFmStatus {
                status,
                session_expired,
                failed_scrobble: None,
            });
        }
        RuntimeCmd::ResolveMigrationInput { input } => {
            resolve_migration_input_and_emit(&ctx.ytm, &input, &ctx.event_tx);
        }
        RuntimeCmd::ExportPlaylistAction {
            playlist,
            as_csv,
            save_to_disk,
        } => {
            let mut tracks = playlist.tracks.clone();
            if tracks.is_empty()
                && let Some(ref bid) = playlist.browse_id
                && let Ok(page) = ctx.ytm.browse_catalog_page(bid, "Playlist")
            {
                tracks = page.tracks;
            }
            let count = tracks.len();
            if save_to_disk && as_csv {
                let suggested = export_file_name(&playlist.name, "csv");
                let Some(dest) = pick_save_file_dialog(&suggested, "CSV files (*.csv)|*.csv")
                else {
                    let _ = ctx.event_tx.send(RuntimeEvent::PlaylistExportReady {
                        playlist_name: playlist.name,
                        count,
                        clipboard_text: None,
                        saved_path: None,
                        error: Some("The CSV file was not saved".into()),
                    });
                    return;
                };
                let csv = export_csv(&playlist.name, &tracks);
                let mut bom_bytes = Vec::with_capacity(3 + csv.len());
                bom_bytes.extend_from_slice(&[0xEF, 0xBB, 0xBF]);
                bom_bytes.extend_from_slice(csv.as_bytes());
                let res = rl_store::storage::atomic_write(&dest, &bom_bytes);
                let _ = ctx.event_tx.send(match res {
                    Ok(()) => RuntimeEvent::PlaylistExportReady {
                        playlist_name: playlist.name,
                        count,
                        clipboard_text: None,
                        saved_path: Some(dest.to_string_lossy().into_owned()),
                        error: None,
                    },
                    Err(e) => RuntimeEvent::PlaylistExportReady {
                        playlist_name: playlist.name,
                        count,
                        clipboard_text: None,
                        saved_path: None,
                        error: Some(format!("Failed to save CSV: {e}")),
                    },
                });
            } else {
                let link = playlist.browse_id.as_deref().map(|b| {
                    let clean = b.strip_prefix("VL").unwrap_or(b);
                    format!("https://music.youtube.com/playlist?list={clean}")
                });
                let body = if as_csv {
                    export_csv(&playlist.name, &tracks)
                } else {
                    export_text(&playlist.name, &tracks, link.as_deref())
                };
                let _ = ctx.event_tx.send(RuntimeEvent::PlaylistExportReady {
                    playlist_name: playlist.name,
                    count,
                    clipboard_text: Some(body),
                    saved_path: None,
                    error: None,
                });
            }
        }
        RuntimeCmd::ResolveAndPlay {
            track,
            generation,
            low_quality,
            enabled_sources,
            start_position_ms,
        } => {
            if ctx.play_generation.load(Ordering::Acquire) != generation {
                return;
            }
            let resolved_req = resolve_track_audio_request(
                &ctx,
                &track,
                low_quality,
                &enabled_sources,
                start_position_ms,
            );
            if ctx.play_generation.load(Ordering::Acquire) != generation {
                return;
            }
            match resolved_req {
                Ok((req, label, duration_ms)) => {
                    ctx.player.load(req);
                    let _ = ctx.event_tx.send(RuntimeEvent::StreamPlaybackStarted {
                        track_id: track.id,
                        source_label: label,
                        duration_ms,
                    });
                }
                Err(message) => {
                    let _ = ctx.event_tx.send(RuntimeEvent::PlaybackFailed {
                        track_id: track.id,
                        message,
                    });
                }
            }
        }
        RuntimeCmd::ResolveAndPlayStoryPreview {
            track,
            generation,
            low_quality,
            enabled_sources,
            start_position_ms,
            volume,
        } => {
            if ctx.story_play_generation.load(Ordering::Acquire) != generation {
                return;
            }
            let resolved_req = resolve_track_audio_request(
                &ctx,
                &track,
                low_quality,
                &enabled_sources,
                start_position_ms,
            );
            if ctx.story_play_generation.load(Ordering::Acquire) != generation {
                return;
            }
            match resolved_req {
                Ok((req, _label, _duration_ms)) => {
                    let sp_opt = ctx.story_player.lock().ok().map(|mut g| {
                        let existing = g.clone();
                        let sp = existing.unwrap_or_else(|| {
                            Arc::new(if ctx.headless {
                                AudioPlayer::start_headless(48_000)
                            } else {
                                AudioPlayer::start()
                            })
                        });
                        *g = Some(Arc::clone(&sp));
                        sp
                    });
                    if ctx.story_play_generation.load(Ordering::Acquire) != generation {
                        return;
                    }
                    if let Some(sp) = sp_opt {
                        sp.set_volume(volume);
                        sp.load(req);
                        let _ = ctx.event_tx.send(RuntimeEvent::StoryPreviewStarted {
                            track_id: track.id,
                            generation,
                        });
                    } else {
                        let _ = ctx.event_tx.send(RuntimeEvent::StoryPreviewFailed {
                            track_id: track.id,
                            generation,
                        });
                    }
                }
                Err(_) => {
                    let _ = ctx.event_tx.send(RuntimeEvent::StoryPreviewFailed {
                        track_id: track.id,
                        generation,
                    });
                }
            }
        }
        RuntimeCmd::ResolveTrackCounterpart { track, generation } => {
            if generation.is_some_and(|g| ctx.play_generation.load(Ordering::Acquire) != g) {
                return;
            }
            let (counterpart, detected_music_video_type) =
                resolve_track_counterpart(&ctx.ytm, &track);
            if generation.is_some_and(|g| ctx.play_generation.load(Ordering::Acquire) != g) {
                return;
            }
            let _ = ctx.event_tx.send(RuntimeEvent::TrackCounterpartResolved {
                track_id: track.id,
                counterpart,
                detected_music_video_type,
            });
        }
        RuntimeCmd::AlignCounterpart { song_id, video_id } => {
            if let Some(segments) = align_counterpart_streams(&ctx.resolver, &song_id, &video_id) {
                let _ = ctx.event_tx.send(RuntimeEvent::CounterpartAligned {
                    song_id,
                    video_id,
                    segments,
                });
            }
        }
        RuntimeCmd::ResolveMusicVideo {
            track_id,
            preferred_height,
            generation,
        } => {
            if generation.is_some_and(|g| ctx.play_generation.load(Ordering::Acquire) != g) {
                return;
            }
            let prefer_avc1_only = cfg!(any(target_os = "android", target_os = "ios"))
                || (cfg!(target_os = "windows")
                    && (find_ffmpeg_binary().is_none()
                        || std::env::var("RL_VIDEO_DECODER")
                            .ok()
                            .is_some_and(|v| v.trim().eq_ignore_ascii_case("mf"))));
            let effective_pref_height = if cfg!(target_os = "android") {
                Some(preferred_height.map_or(480, |h| h.min(720)))
            } else if cfg!(target_os = "ios") {
                Some(preferred_height.map_or(720, |h| h.min(720)))
            } else {
                preferred_height
            };
            if let Some((fmt, heights, caption_tracks)) =
                ctx.resolver.resolve_music_video_stream_with_codec_pref(
                    &track_id,
                    effective_pref_height,
                    prefer_avc1_only,
                )
            {
                let (out_w, out_h) = fit_video_dimensions(
                    u32::try_from(fmt.width.max(0)).unwrap_or(0),
                    u32::try_from(fmt.height.max(0)).unwrap_or(0),
                    1280,
                    720,
                );
                let mut local_url = fmt.url.clone();
                let en_caption_url = caption_tracks
                    .into_iter()
                    .find(|c| c.language_code.starts_with("en"))
                    .map(|c| c.base_url);
                let (head_bytes_opt, captions) = std::thread::scope(|s| {
                    let fmt_url = &fmt.url;
                    let fmt_ua = &fmt.user_agent;
                    let h_head = s.spawn(move || {
                        if fmt.index_end <= 0 {
                            return None;
                        }
                        let mut resp = http_agent()
                            .get(fmt_url)
                            .header("User-Agent", fmt_ua)
                            .header("Accept-Encoding", "identity")
                            .header("Range", &format!("bytes=0-{}", fmt.index_end))
                            .call()
                            .ok()?;
                        if !resp.status().is_success() {
                            return None;
                        }
                        resp.body_mut().read_to_vec().ok()
                    });
                    let h_cap = s.spawn(move || {
                        en_caption_url
                            .and_then(|url| {
                                http_agent()
                                    .get(&url)
                                    .header("User-Agent", DEFAULT_USER_AGENT)
                                    .call()
                                    .ok()
                                    .and_then(|mut r| r.body_mut().read_to_string().ok())
                            })
                            .map(|body| parse_caption_cues(&body))
                            .unwrap_or_default()
                    });
                    (
                        h_head.join().ok().flatten(),
                        h_cap.join().unwrap_or_default(),
                    )
                });
                if let Some(head) = head_bytes_opt
                    && let Some(mut stream) = MusicVideoStream::parse(
                        &track_id,
                        &fmt.url,
                        &fmt.user_agent,
                        fmt.content_length,
                        &head,
                    )
                {
                    stream.picture_width = out_w as i32;
                    stream.picture_height = out_h as i32;
                    stream.picture_quality = fmt.quality;
                    let arc_stream = Arc::new(stream);
                    if let Ok(mut stream_slot) = ctx.mv_stream.lock() {
                        *stream_slot =
                            Some((track_id.clone(), Arc::clone(&arc_stream), (out_w, out_h)));
                    }
                    if let Ok(mut guard) = ctx.mv_server.lock() {
                        if guard.is_none() {
                            *guard = MusicVideoStreamServer::start().ok();
                        }
                        if let Some(ref srv) = *guard {
                            let prefetch_n = if cfg!(target_os = "ios") { 3 } else { 2 };
                            srv.prefetch_range(Arc::clone(&arc_stream), 0, prefetch_n);
                            local_url = if cfg!(any(target_os = "android", target_os = "ios")) {
                                srv.url_for(arc_stream, 0)
                            } else {
                                srv.stream_url_for(arc_stream, 0)
                            };
                        }
                    }
                }

                if generation.is_some_and(|g| ctx.play_generation.load(Ordering::Acquire) != g) {
                    return;
                }
                let _ = ctx.event_tx.send(RuntimeEvent::MusicVideoResolved {
                    track_id,
                    video_url: local_url,
                    user_agent: fmt.user_agent,
                    natural_width: out_w,
                    natural_height: out_h,
                    heights,
                    selected_height: Some(fmt.quality),
                    captions,
                });
            } else {
                let _ = ctx
                    .event_tx
                    .send(RuntimeEvent::MusicVideoResolveFailed { track_id });
            }
        }
        RuntimeCmd::PrefetchNextTrack {
            track,
            generation,
            enabled_sources,
        } => {
            if ctx.play_generation.load(Ordering::Acquire) != generation {
                return;
            }
            let local_file = track
                .local_path
                .as_deref()
                .filter(|p| Path::new(p).is_file())
                .map(PathBuf::from)
                .or_else(|| ctx.audio_cache.playable_local_file(&track.id));
            if let Some(path) = local_file {
                if ctx.play_generation.load(Ordering::Acquire) != generation {
                    return;
                }
                ctx.player.queue_next(Some(TrackRequest {
                    source: AudioSource::File(path),
                    loudness_db: None,
                    start_position_ms: 0,
                    track_id: Some(track.id.clone()),
                }));
                return;
            }
            let sources = if enabled_sources.is_empty() {
                None
            } else {
                Some(&enabled_sources)
            };
            if let Some(vd) = ctx.ytm.ensure_visitor_data() {
                ctx.resolver.seed_visitor_data(&vd);
            }
            if let Some(stream) = ctx.resolver.resolve_stream(&track.id, false, sources) {
                if ctx.play_generation.load(Ordering::Acquire) != generation {
                    return;
                }
                let mut headers = HashMap::new();
                headers.insert("User-Agent".to_string(), stream.user_agent);
                let url_copy = stream.url.clone();
                let headers_copy = headers.clone();
                ctx.player.queue_next(Some(TrackRequest {
                    source: AudioSource::Url {
                        url: stream.url,
                        headers,
                    },
                    loudness_db: None,
                    start_position_ms: 0,
                    track_id: Some(track.id),
                }));
                rl_media::decoder::prefetch_http_initial_chunk(&url_copy, &headers_copy);
            }
        }
        RuntimeCmd::FetchArtwork {
            url,
            high_res,
            priority,
        } => {
            ctx.artwork_queue.push(url, high_res, priority);
        }
        RuntimeCmd::FetchAnimatedArtwork { track, generation } => {
            if generation.is_some_and(|g| ctx.play_generation.load(Ordering::Acquire) != g) {
                return;
            }
            let agent = http_agent();
            if let Some(stream_url) =
                resolve_animated_artwork_url(&agent, &track, &ctx.paths.data_dir)
            {
                if generation.is_some_and(|g| ctx.play_generation.load(Ordering::Acquire) != g) {
                    return;
                }
                let _ = ctx.event_tx.send(RuntimeEvent::AnimatedArtworkReady {
                    track_id: track.id,
                    stream_url,
                });
            }
        }
        RuntimeCmd::FetchLyrics {
            track,
            enabled_providers,
            generation,
        } => {
            if generation.is_some_and(|g| ctx.play_generation.load(Ordering::Acquire) != g) {
                return;
            }
            let play_gen_ref = Arc::clone(&ctx.play_generation);
            fetch_lyrics_for_track(
                &track,
                &enabled_providers,
                &ctx.paths.data_dir,
                &ctx.ytm,
                |res| {
                    if generation.is_some_and(|g| play_gen_ref.load(Ordering::Acquire) != g) {
                        return;
                    }
                    let _ = ctx.event_tx.send(RuntimeEvent::LyricsLoaded {
                        track_id: track.id.clone(),
                        result: res,
                    });
                },
            );
        }
        RuntimeCmd::TranslateLyrics {
            track_id,
            track_title,
            track_artist,
            lines,
            target_lang,
            provider,
        } => {
            let norm_provider = normalize_provider(&provider).to_string();
            let translations = translate_lines_online(
                &lines,
                &target_lang,
                &norm_provider,
                &track_title,
                &track_artist,
                Some(&ctx.paths.data_dir),
            );
            let _ = ctx.event_tx.send(RuntimeEvent::LyricsTranslated {
                track_id,
                target_lang,
                provider: norm_provider,
                translations,
            });
        }
        RuntimeCmd::DownloadTrack {
            track,
            low_quality,
            enabled_sources,
            enabled_lyrics_providers,
        } => {
            let orig_track = *track;
            let orig_id = orig_track.id.clone();
            let orig_artwork_url = orig_track.artwork_url.clone();
            let mut download_track = resolve_official_audio_for_download(&ctx.ytm, orig_track);
            let result = if download_track.local_path.is_some() {
                Err("Local files are already on this device".into())
            } else if ctx
                .audio_cache
                .promote_cached_to_offline(&download_track)
                .is_some()
            {
                if download_track.duration_ms <= 0
                    && let Some(path) = ctx.audio_cache.playable_local_file(&download_track.id)
                    && let Some(probed_ms) = probe_file_duration_ms(&path)
                {
                    download_track.duration_ms = probed_ms;
                    let _ = ctx.audio_cache.remember_offline_track(&download_track);
                }
                ctx.audio_cache.download_offline_artwork(&download_track);
                seed_url_artwork_cache_from_offline(&ctx.audio_cache, &download_track);
                if let Some(ref orig_url) = orig_artwork_url
                    && download_track.artwork_url.as_deref() != Some(orig_url.as_str())
                {
                    seed_url_artwork_key_from_offline(
                        &ctx.audio_cache,
                        &download_track.id,
                        orig_url,
                    );
                }
                Ok(())
            } else {
                let sources = if enabled_sources.is_empty() {
                    None
                } else {
                    Some(&enabled_sources)
                };
                if let Some(vd) = ctx.ytm.ensure_visitor_data() {
                    ctx.resolver.seed_visitor_data(&vd);
                }
                match ctx.resolver.resolve_stream_with_quality(
                    &download_track.id,
                    true,
                    sources,
                    low_quality,
                ) {
                    Some(stream) => {
                        if download_track.duration_ms <= 0 {
                            let url_dur_ms = extract_url_duration_ms(&stream.url);
                            if url_dur_ms > 0 {
                                download_track.duration_ms = url_dur_ms;
                            }
                        }
                        let target = ctx.audio_cache.offline_file_for(&download_track.id);
                        let res = ctx
                            .audio_cache
                            .download_offline(
                                &download_track,
                                &stream.url,
                                Some(&stream.user_agent),
                                &target,
                            )
                            .map_err(|e| format!("Download error: {e}"));
                        if res.is_ok() {
                            if download_track.duration_ms <= 0
                                && let Some(probed_ms) = probe_file_duration_ms(&target)
                            {
                                download_track.duration_ms = probed_ms;
                                let _ = ctx.audio_cache.remember_offline_track(&download_track);
                            }
                            ctx.audio_cache.download_offline_artwork(&download_track);
                            seed_url_artwork_cache_from_offline(&ctx.audio_cache, &download_track);
                            if let Some(ref orig_url) = orig_artwork_url
                                && download_track.artwork_url.as_deref() != Some(orig_url.as_str())
                            {
                                seed_url_artwork_key_from_offline(
                                    &ctx.audio_cache,
                                    &download_track.id,
                                    orig_url,
                                );
                            }
                        }
                        res
                    }
                    None => Err("No playable stream found for download".into()),
                }
            };
            if result.is_ok() {
                let captured = std::cell::RefCell::new(None::<LyricsResult>);
                fetch_lyrics_for_track(
                    &download_track,
                    &enabled_lyrics_providers,
                    &ctx.paths.data_dir,
                    &ctx.ytm,
                    |res| {
                        if let Ok(ok_res) = res {
                            *captured.borrow_mut() = Some(ok_res);
                        }
                    },
                );
                let fetched_lyrics = captured.into_inner();
                if orig_id != download_track.id {
                    let lyrics_dir = ctx.paths.data_dir.join("lyrics");
                    let src_cache = lyrics_dir.join(cache_filename(&download_track.id));
                    let dst_cache = lyrics_dir.join(cache_filename(&orig_id));
                    if src_cache.is_file() {
                        let _ = fs::copy(&src_cache, &dst_cache);
                    }
                    let src_checked = src_cache.with_extension("v4checked");
                    let dst_checked = dst_cache.with_extension("v4checked");
                    if src_checked.is_file() {
                        let _ = fs::copy(&src_checked, &dst_checked);
                    }
                }
                if let Some(lyr) = fetched_lyrics {
                    let _ = ctx.event_tx.send(RuntimeEvent::LyricsLoaded {
                        track_id: download_track.id.clone(),
                        result: Ok(lyr),
                    });
                }
            }
            let _ = ctx.event_tx.send(RuntimeEvent::TrackDownloaded {
                track: download_track,
                result,
            });
        }
        RuntimeCmd::DeleteDownloadedTrack { track } => {
            let track = *track;
            if ctx.audio_cache.delete_download(&track.id) {
                let (audio_mb, artwork_mb, lyrics_mb) =
                    compute_storage_sizes_mb(&ctx.audio_cache, &ctx.paths.data_dir);
                let _ = ctx.event_tx.send(RuntimeEvent::StorageSizesLoaded {
                    audio_mb,
                    artwork_mb,
                    lyrics_mb,
                });
                let _ = ctx.event_tx.send(RuntimeEvent::TrackDownloadRemoved {
                    track_id: track.id,
                    title: track.title,
                });
            }
        }
        RuntimeCmd::ValidateAccount => {
            let prev_cookie = ctx.ytm.current_cookie();
            let status = ctx.ytm.validate_google_session_status();
            let signed_in = status == rl_ytm::client::SessionValidationStatus::Valid;
            let transient_error = status == rl_ytm::client::SessionValidationStatus::TransientError;
            if signed_in {
                let _ = ctx.ytm.rotate_google_cookies(false);
            }
            let rotated_cookie = ctx
                .ytm
                .current_cookie()
                .filter(|c| prev_cookie.as_deref() != Some(c.as_str()));
            let profile = if signed_in {
                ctx.ytm.google_account_profile()
            } else {
                None
            };
            let _ = ctx.event_tx.send(RuntimeEvent::AccountValidated {
                signed_in,
                transient_error,
                from_apply_session: false,
                profile,
                use_page_id: ctx.ytm.use_page_id(),
                rotated_cookie,
            });
        }
        RuntimeCmd::RotateCookies => {
            if ctx.ytm.rotate_google_cookies(false)
                && let Some(cookie) = ctx.ytm.current_cookie()
            {
                let _ = ctx.event_tx.send(RuntimeEvent::CookieRotated { cookie });
            }
        }
        RuntimeCmd::ApplySession {
            cookie,
            visitor_data,
            data_sync_id,
        } => {
            if cookie.contains("SAPISID=") {
                ctx.ytm.set_use_page_id(true);
                let needs_initial_rotation = !rl_ytm::auth::has_volatile_session_cookies(&cookie);
                let prev_cookie = Some(cookie.clone());
                ctx.ytm.set_session(Some(YtmGoogleSession {
                    cookie,
                    visitor_data,
                    data_sync_id,
                }));
                let status = ctx.ytm.validate_google_session_status();
                let signed_in = status == rl_ytm::client::SessionValidationStatus::Valid;
                let transient_error =
                    status == rl_ytm::client::SessionValidationStatus::TransientError;
                if signed_in {
                    let _ = ctx.ytm.rotate_google_cookies(needs_initial_rotation);
                }
                let rotated_cookie = ctx
                    .ytm
                    .current_cookie()
                    .filter(|c| prev_cookie.as_deref() != Some(c.as_str()));
                let profile = if signed_in {
                    ctx.ytm.google_account_profile()
                } else {
                    None
                };
                let _ = ctx.event_tx.send(RuntimeEvent::AccountValidated {
                    signed_in,
                    transient_error,
                    from_apply_session: true,
                    profile,
                    use_page_id: ctx.ytm.use_page_id(),
                    rotated_cookie,
                });
            } else {
                ctx.ytm.set_session(None);
                let _ = ctx.event_tx.send(RuntimeEvent::AccountValidated {
                    signed_in: false,
                    transient_error: false,
                    from_apply_session: true,
                    profile: None,
                    use_page_id: true,
                    rotated_cookie: None,
                });
            }
        }
        RuntimeCmd::LaunchBrowserLogin { browser_index } => {
            ctx.login_cancel.store(false, Ordering::Release);
            let result = run_browser_login(
                &ctx.browsers,
                browser_index,
                &ctx.paths.data_dir,
                &ctx.login_cancel,
                &ctx.event_tx,
            );
            if let Ok(ref sess) = result {
                ctx.ytm.set_session(Some(sess.clone()));
            }
            let _ = ctx
                .event_tx
                .send(RuntimeEvent::BrowserLoginFinished { result });
        }
        RuntimeCmd::CancelBrowserLogin => {
            ctx.login_cancel.store(true, Ordering::Release);
            #[cfg(target_os = "macos")]
            rl_platform::macos_os::cancel_google_login();
        }
        RuntimeCmd::ClearSavedLoginProfiles => {
            #[cfg(target_os = "macos")]
            rl_platform::macos_os::clear_google_login_data();
            let dir = ctx.paths.data_dir.join("login-profiles");
            let mut res = if dir.exists() {
                fs::remove_dir_all(&dir).map_err(|e| format!("Failed to reset login profiles: {e}"))
            } else {
                Ok(())
            };
            for browser in &ctx.browsers {
                let sandbox_dir = browser.login_profile_dir(&ctx.paths.data_dir);
                if sandbox_dir.file_name().and_then(|s| s.to_str()) == Some("record-labs-login")
                    && sandbox_dir.exists()
                    && let Err(e) = fs::remove_dir_all(&sandbox_dir)
                {
                    res = Err(format!("Failed to reset sandbox login profile: {e}"));
                }
            }
            let _ = ctx
                .event_tx
                .send(RuntimeEvent::SavedLoginProfilesCleared(res));
        }
        RuntimeCmd::StartPairingLogin { code } => {
            ctx.pairing_cancel.store(false, Ordering::Release);
            let cancel = Arc::clone(&ctx.pairing_cancel);
            let ev_tx = ctx.event_tx.clone();
            let ev_status = ev_tx.clone();
            let _ = thread::Builder::new()
                .name("rl-pairing-rx".into())
                .spawn(move || {
                    let result = run_pairing_receiver(None, &code, &cancel, move |msg| {
                        let _ = ev_status.send(RuntimeEvent::PairingLoginStatus(msg));
                    })
                    .map(Box::new);
                    let _ = ev_tx.send(RuntimeEvent::PairingLoginFinished { result });
                });
        }
        RuntimeCmd::CancelPairingLogin => {
            ctx.pairing_cancel.store(true, Ordering::Release);
        }
        RuntimeCmd::SendPairingHandoff { code, payload } => {
            let ev_tx = ctx.event_tx.clone();
            let _ = thread::Builder::new()
                .name("rl-pairing-tx".into())
                .spawn(move || {
                    let outcome =
                        send_pairing_handoff(None, &code, &payload, Duration::from_secs(20)).map(
                            |()| {
                                "Encrypted session sent! Your other device is now signing in."
                                    .to_string()
                            },
                        );
                    let _ = ev_tx.send(RuntimeEvent::PairingSendFinished(outcome));
                });
        }
        RuntimeCmd::ScanLocalMusic { extra_folder } => {
            let home = home_dir();
            if let Some(folder) = extra_folder.filter(|s| !rl_jvm::is_blank(s)) {
                let _ =
                    add_local_folder(&ctx.paths.data_dir, &home, Path::new(rl_jvm::trim(&folder)));
            }
            let folders = configured_folders(&ctx.paths.data_dir, &home);
            let tracks = scan_folders_with_cache(&ctx.paths.data_dir, &folders);
            let folder_strings = folders
                .into_iter()
                .map(|p| p.to_string_lossy().into_owned())
                .collect();
            let _ = ctx.event_tx.send(RuntimeEvent::LocalMusicFoldersUpdated {
                folders: folder_strings,
                tracks: tracks.clone(),
            });
            let _ = ctx
                .event_tx
                .send(RuntimeEvent::LocalMusicScanned { tracks });
        }
        RuntimeCmd::ExportBackup {
            include_accounts,
            prefs_snapshot,
        } => {
            let suggested = format!("recordlabs-backup-{}.zip", now_secs());
            let Some(dest) = pick_save_file_dialog(&suggested, "ZIP archive (*.zip)|*.zip") else {
                return;
            };
            let message = export_backup(
                &ctx.paths.data_dir,
                &prefs_snapshot,
                APP_VERSION,
                &dest,
                include_accounts,
            )
            .map(|()| format!("Backup saved to {}", dest.display()));
            let _ = ctx.event_tx.send(RuntimeEvent::BackupCompleted { message });
        }
        RuntimeCmd::PickAndRestoreBackup { mut prefs_snapshot } => {
            let Some(path) =
                pick_open_file_dialog("Restore Record Labs Backup", "ZIP archive (*.zip)|*.zip")
            else {
                return;
            };
            let result = restore_backup(&ctx.paths.data_dir, &mut prefs_snapshot, &path)
                .map(|r| (r.library, r.search_history, r.settings_count));
            let _ = ctx.event_tx.send(RuntimeEvent::BackupRestored { result });
        }
        RuntimeCmd::RestoreBackup {
            path,
            mut prefs_snapshot,
        } => {
            let result = restore_backup(&ctx.paths.data_dir, &mut prefs_snapshot, &path)
                .map(|r| (r.library, r.search_history, r.settings_count));
            let _ = ctx.event_tx.send(RuntimeEvent::BackupRestored { result });
        }
        RuntimeCmd::SyncRecapYtmHistory { silent } => {
            if ctx.ytm.session().is_none() {
                let _ = ctx.event_tx.send(RuntimeEvent::RecapYtmHistoryLoaded {
                    entries: Vec::new(),
                    error: Some("Sign in with Google first to sync YouTube Music history.".into()),
                    silent,
                });
                return;
            }
            let entries = ctx.ytm.browse_account_history_dated(8);
            let error = if entries.is_empty() {
                Some("No dated YouTube Music listening history returned.".into())
            } else {
                None
            };
            let _ = ctx.event_tx.send(RuntimeEvent::RecapYtmHistoryLoaded {
                entries,
                error,
                silent,
            });
        }
        RuntimeCmd::PickAndMergeKmpBackup => {
            let Some(path) =
                pick_open_file_dialog("Merge Record Labs KMP Backup", "ZIP archive (*.zip)|*.zip")
            else {
                return;
            };
            let result = read_backup_library(&path);
            let _ = ctx.event_tx.send(RuntimeEvent::KmpBackupMerged { result });
        }
        RuntimeCmd::PickAndImportTakeout => {
            let Some(path) = pick_open_file_dialog(
                "Import Google Takeout Watch History",
                "JSON file (*.json)|*.json",
            ) else {
                return;
            };
            let result = fs::read_to_string(&path)
                .map_err(|e| format!("Failed to read Takeout file: {e}"))
                .and_then(|raw| parse_google_takeout_watch_history(&raw));
            let _ = ctx.event_tx.send(RuntimeEvent::TakeoutImported { result });
        }
        RuntimeCmd::FetchRecapArtistAvatars { names } => {
            let cache_path = ctx.paths.data_dir.join("recap_artist_avatars.json");
            let mut disk_cache: HashMap<String, String> = fs::read_to_string(&cache_path)
                .ok()
                .and_then(|raw| serde_json::from_str(&raw).ok())
                .unwrap_or_default();

            let mut resolved: HashMap<String, Option<String>> = HashMap::new();
            let mut missing: Vec<String> = Vec::new();
            for raw in names.into_iter().take(12) {
                let key = raw.trim().to_lowercase();
                if key.is_empty() {
                    continue;
                }
                if let Some(hit) = disk_cache.get(&key).filter(|u| !u.is_empty()) {
                    resolved.insert(key, Some(hit.clone()));
                } else {
                    missing.push(raw);
                }
            }

            if !missing.is_empty() {
                let ytm = &ctx.ytm;
                let fetched: Vec<(String, Option<String>)> = std::thread::scope(|s| {
                    let handles: Vec<_> = missing
                        .into_iter()
                        .map(|name| {
                            s.spawn(move || {
                                let key = name.trim().to_lowercase();
                                let res = ytm.search(name.trim(), Some("Artists")).ok();
                                let url = res
                                    .and_then(|sr| {
                                        sr.artists
                                            .iter()
                                            .find(|a| {
                                                a.title.trim().eq_ignore_ascii_case(name.trim())
                                            })
                                            .or_else(|| {
                                                sr.artists.iter().find(|a| {
                                                    let at = a.title.trim().to_lowercase();
                                                    at.contains(&key) || key.contains(&at)
                                                })
                                            })
                                            .or_else(|| sr.artists.first())
                                            .and_then(|a| a.artwork_url.clone())
                                    })
                                    .map(|u| w544_artwork_fallback(&u));
                                (key, url)
                            })
                        })
                        .collect();
                    handles.into_iter().filter_map(|h| h.join().ok()).collect()
                });
                let mut cache_dirty = false;
                for (key, url_opt) in fetched {
                    if let Some(ref u) = url_opt {
                        disk_cache.insert(key.clone(), u.clone());
                        cache_dirty = true;
                    }
                    resolved.insert(key, url_opt);
                }
                if cache_dirty && let Ok(json) = serde_json::to_string_pretty(&disk_cache) {
                    let _ = atomic_write(&cache_path, json.as_bytes());
                }
            }
            let _ = ctx
                .event_tx
                .send(RuntimeEvent::RecapArtistAvatarsLoaded(resolved));
        }
        RuntimeCmd::ExportRecapCardPng {
            summary,
            target,
            format,
            theme_idx,
            artist_avatars,
            default_name,
        } => {
            let Some(dest) = pick_save_file_dialog(&default_name, "PNG Image (*.png)|*.png") else {
                return;
            };
            let cache = OfflineArtworkCache::new(&ctx.paths.data_dir);
            let agent = http_artwork_agent();
            let load_rgba = |url_opt: Option<&str>,
                             track_id: Option<&str>|
             -> Option<super::views_recap::RecapCardImage> {
                let mut hit = url_opt
                    .filter(|u| !rl_jvm::is_blank(u))
                    .and_then(|url| fetch_and_decode_artwork(url, true, &agent, &cache))
                    .map(|(rgba, w, h, _, _)| super::views_recap::RecapCardImage {
                        rgba,
                        width: w,
                        height: h,
                    });
                if hit.is_none()
                    && let Some(tid) = track_id
                {
                    let file = cache.file(tid);
                    if let Ok(bytes) = fs::read(&file)
                        && bytes.len() > 64
                        && let Ok(img) = image::load_from_memory(&bytes)
                    {
                        let rgba_img = img.to_rgba8();
                        let (w, h) = rgba_img.dimensions();
                        hit = Some(super::views_recap::RecapCardImage {
                            rgba: rgba_img.into_raw(),
                            width: w,
                            height: h,
                        });
                    }
                }
                hit
            };

            let song_covers: Vec<Option<super::views_recap::RecapCardImage>> = summary
                .top_tracks
                .iter()
                .take(5)
                .map(|st| load_rgba(st.track.artwork_url.as_deref(), Some(&st.track.id)))
                .collect();
            let artist_photos: Vec<Option<super::views_recap::RecapCardImage>> = summary
                .top_artists
                .iter()
                .take(5)
                .map(|ar| {
                    let key = ar.name.trim().to_lowercase();
                    let best_url = artist_avatars
                        .get(&key)
                        .map(String::as_str)
                        .or(ar.artwork_url.as_deref());
                    load_rgba(best_url, None)
                })
                .collect();
            let album_covers: Vec<Option<super::views_recap::RecapCardImage>> = summary
                .top_albums
                .iter()
                .take(5)
                .map(|alb| load_rgba(alb.artwork_url.as_deref(), None))
                .collect();

            let assets = super::views_recap::RecapExportAssets {
                song_covers,
                artist_photos,
                album_covers,
            };
            let result = super::views_recap::render_recap_card_png(
                &summary, target, format, theme_idx, &assets,
            )
            .and_then(|bytes| {
                atomic_write(&dest, &bytes)
                    .map_err(|e| format!("Failed to write PNG: {e}"))
                    .map(|()| format!("Saved Recap card to {}", dest.display()))
            });
            let _ = ctx
                .event_tx
                .send(RuntimeEvent::RecapCardExported { result });
        }
        RuntimeCmd::CheckUpdates => {
            let result = check_github_updates();
            if let Ok(Some(ref rel)) = result {
                let updates_dir = ctx.paths.cache_dir.join("updates");
                if let Some(installer_path) = verify_existing_download(&updates_dir, rel) {
                    let _ = ctx.event_tx.send(RuntimeEvent::UpdateReady {
                        release: rel.clone(),
                        installer_path,
                    });
                    return;
                }
            }
            let _ = ctx.event_tx.send(RuntimeEvent::UpdateChecked { result });
        }
        RuntimeCmd::DownloadUpdate(rel) => {
            ctx.update_cancel.store(false, Ordering::Release);
            let updates_dir = ctx.paths.cache_dir.join("updates");
            match download_update_blocking(&rel, &updates_dir, &ctx.update_cancel, &ctx.event_tx) {
                Ok(installer_path) => {
                    let _ = ctx.event_tx.send(RuntimeEvent::UpdateReady {
                        release: rel,
                        installer_path,
                    });
                }
                Err(err) => {
                    let _ = ctx.event_tx.send(RuntimeEvent::UpdateDownloadFailed(err));
                }
            }
        }
        RuntimeCmd::CancelUpdateDownload => {
            ctx.update_cancel.store(true, Ordering::Release);
        }
        RuntimeCmd::InstallUpdate {
            release,
            installer_path,
            relaunch,
        } => {
            let updates_dir = ctx.paths.cache_dir.join("updates");
            if let Err(err) =
                install_update_and_exit(&release, &installer_path, &updates_dir, relaunch)
            {
                let _ = ctx.event_tx.send(RuntimeEvent::UpdateDownloadFailed(err));
            }
        }
        RuntimeCmd::ListenCreateRoom { username } => {
            #[cfg(target_os = "android")]
            rl_platform::android_os::set_multicast_lock(true);
            ctx.listen_together.create_room(&username);
        }
        RuntimeCmd::ListenJoinRoom {
            room_code,
            username,
        } => {
            #[cfg(target_os = "android")]
            rl_platform::android_os::set_multicast_lock(true);
            ctx.listen_together.join_room(&room_code, &username);
        }
        RuntimeCmd::ListenLeaveRoom => {
            ctx.listen_together.leave_room();
            #[cfg(target_os = "android")]
            rl_platform::android_os::set_multicast_lock(false);
        }
        RuntimeCmd::ListenApproveJoin(uid) => {
            ctx.listen_together.approve_join(&uid);
        }
        RuntimeCmd::ListenRejectJoin { user_id, reason } => {
            ctx.listen_together.reject_join(&user_id, &reason);
        }
        RuntimeCmd::ListenApproveSuggestion(sid) => {
            ctx.listen_together.approve_suggestion(&sid);
        }
        RuntimeCmd::ListenRejectSuggestion {
            suggestion_id,
            reason,
        } => {
            ctx.listen_together
                .reject_suggestion(&suggestion_id, &reason);
        }
        RuntimeCmd::ListenSuggestTrack(track) => {
            ctx.listen_together.suggest_track(&track);
        }
        RuntimeCmd::ListenSendGuestCommand(action) => {
            ctx.listen_together.send_guest_command(&action);
        }
        RuntimeCmd::ListenSendGuestTrackCommand { action, track } => {
            ctx.listen_together
                .send_guest_track_command(&action, &track);
        }
        RuntimeCmd::ListenBroadcastPlayback {
            action,
            track,
            position_ms,
            queue,
            queue_title,
            guest_controls,
        } => {
            ctx.listen_together.broadcast_playback(
                &action,
                track.as_ref().as_ref(),
                position_ms,
                &queue,
                queue_title.as_deref(),
                guest_controls,
            );
        }
        RuntimeCmd::ListenSendBufferReady(tid) => {
            ctx.listen_together.send_buffer_ready(&tid);
        }
        RuntimeCmd::ListenKickUser(uid) => {
            ctx.listen_together.kick_user(&uid);
        }
        RuntimeCmd::ListenTransferHost(uid) => {
            ctx.listen_together.transfer_host(&uid);
        }
        RuntimeCmd::ListenRequestSync => {
            ctx.listen_together.request_sync();
        }
        RuntimeCmd::RecognizeMic { preferred_device } => {
            if ctx.headless {
                return;
            }
            ctx.recognition_cancel.store(false, Ordering::Release);
            let result = recognize_from_mic(
                &ctx.ytm,
                preferred_device.as_deref(),
                &ctx.recognition_cancel,
                &ctx.event_tx,
            );
            if !ctx.recognition_cancel.load(Ordering::Acquire) {
                let _ = ctx
                    .event_tx
                    .send(RuntimeEvent::RecognitionFinished { result });
            }
        }
        RuntimeCmd::CancelRecognition => {
            ctx.recognition_cancel.store(true, Ordering::Release);
        }
        RuntimeCmd::RefreshConnect => {
            ctx.lan_connect.trigger_refresh();
            let _ = ctx.event_tx.send(RuntimeEvent::ConnectStateUpdated {
                devices: ctx.lan_connect.devices(),
                remote_owner_id: ctx.lan_connect.remote_owner_id(),
                status: ctx.lan_connect.discovery_status(),
            });
        }
        RuntimeCmd::StartConnect {
            email,
            channel_handle,
            data_sync_id,
            signed_in,
        } => {
            let mut account_keys = Vec::new();
            let trimmed_email = email.trim();
            if !trimmed_email.is_empty() {
                account_keys.push(format!("email:{trimmed_email}"));
            }
            let trimmed_channel = channel_handle.trim();
            if !trimmed_channel.is_empty() {
                account_keys.push(format!("channel:{trimmed_channel}"));
            }
            let mut sync_id = data_sync_id.trim().to_string();
            if sync_id.is_empty()
                && signed_in
                && let Some(recovered) = ctx.ytm.recover_data_sync_id()
            {
                sync_id = recovered.clone();
                let _ = ctx
                    .event_tx
                    .send(RuntimeEvent::DataSyncIdRecovered(recovered));
            }
            if !sync_id.is_empty() {
                account_keys.push(format!("sync:{sync_id}"));
            }
            let relay_only = ctx.paths.data_dir.join("connect-relay-only").is_file();
            let playback_slot = Arc::clone(&ctx.connect_playback);
            let ev_tx = ctx.event_tx.clone();
            #[cfg(target_os = "android")]
            rl_platform::android_os::set_multicast_lock(true);
            ctx.lan_connect.start_full(
                &account_keys,
                &rl_platform::env::device_name(),
                Arc::new(move || playback_slot.lock().ok().and_then(|g| g.clone())),
                Arc::new(move |ev| {
                    let mapped = match ev {
                        ConnectEvent::DevicesAndStatusChanged {
                            devices,
                            remote_owner_id,
                            status,
                        } => RuntimeEvent::ConnectStateUpdated {
                            devices,
                            remote_owner_id,
                            status,
                        },
                        ConnectEvent::RemoteState(st) => {
                            RuntimeEvent::ConnectRemoteState(Box::new(st))
                        }
                        ConnectEvent::Command {
                            command,
                            position_ms,
                            track,
                        } => RuntimeEvent::ConnectCommand {
                            command,
                            position_ms,
                            track,
                        },
                        ConnectEvent::LocalOwnership {
                            handed_track_id,
                            handed_position_ms,
                        } => RuntimeEvent::ConnectLocalOwnership {
                            handed_track_id,
                            handed_position_ms,
                        },
                        ConnectEvent::TakeoverPrepare(st) => {
                            RuntimeEvent::ConnectTakeoverPrepare(Box::new(st))
                        }
                        ConnectEvent::TransferStalled(name) => {
                            RuntimeEvent::ConnectTransferStalled(name)
                        }
                        ConnectEvent::RecapSync {
                            sender,
                            payload_json,
                        } => RuntimeEvent::ConnectRecapSync {
                            sender,
                            payload_json,
                        },
                        ConnectEvent::ProfileSync {
                            sender,
                            payload_json,
                        } => RuntimeEvent::ConnectProfileSync {
                            sender,
                            payload_json,
                        },
                        ConnectEvent::VolumeSync { volume, muted, .. } => {
                            RuntimeEvent::ConnectVolumeSync { volume, muted }
                        }
                    };
                    let _ = ev_tx.send(mapped);
                }),
                relay_only,
            );
        }
        RuntimeCmd::StopConnect => {
            ctx.lan_connect.stop();
            #[cfg(target_os = "android")]
            if !ctx.cast_engine.is_session_active() {
                rl_platform::android_os::set_multicast_lock(false);
            }
        }
        RuntimeCmd::SetConnectStandaloneMode(standalone) => {
            ctx.lan_connect.send_engine_standalone_mode(standalone);
        }
        RuntimeCmd::UpdateConnectPlayback(st) => {
            if let Ok(mut guard) = ctx.connect_playback.lock() {
                *guard = Some(*st);
            }
        }
        RuntimeCmd::SelectConnectDevice(device_id) => {
            let _ = ctx.lan_connect.select_playback_device(&device_id);
        }
        RuntimeCmd::SendConnectCommand {
            command,
            position_ms,
        } => {
            let _ = ctx.lan_connect.send_command(&command, position_ms);
        }
        RuntimeCmd::SendConnectPlayTrack(track) => {
            let _ = ctx.lan_connect.send_play_track(*track);
        }
        RuntimeCmd::SendConnectQueueNext(track) => {
            let _ = ctx.lan_connect.send_queue_next(*track);
        }
        RuntimeCmd::SendConnectPlayQueueIndex(index) => {
            let _ = ctx.lan_connect.send_play_queue_index(index);
        }
        RuntimeCmd::SendConnectQueueMove { track_id, to_index } => {
            let _ = ctx.lan_connect.send_queue_move(&track_id, to_index);
        }
        RuntimeCmd::SendConnectTrackReady { owner_id, track_id } => {
            ctx.lan_connect.send_track_ready(&owner_id, &track_id);
        }
        RuntimeCmd::SendConnectRecapSync {
            target,
            payload_json,
        } => {
            let _ = ctx
                .lan_connect
                .send_recap_sync(target.as_deref(), &payload_json);
        }
        RuntimeCmd::SendConnectProfileSync {
            target,
            payload_json,
        } => {
            let _ = ctx
                .lan_connect
                .send_profile_sync(target.as_deref(), &payload_json);
        }
        RuntimeCmd::SendConnectVolume { volume, muted } => {
            let _ = ctx.lan_connect.send_volume(volume, muted);
        }
        RuntimeCmd::RefreshCastDevices => {
            #[cfg(target_os = "android")]
            rl_platform::android_os::set_multicast_lock(true);
            ctx.cast_engine.discover_once();
        }
        RuntimeCmd::CastConnect {
            device_id,
            track,
            position_ms,
            low_quality,
            enabled_sources,
        } => {
            #[cfg(target_os = "android")]
            rl_platform::android_os::set_multicast_lock(true);
            let initial_item = track.and_then(|t| {
                build_cast_media_item(&ctx, &t, low_quality, &enabled_sources, position_ms).ok()
            });
            ctx.cast_engine.connect_and_load(&device_id, initial_item);
        }
        RuntimeCmd::CastResolveAndPlay {
            track,
            generation,
            low_quality,
            enabled_sources,
            start_position_ms,
        } => {
            if ctx.play_generation.load(Ordering::Acquire) != generation {
                return;
            }
            match build_cast_media_item(
                &ctx,
                &track,
                low_quality,
                &enabled_sources,
                start_position_ms,
            ) {
                Ok(item) => {
                    if ctx.play_generation.load(Ordering::Acquire) != generation {
                        return;
                    }
                    let dur_ms = item.duration_ms;
                    ctx.cast_engine.load_media(item);
                    let _ = ctx.event_tx.send(RuntimeEvent::StreamPlaybackStarted {
                        track_id: track.id,
                        source_label: "Cast".into(),
                        duration_ms: dur_ms,
                    });
                }
                Err(message) => {
                    let _ = ctx.event_tx.send(RuntimeEvent::PlaybackFailed {
                        track_id: track.id,
                        message,
                    });
                }
            }
        }
        RuntimeCmd::CastSetPlaying(playing) => {
            ctx.cast_engine.set_playing(playing);
        }
        RuntimeCmd::CastSeek(pos_ms) => {
            ctx.cast_engine.seek_ms(pos_ms);
        }
        RuntimeCmd::CastSetVolume { volume, muted } => {
            ctx.cast_engine.set_volume(volume, muted);
        }
        RuntimeCmd::CastDisconnect => {
            ctx.cast_engine.disconnect();
            #[cfg(target_os = "android")]
            if !ctx.lan_connect.discovery_status().running {
                rl_platform::android_os::set_multicast_lock(false);
            }
        }
        RuntimeCmd::ConnectTakeOwnership(user_started) => {
            ctx.lan_connect.take_playback_ownership(user_started);
        }
        RuntimeCmd::ConnectClaimLocalPlay => ctx.lan_connect.claim_for_local_play(),
        RuntimeCmd::ConnectNotifyPlayerReady => ctx.lan_connect.notify_player_ready(),
        RuntimeCmd::SyncDiscord {
            enabled,
            settings,
            track,
            is_playing,
            position_ms,
            duration_ms,
            speed,
        } => {
            let playback = DiscordPlayback {
                track: *track,
                is_playing,
                position_ms,
                duration_ms,
                speed,
            };
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            sync_discord_ipc(
                &ctx.discord_client,
                enabled,
                &settings,
                playback,
                &ctx.event_tx,
            );
            #[cfg(any(target_os = "android", target_os = "ios"))]
            if let Some(ref gw) = ctx.discord_gateway {
                gw.update_playback(enabled, *settings, playback);
            }
        }
        RuntimeCmd::DiscordOAuthStart => {
            #[cfg(any(target_os = "android", target_os = "ios"))]
            run_mobile_discord_oauth(&ctx);
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            let _ = &ctx;
        }
        RuntimeCmd::DiscordOAuthLogout => {
            ctx.discord_oauth_cancel.store(true, Ordering::Release);
            #[cfg(any(target_os = "android", target_os = "ios"))]
            {
                #[cfg(target_os = "android")]
                let _ = rl_platform::android_os::take_discord_oauth_callback();
                #[cfg(target_os = "ios")]
                {
                    rl_platform::ios_os::cancel_discord_oauth();
                    let _ = rl_platform::ios_os::take_discord_oauth_callback();
                }
                if let Some(ref gw) = ctx.discord_gateway {
                    gw.logout();
                } else {
                    let _ = ctx.event_tx.send(RuntimeEvent::DiscordOAuthTokensUpdated {
                        access_token: None,
                        refresh_token: None,
                        expires_at_sec: 0,
                    });
                }
            }
        }
        RuntimeCmd::DiscordOAuthRestore {
            access_token,
            refresh_token,
            expires_at_sec,
            vendor_id,
            client_uuid,
        } => {
            #[cfg(any(target_os = "android", target_os = "ios"))]
            if let Some(ref gw) = ctx.discord_gateway {
                gw.set_tokens(
                    Some(DiscordTokenBundle {
                        access_token,
                        refresh_token,
                        expires_at_sec,
                    }),
                    vendor_id,
                    client_uuid,
                );
            }
            #[cfg(not(any(target_os = "android", target_os = "ios")))]
            let _ = (
                access_token,
                refresh_token,
                expires_at_sec,
                vendor_id,
                client_uuid,
            );
        }
    }
}

type DecodedArtwork = (Vec<u8>, u32, u32, [f32; 64], u32);

#[derive(Default)]
struct AnimatedArtworkRepoCache {
    positive: HashMap<String, String>,
    positive_lru: VecDeque<String>,
    definitive_misses: HashSet<String>,
}

fn animated_artwork_cache() -> &'static Mutex<AnimatedArtworkRepoCache> {
    static CACHE: OnceLock<Mutex<AnimatedArtworkRepoCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(AnimatedArtworkRepoCache::default()))
}

fn clear_animated_artwork_negative_cache() {
    if let Ok(mut guard) = animated_artwork_cache().lock() {
        guard.definitive_misses.clear();
    }
}

fn resolve_album_from_itunes(agent: &ureq::Agent, title: &str, artist: &str) -> Option<String> {
    let primary_artist_val = primary_artist(artist);
    let clean_title = clean_video_noise(title);
    let q = format!("{primary_artist_val} {clean_title}");
    let q_enc = url::form_urlencoded::byte_serialize(q.as_bytes()).collect::<String>();
    let url = format!("https://itunes.apple.com/search?term={q_enc}&entity=song&limit=10");
    let mut resp = agent
        .get(&url)
        .header("User-Agent", app_user_agent())
        .call()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.body_mut().read_to_string().ok()?;
    select_best_itunes_album(&body, title)
}

fn select_moderate_apple_hevc_playlist(master_playlist: &str) -> Option<String> {
    let lines: Vec<&str> = rl_jvm::lines(master_playlist)
        .into_iter()
        .map(rl_jvm::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let mut best_under_720: Option<((i32, i32), String)> = None;
    let mut smallest_fallback: Option<((i32, i32), String)> = None;
    for (idx, line) in lines.iter().enumerate() {
        let up = line.to_ascii_uppercase();
        if !up.starts_with("#EXT-X-STREAM-INF:") || !up.contains("CODECS=\"HVC1") {
            continue;
        }
        let Some(res_pos) = up.find("RESOLUTION=") else {
            continue;
        };
        let after = &line[res_pos + "RESOLUTION=".len()..];
        let dims = after.split([',', ' ']).next().unwrap_or("");
        let Some((ws, hs)) = dims.split_once(['x', 'X']) else {
            continue;
        };
        let (Ok(w), Ok(h)) = (ws.parse::<i32>(), hs.parse::<i32>()) else {
            continue;
        };
        let Some(&uri) = lines[idx + 1..].iter().find(|l| !l.starts_with('#')) else {
            continue;
        };
        let score = (w * h, -(w.max(h)));
        if smallest_fallback
            .as_ref()
            .is_none_or(|((bw, _), _)| w * h < *bw)
        {
            smallest_fallback = Some((score, uri.to_string()));
        }
        if w.max(h) <= 720 && best_under_720.as_ref().is_none_or(|(b, _)| score > *b) {
            best_under_720 = Some((score, uri.to_string()));
        }
    }
    best_under_720.or(smallest_fallback).map(|(_, uri)| uri)
}

fn select_moderate_apple_avc_playlist(master_playlist: &str) -> Option<String> {
    let lines: Vec<&str> = rl_jvm::lines(master_playlist)
        .into_iter()
        .map(rl_jvm::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let mut best_under_720: Option<((i32, i32), String)> = None;
    for (idx, line) in lines.iter().enumerate() {
        let up = line.to_ascii_uppercase();
        if !up.starts_with("#EXT-X-STREAM-INF:") || !up.contains("CODECS=\"AVC1") {
            continue;
        }
        let Some(res_pos) = up.find("RESOLUTION=") else {
            continue;
        };
        let after = &line[res_pos + "RESOLUTION=".len()..];
        let dims = after.split([',', ' ']).next().unwrap_or("");
        let Some((ws, hs)) = dims.split_once(['x', 'X']) else {
            continue;
        };
        let (Ok(w), Ok(h)) = (ws.parse::<i32>(), hs.parse::<i32>()) else {
            continue;
        };
        if w.max(h) > 720 {
            continue;
        }
        let Some(&uri) = lines[idx + 1..].iter().find(|l| !l.starts_with('#')) else {
            continue;
        };
        let score = (w * h, -(w.max(h)));
        if best_under_720.as_ref().is_none_or(|(b, _)| score > *b) {
            best_under_720 = Some((score, uri.to_string()));
        }
    }
    best_under_720
        .map(|(_, uri)| uri)
        .or_else(|| select_compatible_apple_avc_playlist(master_playlist))
}

fn resolve_avc_mp4_from_hls(agent: &ureq::Agent, master_url: &str) -> Option<String> {
    let base = url::Url::parse(master_url).ok()?;
    let mut resp = agent
        .get(master_url)
        .header("User-Agent", app_user_agent())
        .call()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let master_text = resp.body_mut().read_to_string().ok()?;
    let rel_playlist = select_moderate_apple_avc_playlist(&master_text)?;
    let media_url = base.join(&rel_playlist).ok()?;
    let mut media_resp = agent
        .get(media_url.as_str())
        .header("User-Agent", app_user_agent())
        .call()
        .ok()?;
    if !media_resp.status().is_success() {
        return None;
    }
    let media_text = media_resp.body_mut().read_to_string().ok()?;
    let mut avc_matches_hevc = true;
    if let Some(hevc_rel) = first_apple_hevc_playlist(&master_text)
        && let Ok(hevc_url) = base.join(&hevc_rel)
        && let Ok(mut hevc_resp) = agent
            .get(hevc_url.as_str())
            .header("User-Agent", app_user_agent())
            .call()
        && hevc_resp.status().is_success()
        && let Ok(hevc_text) = hevc_resp.body_mut().read_to_string()
    {
        let avc_secs = hls_playlist_seconds(&media_text);
        let hevc_secs = hls_playlist_seconds(&hevc_text);
        avc_matches_hevc = avc_playlist_matches_hevc(avc_secs, hevc_secs);
    }
    if avc_matches_hevc && let Some(mp4_rel) = first_apple_mp4_path(&media_text) {
        return media_url.join(&mp4_rel).ok().map(|u| u.to_string());
    }
    None
}

fn resolve_moderate_mp4_from_hls(agent: &ureq::Agent, master_url: &str) -> Option<String> {
    let base = url::Url::parse(master_url).ok()?;
    let mut resp = agent
        .get(master_url)
        .header("User-Agent", app_user_agent())
        .call()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let master_text = resp.body_mut().read_to_string().ok()?;

    // 1. Prefer <=720p H.264/AVC rendition only when its duration matches the HEVC master loop.
    // Some older catalog entries (e.g. mixed-edition albums) have an unrelated AVC track whose
    // duration differs completely from the real HEVC animated artwork.
    if let Some(rel_playlist) = select_moderate_apple_avc_playlist(&master_text)
        && let Ok(media_url) = base.join(&rel_playlist)
        && let Ok(mut media_resp) = agent
            .get(media_url.as_str())
            .header("User-Agent", app_user_agent())
            .call()
        && media_resp.status().is_success()
        && let Ok(media_text) = media_resp.body_mut().read_to_string()
    {
        let mut avc_matches_hevc = true;
        if let Some(hevc_rel) = first_apple_hevc_playlist(&master_text)
            && let Ok(hevc_url) = base.join(&hevc_rel)
            && let Ok(mut hevc_resp) = agent
                .get(hevc_url.as_str())
                .header("User-Agent", app_user_agent())
                .call()
            && hevc_resp.status().is_success()
            && let Ok(hevc_text) = hevc_resp.body_mut().read_to_string()
        {
            let avc_secs = hls_playlist_seconds(&media_text);
            let hevc_secs = hls_playlist_seconds(&hevc_text);
            avc_matches_hevc = avc_playlist_matches_hevc(avc_secs, hevc_secs);
        }
        if avc_matches_hevc && let Some(mp4_rel) = first_apple_mp4_path(&media_text) {
            return media_url.join(&mp4_rel).ok().map(|u| u.to_string());
        }
    }

    // 2. Fallback to <=720p HEVC rendition instead of decoding raw 2160x2160.
    let hevc_rel = select_moderate_apple_hevc_playlist(&master_text)?;
    let hevc_url = base.join(&hevc_rel).ok()?;
    let mut hevc_resp = agent
        .get(hevc_url.as_str())
        .header("User-Agent", app_user_agent())
        .call()
        .ok()?;
    if !hevc_resp.status().is_success() {
        return None;
    }
    let hevc_text = hevc_resp.body_mut().read_to_string().ok()?;
    let mp4_rel = first_apple_mp4_path(&hevc_text)?;
    hevc_url.join(&mp4_rel).ok().map(|u| u.to_string())
}

fn is_plausible_mp4_bytes(prefix: &[u8]) -> bool {
    let trimmed = prefix
        .iter()
        .copied()
        .skip_while(|b| b.is_ascii_whitespace())
        .take(16)
        .collect::<Vec<u8>>();
    if trimmed.is_empty()
        || trimmed.starts_with(b"#EXTM3U")
        || trimmed.starts_with(b"<")
        || trimmed.starts_with(b"{")
    {
        return false;
    }
    prefix
        .windows(4)
        .take(32)
        .any(|w| w == b"ftyp" || w == b"moov" || w == b"styp")
}

fn prune_animated_artwork_cache(dir: &Path, max_files: usize) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut files = entries
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "mp4"))
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            let mtime = meta.modified().ok()?;
            Some((e.path(), mtime))
        })
        .collect::<Vec<_>>();
    if files.len() <= max_files {
        return;
    }
    files.sort_by_key(|(_, t)| *t);
    let remove_count = files.len().saturating_sub(max_files);
    for (path, _) in files.into_iter().take(remove_count) {
        let _ = fs::remove_file(path);
    }
}

fn cache_animated_mp4_to_disk(agent: &ureq::Agent, data_dir: &Path, mp4_url: &str) -> String {
    if Path::new(mp4_url).is_file() {
        return mp4_url.to_string();
    }
    let dir = data_dir.join("animated-artwork");
    let mut h1: u64 = 0xcbf2_9ce4_8422_2325;
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    for &b in mp4_url.as_bytes() {
        h1 ^= u64::from(b);
        h1 = h1.wrapping_mul(0x0100_0000_01b3);
        h2 = h2.wrapping_mul(31).wrapping_add(u64::from(b));
    }
    let file_path = dir.join(format!("{h1:016x}{h2:016x}.mp4"));
    if file_path.is_file()
        && fs::metadata(&file_path).is_ok_and(|m| m.len() > 1024)
        && let Ok(mut f) = fs::File::open(&file_path)
    {
        use std::io::Read as _;
        let mut head = [0_u8; 64];
        if let Ok(n) = f.read(&mut head)
            && is_plausible_mp4_bytes(&head[..n])
        {
            return file_path.to_string_lossy().into_owned();
        }
        let _ = fs::remove_file(&file_path);
    }
    if let Ok(mut resp) = agent
        .get(mp4_url)
        .header("User-Agent", app_user_agent())
        .call()
        && resp.status().is_success()
        && let Ok(bytes) = resp.body_mut().read_to_vec()
        && bytes.len() > 1024
        && is_plausible_mp4_bytes(&bytes[..bytes.len().min(64)])
    {
        let _ = fs::create_dir_all(&dir);
        if rl_store::storage::atomic_write(&file_path, &bytes).is_ok() {
            prune_animated_artwork_cache(&dir, 24);
            return file_path.to_string_lossy().into_owned();
        }
    }
    mp4_url.to_string()
}

pub fn artist_hero_banner_url(url: &str, window_width: f32) -> String {
    let target_w = if window_width <= 1280.0 {
        1280
    } else if window_width <= 1920.0 {
        1920
    } else {
        2560
    };
    let trimmed = url.trim();
    if let Some(pos) = trimmed.rfind("=w").or_else(|| trimmed.rfind("=s")) {
        format!("{}=w{target_w}", &trimmed[..pos])
    } else if let Some(pos) = trimmed.rfind("-w") {
        format!("{}-w{target_w}", &trimmed[..pos])
    } else {
        trimmed.to_string()
    }
}

fn trim_transparent_rgba(img: image::DynamicImage) -> Option<(Vec<u8>, u32, u32)> {
    let rgba_img = img.to_rgba8();
    let (w, h) = rgba_img.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    let mut min_x = w;
    let mut min_y = h;
    let mut max_x = 0_u32;
    let mut max_y = 0_u32;
    for y in 0..h {
        for x in 0..w {
            if rgba_img.get_pixel(x, y).0[3] > 8 {
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }
    if max_x < min_x || max_y < min_y {
        return Some((rgba_img.into_raw(), w, h));
    }
    let crop_w = max_x - min_x + 1;
    let crop_h = max_y - min_y + 1;
    let mut out = Vec::with_capacity((crop_w as usize) * (crop_h as usize) * 4);
    for y in min_y..=max_y {
        for x in min_x..=max_x {
            out.extend_from_slice(&rgba_img.get_pixel(x, y).0);
        }
    }
    Some((out, crop_w, crop_h))
}

fn fetch_artist_logo_rgba(
    agent: &ureq::Agent,
    data_dir: &Path,
    artist_name: &str,
) -> Option<(Vec<u8>, u32, u32)> {
    let key = logo_name_key(artist_name);
    if key.is_empty() {
        return None;
    }
    let dir = data_dir.join("artist-logos");
    let idx_path = dir.join("index.json");
    let mut index = load_logo_index(&idx_path);
    let now = now_ms();
    if let Some(entry) = index.get(&key) {
        if let Some(ref rel) = entry.file {
            let p = dir.join(rel);
            if now - entry.checked_at < FOUND_TTL_MS
                && p.is_file()
                && let Ok(bytes) = fs::read(&p)
                && let Ok(img) = image::load_from_memory(&bytes)
            {
                return trim_transparent_rgba(img);
            }
        } else if now - entry.checked_at < MISSING_TTL_MS {
            return None;
        }
    }

    let mut token = fetch_apple_music_web_token(agent, data_dir, false)?;
    let mut encoded_name = url::form_urlencoded::Serializer::new(String::new());
    encoded_name.append_pair("term", rl_jvm::trim(artist_name));
    let search_url = format!(
        "https://amp-api.music.apple.com/v1/catalog/us/search?{}&types=artists&limit=10&l=en-US",
        encoded_name.finish()
    );
    let call_get = |url: &str, tok: &str| -> Result<String, u16> {
        let Ok(mut resp) = agent
            .get(url)
            .header("Authorization", &format!("Bearer {tok}"))
            .header("Origin", "https://music.apple.com")
            .header("Referer", "https://music.apple.com/")
            .header("User-Agent", DEFAULT_USER_AGENT)
            .call()
        else {
            return Err(0);
        };
        let status = resp.status().as_u16();
        if status >= 400 {
            return Err(status);
        }
        resp.body_mut().read_to_string().map_err(|_| 0)
    };
    let search_json = match call_get(&search_url, &token) {
        Ok(s) => s,
        Err(401 | 403) => {
            token = fetch_apple_music_web_token(agent, data_dir, true)?;
            call_get(&search_url, &token).ok()?
        }
        Err(_) => return None,
    };

    let Some(apple_artist_id) = find_matching_artist_id(&search_json, artist_name) else {
        index.insert(
            key,
            ArtistLogoEntry {
                artist_id: None,
                file: None,
                checked_at: now,
            },
        );
        let _ = save_logo_index(&dir, &index);
        return None;
    };

    let details_url = format!(
        "https://amp-api.music.apple.com/v1/catalog/us/artists/{apple_artist_id}?extend=editorialArtwork"
    );
    let details_json = call_get(&details_url, &token).ok()?;
    let Some(logo_url) = extract_logo_url(&details_json) else {
        index.insert(
            key,
            ArtistLogoEntry {
                artist_id: Some(apple_artist_id),
                file: None,
                checked_at: now,
            },
        );
        let _ = save_logo_index(&dir, &index);
        return None;
    };

    let Ok(mut img_resp) = agent
        .get(&logo_url)
        .header("User-Agent", DEFAULT_USER_AGENT)
        .call()
    else {
        return None;
    };
    if !img_resp.status().is_success() {
        return None;
    }
    let bytes = img_resp.body_mut().read_to_vec().ok()?;
    let img = image::load_from_memory(&bytes).ok()?;
    let filename = format!("{apple_artist_id}.png");
    let _ = fs::create_dir_all(&dir);
    let _ = rl_store::storage::atomic_write(&dir.join(&filename), &bytes);
    index.insert(
        key,
        ArtistLogoEntry {
            artist_id: Some(apple_artist_id),
            file: Some(filename),
            checked_at: now,
        },
    );
    let _ = save_logo_index(&dir, &index);
    trim_transparent_rgba(img)
}

fn fetch_artist_top_songs_cached(
    ytm: &InnerTubeClient,
    data_dir: &Path,
    browse_id: &str,
    params: Option<&str>,
) -> Vec<Track> {
    let dir = data_dir.join("artist-top-songs");
    let key = format!(
        "{:x}.json",
        rl_jvm::java_string_hash_code(&format!("{browse_id}|{}", params.unwrap_or(""))) as u32
    );
    let cache_path = dir.join(key);
    let max_age = Duration::from_secs(7 * 24 * 60 * 60);
    if cache_path.is_file()
        && let Ok(meta) = fs::metadata(&cache_path)
        && meta
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|e| e < max_age)
        && let Ok(raw) = fs::read_to_string(&cache_path)
        && let Ok(cached) = serde_json::from_str::<Vec<Track>>(&raw)
        && !cached.is_empty()
    {
        return cached;
    }

    let resolved = ytm
        .browse_catalog_page_with_params(browse_id, "Playlist", params)
        .ok()
        .filter(|p| !p.tracks.is_empty())
        .or_else(|| {
            ytm.browse_catalog_page_with_params(browse_id, "ArtistSongs", params)
                .ok()
                .filter(|p| !p.tracks.is_empty())
        });
    if let Some(page) = resolved {
        let _ = fs::create_dir_all(&dir);
        if let Ok(bytes) = serde_json::to_vec(&page.tracks) {
            let _ = rl_store::storage::atomic_write(&cache_path, &bytes);
        }
        return page.tracks;
    }
    Vec::new()
}

fn resolve_album_official_audio(ytm: &InnerTubeClient, tracks: &[Track]) -> HashMap<String, Track> {
    let omv_ids: Vec<String> = tracks
        .iter()
        .filter(|t| t.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_OMV"))
        .map(|t| t.id.clone())
        .collect();
    if omv_ids.is_empty() {
        return HashMap::new();
    }
    thread::scope(|s| {
        let handles: Vec<_> = omv_ids
            .into_iter()
            .map(|id| {
                s.spawn(move || {
                    let mut root = serde_json::Map::new();
                    root.insert("context".into(), client_context("US", None, None));
                    root.insert("videoId".into(), Value::String(id.clone()));
                    let body = Value::Object(root).to_string();
                    let url = format!("https://music.youtube.com/youtubei/v1/next?key={API_KEY}");
                    let resp = ytm.post_json(&url, &body, false, None, false).ok()?;
                    for wrapper in find_objects(&resp, "playlistPanelVideoWrapperRenderer") {
                        if let Some(cp) = counterpart_from_wrapper(wrapper, &id)
                            && cp.track.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV")
                        {
                            return Some((id, cp.track));
                        }
                    }
                    None
                })
            })
            .collect();
        let mut out = HashMap::new();
        for h in handles {
            if let Ok(Some((id, rep))) = h.join() {
                out.insert(id, rep);
            }
        }
        out
    })
}

#[allow(clippy::too_many_arguments)]
fn query_boidu_animated_url(
    agent: &ureq::Agent,
    title: &str,
    artist: &str,
    clean_title: &str,
    primary_artist_val: &str,
    cand_title: &str,
    cand_artist: &str,
    cand_album: Option<&str>,
    duration_seconds: i64,
) -> (Option<String>, bool) {
    let mut qs = url::form_urlencoded::Serializer::new(String::new());
    qs.append_pair("s", cand_title);
    qs.append_pair("a", cand_artist);
    if let Some(album) = cand_album
        && !rl_jvm::is_blank(album)
    {
        qs.append_pair("albumName", album);
    }
    if duration_seconds > 0 {
        qs.append_pair("duration", &duration_seconds.to_string());
    }
    let url = format!("https://artwork.boidu.dev/?{}", qs.finish());
    let resp = match agent
        .get(&url)
        .header("User-Agent", app_user_agent())
        .call()
    {
        Ok(r) => r,
        Err(_) => return (None, true),
    };
    let status = resp.status().as_u16();
    if status >= 500 || status == 429 {
        return (None, true);
    }
    if !resp.status().is_success() {
        return (None, false);
    }
    let mut resp = resp;
    let Ok(body) = resp.body_mut().read_to_string() else {
        return (None, true);
    };
    let Ok(val) = serde_json::from_str::<Value>(&body) else {
        return (None, false);
    };
    let matched_title = val.get("name").and_then(Value::as_str).unwrap_or_default();
    let matched_artist = val
        .get("artist")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let title_ok = metadata_matches(title, matched_title)
        || (!rl_jvm::is_blank(clean_title) && metadata_matches(clean_title, matched_title));
    let artist_ok = metadata_matches(artist, matched_artist)
        || metadata_matches(primary_artist_val, matched_artist);
    if !title_ok || !artist_ok {
        return (None, false);
    }

    let is_ext = |u: &str, ext: &str| {
        u.split('?')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase()
            .ends_with(ext)
    };
    // On Android, prefer <=720p H.264/AVC HLS rendition first, then direct `.mp4`
    // (usually H.264) before falling back to HEVC HLS so MediaTek HW codecs don't reject 10-bit HEVC.
    if cfg!(target_os = "android") {
        for key in [
            "animated",
            "animatedVertical",
            "videoUrl",
            "videoUrlVertical",
        ] {
            if let Some(raw_url) = val.get(key).and_then(Value::as_str)
                && is_allowed_apple_video_url(raw_url)
                && is_ext(raw_url, ".m3u8")
                && let Some(avc_mp4) = resolve_avc_mp4_from_hls(agent, raw_url)
            {
                return (Some(avc_mp4), false);
            }
        }
        for key in ["videoUrl", "videoUrlVertical"] {
            if let Some(raw_url) = val.get(key).and_then(Value::as_str)
                && is_allowed_apple_video_url(raw_url)
                && is_ext(raw_url, ".mp4")
            {
                return (Some(raw_url.to_string()), false);
            }
        }
        for key in [
            "animated",
            "animatedVertical",
            "videoUrl",
            "videoUrlVertical",
        ] {
            if let Some(raw_url) = val.get(key).and_then(Value::as_str)
                && is_allowed_apple_video_url(raw_url)
                && is_ext(raw_url, ".m3u8")
                && let Some(mp4) = resolve_moderate_mp4_from_hls(agent, raw_url)
            {
                return (Some(mp4), false);
            }
        }
    } else {
        // Prefer <=720p HLS rendition first so Apple TV+ / Music 2160p HEVC masters don't stall
        // CPU decode on desktop; fall back to direct `.mp4` (`videoUrl`/`videoUrlVertical`) only if HLS fails.
        for key in [
            "animated",
            "animatedVertical",
            "videoUrl",
            "videoUrlVertical",
        ] {
            if let Some(raw_url) = val.get(key).and_then(Value::as_str)
                && is_allowed_apple_video_url(raw_url)
                && is_ext(raw_url, ".m3u8")
                && let Some(mp4) = resolve_moderate_mp4_from_hls(agent, raw_url)
            {
                return (Some(mp4), false);
            }
        }
        for key in ["videoUrl", "videoUrlVertical"] {
            if let Some(raw_url) = val.get(key).and_then(Value::as_str)
                && is_allowed_apple_video_url(raw_url)
                && is_ext(raw_url, ".mp4")
            {
                return (Some(raw_url.to_string()), false);
            }
        }
    }
    for key in [
        "videoUrl",
        "videoUrlVertical",
        "animated",
        "animatedVertical",
    ] {
        if let Some(raw_url) = val.get(key).and_then(Value::as_str)
            && is_allowed_apple_video_url(raw_url)
            && !is_ext(raw_url, ".m3u8")
        {
            return (Some(raw_url.to_string()), false);
        }
    }
    (None, false)
}

fn resolve_animated_artwork_url(
    agent: &ureq::Agent,
    track: &Track,
    data_dir: &Path,
) -> Option<String> {
    if rl_jvm::is_blank(&track.title) || rl_jvm::is_blank(&track.artist) {
        return None;
    }
    let key = artwork_cache_key(&track.title, &track.artist, &track.album, &track.streams);
    if let Ok(mut guard) = animated_artwork_cache().lock() {
        if let Some(cached) = guard.positive.get(&key).cloned() {
            guard.positive_lru.retain(|k| k != &key);
            guard.positive_lru.push_back(key.clone());
            return Some(cache_animated_mp4_to_disk(agent, data_dir, &cached));
        }
        if guard.definitive_misses.contains(&key) {
            return None;
        }
    }

    let clean_title = clean_video_noise(&track.title);
    let clean_album_base = if rl_jvm::is_blank(&track.album) {
        track.streams.as_str()
    } else {
        track.album.as_str()
    };
    let clean_album = clean_metadata_string(clean_album_base);
    let expected_title_versions = extract_version_tags(&clean_title);
    let album_extra_versions: Vec<_> = extract_version_tags(&clean_album)
        .difference(&expected_title_versions)
        .cloned()
        .collect();
    let should_lookup_itunes = rl_jvm::is_blank(&clean_album) || !album_extra_versions.is_empty();
    let mut itunes_album = if should_lookup_itunes {
        resolve_album_from_itunes(agent, &track.title, &track.artist)
    } else {
        None
    };

    let primary_artist_val = primary_artist(&track.artist);
    let candidates = build_query_candidates_offline(
        &track.title,
        &track.artist,
        &track.album,
        &track.streams,
        track.duration_ms,
        itunes_album.as_deref(),
    );

    let mut found_url: Option<String> = None;
    let mut had_transient_error = false;
    for cand in candidates {
        let (url_opt, transient) = query_boidu_animated_url(
            agent,
            &track.title,
            &track.artist,
            &clean_title,
            &primary_artist_val,
            &cand.title,
            &cand.artist,
            cand.album.as_deref(),
            i64::from(cand.duration_seconds),
        );
        had_transient_error |= transient;
        if let Some(u) = url_opt {
            found_url = Some(u);
            break;
        }
    }

    if found_url.is_none() {
        if itunes_album.is_none() {
            itunes_album = resolve_album_from_itunes(agent, &track.title, &track.artist);
        }
        if let Some(ref album_name) = itunes_album {
            let (url_opt, transient) = query_boidu_animated_url(
                agent,
                &track.title,
                &track.artist,
                &clean_title,
                &primary_artist_val,
                &clean_title,
                &primary_artist_val,
                Some(album_name),
                0,
            );
            had_transient_error |= transient;
            found_url = url_opt;
        }
    }

    if found_url.is_none() && had_transient_error {
        thread::sleep(Duration::from_millis(1_200));
        let retry_album = itunes_album
            .as_deref()
            .or((!rl_jvm::is_blank(&clean_album)).then_some(clean_album.as_str()));
        let (url_opt, transient) = query_boidu_animated_url(
            agent,
            &track.title,
            &track.artist,
            &clean_title,
            &primary_artist_val,
            &clean_title,
            &primary_artist_val,
            retry_album,
            0,
        );
        had_transient_error = transient;
        found_url = url_opt;
    }

    if let Some(ref remote_mp4) = found_url {
        let local_or_remote = cache_animated_mp4_to_disk(agent, data_dir, remote_mp4);
        if let Ok(mut guard) = animated_artwork_cache().lock() {
            guard.definitive_misses.remove(&key);
            guard.positive_lru.retain(|k| k != &key);
            guard.positive_lru.push_back(key.clone());
            guard.positive.insert(key, remote_mp4.clone());
            while guard.positive_lru.len() > 64 {
                if let Some(evict) = guard.positive_lru.pop_front() {
                    guard.positive.remove(&evict);
                }
            }
        }
        return Some(local_or_remote);
    }

    if !had_transient_error && let Ok(mut guard) = animated_artwork_cache().lock() {
        guard.definitive_misses.insert(key);
    }
    None
}

fn replace_google_size_param(url: &str, size_spec: &str) -> String {
    let has_digit_token = |rest: &str| {
        let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        digits > 0
            && rest[digits..]
                .chars()
                .next()
                .is_none_or(|c| c == '-' || c == '?' || c == '&')
    };
    if let Some(pos) = url.rfind("=w")
        && has_digit_token(&url[pos + 2..])
    {
        return format!("{}={size_spec}", &url[..pos]);
    }
    if let Some(pos) = url.rfind("-w")
        && has_digit_token(&url[pos + 2..])
    {
        return format!("{}-{size_spec}", &url[..pos]);
    }
    url.to_string()
}

fn w720_artwork_preferred(url: &str) -> String {
    replace_google_size_param(url, "w720-h720-l90-rj")
}

fn w544_artwork_fallback(url: &str) -> String {
    replace_google_size_param(url, "w544-h544-l90-rj")
}

fn w240_artwork_preferred(url: &str) -> String {
    replace_google_size_param(url, "w240-h240-l90-rj")
}

fn decode_file_uri(raw: &str) -> Option<std::path::PathBuf> {
    let trimmed = raw
        .strip_prefix("file:///")
        .or_else(|| raw.strip_prefix("file://"))?;
    let bytes = trimmed.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0_usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3])
            && let Ok(val) = u8::from_str_radix(hex, 16)
        {
            out.push(val);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(out).ok()?;
    #[allow(unused_mut)]
    let mut native = decoded.replace('/', std::path::MAIN_SEPARATOR_STR);
    #[cfg(unix)]
    if !native.starts_with('/') {
        native.insert(0, '/');
    }
    Some(std::path::PathBuf::from(native))
}

fn artwork_candidate_urls(url: &str, high_res: bool) -> Vec<String> {
    let repaired = rl_store::prefs::sanitize_migrated_url(url);
    let source = if repaired.is_empty() {
        url
    } else {
        repaired.as_str()
    };
    let norm = if let Some(rest) = source.strip_prefix("//") {
        format!("https://{rest}")
    } else {
        source.to_string()
    };
    let lower = norm.to_ascii_lowercase();
    let mut candidates = Vec::with_capacity(5);
    if lower.contains("i.ytimg.com") {
        candidates.push(norm.clone());
        let hq = if let Some(q) = norm.find('?') {
            let base = &norm[..q];
            base.replace("sddefault.jpg", "hqdefault.jpg")
                .replace("mqdefault.jpg", "hqdefault.jpg")
                .replace("default.jpg", "hqdefault.jpg")
        } else {
            norm.clone()
        };
        if !candidates.contains(&hq) {
            candidates.push(hq);
        }
        let hi = high_res_artwork_url(&norm);
        if !candidates.contains(&hi) {
            candidates.push(hi);
        }
    } else if (lower.contains("yt3.ggpht.com") || lower.contains("lh3.googleusercontent.com"))
        && let Some(pos) = norm.rfind("=s")
    {
        let after = &norm[pos + 2..];
        let digits_len = after.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len > 0 {
            let suffix = &after[digits_len..];
            let upgraded = format!("{}=s256{suffix}", &norm[..pos]);
            if !candidates.contains(&upgraded) {
                candidates.push(upgraded);
            }
        }
        if !candidates.contains(&norm) {
            candidates.push(norm.clone());
        }
        let s_rj = format!("{}=w544-h544-l90-rj", &norm[..pos]);
        if !candidates.contains(&s_rj) {
            candidates.push(s_rj);
        }
    } else if lower.contains("=w2560")
        || lower.contains("=w1920")
        || lower.contains("=w1600")
        || lower.contains("=w1440")
        || lower.contains("=w1280")
    {
        for cand in [norm.clone(), w544_artwork_fallback(&norm)] {
            if !cand.is_empty() && !candidates.contains(&cand) {
                candidates.push(cand);
            }
        }
    } else {
        let pref = if high_res {
            w720_artwork_preferred(&norm)
        } else {
            w240_artwork_preferred(&norm)
        };
        let mut s_rj = String::new();
        if let Some(pos) = norm.rfind("=s") {
            s_rj = format!("{}=w544-h544-l90-rj", &norm[..pos]);
        }
        for cand in [
            pref,
            w544_artwork_fallback(&norm),
            s_rj,
            norm.clone(),
            high_res_artwork_url(&norm),
        ] {
            if !cand.is_empty() && !candidates.contains(&cand) {
                candidates.push(cand);
            }
        }
    }
    candidates
}

fn fetch_and_decode_artwork(
    url: &str,
    high_res: bool,
    agent: &ureq::Agent,
    artwork_cache: &OfflineArtworkCache,
) -> Option<DecodedArtwork> {
    let trimmed = url.trim();
    if rl_jvm::is_blank(trimmed)
        || trimmed == rl_ytm::parse::DEFAULT_ARTWORK_URL
        || trimmed.contains("avatar_single_500.png")
    {
        return None;
    }

    let decoded = if trimmed.starts_with("file://") {
        let path = decode_file_uri(trimmed)?;
        let bytes = fs::read(&path).ok()?;
        if bytes.len() <= 64 {
            return None;
        }
        image::load_from_memory(&bytes).ok()?
    } else {
        let cache_key = format!("{:x}", rl_jvm::java_string_hash_code(trimmed) as u32);
        let cached_file = artwork_cache.file(&cache_key);
        let cached_decoded = if cached_file.is_file() {
            fs::read(&cached_file)
                .ok()
                .filter(|b| b.len() > 64)
                .and_then(|b| match image::load_from_memory(&b) {
                    Ok(img) => Some(img),
                    Err(_) => {
                        let _ = fs::remove_file(&cached_file);
                        None
                    }
                })
        } else {
            None
        };

        let usable_cache = cached_decoded.as_ref().is_some_and(|img| {
            if !high_res {
                return true;
            }
            let (cw, ch) = img.dimensions();
            cw.max(ch) >= 480
        });
        if usable_cache && let Some(img) = cached_decoded {
            img
        } else {
            let candidates = artwork_candidate_urls(trimmed, high_res);
            let mut loaded: Option<image::DynamicImage> = None;
            let mut had_transport_err = false;
            'outer: for cand in &candidates {
                for attempt in 0_u32..2 {
                    if attempt > 0 {
                        thread::sleep(Duration::from_millis(150));
                    }
                    let Ok(mut resp) = agent
                        .get(cand)
                        .header("User-Agent", DEFAULT_USER_AGENT)
                        .header("Accept", "image/jpeg,image/png,image/webp,*/*;q=0.8")
                        .call()
                    else {
                        had_transport_err = true;
                        continue;
                    };
                    if !resp.status().is_success() {
                        continue;
                    }
                    let Ok(downloaded) = resp.body_mut().read_to_vec() else {
                        had_transport_err = true;
                        continue;
                    };
                    if downloaded.len() <= 64 {
                        continue;
                    }
                    if let Ok(img) = image::load_from_memory(&downloaded) {
                        let _ = rl_store::storage::atomic_write(&cached_file, &downloaded);
                        loaded = Some(img);
                        break 'outer;
                    }
                }
            }
            if loaded.is_none() && had_transport_err {
                let fallback_agent = http_artwork_agent_any();
                'fallback: for cand in &candidates {
                    let Ok(mut resp) = fallback_agent
                        .get(cand)
                        .header("User-Agent", DEFAULT_USER_AGENT)
                        .header("Accept", "image/jpeg,image/png,image/webp,*/*;q=0.8")
                        .call()
                    else {
                        continue;
                    };
                    if !resp.status().is_success() {
                        continue;
                    }
                    let Ok(downloaded) = resp.body_mut().read_to_vec() else {
                        continue;
                    };
                    if downloaded.len() <= 64 {
                        continue;
                    }
                    if let Ok(img) = image::load_from_memory(&downloaded) {
                        let _ = rl_store::storage::atomic_write(&cached_file, &downloaded);
                        loaded = Some(img);
                        break 'fallback;
                    }
                }
            }
            loaded.or(cached_decoded)?
        }
    };
    // Exact KMP parity (`AmbientArtworkBackground.kt` SAMPLE = 48, `PlayerColorExtractor.kt` 48x48):
    // downsample the artwork to a 48x48 grid (2,304 pixels) before consuming/resizing `decoded`.
    let sample_rgba = decoded
        .resize_exact(48, 48, image::imageops::FilterType::Triangle)
        .to_rgba8();
    let mut argb_samples = Vec::with_capacity(48 * 48);
    for px in sample_rgba.pixels() {
        let [r, g, b, a] = px.0;
        let argb = (u32::from(a) << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b);
        argb_samples.push(argb);
    }
    let palette = extract_ambient_palette(&argb_samples);
    let accent_argb = extract_vibrant_argb(&argb_samples);

    let (orig_w, orig_h) = decoded.dimensions();
    let lower_trimmed = trimmed.to_ascii_lowercase();
    let is_wide_banner = lower_trimmed.contains("=w2560")
        || lower_trimmed.contains("=w1920")
        || lower_trimmed.contains("=w1600")
        || lower_trimmed.contains("=w1440")
        || lower_trimmed.contains("=w1280");
    let max_dim = if is_wide_banner {
        1280
    } else if high_res {
        640
    } else {
        184
    };
    let resized = if orig_w > max_dim || orig_h > max_dim {
        decoded.resize(max_dim, max_dim, image::imageops::FilterType::Triangle)
    } else {
        decoded
    };
    let rgba_img = resized.to_rgba8();
    let (w, h) = rgba_img.dimensions();
    let raw = rgba_img.into_raw();
    Some((raw, w, h, palette, accent_argb))
}

fn apple_music_token_cache() -> &'static Mutex<Option<String>> {
    static TOKEN: OnceLock<Mutex<Option<String>>> = OnceLock::new();
    TOKEN.get_or_init(|| Mutex::new(None))
}

fn musixmatch_token_cache() -> &'static Mutex<(Option<String>, u64)> {
    static TOKEN: OnceLock<Mutex<(Option<String>, u64)>> = OnceLock::new();
    TOKEN.get_or_init(|| Mutex::new((None, 0)))
}

fn fetch_apple_music_web_token(
    agent: &ureq::Agent,
    data_dir: &Path,
    force_refresh: bool,
) -> Option<String> {
    let file_path = data_dir.join("apple-music-token.txt");
    if !force_refresh {
        if let Ok(g) = apple_music_token_cache().lock()
            && let Some(ref tok) = *g
            && !tok.is_empty()
        {
            return Some(tok.clone());
        }
        if let Ok(saved) = fs::read_to_string(&file_path) {
            let trimmed = saved.trim().to_string();
            if trimmed.starts_with("eyJ") {
                if let Ok(mut g) = apple_music_token_cache().lock() {
                    *g = Some(trimmed.clone());
                }
                return Some(trimmed);
            }
        }
    }

    let mut home_resp = agent
        .get("https://beta.music.apple.com")
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
        )
        .call()
        .ok()?;
    let home_html = home_resp.body_mut().read_to_string().ok()?;
    let start = home_html.find("/assets/index~")?;
    let rest = &home_html[start..];
    let end = rest.find(".js").map(|i| i + 3)?;
    let script_url = format!("https://beta.music.apple.com{}", &rest[..end]);
    let mut js_resp = agent
        .get(&script_url)
        .header(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
        )
        .call()
        .ok()?;
    let script = js_resp.body_mut().read_to_string().ok()?;
    let token = find_web_token(&script)?;
    if let Ok(mut g) = apple_music_token_cache().lock() {
        *g = Some(token.clone());
    }
    let _ = rl_store::storage::atomic_write(&file_path, token.as_bytes());
    Some(token)
}

fn split_writer_names(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split([',', '&', '/', ';']) {
        let name = rl_jvm::trim(part);
        if !rl_jvm::is_blank(name)
            && !out
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(name))
        {
            out.push(name.to_string());
        }
    }
    out
}

fn search_apple_candidates_with_writers(
    agent: &ureq::Agent,
    data_dir: &Path,
    track: &Track,
    variant_title: &str,
    variant_artist: &str,
) -> (Vec<AppleLyricsCandidate>, HashMap<String, Vec<String>>) {
    let mut token = match fetch_apple_music_web_token(agent, data_dir, false) {
        Some(t) => t,
        None => return (Vec::new(), HashMap::new()),
    };
    let query = format!("{variant_title} {variant_artist}");
    let q_enc = url::form_urlencoded::byte_serialize(query.as_bytes()).collect::<String>();
    let url = format!(
        "https://amp-api.music.apple.com/v1/catalog/us/search?term={q_enc}&types=songs&limit=25&l=en-US&platform=web&format%5Bresources%5D=map&include%5Bsongs%5D=artists"
    );

    let call_search = |tok: &str| -> Option<(u16, Value)> {
        let mut resp = agent
            .get(&url)
            .header("Authorization", &format!("Bearer {tok}"))
            .header("Origin", "https://music.apple.com")
            .header("Referer", "https://music.apple.com/")
            .header(
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36",
            )
            .call()
            .ok()?;
        let status = resp.status().as_u16();
        let body = resp.body_mut().read_to_string().ok()?;
        let val = serde_json::from_str::<Value>(&body).ok()?;
        Some((status, val))
    };

    let root = match call_search(&token) {
        Some((status, val)) if (200..300).contains(&status) => val,
        _ => {
            token = match fetch_apple_music_web_token(agent, data_dir, true) {
                Some(t) => t,
                None => return (Vec::new(), HashMap::new()),
            };
            match call_search(&token) {
                Some((status, val)) if (200..300).contains(&status) => val,
                _ => return (Vec::new(), HashMap::new()),
            }
        }
    };

    let Some(resources) = root
        .get("resources")
        .and_then(|r| r.get("songs"))
        .and_then(Value::as_object)
    else {
        return (Vec::new(), HashMap::new());
    };
    let Some(ids) = root
        .get("results")
        .and_then(|r| r.get("songs"))
        .and_then(|s| s.get("data"))
        .and_then(Value::as_array)
    else {
        return (Vec::new(), HashMap::new());
    };

    let mut matched = Vec::new();
    let mut writers_by_id: HashMap<String, Vec<String>> = HashMap::new();
    for item in ids {
        let Some(id) = item.get("id").and_then(Value::as_str) else {
            continue;
        };
        let Some(attrs) = resources
            .get(id)
            .and_then(|s| s.get("attributes"))
            .and_then(Value::as_object)
        else {
            continue;
        };
        let cand = AppleLyricsCandidate {
            id: id.to_string(),
            title: attrs
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            artist: attrs
                .get("artistName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            album: attrs
                .get("albumName")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            duration_ms: attrs
                .get("durationInMillis")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        };
        let title_ok = titles_refer_to_same_song(variant_title, &cand.title)
            || titles_refer_to_same_song(
                &han_to_traditional(variant_title),
                &han_to_traditional(&cand.title),
            );
        let artist_ok = artists_refer_to_same_artist(variant_artist, &cand.artist)
            || artists_refer_to_same_artist(
                &han_to_traditional(variant_artist),
                &han_to_traditional(&cand.artist),
            );
        if title_ok && artist_ok {
            if let Some(comp) = attrs.get("composerName").and_then(Value::as_str) {
                let names = split_writer_names(comp);
                if !names.is_empty() {
                    writers_by_id.insert(cand.id.clone(), names);
                }
            }
            matched.push(cand);
        }
    }

    matched.sort_by(|a, b| {
        let sa = score_candidate(
            &track.title,
            &track.artist,
            &track.album,
            track.duration_ms,
            a,
        );
        let sb = score_candidate(
            &track.title,
            &track.artist,
            &track.album,
            track.duration_ms,
            b,
        );
        sb.cmp(&sa)
    });
    (matched, writers_by_id)
}

fn fetch_paxsenix_candidates(
    agent: &ureq::Agent,
    data_dir: &Path,
    track: &Track,
    limit: usize,
) -> Vec<String> {
    fetch_paxsenix_candidates_with_writers(agent, data_dir, track, limit)
        .into_iter()
        .map(|(lyrics, _)| lyrics)
        .collect()
}

fn fetch_paxsenix_candidates_with_writers(
    agent: &ureq::Agent,
    data_dir: &Path,
    track: &Track,
    limit: usize,
) -> Vec<(String, Vec<String>)> {
    let mut apple_ids = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut apple_writers: HashMap<String, Vec<String>> = HashMap::new();
    for v in lyrics_query_variants(&track.title, &track.artist) {
        let (cands, wmap) =
            search_apple_candidates_with_writers(agent, data_dir, track, &v.title, &v.artist);
        for (id, writers) in wmap {
            apple_writers.entry(id).or_insert(writers);
        }
        for cand in cands {
            if seen_ids.insert(cand.id.clone()) {
                apple_ids.push(cand.id);
            }
        }
        if apple_ids.len() >= limit {
            break;
        }
    }

    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for id in apple_ids.into_iter().take(limit) {
        let url = format!("https://lyrics.paxsenix.org/apple-music/lyrics?id={id}");
        for attempt in 0..3 {
            let resp = agent
                .get(&url)
                .header("User-Agent", app_user_agent())
                .call();
            match resp {
                Ok(mut r) if r.status().as_u16() == 200 => {
                    if let Ok(body) = r.body_mut().read_to_string()
                        && let Ok(val) = serde_json::from_str::<Value>(&body)
                        && let Some(lyrics) = parse_paxsenix_response(&val)
                    {
                        let mut writers = extract_paxsenix_songwriters(&val);
                        if writers.is_empty()
                            && let Some(aw) = apple_writers.get(&id)
                        {
                            writers = aw.clone();
                        }
                        out.push((lyrics, writers));
                    }
                    break;
                }
                Ok(r) if matches!(r.status().as_u16(), 429 | 502 | 503 | 504) && attempt < 2 => {
                    thread::sleep(Duration::from_millis(1_200 + 800 * attempt));
                }
                Err(_) if attempt < 2 => {
                    thread::sleep(Duration::from_millis(1_200 + 800 * attempt));
                }
                _ => break,
            }
        }
        if let Some((first, _)) = out.first()
            && lyrics_timing_priority(first) >= 1_000_000
            && out.len() >= limit
        {
            break;
        }
    }
    out.sort_by_key(|(l, _)| std::cmp::Reverse(lyrics_timing_priority(l)));
    out
}

fn fetch_better_lyrics_for_track(agent: &ureq::Agent, track: &Track) -> Option<String> {
    fetch_better_lyrics_with_writers(agent, track).map(|(l, _)| l)
}

fn fetch_better_lyrics_with_writers(
    agent: &ureq::Agent,
    track: &Track,
) -> Option<(String, Vec<String>)> {
    let mut best: Option<(String, Vec<String>)> = None;
    for v in lyrics_query_variants(&track.title, &track.artist) {
        let s_enc = url::form_urlencoded::byte_serialize(v.title.as_bytes()).collect::<String>();
        let a_enc = url::form_urlencoded::byte_serialize(v.artist.as_bytes()).collect::<String>();
        let mut url = format!("https://lyrics-api.boidu.dev/getLyrics?s={s_enc}&a={a_enc}");
        if track.duration_ms > 0 {
            url.push_str(&format!("&d={}", track.duration_ms / 1_000));
        }
        if !rl_jvm::is_blank(&track.album) {
            let al_enc =
                url::form_urlencoded::byte_serialize(track.album.as_bytes()).collect::<String>();
            url.push_str(&format!("&al={al_enc}"));
        }
        if let Ok(mut resp) = agent
            .get(&url)
            .header("User-Agent", "Mozilla/5.0 (Windows NT 10.0; Win64; x64)")
            .call()
            && resp.status().is_success()
            && let Ok(body) = resp.body_mut().read_to_string()
            && let Ok(val) = serde_json::from_str::<Value>(&body)
            && let Some(lrc) = parse_better_lyrics_response(&val)
        {
            let writers = extract_better_lyrics_songwriters(&val);
            let take = best.as_ref().is_none_or(|(cur, cur_w)| {
                let p_new = lyrics_timing_priority(&lrc);
                let p_cur = lyrics_timing_priority(cur);
                p_new > p_cur || (p_new == p_cur && cur_w.is_empty() && !writers.is_empty())
            });
            if take {
                best = Some((lrc, writers));
            }
            if best
                .as_ref()
                .is_some_and(|(l, _)| lyrics_timing_priority(l) >= 1_000_000)
            {
                break;
            }
        }
    }
    best
}

fn musixmatch_call(
    agent: &ureq::Agent,
    method: &str,
    token: Option<&str>,
    params: &[(&str, String)],
) -> Option<rl_lyrics::providers::MusixmatchMessage> {
    let mut qs = url::form_urlencoded::Serializer::new(String::new());
    qs.append_pair("app_id", "android-player-v1.0");
    qs.append_pair("format", "json");
    if let Some(tok) = token {
        qs.append_pair("usertoken", tok);
    }
    for (k, v) in params {
        qs.append_pair(k, v);
    }
    let url = format!(
        "https://apic.musixmatch.com/ws/1.1/{method}?{}",
        qs.finish()
    );
    let mut resp = agent
        .get(&url)
        .header(
            "User-Agent",
            "Dalvik/2.1.0 (Linux; U; Android 13; Pixel 6 Build/TQ3A.230805.001)",
        )
        .call()
        .ok()?;
    let body = resp.body_mut().read_to_string().ok()?;
    parse_musixmatch_message(&body)
}

fn musixmatch_token(
    agent: &ureq::Agent,
    data_dir: &Path,
    renewing: Option<&str>,
) -> Option<String> {
    let file_path = data_dir.join("musixmatch-token.txt");
    let now = now_secs();
    {
        let Ok(mut guard) = musixmatch_token_cache().lock() else {
            return None;
        };
        if renewing.is_none() {
            if valid_musixmatch_token(guard.0.as_deref()) {
                return guard.0.clone();
            }
            if let Ok(saved) = fs::read_to_string(&file_path) {
                let tok = saved.trim().to_string();
                if valid_musixmatch_token(Some(&tok)) {
                    guard.0 = Some(tok.clone());
                    return Some(tok);
                }
            }
        } else if valid_musixmatch_token(guard.0.as_deref()) && guard.0.as_deref() != renewing {
            return guard.0.clone();
        }
        if now < guard.1 {
            return None;
        }
    }

    let guid = format!("{:016x}", now_ms() as u64 ^ 0x5A17_9C31_4B8D_2219);
    let minted = musixmatch_call(agent, "token.get", None, &[("guid", guid)])
        .filter(|m| m.status == 200)
        .and_then(|m| m.body)
        .and_then(|b| {
            b.get("user_token")
                .and_then(Value::as_str)
                .map(str::to_string)
        });

    let Ok(mut guard) = musixmatch_token_cache().lock() else {
        return minted.filter(|t| valid_musixmatch_token(Some(t.as_str())));
    };
    if let Some(tok) = minted.filter(|t| valid_musixmatch_token(Some(t.as_str()))) {
        guard.0 = Some(tok.clone());
        let _ = rl_store::storage::atomic_write(&file_path, tok.as_bytes());
        Some(tok)
    } else {
        guard.1 = now_secs().saturating_add(600);
        None
    }
}

fn musixmatch_authorized(
    agent: &ureq::Agent,
    data_dir: &Path,
    method: &str,
    params: &[(&str, String)],
) -> Option<rl_lyrics::providers::MusixmatchMessage> {
    let tok = musixmatch_token(agent, data_dir, None)?;
    let msg = musixmatch_call(agent, method, Some(&tok), params)?;
    if msg.status == 401 && msg.hint.as_deref() == Some("renew") {
        let renewed = musixmatch_token(agent, data_dir, Some(&tok))?;
        return musixmatch_call(agent, method, Some(&renewed), params);
    }
    Some(msg)
}

fn fetch_musixmatch_candidates_for_track(
    agent: &ureq::Agent,
    data_dir: &Path,
    track: &Track,
    include_plain: bool,
) -> Vec<String> {
    let mut found = Vec::new();
    for v in lyrics_query_variants(&track.title, &track.artist) {
        let mut match_params = vec![("q_track", v.title.clone()), ("q_artist", v.artist.clone())];
        if track.duration_ms > 0 {
            match_params.push(("q_duration", (track.duration_ms / 1_000).to_string()));
        }
        let Some(match_msg) =
            musixmatch_authorized(agent, data_dir, "matcher.track.get", &match_params)
        else {
            continue;
        };
        let Some(matched) =
            parse_musixmatch_track_match(&match_msg, &v.title, &v.artist, track.duration_ms)
        else {
            continue;
        };
        let cid = matched.commontrack_id.to_string();
        if matched.has_richsync
            && let Some(msg) = musixmatch_authorized(
                agent,
                data_dir,
                "track.richsync.get",
                &[("commontrack_id", cid.clone())],
            )
            && msg.status == 200
            && let Some(body) = msg
                .body
                .as_ref()
                .and_then(|b| b.get("richsync"))
                .and_then(|r| r.get("richsync_body"))
                .and_then(Value::as_str)
            && let Some(lrc) = musixmatch_richsync_to_lrc(body)
        {
            found.push(lrc);
        }
        if matched.has_subtitles
            && (found.is_empty() || include_plain)
            && let Some(msg) = musixmatch_authorized(
                agent,
                data_dir,
                "track.subtitle.get",
                &[
                    ("commontrack_id", cid.clone()),
                    ("subtitle_format", "lrc".to_string()),
                ],
            )
            && msg.status == 200
            && let Some(sub) = msg
                .body
                .as_ref()
                .and_then(|b| b.get("subtitle"))
                .and_then(|s| s.get("subtitle_body"))
                .and_then(Value::as_str)
            && lyrics_timing_priority(sub) >= 500_000
        {
            found.push(sub.to_string());
        }
        if include_plain
            && matched.has_lyrics
            && let Some(msg) = musixmatch_authorized(
                agent,
                data_dir,
                "track.lyrics.get",
                &[("commontrack_id", cid)],
            )
            && msg.status == 200
            && let Some(lyr_obj) = msg
                .body
                .as_ref()
                .and_then(|b| b.get("lyrics"))
                .and_then(Value::as_object)
            && lyr_obj.get("restricted").and_then(Value::as_str) != Some("1")
            && let Some(raw_plain) = lyr_obj.get("lyrics_body").and_then(Value::as_str)
            && let Some(clean) = clean_musixmatch_plain_lyrics(raw_plain)
        {
            found.push(clean);
        }
        if !found.is_empty() && !include_plain {
            break;
        }
    }
    found
}

fn fetch_kugou_for_track(agent: &ureq::Agent, track: &Track, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    for v in lyrics_query_variants(&track.title, &track.artist) {
        let q = format!("{} {}", v.artist, v.title);
        let q_enc = url::form_urlencoded::byte_serialize(q.as_bytes()).collect::<String>();
        let dur_ms = track.duration_ms.max(0);
        let search_url = format!(
            "https://lyrics.kugou.com/search?ver=1&man=yes&client=pc&keyword={q_enc}&duration={dur_ms}&hash="
        );
        if let Ok(mut resp) = agent.get(&search_url).call()
            && resp.status().is_success()
            && let Ok(body) = resp.body_mut().read_to_string()
        {
            for (id, access_key) in parse_kugou_search_candidates(&body, &v.title, &v.artist)
                .into_iter()
                .take(limit)
            {
                let dl_url = format!(
                    "https://lyrics.kugou.com/download?ver=1&client=pc&id={id}&accesskey={access_key}&fmt=lrc&charset=utf8"
                );
                if let Ok(mut dl_resp) = agent.get(&dl_url).call()
                    && let Ok(dl_body) = dl_resp.body_mut().read_to_string()
                    && let Some(lyrics) = decode_kugou_download(&dl_body)
                {
                    out.push(lyrics);
                    if out.len() >= limit {
                        return out;
                    }
                }
            }
        }
    }
    out
}

const LRC_RED_USER_AGENT: &str = "RecordLabs/3.0.0 (https://github.com/Byonkiee/Record-Labs)";

fn fetch_lrc_red_candidates_with_writers(
    agent: &ureq::Agent,
    track: &Track,
    limit: usize,
) -> Vec<(String, Vec<String>)> {
    let max_items = limit.max(1);
    let mut merged: Vec<(i32, LrcRedHit)> = Vec::new();
    let mut seen_isrc = HashSet::new();
    let secs = (track.duration_ms.max(0) as f64) / 1000.0;

    for v in lyrics_query_variants(&track.title, &track.artist)
        .into_iter()
        .take(2)
    {
        let title_enc =
            url::form_urlencoded::byte_serialize(v.title.as_bytes()).collect::<String>();
        let artist_enc =
            url::form_urlencoded::byte_serialize(v.artist.as_bytes()).collect::<String>();
        let q_raw = if rl_jvm::is_blank(&v.artist) {
            v.title.clone()
        } else {
            format!("{} {}", v.title, v.artist)
        };
        let q_enc = url::form_urlencoded::byte_serialize(q_raw.as_bytes()).collect::<String>();
        let search_url = format!("https://lrc.red/search.json?q={q_enc}");
        let match_url = if secs > 1.0 {
            format!(
                "https://lrc.red/match.json?title={title_enc}&artist={artist_enc}&duration={secs:.1}"
            )
        } else {
            format!("https://lrc.red/match.json?title={title_enc}&artist={artist_enc}")
        };
        let mut query_urls = vec![search_url, match_url];
        for url in query_urls.drain(..) {
            if let Ok(mut resp) = agent
                .get(&url)
                .header("User-Agent", LRC_RED_USER_AGENT)
                .header("Accept", "application/json")
                .call()
                && resp.status().is_success()
                && let Ok(body) = resp.body_mut().read_to_string()
            {
                for hit in parse_lrc_red_hits(&body, &v.title, &v.artist, track.duration_ms) {
                    let key = hit.isrc.to_ascii_uppercase();
                    if !seen_isrc.insert(key) {
                        continue;
                    }
                    let cand = AppleLyricsCandidate {
                        id: hit.isrc.clone(),
                        title: hit.title.clone(),
                        artist: hit.artist.clone(),
                        album: hit.album.clone(),
                        duration_ms: hit.duration_ms,
                    };
                    let score = score_candidate(
                        &track.title,
                        &track.artist,
                        &track.album,
                        track.duration_ms,
                        &cand,
                    );
                    merged.push((score, hit));
                }
            }
        }
        // Fallback: stylized artist names (e.g. "A$AP Rocky") or mashups sometimes miss when
        // combined with title in `/search.json?q={title} {artist}`. Query title-only and still
        // validate strictly with `parse_lrc_red_hits`.
        if merged.is_empty() && !rl_jvm::is_blank(&v.artist) {
            let title_search_url = format!("https://lrc.red/search.json?q={title_enc}");
            if let Ok(mut resp) = agent
                .get(&title_search_url)
                .header("User-Agent", LRC_RED_USER_AGENT)
                .header("Accept", "application/json")
                .call()
                && resp.status().is_success()
                && let Ok(body) = resp.body_mut().read_to_string()
            {
                for hit in parse_lrc_red_hits(&body, &v.title, &v.artist, track.duration_ms) {
                    let key = hit.isrc.to_ascii_uppercase();
                    if !seen_isrc.insert(key) {
                        continue;
                    }
                    let cand = AppleLyricsCandidate {
                        id: hit.isrc.clone(),
                        title: hit.title.clone(),
                        artist: hit.artist.clone(),
                        album: hit.album.clone(),
                        duration_ms: hit.duration_ms,
                    };
                    let score = score_candidate(
                        &track.title,
                        &track.artist,
                        &track.album,
                        track.duration_ms,
                        &cand,
                    );
                    merged.push((score, hit));
                }
            }
        }
        if !merged.is_empty() && max_items == 1 {
            break;
        }
    }

    merged.sort_by_key(|(s, _)| std::cmp::Reverse(*s));
    let mut out = Vec::new();
    let mut seen_lyrics = HashSet::new();
    for (_, hit) in merged.into_iter().take(max_items.saturating_add(1)) {
        let isrc_enc =
            url::form_urlencoded::byte_serialize(hit.isrc.as_bytes()).collect::<String>();
        let ttml_url = format!("https://lrc.red/s/{isrc_enc}.ttml");
        let ttml_body = agent
            .get(&ttml_url)
            .header("User-Agent", LRC_RED_USER_AGENT)
            .call()
            .ok()
            .filter(|r| r.status().is_success())
            .and_then(|mut r| r.body_mut().read_to_string().ok());
        let parsed_ttml = parse_lrc_red_lyrics_payload(ttml_body.as_deref(), None);
        let parsed = if parsed_ttml.is_some() {
            parsed_ttml
        } else {
            let lrc_url = format!("https://lrc.red/s/{isrc_enc}.lrc");
            let lrc_body = agent
                .get(&lrc_url)
                .header("User-Agent", LRC_RED_USER_AGENT)
                .call()
                .ok()
                .filter(|r| r.status().is_success())
                .and_then(|mut r| r.body_mut().read_to_string().ok());
            parse_lrc_red_lyrics_payload(None, lrc_body.as_deref())
        };
        if let Some((lyrics, writers)) = parsed
            && seen_lyrics.insert(lyrics.clone())
        {
            out.push((lyrics, writers));
            if out.len() >= max_items {
                break;
            }
        }
    }
    out
}

fn fetch_lrclib_for_track(agent: &ureq::Agent, track: &Track, limit: usize) -> Vec<String> {
    let mut out = Vec::new();
    let secs = (track.duration_ms / 1000).max(0);
    for v in lyrics_query_variants(&track.title, &track.artist) {
        let title_enc =
            url::form_urlencoded::byte_serialize(v.title.as_bytes()).collect::<String>();
        let artist_enc =
            url::form_urlencoded::byte_serialize(v.artist.as_bytes()).collect::<String>();
        let get_url = if secs > 0 {
            format!(
                "https://lrclib.net/api/get?track_name={title_enc}&artist_name={artist_enc}&duration={secs}"
            )
        } else {
            format!("https://lrclib.net/api/get?track_name={title_enc}&artist_name={artist_enc}")
        };
        if let Ok(mut resp) = agent
            .get(&get_url)
            .header("User-Agent", "RecordLabs-Rust/0.2")
            .call()
            && resp.status().is_success()
            && let Ok(body) = resp.body_mut().read_to_string()
            && let Some(lyrics) = parse_lrclib_get(&body, &v.title, &v.artist)
        {
            out.push(lyrics);
            if limit == 1 {
                return out;
            }
        }
        let search_url = format!(
            "https://lrclib.net/api/search?track_name={title_enc}&artist_name={artist_enc}"
        );
        if let Ok(mut resp) = agent
            .get(&search_url)
            .header("User-Agent", "RecordLabs-Rust/0.2")
            .call()
            && resp.status().is_success()
            && let Ok(body) = resp.body_mut().read_to_string()
        {
            for lyrics in parse_lrclib_search(&body, &v.title, &v.artist) {
                if !out.contains(&lyrics) {
                    out.push(lyrics);
                }
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out
}

fn fetch_youtube_music_lyrics(ytm: &InnerTubeClient, video_id: &str) -> Option<String> {
    if rl_jvm::is_blank(video_id) {
        return None;
    }
    let next_url =
        format!("https://music.youtube.com/youtubei/v1/next?key={API_KEY}&prettyPrint=false");
    let next_body = json!({
        "context": client_context("US", None, None),
        "videoId": video_id,
        "isAudioOnly": true,
    })
    .to_string();
    let next_json = ytm
        .post_json(&next_url, &next_body, true, None, false)
        .ok()?;
    let lyrics_browse_id = find_objects(&next_json, "tabRenderer")
        .into_iter()
        .find_map(|tab| {
            let browse_id = tab
                .get("endpoint")
                .and_then(|e| e.get("browseEndpoint"))
                .and_then(|b| b.get("browseId"))
                .and_then(Value::as_str)?;
            let is_lyrics_tab = tab
                .get("title")
                .and_then(Value::as_str)
                .is_some_and(|t| t.eq_ignore_ascii_case("lyrics"))
                || browse_id.starts_with("MPLYt");
            if is_lyrics_tab {
                Some(browse_id.to_string())
            } else {
                None
            }
        })?;

    let browse_url =
        format!("https://music.youtube.com/youtubei/v1/browse?key={API_KEY}&prettyPrint=false");
    let body = browse_body(
        client_context("US", None, None),
        Some(&lyrics_browse_id),
        None,
        None,
    );
    let browse_json = ytm.post_json(&browse_url, &body, true, None, false).ok()?;
    for shelf in find_objects(&browse_json, "musicDescriptionShelfRenderer") {
        if let Some(desc) = shelf.get("description") {
            let text = all_run_text(desc);
            let trimmed = rl_jvm::trim(&text);
            if !rl_jvm::is_blank(trimmed) {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

fn save_lyrics_cache(cache_path: &Path, res: &LyricsResult) {
    let _ = rl_store::storage::atomic_write(cache_path, format_cache_entry(res).as_bytes());
}

fn resolve_songwriters_fallback(
    agent: &ureq::Agent,
    data_dir: &Path,
    track: &Track,
) -> Vec<String> {
    // 1) LRC.RED TTML `<sourceMetadata><songwriters>` includes full credits even on mashups/remixes.
    for (_, writers) in fetch_lrc_red_candidates_with_writers(agent, track, 2) {
        if !writers.is_empty() {
            return writers;
        }
    }
    // 2) Apple Music catalog `composerName`.
    for v in lyrics_query_variants(&track.title, &track.artist) {
        let (cands, wmap) =
            search_apple_candidates_with_writers(agent, data_dir, track, &v.title, &v.artist);
        for cand in cands {
            if let Some(writers) = wmap.get(&cand.id)
                && !writers.is_empty()
            {
                return writers.clone();
            }
        }
    }
    // 3) BetterLyrics metadata fallback.
    if let Some((_, writers)) = fetch_better_lyrics_with_writers(agent, track)
        && !writers.is_empty()
    {
        return writers;
    }
    Vec::new()
}

fn has_non_latin_script(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x0370..=0x03FF // Greek
                | 0x0400..=0x04FF // Cyrillic
                | 0x0590..=0x05FF // Hebrew
                | 0x0600..=0x06FF // Arabic
                | 0x0900..=0x097F // Devanagari
                | 0x0E00..=0x0E7F // Thai
                | 0x1100..=0x11FF // Hangul Jamo
                | 0x3040..=0x309F // Hiragana
                | 0x30A0..=0x30FF // Katakana
                | 0x3130..=0x318F // Hangul Compatibility Jamo
                | 0x3400..=0x4DBF // CJK Extension A
                | 0x4E00..=0x9FFF // CJK Unified Ideographs
                | 0xAC00..=0xD7AF // Hangul Syllables
                | 0xF900..=0xFAFF // CJK Compatibility Ideographs
                | 0xFF65..=0xFF9F // Halfwidth Katakana
        )
    })
}

fn is_noise_latin_tag(seg: &str) -> bool {
    let lower = seg.trim().to_ascii_lowercase();
    lower.is_empty()
        || lower.starts_with("feat.")
        || lower.starts_with("feat ")
        || lower.starts_with("ft.")
        || lower.starts_with("ft ")
        || matches!(
            lower.as_str(),
            "mv" | "pv"
                | "ver"
                | "ver."
                | "version"
                | "official"
                | "official video"
                | "official mv"
                | "official audio"
                | "music video"
                | "lyric video"
                | "lyrics"
                | "audio"
                | "video"
                | "live"
                | "remaster"
                | "remastered"
        )
}

fn is_clean_latin_segment(seg: &str) -> bool {
    let trimmed = seg.trim();
    trimmed.chars().any(|c| c.is_ascii_alphabetic())
        && !has_non_latin_script(trimmed)
        && !is_noise_latin_tag(trimmed)
}

fn extract_latin_segment(s: &str) -> Option<String> {
    let trimmed = s.trim();
    if trimmed.is_empty() || !has_non_latin_script(trimmed) {
        return None;
    }

    for (open, close) in [('(', ')'), ('[', ']'), ('（', '）'), ('【', '】')] {
        let mut search_from = 0usize;
        while let Some(rel_start) = trimmed[search_from..].find(open) {
            let start = search_from + rel_start + open.len_utf8();
            let Some(rel_end) = trimmed[start..].find(close) else {
                break;
            };
            let inner = trimmed[start..start + rel_end].trim();
            if is_clean_latin_segment(inner) {
                return Some(inner.to_string());
            }
            search_from = start + rel_end + close.len_utf8();
        }
    }

    for delim in [" / ", "/", " | ", " - "] {
        if trimmed.contains(delim) {
            let parts: Vec<&str> = trimmed.split(delim).map(str::trim).collect();
            let has_non_latin = parts.iter().any(|p| has_non_latin_script(p));
            if has_non_latin
                && let Some(latin_part) = parts.into_iter().find(|p| is_clean_latin_segment(p))
            {
                return Some(latin_part.to_string());
            }
        }
    }

    None
}

fn lookup_itunes_alphabetical_metadata(
    agent: &ureq::Agent,
    track: &Track,
) -> Option<(String, String)> {
    let query = format!("{} {}", track.title.trim(), track.artist.trim());
    let trimmed_q = query.trim();
    if trimmed_q.is_empty() {
        return None;
    }
    let enc = url::form_urlencoded::byte_serialize(trimmed_q.as_bytes()).collect::<String>();
    let url = format!("https://itunes.apple.com/search?term={enc}&entity=song&country=US&limit=5");
    let mut resp = agent
        .get(&url)
        .header("User-Agent", DEFAULT_USER_AGENT)
        .call()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.body_mut().read_to_string().ok()?;
    let val: Value = serde_json::from_str(&body).ok()?;
    let results = val.get("results").and_then(Value::as_array)?;

    for item in results {
        let cand_title = item
            .get("trackName")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        let cand_artist = item
            .get("artistName")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if cand_title.is_empty() || cand_artist.is_empty() {
            continue;
        }
        if has_non_latin_script(cand_title) || has_non_latin_script(cand_artist) {
            continue;
        }
        if !cand_title.chars().any(|c| c.is_ascii_alphabetic())
            || !cand_artist.chars().any(|c| c.is_ascii_alphabetic())
        {
            continue;
        }
        let cand_dur = item
            .get("trackTimeMillis")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if track.duration_ms > 0 && cand_dur > 0 && (track.duration_ms - cand_dur).abs() > 15_000 {
            continue;
        }
        return Some((cand_title.to_string(), cand_artist.to_string()));
    }
    None
}

fn build_alphabetical_query_track(agent: &ureq::Agent, track: &Track) -> Option<Track> {
    if !has_non_latin_script(&track.title) && !has_non_latin_script(&track.artist) {
        return None;
    }

    let mut alt_title = extract_latin_segment(&track.title);
    let mut alt_artist = extract_latin_segment(&track.artist);

    if (alt_title.is_none() || alt_artist.is_none())
        && let Some((it_title, it_artist)) = lookup_itunes_alphabetical_metadata(agent, track)
    {
        if alt_title.is_none() {
            alt_title = Some(it_title);
        }
        if alt_artist.is_none() {
            alt_artist = Some(it_artist);
        }
    }

    let resolved_title = alt_title.unwrap_or_else(|| {
        if has_non_latin_script(&track.title) {
            rl_lyrics::romanize(&track.title)
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| track.title.clone())
        } else {
            track.title.clone()
        }
    });

    let resolved_artist = alt_artist.unwrap_or_else(|| {
        if has_non_latin_script(&track.artist) {
            rl_lyrics::romanize(&track.artist)
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty())
                .unwrap_or_else(|| track.artist.clone())
        } else {
            track.artist.clone()
        }
    });

    let title_changed = !resolved_title
        .trim()
        .eq_ignore_ascii_case(track.title.trim())
        && !resolved_title.trim().is_empty();
    let artist_changed = !resolved_artist
        .trim()
        .eq_ignore_ascii_case(track.artist.trim())
        && !resolved_artist.trim().is_empty();
    if !title_changed && !artist_changed {
        return None;
    }

    let mut alt = track.clone();
    alt.title = resolved_title;
    alt.artist = resolved_artist;
    Some(alt)
}

#[cfg_attr(not(test), allow(dead_code))]
fn pick_better_lyrics_candidate(
    a: Option<(usize, LyricsResult)>,
    b: Option<(usize, LyricsResult)>,
) -> Option<(usize, LyricsResult)> {
    match (a, b) {
        (None, None) => None,
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (Some((tier_a, mut res_a)), Some((tier_b, mut res_b))) => {
            if tier_a < tier_b {
                if res_a.songwriters.is_empty() && !res_b.songwriters.is_empty() {
                    res_a.songwriters = res_b.songwriters;
                }
                Some((tier_a, res_a))
            } else if tier_b < tier_a {
                if res_b.songwriters.is_empty() && !res_a.songwriters.is_empty() {
                    res_b.songwriters = res_a.songwriters;
                }
                Some((tier_b, res_b))
            } else {
                let pa = lyrics_timing_priority(&res_a.lyrics);
                let pb = lyrics_timing_priority(&res_b.lyrics);
                if pb > pa {
                    if res_b.songwriters.is_empty() && !res_a.songwriters.is_empty() {
                        res_b.songwriters = res_a.songwriters;
                    }
                    Some((tier_b, res_b))
                } else {
                    if res_a.songwriters.is_empty() && !res_b.songwriters.is_empty() {
                        res_a.songwriters = res_b.songwriters;
                    }
                    Some((tier_a, res_a))
                }
            }
        }
    }
}

pub(crate) fn avc_playlist_matches_hevc(avc_secs: f64, hevc_secs: f64) -> bool {
    !(avc_secs > 0.0 && hevc_secs > 0.0 && (avc_secs - hevc_secs).abs() > 0.5)
}

pub(crate) fn select_progressive_lyrics_upgrade(
    current: Option<(u8, usize)>,
    incoming_tier: u8,
    incoming_rank: usize,
) -> bool {
    if incoming_tier == 0 {
        return false;
    }
    match current {
        None => true,
        Some((cur_tier, cur_rank)) => {
            incoming_tier > cur_tier || (incoming_tier == cur_tier && incoming_rank < cur_rank)
        }
    }
}

fn fetch_single_provider_lyrics(
    provider: &str,
    agent: &ureq::Agent,
    data_dir: &Path,
    track: &Track,
    ytm: &InnerTubeClient,
) -> Option<LyricsResult> {
    match provider {
        "Paxsenix" => {
            let (_, (lyrics, songwriters)) =
                fetch_paxsenix_candidates_with_writers(agent, data_dir, track, 3)
                    .into_iter()
                    .enumerate()
                    .filter(|(_, (l, _))| !has_all_zero_timestamps(l))
                    .max_by_key(|(idx, (l, _))| {
                        (lyrics_quality_tier(l), std::cmp::Reverse(*idx))
                    })?;
            Some(LyricsResult {
                lyrics,
                provider: "Paxsenix".into(),
                manually_selected: false,
                songwriters,
            })
        }
        "LRC.RED" => {
            let (_, (lyrics, songwriters)) = fetch_lrc_red_candidates_with_writers(agent, track, 2)
                .into_iter()
                .enumerate()
                .filter(|(_, (l, _))| !has_all_zero_timestamps(l))
                .max_by_key(|(idx, (l, _))| (lyrics_quality_tier(l), std::cmp::Reverse(*idx)))?;
            Some(LyricsResult {
                lyrics,
                provider: "LRC.RED".into(),
                manually_selected: false,
                songwriters,
            })
        }
        "BetterLyrics" => {
            let (lyrics, songwriters) = fetch_better_lyrics_with_writers(agent, track)
                .filter(|(l, _)| !has_all_zero_timestamps(l))?;
            Some(LyricsResult {
                lyrics,
                provider: "BetterLyrics".into(),
                manually_selected: false,
                songwriters,
            })
        }
        "Musixmatch" => {
            let (_, lyrics) = fetch_musixmatch_candidates_for_track(agent, data_dir, track, false)
                .into_iter()
                .enumerate()
                .filter(|(_, l)| !has_all_zero_timestamps(l))
                .max_by_key(|(idx, l)| (lyrics_quality_tier(l), std::cmp::Reverse(*idx)))?;
            Some(LyricsResult {
                lyrics,
                provider: "Musixmatch".into(),
                manually_selected: false,
                songwriters: Vec::new(),
            })
        }
        "KuGou" => {
            let lyrics = fetch_kugou_for_track(agent, track, 1)
                .into_iter()
                .find(|l| !has_all_zero_timestamps(l))?;
            Some(LyricsResult {
                lyrics,
                provider: "KuGou".into(),
                manually_selected: false,
                songwriters: Vec::new(),
            })
        }
        "LRCLIB" => {
            let lyrics = fetch_lrclib_for_track(agent, track, 1)
                .into_iter()
                .find(|l| !has_all_zero_timestamps(l))?;
            Some(LyricsResult {
                lyrics,
                provider: "LRCLIB".into(),
                manually_selected: false,
                songwriters: Vec::new(),
            })
        }
        "YouTube Music" => {
            let lyrics = fetch_youtube_music_lyrics(ytm, &track.id)
                .filter(|l| !has_all_zero_timestamps(l))?;
            Some(LyricsResult {
                lyrics,
                provider: "YouTube Music".into(),
                manually_selected: false,
                songwriters: Vec::new(),
            })
        }
        _ => None,
    }
}

#[allow(dead_code)]
fn fetch_lyrics_single_query(
    agent: &ureq::Agent,
    data_dir: &Path,
    track: &Track,
    allow: &dyn Fn(&str) -> bool,
    ytm: Option<&InnerTubeClient>,
    stop_after_tier1: bool,
) -> Option<(usize, LyricsResult)> {
    // Tier 0: LRC.RED (#1) <-> Paxsenix (#2) <-> BetterLyrics (#3), keeping highest timing quality.
    let mut tier0_best: Option<LyricsResult> = None;
    if allow("LRC.RED")
        && let Some((lr_lyrics, lr_writers)) =
            fetch_lrc_red_candidates_with_writers(agent, track, 2)
                .into_iter()
                .next()
    {
        tier0_best = Some(LyricsResult {
            lyrics: lr_lyrics,
            provider: "LRC.RED".into(),
            manually_selected: false,
            songwriters: lr_writers,
        });
    }

    let need_paxsenix = allow("Paxsenix")
        && tier0_best
            .as_ref()
            .is_none_or(|cur| lyrics_timing_priority(&cur.lyrics) < 1_000_000);
    if need_paxsenix
        && let Some((px_lyrics, px_writers)) =
            fetch_paxsenix_candidates_with_writers(agent, data_dir, track, 3)
                .into_iter()
                .next()
    {
        let replace = tier0_best.as_ref().is_none_or(|cur| {
            lyrics_timing_priority(&px_lyrics) > lyrics_timing_priority(&cur.lyrics)
        });
        if replace {
            let writers = if !px_writers.is_empty() {
                px_writers
            } else {
                tier0_best
                    .as_ref()
                    .map(|b| b.songwriters.clone())
                    .unwrap_or_default()
            };
            tier0_best = Some(LyricsResult {
                lyrics: px_lyrics,
                provider: "Paxsenix".into(),
                manually_selected: false,
                songwriters: writers,
            });
        } else if let Some(ref mut cur) = tier0_best
            && cur.songwriters.is_empty()
            && !px_writers.is_empty()
        {
            cur.songwriters = px_writers;
        }
    }

    let need_better_lyrics = allow("BetterLyrics")
        && tier0_best
            .as_ref()
            .is_none_or(|cur| lyrics_timing_priority(&cur.lyrics) < 1_000_000);
    if need_better_lyrics
        && let Some((bl_lyrics, bl_writers)) = fetch_better_lyrics_with_writers(agent, track)
    {
        let replace = tier0_best
            .as_ref()
            .is_none_or(|cur| !paxsenix_replaces(&cur.lyrics, "BetterLyrics", &bl_lyrics));
        if replace {
            let writers = if !bl_writers.is_empty() {
                bl_writers
            } else {
                tier0_best
                    .as_ref()
                    .map(|b| b.songwriters.clone())
                    .unwrap_or_default()
            };
            tier0_best = Some(LyricsResult {
                lyrics: bl_lyrics,
                provider: "BetterLyrics".into(),
                manually_selected: false,
                songwriters: writers,
            });
        } else if let Some(ref mut cur) = tier0_best
            && cur.songwriters.is_empty()
            && !bl_writers.is_empty()
        {
            cur.songwriters = bl_writers;
        }
    }

    if let Some(res) = tier0_best {
        return Some((0, res));
    }

    // Tier 1: Musixmatch
    if allow("Musixmatch")
        && let Some(lyrics) = fetch_musixmatch_candidates_for_track(agent, data_dir, track, false)
            .into_iter()
            .next()
    {
        return Some((
            1,
            LyricsResult {
                lyrics,
                provider: "Musixmatch".into(),
                manually_selected: false,
                songwriters: Vec::new(),
            },
        ));
    }

    if stop_after_tier1 {
        return None;
    }

    // Tier 2: KuGou
    if allow("KuGou")
        && let Some(lyrics) = fetch_kugou_for_track(agent, track, 1).into_iter().next()
    {
        return Some((
            2,
            LyricsResult {
                lyrics,
                provider: "KuGou".into(),
                manually_selected: false,
                songwriters: Vec::new(),
            },
        ));
    }

    // Tier 3: LRCLIB
    if allow("LRCLIB")
        && let Some(lyrics) = fetch_lrclib_for_track(agent, track, 1).into_iter().next()
    {
        return Some((
            3,
            LyricsResult {
                lyrics,
                provider: "LRCLIB".into(),
                manually_selected: false,
                songwriters: Vec::new(),
            },
        ));
    }

    // Tier 4: YouTube Music official lyrics fallback
    if allow("YouTube Music")
        && let Some(ytm_client) = ytm
        && let Some(lyrics) = fetch_youtube_music_lyrics(ytm_client, &track.id)
    {
        return Some((
            4,
            LyricsResult {
                lyrics,
                provider: "YouTube Music".into(),
                manually_selected: false,
                songwriters: Vec::new(),
            },
        ));
    }

    None
}

fn fetch_lyrics_for_track(
    track: &Track,
    enabled_providers: &[String],
    data_dir: &Path,
    ytm: &InnerTubeClient,
    emit: impl Fn(Result<LyricsResult, String>),
) {
    let lyrics_dir = data_dir.join("lyrics");
    let cache_path = lyrics_dir.join(cache_filename(&track.id));
    let checked_marker = cache_path.with_extension("v4checked");
    let agent = http_agent();

    let ordered_providers: Vec<String> = if enabled_providers.is_empty() {
        rl_lyrics::providers::ALL_PROVIDERS
            .iter()
            .map(|p| (*p).to_string())
            .collect()
    } else {
        enabled_providers.to_vec()
    };

    let mut cached_fallback: Option<(u8, usize, LyricsResult)> = None;
    if let Ok(cached_raw) = fs::read_to_string(&cache_path)
        && let Some(mut cached) = parse_cache_entry(&cached_raw)
    {
        if cached.manually_selected || !rl_jvm::is_blank(&cached.lyrics) {
            let zero_ts = has_all_zero_timestamps(&cached.lyrics);
            let cached_tier = if zero_ts {
                0
            } else {
                lyrics_quality_tier(&cached.lyrics)
            };
            let cached_rank = ordered_providers
                .iter()
                .position(|p| p.eq_ignore_ascii_case(&cached.provider))
                .unwrap_or(ordered_providers.len());
            let already_best = cached.manually_selected
                || (!zero_ts && (cached_rank == 0 && cached_tier >= 3 || checked_marker.exists()))
                || (checked_marker.exists() && !rl_jvm::is_blank(&cached.lyrics));
            if already_best {
                if cached.songwriters.is_empty() {
                    let writers = resolve_songwriters_fallback(&agent, data_dir, track);
                    if !writers.is_empty() {
                        cached.songwriters = writers;
                        save_lyrics_cache(&cache_path, &cached);
                    }
                }
                emit(Ok(cached));
                return;
            }
            cached_fallback = Some((cached_tier, cached_rank, cached));
        }
    }

    if let Some((_, _, ref cached_res)) = cached_fallback {
        emit(Ok(cached_res.clone()));
    }

    let providers_to_query: Vec<(usize, String)> = match cached_fallback {
        Some((cached_tier, cached_rank, _)) if cached_tier >= 3 => ordered_providers
            .iter()
            .enumerate()
            .filter(|(rank, _)| *rank < cached_rank)
            .map(|(rank, name)| (rank, name.clone()))
            .collect(),
        _ => ordered_providers
            .iter()
            .enumerate()
            .map(|(rank, name)| (rank, name.clone()))
            .collect(),
    };

    let alt_track = build_alphabetical_query_track(&agent, track);
    let mut best_state: Option<(u8, usize)> = cached_fallback.as_ref().map(|(t, r, _)| (*t, *r));
    let mut best_res: Option<LyricsResult> =
        cached_fallback.as_ref().map(|(_, _, res)| res.clone());
    let mut fallback_writers: Vec<String> = best_res
        .as_ref()
        .map(|r| r.songwriters.clone())
        .unwrap_or_default();

    if !providers_to_query.is_empty() {
        let (tx, rx) = mpsc::channel::<(usize, Option<LyricsResult>)>();
        thread::scope(|scope| {
            for (rank, prov) in &providers_to_query {
                let rank = *rank;
                let prov = prov.clone();
                let tx_p = tx.clone();
                let alt_ref = alt_track.as_ref();
                scope.spawn(move || {
                    let p_agent = http_agent();
                    let primary =
                        fetch_single_provider_lyrics(&prov, &p_agent, data_dir, track, ytm);
                    let mut chosen = primary;
                    if let Some(alt) = alt_ref {
                        let alt_res =
                            fetch_single_provider_lyrics(&prov, &p_agent, data_dir, alt, ytm);
                        match (chosen.as_ref(), alt_res) {
                            (None, Some(ar)) => chosen = Some(ar),
                            (Some(pr), Some(mut ar)) => {
                                if ar.songwriters.is_empty() && !pr.songwriters.is_empty() {
                                    ar.songwriters = pr.songwriters.clone();
                                }
                                if lyrics_timing_priority(&ar.lyrics)
                                    > lyrics_timing_priority(&pr.lyrics)
                                {
                                    chosen = Some(ar);
                                }
                            }
                            _ => {}
                        }
                    }
                    let _ = tx_p.send((rank, chosen));
                });
            }
            drop(tx);

            for (rank, maybe_res) in rx {
                let Some(mut res) = maybe_res else {
                    continue;
                };
                if fallback_writers.is_empty() && !res.songwriters.is_empty() {
                    fallback_writers = res.songwriters.clone();
                }
                let incoming_tier = lyrics_quality_tier(&res.lyrics);
                if select_progressive_lyrics_upgrade(best_state, incoming_tier, rank) {
                    if res.songwriters.is_empty() && !fallback_writers.is_empty() {
                        res.songwriters = fallback_writers.clone();
                    }
                    best_state = Some((incoming_tier, rank));
                    best_res = Some(res.clone());
                    emit(Ok(res));
                } else if let Some(ref mut cur) = best_res
                    && cur.songwriters.is_empty()
                    && !res.songwriters.is_empty()
                {
                    cur.songwriters = res.songwriters;
                }
            }
        });
    }

    if let Some(mut final_res) = best_res {
        let had_writers = !final_res.songwriters.is_empty();
        if !had_writers {
            let mut writers = resolve_songwriters_fallback(&agent, data_dir, track);
            if writers.is_empty()
                && let Some(ref alt) = alt_track
            {
                writers = resolve_songwriters_fallback(&agent, data_dir, alt);
            }
            if !writers.is_empty() {
                final_res.songwriters = writers;
            }
        }
        save_lyrics_cache(&cache_path, &final_res);
        let _ = rl_store::storage::atomic_write(&checked_marker, b"1");
        if !had_writers && !final_res.songwriters.is_empty() {
            emit(Ok(final_res));
        }
        return;
    }

    emit(Err(format!("No lyrics found for '{}'", track.title)));
}

fn resolve_track_audio_request(
    ctx: &WorkerContext,
    track: &Track,
    low_quality: bool,
    enabled_sources: &HashSet<String>,
    start_position_ms: i64,
) -> Result<(TrackRequest, String, i64), String> {
    let offline_path = ctx.audio_cache.playable_local_file(&track.id);
    let local_file = track
        .local_path
        .as_deref()
        .filter(|p| Path::new(p).is_file())
        .map(PathBuf::from)
        .or(offline_path);

    if let Some(path) = local_file {
        let dur_ms = if track.duration_ms > 0 {
            track.duration_ms
        } else {
            probe_file_duration_ms(&path).unwrap_or(0)
        };
        return Ok((
            TrackRequest {
                source: AudioSource::File(path),
                loudness_db: None,
                start_position_ms: start_position_ms.max(0),
                track_id: Some(track.id.clone()),
            },
            "Offline / Local".into(),
            dur_ms,
        ));
    }

    let sources = if enabled_sources.is_empty() {
        None
    } else {
        Some(enabled_sources)
    };
    if let Some(vd) = ctx.ytm.ensure_visitor_data() {
        ctx.resolver.seed_visitor_data(&vd);
    }
    match ctx
        .resolver
        .resolve_stream_with_quality(&track.id, true, sources, low_quality)
    {
        Some(stream) => {
            let url_dur_ms = extract_url_duration_ms(&stream.url);
            let dur_ms = if url_dur_ms > 0 {
                url_dur_ms
            } else {
                track.duration_ms.max(0)
            };
            let mut headers = HashMap::new();
            headers.insert("User-Agent".to_string(), stream.user_agent);
            Ok((
                TrackRequest {
                    source: AudioSource::Url {
                        url: stream.url,
                        headers,
                    },
                    loudness_db: None,
                    start_position_ms: start_position_ms.max(0),
                    track_id: Some(track.id.clone()),
                },
                stream.source,
                dur_ms,
            ))
        }
        None => Err(format!(
            "Could not resolve audio stream for '{}'",
            track.title
        )),
    }
}

fn infer_audio_mime(url_or_path: &str) -> String {
    let lower = url_or_path.to_ascii_lowercase();
    if let Some(idx) = lower.find("mime=") {
        let raw = &lower[idx + 5..];
        let val = raw.split('&').next().unwrap_or(raw);
        let decoded = val.replace("%2f", "/").replace("%2F", "/");
        if decoded.starts_with("audio/") {
            return decoded;
        }
    }
    if lower.ends_with(".webm") || lower.contains(".webm?") {
        "audio/webm".to_string()
    } else if lower.ends_with(".mp3") || lower.contains(".mp3?") {
        "audio/mpeg".to_string()
    } else if lower.ends_with(".flac") || lower.contains(".flac?") {
        "audio/flac".to_string()
    } else if lower.ends_with(".ogg") || lower.ends_with(".opus") || lower.contains(".opus?") {
        "audio/ogg".to_string()
    } else if lower.ends_with(".wav") || lower.contains(".wav?") {
        "audio/wav".to_string()
    } else {
        "audio/mp4".to_string()
    }
}

fn build_cast_media_item(
    ctx: &WorkerContext,
    track: &Track,
    low_quality: bool,
    enabled_sources: &HashSet<String>,
    start_position_ms: i64,
) -> Result<CastMediaItem, String> {
    let (req, _label, duration_ms) =
        resolve_track_audio_request(ctx, track, low_quality, enabled_sources, start_position_ms)?;
    let (source, content_type) = match req.source {
        AudioSource::File(path) => {
            let mime = infer_audio_mime(&path.to_string_lossy());
            (CastMediaSource::File(path), mime)
        }
        AudioSource::Url { url, headers } => {
            let mime = infer_audio_mime(&url);
            (CastMediaSource::Url { url, headers }, mime)
        }
        AudioSource::Memory(_) => {
            return Err("In-memory audio source is not supported for casting.".into());
        }
    };
    let artwork_url = track
        .artwork_url
        .as_deref()
        .map(str::trim)
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
        .map(high_res_artwork_url);
    Ok(CastMediaItem {
        track_id: track.id.clone(),
        title: track.title.clone(),
        artist: track.artist.clone(),
        album: track.album.clone(),
        artwork_url,
        duration_ms: duration_ms.max(track.duration_ms.max(0)),
        content_type,
        source,
        start_position_ms: start_position_ms.max(0),
    })
}

type LyricsTranslationMemCache = Mutex<VecDeque<(String, HashMap<String, String>)>>;

fn lyrics_translation_mem_cache() -> &'static LyricsTranslationMemCache {
    static CACHE: OnceLock<LyricsTranslationMemCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(24)))
}

fn translate_google_batch(
    agent: &ureq::Agent,
    chunk: &[String],
    source_lang: &str,
    target_lang: &str,
) -> Option<Vec<(String, Option<String>)>> {
    let sl_enc: String = url::form_urlencoded::byte_serialize(source_lang.as_bytes()).collect();
    let tl_enc: String = url::form_urlencoded::byte_serialize(target_lang.as_bytes()).collect();
    let url = format!(
        "https://translate.googleapis.com/translate_a/t?client=dict-chrome-ex&sl={sl_enc}&tl={tl_enc}"
    );
    let mut form_body = String::new();
    for (idx, line) in chunk.iter().enumerate() {
        if idx > 0 {
            form_body.push('&');
        }
        let q_enc: String = url::form_urlencoded::byte_serialize(line.as_bytes()).collect();
        form_body.push_str("q=");
        form_body.push_str(&q_enc);
    }
    let mut resp = agent
        .post(&url)
        .header("User-Agent", DEFAULT_USER_AGENT)
        .header(
            "Content-Type",
            "application/x-www-form-urlencoded; charset=utf-8",
        )
        .send(&form_body)
        .ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let body = resp.body_mut().read_to_string().ok()?;
    parse_google_response(&body, chunk.len())
}

fn translate_google_single_line(
    agent: &ureq::Agent,
    line: &str,
    source_lang: &str,
    target_lang: &str,
) -> Option<(String, Option<String>)> {
    let sl_enc: String = url::form_urlencoded::byte_serialize(source_lang.as_bytes()).collect();
    let tl_enc: String = url::form_urlencoded::byte_serialize(target_lang.as_bytes()).collect();
    let q_enc: String = url::form_urlencoded::byte_serialize(line.as_bytes()).collect();
    let url = format!(
        "https://translate.googleapis.com/translate_a/single?client=gtx&sl={sl_enc}&tl={tl_enc}&dt=t&q={q_enc}"
    );
    let mut resp = agent
        .get(&url)
        .header("User-Agent", DEFAULT_USER_AGENT)
        .call()
        .ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let body = resp.body_mut().read_to_string().ok()?;
    parse_google_single_response(&body)
}

fn translate_google_chunk_with_fallback(
    agent: &ureq::Agent,
    chunk: &[String],
    source_lang: &str,
    target_lang: &str,
    allow_mymemory: bool,
) -> (Vec<(String, Option<String>)>, bool) {
    let mut parsed = translate_google_batch(agent, chunk, source_lang, target_lang);
    if parsed.is_none() {
        thread::sleep(Duration::from_millis(600));
        parsed = translate_google_batch(agent, chunk, source_lang, target_lang);
    }
    if let Some(items) = parsed {
        return (items, true);
    }
    if chunk.len() > 8 {
        let mut combined = Vec::with_capacity(chunk.len());
        let mut ok = true;
        for sub in chunk.chunks(8) {
            let (sub_items, sub_ok) = translate_google_chunk_with_fallback(
                agent,
                sub,
                source_lang,
                target_lang,
                allow_mymemory,
            );
            if !sub_ok {
                ok = false;
            }
            combined.extend(sub_items);
        }
        return (combined, ok);
    }
    let mut fallback = Vec::with_capacity(chunk.len());
    let mut ok = true;
    for line in chunk {
        if let Some(single) = translate_google_single_line(agent, line, source_lang, target_lang) {
            fallback.push(single);
        } else if allow_mymemory && let Some(mm) = translate_mymemory_line(agent, line, target_lang)
        {
            fallback.push(mm);
        } else {
            ok = false;
            fallback.push((String::new(), None));
        }
    }
    (fallback, ok)
}

fn translate_mymemory_line(
    agent: &ureq::Agent,
    line: &str,
    target_lang: &str,
) -> Option<(String, Option<String>)> {
    let q_enc: String = url::form_urlencoded::byte_serialize(line.as_bytes()).collect();
    let target_mm = my_memory_code(target_lang);
    let lp_enc: String =
        url::form_urlencoded::byte_serialize(format!("Autodetect|{target_mm}").as_bytes())
            .collect();
    let url = format!("https://api.mymemory.translated.net/get?q={q_enc}&langpair={lp_enc}");
    let mut resp = agent
        .get(&url)
        .header("User-Agent", DEFAULT_USER_AGENT)
        .call()
        .ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let body = resp.body_mut().read_to_string().ok()?;
    parse_mymemory_response(&body)
}

fn translate_google_and_mymemory(
    agent: &ureq::Agent,
    distinct: &[String],
    target_lang: &str,
) -> (Vec<(String, String)>, bool) {
    let mut raw_results: Vec<(String, Option<String>)> = Vec::with_capacity(distinct.len());
    let mut all_chunks_ok = true;

    for chunk in batches(distinct) {
        let (items, ok) =
            translate_google_chunk_with_fallback(agent, &chunk, "auto", target_lang, true);
        if !ok {
            all_chunks_ok = false;
        }
        raw_results.extend(items);
    }

    // Pass 2: recover blank, untranslated, or mis-detected lines using the song's dominant source language.
    if let Some(dom_src) = dominant_source_language(&raw_results, target_lang) {
        let retry_indices: Vec<usize> = distinct
            .iter()
            .enumerate()
            .filter_map(|(idx, orig)| {
                raw_results
                    .get(idx)
                    .is_some_and(|res| needs_source_lang_retry(orig, res, target_lang))
                    .then_some(idx)
            })
            .collect();
        if !retry_indices.is_empty() {
            let retry_lines: Vec<String> =
                retry_indices.iter().map(|&i| distinct[i].clone()).collect();
            let mut cursor = 0usize;
            for chunk in batches(&retry_lines) {
                let (items, _) = translate_google_chunk_with_fallback(
                    agent,
                    &chunk,
                    &dom_src,
                    target_lang,
                    false,
                );
                for (offset, item) in items.into_iter().enumerate() {
                    if let Some(&orig_idx) = retry_indices.get(cursor + offset)
                        && !rl_jvm::is_blank(&item.0)
                    {
                        raw_results[orig_idx] = (item.0, Some(dom_src.clone()));
                    }
                }
                cursor += chunk.len();
            }
        }
    }

    (
        assemble_translations(distinct, &raw_results, target_lang),
        all_chunks_ok,
    )
}

fn fetch_genius_embed_text(agent: &ureq::Agent, song_id: u64) -> Option<Vec<String>> {
    let url = format!("https://genius.com/songs/{song_id}/embed.js");
    let mut resp = agent
        .get(&url)
        .header("User-Agent", DEFAULT_USER_AGENT)
        .header("Accept", "*/*")
        .call()
        .ok()?;
    if resp.status().as_u16() != 200 {
        return None;
    }
    let body = resp.body_mut().read_to_string().ok()?;
    let lines = parse_genius_embed_lyrics(&body);
    (!lines.is_empty()).then_some(lines)
}

fn fetch_genius_translations(
    agent: &ureq::Agent,
    track_title: &str,
    track_artist: &str,
    distinct: &[String],
    target_lang: &str,
) -> HashMap<String, String> {
    if rl_jvm::is_blank(track_title) || distinct.is_empty() {
        return HashMap::new();
    }
    let meta = extract_title_metadata(track_title);
    let clean_title = if rl_jvm::is_blank(&meta.core_title) {
        track_title.trim()
    } else {
        meta.core_title.trim()
    };
    let clean_artist = track_artist.trim();
    let q_text = if clean_artist.is_empty() {
        clean_title.to_string()
    } else {
        format!("{clean_title} {clean_artist}")
    };
    let q_enc: String = url::form_urlencoded::byte_serialize(q_text.as_bytes()).collect();
    let search_url = format!("https://genius.com/api/search/song?q={q_enc}");
    let Ok(mut search_resp) = agent
        .get(&search_url)
        .header("User-Agent", DEFAULT_USER_AGENT)
        .header("Accept", "application/json")
        .call()
    else {
        return HashMap::new();
    };
    if search_resp.status().as_u16() != 200 {
        return HashMap::new();
    }
    let Ok(search_body) = search_resp.body_mut().read_to_string() else {
        return HashMap::new();
    };
    let Ok(search_json) = serde_json::from_str::<Value>(&search_body) else {
        return HashMap::new();
    };

    let mut orig_song_id: Option<u64> = None;
    if let Some(sections) = search_json
        .get("response")
        .and_then(|r| r.get("sections"))
        .and_then(|s| s.as_array())
    {
        'search_hits: for section in sections {
            let Some(hits) = section.get("hits").and_then(|h| h.as_array()) else {
                continue;
            };
            for hit in hits {
                let Some(result) = hit.get("result") else {
                    continue;
                };
                let Some(song_id) = result.get("id").and_then(|v| v.as_u64()) else {
                    continue;
                };
                let hit_title = result.get("title").and_then(|v| v.as_str()).unwrap_or("");
                let hit_artist = result
                    .get("primary_artist")
                    .and_then(|pa| pa.get("name"))
                    .and_then(|v| v.as_str())
                    .or_else(|| result.get("artist_names").and_then(|v| v.as_str()))
                    .unwrap_or("");
                if hit_artist.to_ascii_lowercase().starts_with("genius ") {
                    continue;
                }
                if (titles_refer_to_same_song(track_title, hit_title)
                    || titles_refer_to_same_song(clean_title, hit_title))
                    && (clean_artist.is_empty()
                        || artists_refer_to_same_artist(clean_artist, hit_artist))
                {
                    orig_song_id = Some(song_id);
                    break 'search_hits;
                }
            }
        }
    }
    let Some(orig_id) = orig_song_id else {
        return HashMap::new();
    };

    let song_url = format!("https://genius.com/api/songs/{orig_id}");
    let Ok(mut song_resp) = agent
        .get(&song_url)
        .header("User-Agent", DEFAULT_USER_AGENT)
        .header("Accept", "application/json")
        .call()
    else {
        return HashMap::new();
    };
    if song_resp.status().as_u16() != 200 {
        return HashMap::new();
    }
    let Ok(song_body) = song_resp.body_mut().read_to_string() else {
        return HashMap::new();
    };
    let Ok(song_json) = serde_json::from_str::<Value>(&song_body) else {
        return HashMap::new();
    };

    let Some(translations) = song_json
        .get("response")
        .and_then(|r| r.get("song"))
        .and_then(|s| s.get("translation_songs"))
        .and_then(|t| t.as_array())
    else {
        return HashMap::new();
    };
    let mut trans_song_id: Option<u64> = None;
    for entry in translations {
        let Some(tid) = entry.get("id").and_then(|v| v.as_u64()) else {
            continue;
        };
        let lang = entry.get("language").and_then(|v| v.as_str());
        let title = entry.get("title").and_then(|v| v.as_str()).unwrap_or("");
        let url = entry.get("url").and_then(|v| v.as_str()).unwrap_or("");
        if genius_language_matches(target_lang, lang, title, url) {
            trans_song_id = Some(tid);
            break;
        }
    }
    let Some(trans_id) = trans_song_id else {
        return HashMap::new();
    };

    let Some(orig_lines) = fetch_genius_embed_text(agent, orig_id) else {
        return HashMap::new();
    };
    let Some(trans_lines) = fetch_genius_embed_text(agent, trans_id) else {
        return HashMap::new();
    };
    align_genius_translation_lines(distinct, &orig_lines, &trans_lines)
}

fn translate_lines_online(
    lines: &[String],
    target_lang: &str,
    provider: &str,
    track_title: &str,
    track_artist: &str,
    data_dir: Option<&Path>,
) -> HashMap<String, String> {
    let distinct = filter_distinct_lines(lines);
    if distinct.is_empty() {
        return HashMap::new();
    }

    let norm_provider = normalize_provider(provider);
    let key = cache_key_for_provider(&distinct, target_lang, norm_provider);
    if let Ok(mut guard) = lyrics_translation_mem_cache().lock()
        && let Some(pos) = guard.iter().position(|(k, _)| k == &key)
        && let Some((_, cached)) = guard.remove(pos)
    {
        guard.push_back((key.clone(), cached.clone()));
        if norm_provider == PROVIDER_GENIUS {
            return cached;
        }
        return cached
            .into_iter()
            .map(|(k, v)| (k, casual(&v, target_lang)))
            .collect();
    }

    if let Some(dir) = data_dir
        && let Some(disk_map) = read_disk_cache(dir, &key)
    {
        if let Ok(mut guard) = lyrics_translation_mem_cache().lock() {
            if guard.len() >= 24 {
                guard.pop_front();
            }
            guard.push_back((key.clone(), disk_map.clone()));
        }
        if norm_provider == PROVIDER_GENIUS {
            return disk_map;
        }
        return disk_map
            .into_iter()
            .map(|(k, v)| (k, casual(&v, target_lang)))
            .collect();
    }

    let agent = http_agent();
    let (assembled, all_chunks_ok, apply_casual) = if norm_provider == PROVIDER_GENIUS {
        let mut genius_map =
            fetch_genius_translations(&agent, track_title, track_artist, &distinct, target_lang);
        let missing: Vec<String> = distinct
            .iter()
            .filter(|line| !genius_map.contains_key(*line))
            .cloned()
            .collect();
        let mut fallback_ok = true;
        if !missing.is_empty() {
            let (fb_assembled, fb_ok) =
                translate_google_and_mymemory(&agent, &missing, target_lang);
            fallback_ok = fb_ok;
            for (orig, trans) in fb_assembled {
                genius_map.insert(orig, casual(&trans, target_lang));
            }
        }
        let ordered: Vec<(String, String)> = distinct
            .iter()
            .filter_map(|orig| genius_map.get(orig).map(|tr| (orig.clone(), tr.clone())))
            .collect();
        (ordered, fallback_ok, false)
    } else {
        let (items, ok) = translate_google_and_mymemory(&agent, &distinct, target_lang);
        (items, ok, true)
    };

    let raw_map: HashMap<String, String> = assembled.iter().cloned().collect();

    // Cache cleanly to memory; only persist to disk when all chunks succeeded so partial failures retry next time.
    if all_chunks_ok || !assembled.is_empty() {
        if let Ok(mut guard) = lyrics_translation_mem_cache().lock() {
            guard.retain(|(k, _)| k != &key);
            if guard.len() >= 24 {
                guard.pop_front();
            }
            guard.push_back((key.clone(), raw_map.clone()));
        }
        if all_chunks_ok && let Some(dir) = data_dir {
            let _ = write_disk_cache(dir, &key, &assembled);
        }
    }

    if apply_casual {
        raw_map
            .into_iter()
            .map(|(k, v)| (k, casual(&v, target_lang)))
            .collect()
    } else {
        raw_map
    }
}

#[cfg(not(target_os = "android"))]
fn finalize_firefox_login_session(
    profile_dir: &Path,
    mut cookie: String,
    event_tx: &Sender<RuntimeEvent>,
) -> YtmGoogleSession {
    let _ = event_tx.send(RuntimeEvent::BrowserLoginStatus(
        "Finalizing YouTube Music session…".into(),
    ));
    let (mut visitor_data, mut data_sync_id) = (String::new(), String::new());
    for attempt in 0..4 {
        if attempt > 0 {
            thread::sleep(Duration::from_millis(600));
            if let Some(fresh) = read_firefox_youtube_cookies(profile_dir) {
                cookie = fresh;
            }
        }
        let (vd, ds, logged_in) = fetch_ytm_page_session_config(&cookie);
        if !vd.is_empty() {
            visitor_data = vd;
        }
        if !ds.is_empty() {
            data_sync_id = ds;
        }
        if logged_in && !visitor_data.is_empty() && !data_sync_id.is_empty() {
            break;
        }
    }
    YtmGoogleSession {
        cookie,
        visitor_data,
        data_sync_id,
    }
}

#[cfg(not(target_os = "android"))]
fn run_firefox_browser_login(
    browser: &DetectedBrowser,
    profile_dir: &Path,
    cancel: &AtomicBool,
    event_tx: &Sender<RuntimeEvent>,
) -> Result<YtmGoogleSession, String> {
    let _ = write_firefox_login_prefs(profile_dir);
    clear_firefox_youtube_cookies(profile_dir);

    let _ = event_tx.send(RuntimeEvent::BrowserLoginStatus(format!(
        "Choose an account or add another in {}…",
        browser.name
    )));
    let args = build_firefox_login_args(
        &browser.command,
        profile_dir,
        GOOGLE_ACCOUNT_CHOOSER_LOGIN_URL,
    );
    let Some((prog, rest)) = args.split_first() else {
        return Err("Empty browser command".into());
    };
    let mut cmd = Command::new(prog);
    cmd.args(rest);
    #[cfg(target_os = "linux")]
    restore_wayland_env(&mut cmd);
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Failed to launch {}: {e}", browser.name))?;

    let started_at = Instant::now();
    let deadline = started_at + Duration::from_secs(300);
    let mut first_sapisid_at: Option<Instant> = None;
    let mut last_cookie: Option<String> = None;
    let mut last_change_at: Option<Instant> = None;

    while Instant::now() < deadline {
        if cancel.load(Ordering::Acquire) {
            terminate_firefox_profile_processes(profile_dir, &mut child);
            return Err("Sign-in cancelled".into());
        }

        if let Some(cookie) = read_firefox_youtube_cookies(profile_dir) {
            let now = Instant::now();
            if first_sapisid_at.is_none() {
                first_sapisid_at = Some(now);
            }
            if last_cookie.as_deref() != Some(cookie.as_str()) {
                last_cookie = Some(cookie.clone());
                last_change_at = Some(now);
            }
            let since_first =
                first_sapisid_at.map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
            let since_change =
                last_change_at.map_or(Duration::ZERO, |t| now.saturating_duration_since(t));
            if (since_change >= Duration::from_millis(2_500)
                && since_first >= Duration::from_millis(4_000))
                || since_first >= Duration::from_secs(15)
            {
                let session = finalize_firefox_login_session(profile_dir, cookie, event_tx);
                terminate_firefox_profile_processes(profile_dir, &mut child);
                return Ok(session);
            }
        }

        if let Ok(Some(_)) = child.try_wait()
            && started_at.elapsed() >= Duration::from_secs(2)
            && !has_firefox_profile_process_running(profile_dir)
        {
            if let Some(cookie) = last_cookie.or_else(|| read_firefox_youtube_cookies(profile_dir))
            {
                let session = finalize_firefox_login_session(profile_dir, cookie, event_tx);
                return Ok(session);
            }
            return Err("Login browser closed before sign-in completed".into());
        }

        thread::sleep(Duration::from_millis(1_000));
    }

    terminate_firefox_profile_processes(profile_dir, &mut child);
    Err("Timed out waiting for Google sign-in in browser (5m)".into())
}

#[cfg(not(target_os = "android"))]
fn close_login_browser_gracefully(
    cdp: &CdpClient,
    debug_port: u16,
    child: &mut std::process::Child,
) {
    if let Ok(ws_url) = cdp.browser_ws_url(debug_port) {
        let _ = cdp.call_method(&ws_url, "Browser.close", Value::Null);
    }
    let wait_deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < wait_deadline {
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => thread::sleep(Duration::from_millis(100)),
            Err(_) => break,
        }
    }
    let _ = child.kill();
}

fn run_browser_login(
    browsers: &[DetectedBrowser],
    browser_index: usize,
    data_dir: &Path,
    cancel: &AtomicBool,
    event_tx: &Sender<RuntimeEvent>,
) -> Result<YtmGoogleSession, String> {
    #[cfg(target_os = "android")]
    {
        let _ = (browsers, browser_index, data_dir);
        let _ = rl_platform::android_os::take_google_login_result();
        rl_platform::android_os::launch_google_login();
        let _ = event_tx.send(RuntimeEvent::BrowserLoginStatus(
            "Sign in with your Google account…".to_string(),
        ));
        let deadline = Instant::now() + Duration::from_secs(300);
        while Instant::now() < deadline {
            if cancel.load(Ordering::Acquire) {
                return Err("Sign-in cancelled".into());
            }
            if let Some(res) = rl_platform::android_os::take_google_login_result() {
                if res.cookie.trim().is_empty() {
                    return Err("Sign-in cancelled".into());
                }
                return Ok(YtmGoogleSession {
                    cookie: res.cookie,
                    visitor_data: res.visitor_data,
                    data_sync_id: res.data_sync_id,
                });
            }
            thread::sleep(Duration::from_millis(150));
        }
        Err("Timed out waiting for Google sign-in (5m)".into())
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (browsers, browser_index, data_dir);
        let _ = rl_platform::ios_os::take_google_login_result();
        if !rl_platform::ios_os::launch_google_login() {
            return Err("Unable to open the in-app Google sign-in screen.".into());
        }
        let _ = event_tx.send(RuntimeEvent::BrowserLoginStatus(
            "Sign in with your Google account…".to_string(),
        ));
        let deadline = Instant::now() + Duration::from_secs(300);
        while Instant::now() < deadline {
            if cancel.load(Ordering::Acquire) {
                rl_platform::ios_os::cancel_google_login();
                return Err("Sign-in cancelled".into());
            }
            match rl_platform::ios_os::take_google_login_result() {
                rl_platform::ios_os::IosGoogleLoginPoll::Pending => {}
                rl_platform::ios_os::IosGoogleLoginPoll::Cancelled => {
                    return Err("Sign-in cancelled".into());
                }
                rl_platform::ios_os::IosGoogleLoginPoll::Error(err) => {
                    return Err(err);
                }
                rl_platform::ios_os::IosGoogleLoginPoll::Success {
                    cookie,
                    visitor_data,
                    data_sync_id,
                } => {
                    if cookie.trim().is_empty() {
                        return Err("Sign-in cancelled".into());
                    }
                    return Ok(YtmGoogleSession {
                        cookie,
                        visitor_data: visitor_data.unwrap_or_default(),
                        data_sync_id: data_sync_id.unwrap_or_default(),
                    });
                }
            }
            thread::sleep(Duration::from_millis(200));
        }
        rl_platform::ios_os::cancel_google_login();
        Err("Timed out waiting for Google sign-in (5m)".into())
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (browsers, browser_index, data_dir);
        let _ = rl_platform::macos_os::take_google_login_result();
        if !rl_platform::macos_os::launch_google_login() {
            return Err("Unable to open the Safari (WebKit) Google sign-in window.".into());
        }
        let _ = event_tx.send(RuntimeEvent::BrowserLoginStatus(
            "Sign in with your Google account in the Record Labs window…".to_string(),
        ));
        let deadline = Instant::now() + Duration::from_secs(300);
        while Instant::now() < deadline {
            if cancel.load(Ordering::Acquire) {
                rl_platform::macos_os::cancel_google_login();
                return Err("Sign-in cancelled".into());
            }
            match rl_platform::macos_os::take_google_login_result() {
                rl_platform::macos_os::MacGoogleLoginPoll::Pending => {}
                rl_platform::macos_os::MacGoogleLoginPoll::Cancelled => {
                    return Err("Sign-in cancelled".into());
                }
                rl_platform::macos_os::MacGoogleLoginPoll::Error(err) => {
                    return Err(err);
                }
                rl_platform::macos_os::MacGoogleLoginPoll::Success {
                    cookie,
                    visitor_data,
                    data_sync_id,
                } => {
                    if cookie.trim().is_empty() {
                        return Err("Sign-in cancelled".into());
                    }
                    return Ok(YtmGoogleSession {
                        cookie,
                        visitor_data: visitor_data.unwrap_or_default(),
                        data_sync_id: data_sync_id.unwrap_or_default(),
                    });
                }
            }
            thread::sleep(Duration::from_millis(200));
        }
        rl_platform::macos_os::cancel_google_login();
        Err("Timed out waiting for Google sign-in (5m)".into())
    }
    #[cfg(all(
        not(target_os = "android"),
        not(target_os = "ios"),
        not(target_os = "macos")
    ))]
    {
        let browser = browsers
            .get(browser_index)
            .or_else(|| browsers.first())
            .ok_or_else(|| "No supported Chromium/Firefox browser detected".to_string())?;
        let profile_dir = browser.login_profile_dir(data_dir);
        let _ = fs::create_dir_all(&profile_dir);

        if browser.engine == BrowserEngine::Firefox {
            return run_firefox_browser_login(browser, &profile_dir, cancel, event_tx);
        }

        let debug_port = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .map(|a| a.port())
            .unwrap_or(9228);
        let _ = event_tx.send(RuntimeEvent::BrowserLoginStatus(format!(
            "Launching {} — preparing Google account chooser…",
            browser.name
        )));
        // Launch at `about:blank` first so any leftover `.youtube.com` cookies from a prior account
        // can be cleared via CDP before opening Google's Account Chooser (which preserves remembered
        // Google accounts in `accounts.google.com`).
        let args =
            build_chromium_login_args(&browser.command, &profile_dir, debug_port, "about:blank");
        let Some((prog, rest)) = args.split_first() else {
            return Err("Empty browser command".into());
        };
        let mut cmd = Command::new(prog);
        cmd.args(rest);
        #[cfg(target_os = "linux")]
        restore_wayland_env(&mut cmd);
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to launch {}: {e}", browser.name))?;

        let cdp = CdpClient::new();
        let attach_deadline = Instant::now() + Duration::from_secs(12);
        let mut attached: Option<(String, String)> = None;
        while Instant::now() < attach_deadline {
            if cancel.load(Ordering::Acquire) {
                close_login_browser_gracefully(&cdp, debug_port, &mut child);
                return Err("Sign-in cancelled".into());
            }
            if let Ok(Some(_)) = child.try_wait() {
                return Err("Login browser closed before sign-in completed".into());
            }
            if let Ok(ws_url) = cdp.browser_ws_url(debug_port)
                && let Ok(targets) = cdp.page_targets(debug_port)
                && let Some((_, page_ws)) = targets
                    .into_iter()
                    .find(|(u, _)| !u.starts_with("devtools://"))
            {
                attached = Some((ws_url, page_ws));
                break;
            }
            thread::sleep(Duration::from_millis(200));
        }

        let Some((init_ws_url, init_page_ws)) = attached else {
            close_login_browser_gracefully(&cdp, debug_port, &mut child);
            return Err(format!(
                "Timed out connecting to {} login window. Try closing existing {} windows or choose another browser.",
                browser.name, browser.name
            ));
        };

        if let Ok(existing_cookies) =
            cdp.call_method(&init_ws_url, "Storage.getCookies", Value::Null)
        {
            for (name, domain, path) in extract_youtube_cookie_delete_targets(&existing_cookies) {
                let _ = cdp.call_method(
                    &init_page_ws,
                    "Network.deleteCookies",
                    json!({
                        "name": name,
                        "domain": domain,
                        "path": path,
                    }),
                );
            }
        }
        if let Err(err) = cdp.call_method(
            &init_page_ws,
            "Page.navigate",
            json!({ "url": GOOGLE_ACCOUNT_CHOOSER_LOGIN_URL }),
        ) {
            close_login_browser_gracefully(&cdp, debug_port, &mut child);
            return Err(format!(
                "Failed to open Google account chooser in {}: {err}",
                browser.name
            ));
        }
        let _ = event_tx.send(RuntimeEvent::BrowserLoginStatus(format!(
            "Choose an account or add another in {}…",
            browser.name
        )));

        let deadline = Instant::now() + Duration::from_secs(300);
        while Instant::now() < deadline {
            if cancel.load(Ordering::Acquire) {
                close_login_browser_gracefully(&cdp, debug_port, &mut child);
                return Err("Sign-in cancelled".into());
            }
            if let Ok(Some(_)) = child.try_wait() {
                return Err("Login browser closed before sign-in completed".into());
            }
            if let Ok(targets) = cdp.page_targets(debug_port)
                && targets.iter().any(|(u, _)| is_music_youtube_origin_url(u))
                && let Ok(ws_url) = cdp.browser_ws_url(debug_port)
                && let Ok(res) = cdp.call_method(&ws_url, "Storage.getCookies", Value::Null)
                && let Some(mut cookie) = extract_youtube_cookies_from_cdp(&res)
            {
                let _ = event_tx.send(RuntimeEvent::BrowserLoginStatus(
                    "Finalizing YouTube Music session…".into(),
                ));
                let (mut visitor_data, mut data_sync_id) = (String::new(), String::new());
                // Wait up to 8s after SAPISID appears so ytcfg populates LOGGED_IN, VISITOR_DATA, and
                // DATASYNC_ID cleanly (matching KMP `GoogleLoginView.kt:293-310`).
                let cfg_deadline = Instant::now() + Duration::from_secs(8);
                while Instant::now() < cfg_deadline {
                    if let Ok(Some(_)) = child.try_wait() {
                        break;
                    }
                    if let Ok(targets) = cdp.page_targets(debug_port)
                        && let Some((_, page_ws)) = targets
                            .into_iter()
                            .find(|(u, _)| is_music_youtube_origin_url(u))
                    {
                        let expr = "(function(){try{var y=window.ytcfg;var rawDs=(y&&y.get?y.get('DATASYNC_ID'):'')||'';return JSON.stringify({loggedIn:Boolean(y&&y.get&&y.get('LOGGED_IN')),vd:(y&&y.get?y.get('VISITOR_DATA'):'')||'',ds:rawDs.split('||')[0]||''})}catch(e){return '{}'}})()";
                        if let Ok(eval_res) = cdp.call_method(
                            &page_ws,
                            "Runtime.evaluate",
                            json!({ "expression": expr, "returnByValue": true }),
                        ) && let Some(raw_json) = eval_res
                            .get("result")
                            .and_then(|r| r.get("value"))
                            .and_then(Value::as_str)
                            && let Ok(parsed) = serde_json::from_str::<Value>(raw_json)
                        {
                            let logged_in = parsed
                                .get("loggedIn")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            visitor_data = parsed
                                .get("vd")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            data_sync_id = parsed
                                .get("ds")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .split("||")
                                .next()
                                .unwrap_or("")
                                .trim()
                                .to_string();
                            if logged_in && !visitor_data.is_empty() && !data_sync_id.is_empty() {
                                break;
                            }
                        }
                    }
                    thread::sleep(Duration::from_millis(500));
                }
                if let Ok(refreshed) = cdp.call_method(&ws_url, "Storage.getCookies", Value::Null)
                    && let Some(fresh_cookie) = extract_youtube_cookies_from_cdp(&refreshed)
                {
                    cookie = fresh_cookie;
                }
                close_login_browser_gracefully(&cdp, debug_port, &mut child);
                return Ok(YtmGoogleSession {
                    cookie,
                    visitor_data,
                    data_sync_id,
                });
            }
            thread::sleep(Duration::from_millis(1_000));
        }
        close_login_browser_gracefully(&cdp, debug_port, &mut child);
        Err("Timed out waiting for Google sign-in in browser (5m)".into())
    }
}

fn check_github_updates() -> Result<Option<DesktopRelease>, String> {
    let agent = http_agent();
    let url = format!("https://api.github.com/repos/{DESKTOP_GITHUB_REPO}/releases?per_page=10");
    let mut resp = agent
        .get(&url)
        .header("User-Agent", "RecordLabs-Rust")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("Update check failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("GitHub API HTTP {}", resp.status().as_u16()));
    }
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Failed reading update body: {e}"))?;
    let pkg_type = if cfg!(target_os = "windows") {
        "msi"
    } else if cfg!(target_os = "macos") {
        "dmg"
    } else if cfg!(target_os = "android") {
        "apk"
    } else {
        match rl_platform::env::detect_current_linux_package_type() {
            "deb" => "deb",
            "rpm" => "rpm",
            _ => "appimage",
        }
    };
    let release = select_desktop_release(
        &body,
        pkg_type,
        cfg!(target_arch = "aarch64"),
        DESKTOP_GITHUB_REPO,
    );
    match release {
        Some(rel) if compare_versions(&rel.version, APP_VERSION) > 0 => Ok(Some(rel)),
        _ => Ok(None),
    }
}

fn download_update_blocking(
    rel: &DesktopRelease,
    updates_dir: &Path,
    cancel: &AtomicBool,
    event_tx: &Sender<RuntimeEvent>,
) -> Result<PathBuf, String> {
    fs::create_dir_all(updates_dir).map_err(|e| format!("Update folder error: {e}"))?;
    if let Some(existing) = verify_existing_download(updates_dir, rel) {
        return Ok(existing);
    }
    let dest = updates_dir.join(&rel.file_name);
    let part = updates_dir.join(format!("{}.part", rel.file_name));
    let _ = fs::remove_file(&part);

    let agent: ureq::Agent = ureq::Agent::config_builder()
        .ip_family(ureq::config::IpFamily::Ipv4Only)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_body(None)
        .http_status_as_error(false)
        .build()
        .into();
    let mut resp = agent
        .get(&rel.download_url)
        .header("User-Agent", "RecordLabs-Rust")
        .call()
        .map_err(|e| format!("Download failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("Download HTTP {}", resp.status().as_u16()));
    }
    let total = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .or_else(|| (rel.size > 0).then_some(rel.size as u64))
        .unwrap_or(0);

    let mut file = fs::File::create(&part).map_err(|e| format!("Failed creating file: {e}"))?;
    let mut reader = resp.body_mut().as_reader();
    let mut buf = vec![0_u8; 64 * 1024];
    let mut downloaded = 0_u64;
    let mut last_emit = Instant::now();
    loop {
        if cancel.load(Ordering::Acquire) {
            drop(file);
            let _ = fs::remove_file(&part);
            return Err("Update download cancelled".into());
        }
        let n = reader.read(&mut buf).map_err(|e| {
            let _ = fs::remove_file(&part);
            format!("Download read error: {e}")
        })?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| {
            let _ = fs::remove_file(&part);
            format!("Disk write error: {e}")
        })?;
        downloaded = downloaded.saturating_add(n as u64);
        if total > 0 && last_emit.elapsed() >= Duration::from_millis(120) {
            last_emit = Instant::now();
            let _ = event_tx.send(RuntimeEvent::UpdateDownloadProgress {
                version: rel.version.clone(),
                progress: (downloaded as f32 / total as f32).clamp(0.0, 1.0),
            });
        }
    }
    file.flush().map_err(|e| format!("Flush error: {e}"))?;
    drop(file);

    if let Some(ref expected) = rel.sha256 {
        let actual = sha256_file(&part).map_err(|e| format!("Checksum error: {e}"))?;
        if !actual.eq_ignore_ascii_case(expected) {
            let _ = fs::remove_file(&part);
            return Err("Downloaded update failed SHA-256 verification".into());
        }
        let sidecar = updates_dir.join(format!("{}.sha256", rel.file_name));
        let _ = fs::write(sidecar, expected);
    }
    if dest.exists() {
        let _ = fs::remove_file(&dest);
    }
    fs::rename(&part, &dest).map_err(|e| format!("Could not finalize installer: {e}"))?;
    let _ = event_tx.send(RuntimeEvent::UpdateDownloadProgress {
        version: rel.version.clone(),
        progress: 1.0,
    });
    Ok(dest)
}

fn install_update_and_exit(
    rel: &DesktopRelease,
    installer_path: &Path,
    updates_dir: &Path,
    relaunch: bool,
) -> Result<(), String> {
    static UPDATE_INSTALLER_LAUNCHED: AtomicBool = AtomicBool::new(false);
    if UPDATE_INSTALLER_LAUNCHED.swap(true, Ordering::AcqRel) {
        return Ok(());
    }
    #[cfg(target_os = "android")]
    {
        let _ = (rel, updates_dir, relaunch);
        let inst_str = installer_path.to_string_lossy();
        rl_platform::android_os::install_update_apk(&inst_str);
        Ok(())
    }
    #[cfg(not(target_os = "android"))]
    {
        let exe_path =
            std::env::current_exe().map_err(|e| format!("Cannot locate executable: {e}"))?;
        let pid = std::process::id();
        let inst_str = installer_path.to_string_lossy().into_owned();
        let exe_str = exe_path.to_string_lossy().into_owned();
        let updates_str = updates_dir.to_string_lossy().into_owned();

        #[cfg(target_os = "windows")]
        {
            let script = updates_dir.join("install-update.ps1");
            let bytes = render_windows_install_script(
                pid,
                &inst_str,
                &exe_str,
                &updates_str,
                &rel.version,
                relaunch,
            );
            fs::write(&script, bytes).map_err(|e| format!("Script write failed: {e}"))?;
            let mut cmd = Command::new("powershell");
            cmd.args([
                "-NoProfile",
                "-ExecutionPolicy",
                "Bypass",
                "-WindowStyle",
                "Hidden",
                "-File",
            ]);
            cmd.arg(&script);
            cmd.creation_flags(0x0800_0000);
            cmd.spawn()
                .map_err(|e| format!("Failed launching installer: {e}"))?;
        }
        #[cfg(target_os = "macos")]
        {
            use std::os::unix::process::CommandExt;

            let bundle_path = exe_path
                .ancestors()
                .find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app")))
                .map(|p| p.to_string_lossy().into_owned());
            if let Some(app_bundle) = bundle_path
                && !app_bundle.contains("/AppTranslocation/")
            {
                let script = updates_dir.join("install-update.sh");
                let result_path = updates_dir
                    .join("last-install.txt")
                    .to_string_lossy()
                    .into_owned();
                let body = render_mac_install_script(
                    pid,
                    &inst_str,
                    &app_bundle,
                    &result_path,
                    &rel.version,
                    relaunch,
                );
                fs::write(&script, body).map_err(|e| format!("Script write failed: {e}"))?;
                let mut cmd = Command::new("sh");
                cmd.arg(&script)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .process_group(0);
                cmd.spawn()
                    .map_err(|e| format!("Failed launching installer: {e}"))?;
            } else {
                Command::new("open")
                    .arg(&inst_str)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .map_err(|e| format!("Failed opening DMG: {e}"))?;
            }
        }
        #[cfg(target_os = "ios")]
        {
            let _ = (
                updates_str,
                exe_str,
                inst_str,
                pid,
                updates_dir,
                rel,
                relaunch,
            );
            UPDATE_INSTALLER_LAUNCHED.store(false, Ordering::Release);
            return Err("In-app updates on iOS are installed via sideload/App Store.".into());
        }
        #[cfg(all(
            not(target_os = "windows"),
            not(target_os = "macos"),
            not(target_os = "android"),
            not(target_os = "ios")
        ))]
        {
            let _ = updates_str;
            let pkg_type = rl_platform::env::detect_current_linux_package_type();
            if pkg_type == "aur" {
                UPDATE_INSTALLER_LAUNCHED.store(false, Ordering::Release);
                return Err(
                "Installed via Arch AUR package; update with `yay -Syu record-labs-bin` or `paru`."
                    .into(),
            );
            }
            let target_exe = if pkg_type == "appimage" {
                std::env::var("APPIMAGE")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| exe_str.clone())
            } else {
                exe_str.clone()
            };
            let script = updates_dir.join("install-update.sh");
            let result_path = updates_dir
                .join("last-install.txt")
                .to_string_lossy()
                .into_owned();
            let body = render_linux_install_script(
                pid,
                pkg_type,
                &inst_str,
                &target_exe,
                &result_path,
                &rel.version,
                relaunch,
            );
            fs::write(&script, body).map_err(|e| format!("Script write failed: {e}"))?;
            Command::new("sh")
                .arg(&script)
                .spawn()
                .map_err(|e| format!("Failed launching installer: {e}"))?;
        }

        if relaunch {
            std::process::exit(0);
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn restore_wayland_env(cmd: &mut Command) {
    if let Some(wd) = std::env::var_os("RECORDLABS_ORIG_WAYLAND_DISPLAY").filter(|v| !v.is_empty())
    {
        cmd.env("WAYLAND_DISPLAY", wd);
    }
    if let Some(ws) = std::env::var_os("RECORDLABS_ORIG_WAYLAND_SOCKET").filter(|v| !v.is_empty()) {
        cmd.env("WAYLAND_SOCKET", ws);
    }
}

fn open_external_url(url: &str) {
    let trimmed = rl_jvm::trim(url);
    if !trimmed.starts_with("https://") && !trimmed.starts_with("http://") {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("cmd");
        cmd.args(["/C", "start", "", trimmed]);
        cmd.creation_flags(0x0800_0000);
        let _ = cmd.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(trimmed).spawn();
    }
    #[cfg(target_os = "android")]
    {
        rl_platform::android_os::open_external_url(trimmed);
    }
    #[cfg(target_os = "ios")]
    {
        let _ = trimmed;
    }
    #[cfg(all(
        not(target_os = "windows"),
        not(target_os = "macos"),
        not(target_os = "android"),
        not(target_os = "ios")
    ))]
    {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(trimmed);
        #[cfg(target_os = "linux")]
        restore_wayland_env(&mut cmd);
        let _ = cmd.spawn();
    }
}

static LAST_SHAZAM_REQ_MS: AtomicI64 = AtomicI64::new(0);
static SHAZAM_QUIET_UNTIL_MS: AtomicI64 = AtomicI64::new(0);

enum ShazamQueryOutcome {
    Matched {
        title: String,
        artist: String,
        album: String,
        artwork_url: Option<String>,
        shazam_url: Option<String>,
    },
    NoMatch,
    Failed {
        busy: bool,
        message: String,
    },
}

fn query_shazam_signature(
    agent: &ureq::Agent,
    sig: &rl_recognize::SongSignature,
    cancel: &AtomicBool,
) -> ShazamQueryOutcome {
    const USER_AGENTS: &[&str] = &[
        "Dalvik/2.1.0 (Linux; U; Android 5.0.2; VS980 4G Build/LRX22G)",
        "Dalvik/2.1.0 (Linux; U; Android 8.0.0; SM-G930F Build/R16NW)",
        "Dalvik/2.1.0 (Linux; U; Android 9; SM-G960F Build/PPR1.180610.011)",
        "Dalvik/2.1.0 (Linux; U; Android 10; Pixel 3 Build/QQ3A.200805.001)",
        "Dalvik/2.1.0 (Linux; U; Android 11; SM-A515F Build/RP1A.200720.012)",
        "Dalvik/2.1.0 (Linux; U; Android 12; Pixel 6 Build/SD1A.210817.036)",
        "Dalvik/2.1.0 (Linux; U; Android 13; SM-S901B Build/TP1A.220624.014)",
    ];
    let payload = json!({
        "timezone": "UTC",
        "signature": {
            "uri": sig.uri,
            "samplems": sig.sample_ms,
        },
        "timestamp": now_ms(),
        "context": {},
        "geolocation": {},
    })
    .to_string();

    let mut last_status: Option<u16> = None;
    let mut last_net_err: Option<String> = None;
    for attempt in 0_u32..4 {
        if cancel.load(Ordering::Acquire) {
            return ShazamQueryOutcome::NoMatch;
        }
        let now = now_ms();
        let wait_ms = SHAZAM_QUIET_UNTIL_MS
            .load(Ordering::Relaxed)
            .max(LAST_SHAZAM_REQ_MS.load(Ordering::Relaxed) + 1_200)
            .saturating_sub(now);
        if wait_ms > 0 {
            let sleep_ms = wait_ms.min(8_000) as u64;
            for _ in 0..(sleep_ms / 80).max(1) {
                if cancel.load(Ordering::Acquire) {
                    return ShazamQueryOutcome::NoMatch;
                }
                thread::sleep(Duration::from_millis(80));
            }
        }
        LAST_SHAZAM_REQ_MS.store(now_ms(), Ordering::Relaxed);

        let is_android = attempt % 2 == 1;
        let uuid1 = simple_uuid_v4(u64::from(attempt) + 1);
        let uuid2 = simple_uuid_v4(u64::from(attempt) + 99);
        let platform = if is_android { "android" } else { "iphone" };
        let url = format!(
            "https://amp.shazam.com/discovery/v5/en/US/{platform}/-/tag/{uuid1}/{uuid2}\
             ?sync=true&webv3=true&sampling=true&connected=&shazamapiversion=v3\
             &sharehub=true&hubv5minorversion=v5.1&hidelb=true&video=v3"
        );
        let ua_idx = ((now_ms().unsigned_abs() as usize) + (attempt as usize)) % USER_AGENTS.len();
        let ua = if is_android {
            USER_AGENTS[ua_idx]
        } else {
            "Shazam/14.1.0 (iPhone; iOS 16.6; Scale/3.00)"
        };
        let req = agent
            .post(&url)
            .header("Accept", "*/*")
            .header("Content-Type", "application/json")
            .header("User-Agent", ua);
        let req = if is_android {
            req.header("Content-Language", "en_US")
        } else {
            req.header("X-Shazam-Platform", "IPHONE")
                .header("X-Shazam-AppVersion", "14.1.0")
                .header("Accept-Language", "en")
        };

        let mut resp = match req.send(payload.as_str()) {
            Ok(r) => r,
            Err(e) => {
                last_net_err = Some(e.to_string());
                SHAZAM_QUIET_UNTIL_MS.store(now_ms() + 1_000, Ordering::Relaxed);
                continue;
            }
        };
        let status = resp.status().as_u16();
        last_status = Some(status);
        if !(200..300).contains(&status) {
            let busy = status == 429 || status >= 500;
            let retry_after_ms = resp
                .headers()
                .get("Retry-After")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.trim().parse::<i64>().ok())
                .map(|s| s.saturating_mul(1_000));
            let pause = if busy {
                retry_after_ms
                    .unwrap_or_else(|| 1_500_i64 << attempt.min(2))
                    .clamp(1_000, 6_000)
            } else {
                300
            };
            SHAZAM_QUIET_UNTIL_MS.store(now_ms() + pause, Ordering::Relaxed);
            continue;
        }

        let Ok(text) = resp.body_mut().read_to_string() else {
            continue;
        };
        let Ok(val) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(track_obj) = val.get("track") else {
            return ShazamQueryOutcome::NoMatch;
        };
        let title = track_obj
            .get("title")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if rl_jvm::is_blank(&title) {
            return ShazamQueryOutcome::NoMatch;
        }
        let artist = track_obj
            .get("subtitle")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        let album = track_obj
            .get("sections")
            .and_then(|s| s.as_array())
            .and_then(|secs| {
                secs.iter().find_map(|sec| {
                    sec.get("metadata")
                        .and_then(|m| m.as_array())
                        .and_then(|items| {
                            items.iter().find_map(|item| {
                                let label =
                                    item.get("title").and_then(|v| v.as_str()).unwrap_or("");
                                if label.eq_ignore_ascii_case("Album") {
                                    item.get("text")
                                        .and_then(|v| v.as_str())
                                        .map(|s| s.trim().to_string())
                                } else {
                                    None
                                }
                            })
                        })
                })
            })
            .unwrap_or_default();
        let artwork_url = track_obj
            .get("images")
            .and_then(|im| im.get("coverarthq").or_else(|| im.get("coverart")))
            .and_then(|v| v.as_str())
            .map(ToString::to_string);
        let shazam_url = track_obj
            .get("share")
            .and_then(|s| s.get("href"))
            .and_then(|v| v.as_str())
            .map(ToString::to_string);
        return ShazamQueryOutcome::Matched {
            title,
            artist,
            album,
            artwork_url,
            shazam_url,
        };
    }

    if let Some(status) = last_status {
        ShazamQueryOutcome::Failed {
            busy: status == 429,
            message: format!("the recognition service answered HTTP {status}"),
        }
    } else if let Some(err) = last_net_err {
        ShazamQueryOutcome::Failed {
            busy: false,
            message: err,
        }
    } else {
        ShazamQueryOutcome::NoMatch
    }
}

fn query_google_sound_search(
    raw_pcm: &[i16],
    ytm: &InnerTubeClient,
    cancel: &AtomicBool,
) -> Result<Option<RecognizedSongMatch>, String> {
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    let mut amplified = raw_pcm.to_vec();
    // Skip brief mic-open transient once we have > 2s of audio.
    let skip_head = if amplified.len() > rl_recognize::SAMPLE_RATE * 2 {
        rl_recognize::SAMPLE_RATE / 4
    } else {
        0
    };
    let max_samples = rl_recognize::SAMPLE_RATE * 12;
    let trimmed = if amplified.len().saturating_sub(skip_head) > max_samples {
        let start = amplified.len() - max_samples;
        &mut amplified[start..]
    } else {
        &mut amplified[skip_head..]
    };
    if trimmed.len() < rl_recognize::SAMPLE_RATE * 2 {
        return Ok(None);
    }
    amplify_quiet_samples(trimmed);

    let cands = rl_recognize::google_sound_search::recognize_pcm_google_sound_search(
        trimmed,
        "en-US",
        "US",
        Duration::from_secs(16),
    )?;
    if cancel.load(Ordering::Acquire) {
        return Err("Cancelled".into());
    }
    let Some(top) = cands.first().cloned() else {
        return Ok(None);
    };

    let query = if top.artist.is_empty() {
        top.title.clone()
    } else {
        format!("{} {}", top.title, top.artist)
    };
    let matched_track = ytm.search(&query, Some("songs")).ok().and_then(|sr| {
        if let Some(ref ytid) = top.youtube_id {
            sr.tracks
                .iter()
                .find(|t| t.id == *ytid)
                .cloned()
                .or_else(|| sr.tracks.into_iter().next())
        } else {
            sr.tracks.into_iter().next()
        }
    });
    let artwork_url = matched_track
        .as_ref()
        .and_then(|t| t.artwork_url.clone())
        .or(top.thumbnail_url.clone());

    let alternatives: Vec<RecognizedSongCandidate> = cands
        .into_iter()
        .skip(1)
        .take(4)
        .map(|c| RecognizedSongCandidate {
            title: c.title,
            artist: c.artist,
            album: c.album,
            confidence_pct: c.score_pct.unwrap_or(0),
            track: None,
        })
        .collect();

    Ok(Some(RecognizedSongMatch {
        summary: if top.artist.is_empty() {
            top.title.clone()
        } else {
            format!("{} — {}", top.title, top.artist)
        },
        title: top.title,
        artist: top.artist,
        album: top.album,
        artwork_url,
        shazam_url: top
            .youtube_id
            .as_deref()
            .map(|id| format!("https://music.youtube.com/watch?v={id}")),
        track: matched_track,
        source: "Google Sound Search".into(),
        confidence_pct: top.score_pct.filter(|&s| s > 0),
        candidates: alternatives,
    }))
}

#[cfg(target_os = "android")]
fn recognize_from_android_mic(
    ytm: &InnerTubeClient,
    cancel: &AtomicBool,
    event_tx: &Sender<RuntimeEvent>,
) -> Result<RecognizedSongMatch, String> {
    let agent = http_agent();
    let mut accumulated: Vec<i16> = Vec::new();
    let mut last_peaks = 0_i32;
    let mut last_failure: Option<(bool, String)> = None;
    let mut last_google_err: Option<String> = None;

    for step in 0..3_u8 {
        if cancel.load(Ordering::Acquire) {
            return Err("Cancelled".into());
        }
        let chunk = rl_platform::android_os::capture_mic_pcm(3_600)?;
        if chunk.is_empty() && accumulated.is_empty() {
            return Err(
                "No audio samples received from Android microphone. Grant microphone permission."
                    .into(),
            );
        }
        let mut sq_sum = 0.0_f64;
        for &s in &chunk {
            sq_sum += f64::from(s) * f64::from(s);
            accumulated.push((s.clamp(-1.0, 1.0) * 32_767.0).round() as i16);
        }
        let rms = if chunk.is_empty() {
            0.0
        } else {
            (sq_sum / (chunk.len() as f64)).sqrt() as f32
        };
        let level = (rms * 4.5).clamp(0.0, 1.0);
        let seconds = (accumulated.len() as f32) / (rl_recognize::SAMPLE_RATE as f32);
        let pitch = rl_recognize::humming::detect_pitch_frame(&accumulated);
        let detected_note = pitch.as_ref().map(|p| p.note_name.clone());
        let hum_confidence = pitch.as_ref().map_or(0.0, |p| p.confidence);
        let mut spectrum = [0.0_f32; MIC_SPECTRUM_BARS];
        for (i, slot) in spectrum.iter_mut().enumerate() {
            let phase = ((i as f32) * 0.42 + f32::from(step)).sin().abs();
            *slot = (level * (0.55 + 0.45 * phase)).clamp(0.0, 1.0);
        }
        let _ = event_tx.send(RuntimeEvent::RecognitionProgress {
            seconds,
            level,
            spectrum,
            device_name: "Android Microphone".into(),
            detected_note,
            hum_confidence,
        });

        if accumulated.len() < rl_recognize::SAMPLE_RATE {
            continue;
        }

        // Steps 0 & 1: try Shazam fast-path first for studio audio.
        if step <= 1 {
            let mut slice = accumulated.clone();
            amplify_quiet_samples(&mut slice);
            if let Some(sig) = rl_recognize::generate(&slice, 0, 12.0) {
                last_peaks = sig.peak_count;
                if sig.peak_count >= 5 {
                    match query_shazam_signature(&agent, &sig, cancel) {
                        ShazamQueryOutcome::Matched {
                            title,
                            artist,
                            album,
                            artwork_url,
                            shazam_url,
                        } => {
                            let query = if artist.is_empty() {
                                title.clone()
                            } else {
                                format!("{title} {artist}")
                            };
                            let matched_track = ytm
                                .search(&query, Some("songs"))
                                .ok()
                                .and_then(|sr| sr.tracks.into_iter().next());
                            return Ok(RecognizedSongMatch {
                                summary: if artist.is_empty() {
                                    title.clone()
                                } else {
                                    format!("{title} — {artist}")
                                },
                                title,
                                artist,
                                album,
                                artwork_url,
                                shazam_url,
                                track: matched_track,
                                source: "Shazam".into(),
                                confidence_pct: None,
                                candidates: Vec::new(),
                            });
                        }
                        ShazamQueryOutcome::NoMatch => last_failure = None,
                        ShazamQueryOutcome::Failed { busy, message } => {
                            last_failure = Some((busy, message))
                        }
                    }
                }
            }
        }

        // Steps 1 & 2 (~7.2s & ~10.8s): Google Sound Search handles humming, singing & missed songs.
        if step >= 1 {
            match query_google_sound_search(&accumulated, ytm, cancel) {
                Ok(Some(matched)) => return Ok(matched),
                Ok(None) => last_google_err = None,
                Err(e) if e == "Cancelled" => return Err(e),
                Err(e) => last_google_err = Some(e),
            }
        }

        // Final fallback Shazam pass on the full buffer.
        if step == 2 {
            let mut slice = accumulated.clone();
            amplify_quiet_samples(&mut slice);
            if let Some(sig) = rl_recognize::generate(&slice, 0, 12.0) {
                last_peaks = sig.peak_count;
                if sig.peak_count >= 5
                    && let ShazamQueryOutcome::Matched {
                        title,
                        artist,
                        album,
                        artwork_url,
                        shazam_url,
                    } = query_shazam_signature(&agent, &sig, cancel)
                {
                    let query = if artist.is_empty() {
                        title.clone()
                    } else {
                        format!("{title} {artist}")
                    };
                    let matched_track = ytm
                        .search(&query, Some("songs"))
                        .ok()
                        .and_then(|sr| sr.tracks.into_iter().next());
                    return Ok(RecognizedSongMatch {
                        summary: if artist.is_empty() {
                            title.clone()
                        } else {
                            format!("{title} — {artist}")
                        },
                        title,
                        artist,
                        album,
                        artwork_url,
                        shazam_url,
                        track: matched_track,
                        source: "Shazam".into(),
                        confidence_pct: None,
                        candidates: Vec::new(),
                    });
                }
            }
        }
    }

    if let Some((busy, msg)) = last_failure
        && last_google_err.is_some()
    {
        if busy {
            return Err(
                "Recognition services are busy right now. Wait a few seconds and try again.".into(),
            );
        }
        return Err(format!("Could not reach song recognition services: {msg}"));
    }
    Err(format!(
        "No song or melody found ({last_peaks} peaks). Try playing closer or humming the chorus clearly for 8–10 seconds."
    ))
}

fn recognize_from_mic(
    ytm: &InnerTubeClient,
    preferred_device: Option<&str>,
    cancel: &AtomicBool,
    event_tx: &Sender<RuntimeEvent>,
) -> Result<RecognizedSongMatch, String> {
    #[cfg(target_os = "android")]
    {
        let _ = preferred_device;
        recognize_from_android_mic(ytm, cancel, event_tx)
    }
    #[cfg(not(target_os = "android"))]
    {
        let mic = DesktopMicrophone::start_with_device(15, preferred_device)?;
        let agent = http_agent();
        let mut loudest_level = 0.0_f32;
        let mut last_peaks = 0_i32;
        let mut last_failure: Option<(bool, String)> = None;
        let mut last_google_err: Option<String> = None;
        let mut last_pitch_at = Instant::now() - Duration::from_secs(1);
        let mut cached_note: Option<String> = None;
        let mut cached_hum_conf = 0.0_f32;

        let mut emit_progress = |mic: &DesktopMicrophone, loudest_level: &mut f32| {
            let level = mic.level();
            *loudest_level = loudest_level.max(level);
            let seconds = (mic.collected_samples() as f32) / (rl_recognize::SAMPLE_RATE as f32);
            let device_name = mic
                .active_device()
                .unwrap_or_else(|| "Default Microphone".into());
            if last_pitch_at.elapsed() >= Duration::from_millis(180) {
                last_pitch_at = Instant::now();
                let snap = mic.samples_snapshot_raw();
                let pitch = rl_recognize::humming::detect_pitch_frame(&snap);
                cached_note = pitch.as_ref().map(|p| p.note_name.clone());
                cached_hum_conf = pitch.as_ref().map_or(0.0, |p| p.confidence);
            }
            let _ = event_tx.send(RuntimeEvent::RecognitionProgress {
                seconds,
                level,
                spectrum: mic.spectrum(),
                device_name,
                detected_note: cached_note.clone(),
                hum_confidence: cached_hum_conf,
            });
        };

        for &target_secs in &[4_usize, 7, 11] {
            let target_samples = target_secs * rl_recognize::SAMPLE_RATE;
            let window_start = Instant::now();
            let max_wait = Duration::from_millis((target_secs as u64) * 1000 + 2_500);

            while mic.collected_samples() < target_samples && window_start.elapsed() < max_wait {
                if cancel.load(Ordering::Acquire) {
                    let _ = mic.stop_and_take_pcm();
                    return Err("Cancelled".into());
                }
                emit_progress(&mic, &mut loudest_level);
                thread::sleep(Duration::from_millis(60));
            }

            if cancel.load(Ordering::Acquire) {
                let _ = mic.stop_and_take_pcm();
                return Err("Cancelled".into());
            }

            let raw_pcm = mic.samples_snapshot_raw();
            if raw_pcm.len() < rl_recognize::SAMPLE_RATE {
                continue;
            }

            let skip_head = if raw_pcm.len() > rl_recognize::SAMPLE_RATE * 2 {
                rl_recognize::SAMPLE_RATE / 4
            } else {
                0
            };

            // At 4s and 7s: try Shazam fast-path first for crisp official tracks.
            if target_secs <= 7 {
                let mut slice = raw_pcm[skip_head..].to_vec();
                if slice.len() >= rl_recognize::SAMPLE_RATE {
                    amplify_quiet_samples(&mut slice);
                    if let Some(sig) = rl_recognize::generate(&slice, 0, 12.0) {
                        last_peaks = sig.peak_count;
                        if sig.peak_count >= 5 {
                            match query_shazam_signature(&agent, &sig, cancel) {
                                ShazamQueryOutcome::Matched {
                                    title,
                                    artist,
                                    album,
                                    artwork_url,
                                    shazam_url,
                                } => {
                                    let _ = mic.stop_and_take_pcm();
                                    let query = if artist.is_empty() {
                                        title.clone()
                                    } else {
                                        format!("{title} {artist}")
                                    };
                                    let matched_track = ytm
                                        .search(&query, Some("songs"))
                                        .ok()
                                        .and_then(|sr| sr.tracks.into_iter().next());
                                    return Ok(RecognizedSongMatch {
                                        summary: if artist.is_empty() {
                                            title.clone()
                                        } else {
                                            format!("{title} — {artist}")
                                        },
                                        title,
                                        artist,
                                        album,
                                        artwork_url,
                                        shazam_url,
                                        track: matched_track,
                                        source: "Shazam".into(),
                                        confidence_pct: None,
                                        candidates: Vec::new(),
                                    });
                                }
                                ShazamQueryOutcome::NoMatch => last_failure = None,
                                ShazamQueryOutcome::Failed { busy, message } => {
                                    last_failure = Some((busy, message))
                                }
                            }
                        }
                    }
                }
            }

            // At 7s and 11s: try Google Sound Search (handles humming, singing, whistling & missed songs).
            if target_secs >= 7 {
                match query_google_sound_search(&raw_pcm, ytm, cancel) {
                    Ok(Some(matched)) => {
                        let _ = mic.stop_and_take_pcm();
                        return Ok(matched);
                    }
                    Ok(None) => last_google_err = None,
                    Err(e) if e == "Cancelled" => {
                        let _ = mic.stop_and_take_pcm();
                        return Err(e);
                    }
                    Err(e) => last_google_err = Some(e),
                }
            }

            // At 11s: one final Shazam check on the full buffer before finishing.
            if target_secs >= 11 {
                let mut slice = raw_pcm[skip_head..].to_vec();
                if slice.len() >= rl_recognize::SAMPLE_RATE {
                    amplify_quiet_samples(&mut slice);
                    if let Some(sig) = rl_recognize::generate(&slice, 0, 12.0) {
                        last_peaks = sig.peak_count;
                        if sig.peak_count >= 5 {
                            match query_shazam_signature(&agent, &sig, cancel) {
                                ShazamQueryOutcome::Matched {
                                    title,
                                    artist,
                                    album,
                                    artwork_url,
                                    shazam_url,
                                } => {
                                    let _ = mic.stop_and_take_pcm();
                                    let query = if artist.is_empty() {
                                        title.clone()
                                    } else {
                                        format!("{title} {artist}")
                                    };
                                    let matched_track = ytm
                                        .search(&query, Some("songs"))
                                        .ok()
                                        .and_then(|sr| sr.tracks.into_iter().next());
                                    return Ok(RecognizedSongMatch {
                                        summary: if artist.is_empty() {
                                            title.clone()
                                        } else {
                                            format!("{title} — {artist}")
                                        },
                                        title,
                                        artist,
                                        album,
                                        artwork_url,
                                        shazam_url,
                                        track: matched_track,
                                        source: "Shazam".into(),
                                        confidence_pct: None,
                                        candidates: Vec::new(),
                                    });
                                }
                                ShazamQueryOutcome::NoMatch => last_failure = None,
                                ShazamQueryOutcome::Failed { busy, message } => {
                                    last_failure = Some((busy, message))
                                }
                            }
                        }
                    }
                }
            }
        }

        let final_device = mic
            .active_device()
            .unwrap_or_else(|| "Default Microphone".into());
        let final_loudest_raw = mic.loudest_raw();
        let final_pcm = mic.stop_and_take_pcm();

        if final_pcm.len() < rl_recognize::SAMPLE_RATE {
            return Err(format!(
                "No audio samples received from {final_device}. Check that {} allows microphone access.",
                app_os_display_name()
            ));
        }
        if final_loudest_raw <= 1 && loudest_level < 0.002 {
            return Err(format!(
                "No sound came from {final_device}. Check that it is unmuted and chosen as the recording device."
            ));
        }

        if let Some((busy, msg)) = last_failure
            && last_google_err.is_some()
        {
            if busy {
                return Err(
                    "Recognition services are busy right now. Wait a few seconds and try again."
                        .into(),
                );
            }
            return Err(format!("Could not reach song recognition services: {msg}"));
        }
        Err(format!(
            "No song or melody found ({last_peaks} peaks on {final_device}). Try playing closer or humming the chorus clearly for 8–10 seconds."
        ))
    }
}

fn simple_uuid_v4(salt: u64) -> String {
    let mut x = (now_ms() as u64)
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(salt.wrapping_mul(1_442_695_040_888_963_407));
    x ^= x >> 33;
    let hi = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    let lo = hi.rotate_left(29).wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    format!(
        "{:08X}-{:04X}-4{:03X}-{:04X}-{:012X}",
        (hi >> 32) as u32,
        ((hi >> 16) as u16),
        (hi as u16) & 0x0fff,
        (((lo >> 48) as u16) & 0x3fff) | 0x8000,
        lo & 0xffff_ffff_ffff
    )
}

fn primary_artist_key(raw: &str) -> String {
    let lower = rl_jvm::trim(raw).to_ascii_lowercase();
    let mut end = lower.len();
    for sep in [",", "&", " feat", " ft.", " x ", " with "] {
        if let Some(idx) = lower.find(sep) {
            end = end.min(idx);
        }
    }
    rl_jvm::trim(&lower[..end]).to_string()
}

fn track_to_home_item(t: &Track) -> HomeItem {
    HomeItem {
        title: t.title.clone(),
        subtitle: t.artist.clone(),
        artwork_url: t.artwork_url.clone(),
        track: Some(t.clone()),
        browse_id: None,
        kind: None,
        url: None,
    }
}

fn deterministic_shuffle<T>(items: &mut [T], seed: u64) {
    if items.len() < 2 {
        return;
    }
    let mut rng = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    for i in (1..items.len()).rev() {
        rng = rng
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let j = ((rng >> 33) as usize) % (i + 1);
        items.swap(i, j);
    }
}

fn catalog_album_to_home_item(item: &CatalogItem) -> HomeItem {
    HomeItem {
        title: item.title.clone(),
        subtitle: if rl_jvm::is_blank(&item.subtitle) {
            "Album".to_string()
        } else {
            item.subtitle.clone()
        },
        artwork_url: item.artwork_url.clone(),
        track: None,
        browse_id: Some(item.browse_id.clone()),
        kind: Some("Album".to_string()),
        url: None,
    }
}

fn artist_affinity_score(artist_or_subtitle: &str, artist_weights: &HashMap<String, f32>) -> f32 {
    if artist_weights.is_empty() || rl_jvm::is_blank(artist_or_subtitle) {
        return 0.0;
    }
    let pk = primary_artist_key(artist_or_subtitle);
    if !pk.is_empty()
        && let Some(&w) = artist_weights.get(&pk)
    {
        return w;
    }
    let lower = artist_or_subtitle.to_ascii_lowercase();
    let mut best = 0.0_f32;
    for (k, &w) in artist_weights {
        if k.len() >= 3 && lower.contains(k.as_str()) {
            best = best.max(w * 0.85);
        }
    }
    best
}

pub(crate) fn rank_personalized_new_albums(
    candidates: Vec<(HomeItem, bool)>,
    artist_weights: &HashMap<String, f32>,
    taste_genres: &[String],
    current_year: i32,
) -> Vec<HomeItem> {
    let mut dedup: HashMap<String, (HomeItem, f32, usize)> = HashMap::new();
    let y_cur = current_year.to_string();
    let y_prev = (current_year - 1).to_string();
    let y_prev2 = (current_year - 2).to_string();

    for (idx, (mut item, from_new_releases)) in candidates.into_iter().enumerate() {
        if rl_jvm::is_blank(&item.title) {
            continue;
        }
        if item.kind.as_deref().is_none_or(rl_jvm::is_blank) {
            item.kind = Some("Album".to_string());
        }
        let key = item
            .browse_id
            .clone()
            .filter(|b| !rl_jvm::is_blank(b))
            .unwrap_or_else(|| {
                format!(
                    "{}|{}",
                    item.title.trim().to_ascii_lowercase(),
                    item.subtitle.trim().to_ascii_lowercase()
                )
            });

        let mut score = if from_new_releases { 4.5_f32 } else { 1.0_f32 };
        let aff = artist_affinity_score(&item.subtitle, artist_weights)
            .max(artist_affinity_score(&item.title, artist_weights) * 0.6);
        score += aff * 18.0;

        let item_genres = rl_store::recap::infer_item_genres(&item.title, &item.subtitle);
        for (gi, g) in taste_genres.iter().take(3).enumerate() {
            if item_genres
                .iter()
                .any(|ig| ig.eq_ignore_ascii_case(g.as_str()))
            {
                score += match gi {
                    0 => 12.0,
                    1 => 7.0,
                    _ => 4.0,
                };
            }
        }
        if item.subtitle.contains(&y_cur) || item.title.contains(&y_cur) {
            score += 7.0;
        } else if item.subtitle.contains(&y_prev) || item.title.contains(&y_prev) {
            score += 4.0;
        } else if item.subtitle.contains(&y_prev2) {
            score += 1.5;
        }
        let sub_low = item.subtitle.to_ascii_lowercase();
        if sub_low.starts_with("single") {
            score -= 1.0;
        }

        match dedup.get_mut(&key) {
            Some(existing) if score > existing.1 => {
                *existing = (item, score, idx);
            }
            None => {
                dedup.insert(key, (item, score, idx));
            }
            _ => {}
        }
    }

    let mut scored: Vec<(HomeItem, f32, usize)> = dedup.into_values().collect();
    scored.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.2.cmp(&b.2))
    });
    scored.into_iter().map(|(it, _, _)| it).take(16).collect()
}

pub(crate) fn rank_personalized_trending_tracks(
    candidates: Vec<(Track, bool)>,
    artist_weights: &HashMap<String, f32>,
    taste_genres: &[String],
    recent_top_ids: &HashSet<String>,
) -> Vec<HomeItem> {
    let mut dedup: HashMap<String, (Track, f32, usize)> = HashMap::new();
    for (idx, (tr, from_trending_source)) in candidates.into_iter().enumerate() {
        if rl_jvm::is_blank(&tr.id) || rl_jvm::is_blank(&tr.title) {
            continue;
        }
        let mut score = if from_trending_source {
            3.5_f32
        } else {
            1.5_f32
        };
        let aff = artist_affinity_score(&tr.artist, artist_weights);
        score += aff * 12.0;

        let hay_artist = format!("{} {}", tr.artist, tr.album);
        let genres = rl_store::recap::infer_item_genres(&tr.title, &hay_artist);
        for (gi, g) in taste_genres.iter().take(3).enumerate() {
            if genres.iter().any(|ig| ig.eq_ignore_ascii_case(g.as_str())) {
                score += match gi {
                    0 => 8.5,
                    1 => 5.0,
                    _ => 2.5,
                };
            }
        }
        if recent_top_ids.contains(&tr.id) {
            score -= 3.5;
        }

        match dedup.get_mut(&tr.id) {
            Some(existing) if score > existing.1 => {
                *existing = (tr, score, idx);
            }
            None => {
                dedup.insert(tr.id.clone(), (tr, score, idx));
            }
            _ => {}
        }
    }

    let mut ranked: Vec<(Track, f32, usize)> = dedup.into_values().collect();
    ranked.sort_by(|a, b| {
        b.1.partial_cmp(&a.1)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.2.cmp(&b.2))
    });

    // Limit consecutive songs from the exact same artist so Trending feels fresh & varied
    let mut out = Vec::with_capacity(16);
    let mut per_artist_count: HashMap<String, usize> = HashMap::new();
    for (tr, _, _) in ranked {
        let ak = primary_artist_key(&tr.artist);
        let c = per_artist_count.entry(ak).or_insert(0);
        if *c >= 2 {
            continue;
        }
        *c += 1;
        out.push(track_to_home_item(&tr));
        if out.len() >= 16 {
            break;
        }
    }
    out
}

fn build_kmp_home_supplemental(
    ytm: &InnerTubeClient,
    account_home: bool,
    local_history: &[Track],
    local_liked: &[Track],
) -> (Vec<HomeShelf>, Vec<HomeShelf>) {
    let (account_history, explore_feed, intl_shelf, new_releases_albums) = thread::scope(|s| {
        let hist_h = s.spawn(|| {
            if account_home {
                ytm.browse_account_history()
            } else {
                Vec::new()
            }
        });
        let explore_h = s.spawn(|| ytm.browse_explore().ok());
        let intl_h = s.spawn(|| -> Option<HomeShelf> {
            if account_home {
                return None;
            }
            let sr = ytm
                .search("Today's international hits", Some("Playlists"))
                .ok()?;
            let first_pl = sr.playlists.first()?;
            let cat = ytm
                .browse_catalog_page(&first_pl.browse_id, "Playlist")
                .ok()?;
            let items: Vec<HomeItem> = cat.tracks.iter().take(50).map(track_to_home_item).collect();
            if items.is_empty() {
                None
            } else {
                Some(HomeShelf::new(
                    "Today's international hits",
                    items,
                    HomeShelfLayout::Cards,
                ))
            }
        });
        let new_albums_h = s.spawn(|| ytm.browse_new_releases_albums().unwrap_or_default());
        (
            hist_h.join().unwrap_or_default(),
            explore_h.join().ok().flatten(),
            intl_h.join().ok().flatten(),
            new_albums_h.join().unwrap_or_default(),
        )
    });

    let mut supplemental = Vec::new();
    let mut supp_titles = HashSet::new();
    let mut explore_trending_tracks: Vec<Track> = Vec::new();
    let mut explore_album_items: Vec<HomeItem> = Vec::new();
    if let Some(intl) = intl_shelf {
        supp_titles.insert(intl.title.trim().to_ascii_lowercase());
        supplemental.push(intl);
    }
    if let Some(explore) = explore_feed {
        for shelf in explore.shelves {
            let key = shelf.title.trim().to_ascii_lowercase();
            if key.contains("trending") {
                for it in &shelf.items {
                    if let Some(tr) = &it.track {
                        explore_trending_tracks.push(tr.clone());
                    }
                }
            }
            if key.contains("new") || key.contains("album") || key.contains("release") {
                for it in &shelf.items {
                    if it
                        .browse_id
                        .as_deref()
                        .is_some_and(|b| b.starts_with("MPREb_") || b.starts_with("OLAK"))
                        || it.kind.as_deref().is_some_and(|k| {
                            k.eq_ignore_ascii_case("Album") || k.eq_ignore_ascii_case("EP")
                        })
                    {
                        explore_album_items.push(it.clone());
                    }
                }
            }
            if !account_home && !shelf.items.is_empty() && supp_titles.insert(key) {
                supplemental.push(shelf);
            }
        }
    }

    // Recent unique tracks: account history + local history (up to 30, matching KMP)
    let mut recent: Vec<Track> = Vec::new();
    let mut recent_ids = HashSet::new();
    for t in account_history.iter().chain(local_history.iter()) {
        if recent_ids.insert(t.id.clone()) {
            recent.push(t.clone());
            if recent.len() >= 30 {
                break;
            }
        }
    }

    // Liked unique tracks not empty
    let liked_ids: HashSet<String> = local_liked.iter().map(|t| t.id.clone()).collect();

    // User taste profile: weighted artist preferences + inferred genres from YTM history & likes
    let mut artist_weight_raw: HashMap<String, f32> = HashMap::new();
    for (idx, t) in account_history.iter().take(40).enumerate() {
        let pk = primary_artist_key(&t.artist);
        if !pk.is_empty() && pk != "unknown artist" {
            let w = if idx < 10 { 2.0 } else { 1.2 };
            *artist_weight_raw.entry(pk).or_insert(0.0) += w;
        }
    }
    for t in local_liked.iter().take(60) {
        let pk = primary_artist_key(&t.artist);
        if !pk.is_empty() && pk != "unknown artist" {
            *artist_weight_raw.entry(pk).or_insert(0.0) += 1.8;
        }
    }
    for t in local_history.iter().take(40) {
        let pk = primary_artist_key(&t.artist);
        if !pk.is_empty() && pk != "unknown artist" {
            *artist_weight_raw.entry(pk).or_insert(0.0) += 0.9;
        }
    }
    let max_aw = artist_weight_raw.values().copied().fold(1.0_f32, f32::max);
    let artist_weights: HashMap<String, f32> = artist_weight_raw
        .into_iter()
        .map(|(k, v)| (k, (v / max_aw).clamp(0.1, 1.0)))
        .collect();
    let taste_tracks: Vec<Track> = account_history
        .iter()
        .chain(local_liked.iter())
        .chain(local_history.iter())
        .take(120)
        .cloned()
        .collect();
    let taste_genres = rl_store::recap::infer_taste_genres(&taste_tracks);

    // Radio seeds: recent[0], up to 2 "Because you listened to ..." seeds, plus up to 6 Daily Discover seeds
    let quick_seed = recent.first().cloned();
    static HOME_SUPP_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let session_bucket_seed = (std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0xA11C_D15C, |d| d.as_nanos() as u64))
        ^ HOME_SUPP_COUNTER
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            .wrapping_mul(0x9E37_79B9_7F4A_7C15);
    let mut shuffled_recent = recent.clone();
    if shuffled_recent.len() > 2 {
        deterministic_shuffle(&mut shuffled_recent[1..], session_bucket_seed ^ 0xA11C);
    }
    let mut because_seeds: Vec<Track> = Vec::new();
    let mut seen_artists = HashSet::new();
    if let Some(first) = quick_seed.as_ref() {
        seen_artists.insert(primary_artist_key(&first.artist));
    }
    for t in shuffled_recent.iter().skip(1).take(16) {
        let ak = primary_artist_key(&t.artist);
        if !ak.is_empty() && seen_artists.insert(ak) {
            because_seeds.push(t.clone());
            if because_seeds.len() >= 2 {
                break;
            }
        }
    }

    let mut liked_pool: Vec<Track> = local_liked.to_vec();
    deterministic_shuffle(&mut liked_pool, session_bucket_seed ^ 0xD15C);
    let mut discover_seeds: Vec<Track> = Vec::new();
    let mut seen_disc = HashSet::new();
    for t in liked_pool
        .iter()
        .take(6)
        .chain(shuffled_recent.iter().take(6))
    {
        if seen_disc.insert(t.id.clone()) {
            discover_seeds.push(t.clone());
            if discover_seeds.len() >= 6 {
                break;
            }
        }
    }

    // Top artists across account history, likes & local history
    let mut artist_counts: HashMap<String, (String, usize)> = HashMap::new();
    for t in account_history
        .iter()
        .chain(local_liked.iter().take(40))
        .chain(local_history.iter())
    {
        let name = rl_jvm::trim(&t.artist);
        if name.is_empty() || name.eq_ignore_ascii_case("Unknown Artist") {
            continue;
        }
        let key = primary_artist_key(name);
        if key.is_empty() {
            continue;
        }
        let display = name
            .split([',', '&'])
            .next()
            .map(rl_jvm::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(name);
        let entry = artist_counts
            .entry(key)
            .or_insert_with(|| (display.to_string(), 0));
        entry.1 += 1;
    }
    let mut top_artists: Vec<(String, usize)> = artist_counts
        .into_values()
        .filter(|(_, c)| *c >= 2)
        .collect();
    top_artists.sort_by_key(|a| std::cmp::Reverse(a.1));
    let album_query_artists: Vec<String> =
        top_artists.iter().take(3).map(|(n, _)| n.clone()).collect();
    top_artists.truncate(2);

    // Collect distinct radio seed IDs + artist searches and fetch concurrently
    let mut radio_seed_list: Vec<Track> = Vec::new();
    let mut radio_seed_seen = HashSet::new();
    for t in quick_seed
        .iter()
        .chain(because_seeds.iter())
        .chain(discover_seeds.iter())
    {
        if radio_seed_seen.insert(t.id.clone()) {
            radio_seed_list.push(t.clone());
        }
    }

    let top_genre = taste_genres.first().cloned();
    let cur_year = 2026_i32;

    let (radio_map, artist_search_map, targeted_albums, genre_trending_tracks) =
        thread::scope(|s| {
            let radio_handles: Vec<_> = radio_seed_list
                .iter()
                .map(|seed| {
                    let id = seed.id.clone();
                    let seed_c = seed.clone();
                    (id, s.spawn(move || fetch_radio_tracks(ytm, &seed_c)))
                })
                .collect();
            let artist_handles: Vec<_> = top_artists
                .iter()
                .map(|(name, _)| {
                    let n = name.clone();
                    let n2 = name.clone();
                    (
                        n,
                        s.spawn(move || {
                            ytm.search(&n2, Some("songs"))
                                .map(|r| r.tracks)
                                .unwrap_or_default()
                        }),
                    )
                })
                .collect();
            let artist_album_handles: Vec<_> = album_query_artists
                .iter()
                .map(|name| {
                    let n = name.clone();
                    s.spawn(move || {
                        ytm.search(&n, Some("albums"))
                            .map(|r| r.albums)
                            .unwrap_or_default()
                    })
                })
                .collect();
            let genre_album_h = s.spawn(|| {
                if let Some(ref g) = top_genre {
                    ytm.search(&format!("new {g} albums {cur_year}"), Some("albums"))
                        .map(|r| r.albums)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                }
            });
            let genre_trend_h = s.spawn(|| {
                if let Some(ref g) = top_genre {
                    ytm.search(&format!("trending {g} songs"), Some("songs"))
                        .map(|r| r.tracks)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                }
            });

            let mut r_map: HashMap<String, Vec<Track>> = HashMap::new();
            for (id, h) in radio_handles {
                if let Ok(list) = h.join() {
                    r_map.insert(id, list);
                }
            }
            let mut a_map: HashMap<String, Vec<Track>> = HashMap::new();
            for (name, h) in artist_handles {
                if let Ok(list) = h.join() {
                    a_map.insert(name, list);
                }
            }
            let mut t_albums: Vec<CatalogItem> = Vec::new();
            for h in artist_album_handles {
                if let Ok(list) = h.join() {
                    t_albums.extend(list);
                }
            }
            if let Ok(list) = genre_album_h.join() {
                t_albums.extend(list);
            }
            let g_trend = genre_trend_h.join().unwrap_or_default();
            (r_map, a_map, t_albums, g_trend)
        });

    let mut personalized = Vec::new();
    // 1. Quick picks (List, 32 tracks from recent[0] radio or local mix)
    if let Some(seed) = quick_seed.as_ref() {
        let qp_tracks: Vec<HomeItem> = radio_map
            .get(&seed.id)
            .into_iter()
            .flatten()
            .take(32)
            .map(track_to_home_item)
            .collect();
        if !qp_tracks.is_empty() {
            personalized.push(HomeShelf::new(
                "Quick picks",
                qp_tracks,
                HomeShelfLayout::List,
            ));
        }
    }
    // 2. Keep listening (30 recent)
    if !recent.is_empty() {
        personalized.push(HomeShelf::new(
            "Keep listening",
            recent.iter().take(30).map(track_to_home_item).collect(),
            HomeShelfLayout::Cards,
        ));
    }
    // 2b. Personalized Trending songs for you (ranked by user artist & genre taste)
    if !artist_weights.is_empty() || !taste_genres.is_empty() {
        let mut trend_pool: Vec<(Track, bool)> = Vec::new();
        for t in &explore_trending_tracks {
            trend_pool.push((t.clone(), true));
        }
        for t in &genre_trending_tracks {
            trend_pool.push((t.clone(), true));
        }
        for tracks in radio_map.values() {
            for t in tracks.iter().take(10) {
                trend_pool.push((t.clone(), false));
            }
        }
        for tracks in artist_search_map.values() {
            for t in tracks.iter().take(8) {
                trend_pool.push((t.clone(), false));
            }
        }
        let recent_top_ids: HashSet<String> = recent.iter().take(5).map(|t| t.id.clone()).collect();
        let trend_items = rank_personalized_trending_tracks(
            trend_pool,
            &artist_weights,
            &taste_genres,
            &recent_top_ids,
        );
        if trend_items.len() >= 4 {
            personalized.push(HomeShelf::new(
                "Trending songs for you",
                trend_items,
                HomeShelfLayout::Cards,
            ));
        }
    }
    // 2c. Personalized New albums for you (new releases + artist/genre new albums)
    {
        let mut album_candidates: Vec<(HomeItem, bool)> = Vec::new();
        for item in new_releases_albums {
            album_candidates.push((item, true));
        }
        for item in explore_album_items {
            album_candidates.push((item, true));
        }
        for cat in targeted_albums {
            album_candidates.push((catalog_album_to_home_item(&cat), false));
        }
        let ranked_albums = rank_personalized_new_albums(
            album_candidates,
            &artist_weights,
            &taste_genres,
            cur_year,
        );
        if !ranked_albums.is_empty() {
            personalized.push(HomeShelf::new(
                "New albums for you",
                ranked_albums,
                HomeShelfLayout::Cards,
            ));
        }
    }
    // Helper for "Because you listened to <seed>"
    let make_because_shelf = |seed: &Track| -> Option<HomeShelf> {
        let list = radio_map.get(&seed.id)?;
        let items: Vec<HomeItem> = list
            .iter()
            .filter(|t| !recent_ids.contains(&t.id))
            .take(20)
            .map(track_to_home_item)
            .collect();
        if items.len() >= 4 {
            Some(HomeShelf::new(
                format!("Because you listened to {}", seed.title),
                items,
                HomeShelfLayout::Cards,
            ))
        } else {
            None
        }
    };
    if let Some(s0) = because_seeds.first().and_then(make_because_shelf) {
        personalized.push(s0);
    }
    // 4. Daily discover (24 tracks, 4 per seed round-robin, excluding seed & liked)
    if !discover_seeds.is_empty() {
        let mut buckets: Vec<Vec<Track>> = discover_seeds
            .iter()
            .filter_map(|seed| {
                radio_map.get(&seed.id).map(|list| {
                    list.iter()
                        .filter(|t| !seen_disc.contains(&t.id) && !liked_ids.contains(&t.id))
                        .take(4)
                        .cloned()
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        let mut disc_items = Vec::new();
        let mut disc_seen = HashSet::new();
        for round in 0..4 {
            for bucket in &mut buckets {
                if let Some(t) = bucket.get(round)
                    && disc_seen.insert(t.id.clone())
                {
                    disc_items.push(track_to_home_item(t));
                }
            }
            if disc_items.len() >= 24 {
                break;
            }
        }
        if disc_items.len() >= 4 {
            disc_items.truncate(24);
            personalized.push(HomeShelf::new(
                "Daily discover",
                disc_items,
                HomeShelfLayout::Cards,
            ));
        }
    }
    if let Some(s1) = because_seeds.get(1).and_then(make_because_shelf) {
        personalized.push(s1);
    }
    // 6. More from <artist>
    for (artist_name, _) in &top_artists {
        if let Some(list) = artist_search_map.get(artist_name) {
            let target_key = primary_artist_key(artist_name);
            let mut seen_titles = HashSet::new();
            let items: Vec<HomeItem> = list
                .iter()
                .filter(|t| {
                    let ak = primary_artist_key(&t.artist);
                    let artist_matches = target_key.is_empty()
                        || ak == target_key
                        || t.artist.to_ascii_lowercase().contains(&target_key);
                    artist_matches
                        && !recent_ids.contains(&t.id)
                        && seen_titles.insert(rl_jvm::trim(&t.title).to_ascii_lowercase())
                })
                .take(15)
                .map(track_to_home_item)
                .collect();
            if items.len() >= 4 {
                personalized.push(HomeShelf::new(
                    format!("More from {artist_name}"),
                    items,
                    HomeShelfLayout::Cards,
                ));
            }
        }
    }
    // 7. Rediscover your likes
    let mut rediscover: Vec<HomeItem> = liked_pool
        .iter()
        .filter(|t| !recent_ids.contains(&t.id))
        .take(20)
        .map(track_to_home_item)
        .collect();
    if rediscover.len() >= 8 {
        deterministic_shuffle(&mut rediscover, session_bucket_seed ^ 0xBEEF);
        personalized.push(HomeShelf::new(
            "Rediscover your likes",
            rediscover,
            HomeShelfLayout::Cards,
        ));
    }

    (personalized, supplemental)
}

fn split_catalog_artists_albums(items: Vec<CatalogItem>) -> (Vec<CatalogItem>, Vec<CatalogItem>) {
    let mut artists = Vec::new();
    let mut albums = Vec::new();
    for item in items {
        let sub = item.subtitle.to_ascii_lowercase();
        if sub.starts_with("artist") || item.browse_id.starts_with("UC") {
            artists.push(item);
        } else if sub.starts_with("album")
            || sub.starts_with("single")
            || is_album_browse_id(&item.browse_id)
        {
            albums.push(item);
        }
    }
    (artists, albums)
}

fn rank_and_dedup_tracks(query: &str, raw: Vec<Track>, limit: usize) -> Vec<Track> {
    let mut by_id: HashMap<String, Track> = HashMap::new();
    let mut rank_inputs = Vec::new();
    for t in raw {
        if by_id.contains_key(&t.id) {
            continue;
        }
        rank_inputs.push(RankTrack {
            id: t.id.clone(),
            title: t.title.clone(),
            artist: t.artist.clone(),
        });
        by_id.insert(t.id.clone(), t);
    }
    let ranked = rank_songs_for_query(query, rank_inputs);
    ranked
        .into_iter()
        .filter_map(|rt| by_id.remove(&rt.id))
        .take(limit)
        .collect()
}

pub(crate) fn resolve_suggestion_top_result(
    query: &str,
    api_top: Option<SearchTopResult>,
    artists: &[CatalogItem],
    tracks: &[Track],
    albums: &[CatalogItem],
) -> Option<SearchTopResult> {
    if api_top.is_some() {
        return api_top;
    }
    let normalized = query.trim();
    if normalized.is_empty() {
        return None;
    }
    if let Some(art) = artists
        .iter()
        .find(|a| a.title.trim().eq_ignore_ascii_case(normalized))
    {
        return Some(SearchTopResult {
            kind: "Artist".into(),
            track: None,
            item: Some(art.clone()),
        });
    }
    if let Some(trk) = tracks
        .iter()
        .find(|t| t.title.trim().eq_ignore_ascii_case(normalized))
    {
        return Some(SearchTopResult {
            kind: "Song".into(),
            track: Some(trk.clone()),
            item: None,
        });
    }
    if let Some(alb) = albums
        .iter()
        .find(|a| a.title.trim().eq_ignore_ascii_case(normalized))
    {
        return Some(SearchTopResult {
            kind: "Album".into(),
            track: None,
            item: Some(alb.clone()),
        });
    }
    None
}

type SearchCacheKey = (String, Option<String>);
type SearchCache = Mutex<Vec<(SearchCacheKey, Instant, SearchResults)>>;

fn search_results_cache() -> &'static SearchCache {
    static CACHE: OnceLock<SearchCache> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

fn execute_search_with_cache(
    ytm: &InnerTubeClient,
    query: &str,
    filter: Option<&str>,
) -> Result<SearchResults, String> {
    let trimmed = rl_jvm::trim(query);
    if rl_jvm::is_blank(trimmed) {
        return Ok(SearchResults::default());
    }
    let key = (
        trimmed.to_lowercase(),
        filter.map(|f| f.trim().to_lowercase()),
    );
    if let Ok(mut guard) = search_results_cache().lock() {
        let now = Instant::now();
        guard.retain(|(_, ts, _)| now.duration_since(*ts) < Duration::from_secs(600));
        if let Some(pos) = guard.iter().position(|(k, _, _)| *k == key) {
            let entry = guard.remove(pos);
            let res = entry.2.clone();
            guard.push(entry);
            return Ok(res);
        }
    }

    let computed = if filter.is_none() {
        let (all_res, songs_res, videos_res, albums_res, artists_res, playlists_res) =
            thread::scope(|s| {
                let h_all = s.spawn(|| ytm.search(trimmed, None));
                let h_songs = s.spawn(|| ytm.search(trimmed, Some("songs")));
                let h_videos = s.spawn(|| ytm.search(trimmed, Some("videos")));
                let h_albums = s.spawn(|| ytm.search(trimmed, Some("albums")));
                let h_artists = s.spawn(|| ytm.search(trimmed, Some("artists")));
                let h_playlists = s.spawn(|| ytm.search(trimmed, Some("playlists")));
                (
                    h_all
                        .join()
                        .unwrap_or_else(|_| Err("search join failed".into())),
                    h_songs
                        .join()
                        .unwrap_or_else(|_| Err("search join failed".into())),
                    h_videos
                        .join()
                        .unwrap_or_else(|_| Err("search join failed".into())),
                    h_albums
                        .join()
                        .unwrap_or_else(|_| Err("search join failed".into())),
                    h_artists
                        .join()
                        .unwrap_or_else(|_| Err("search join failed".into())),
                    h_playlists
                        .join()
                        .unwrap_or_else(|_| Err("search join failed".into())),
                )
            });

        if all_res.is_err()
            && songs_res.is_err()
            && albums_res.is_err()
            && artists_res.is_err()
            && playlists_res.is_err()
        {
            all_res
        } else {
            let all_ok = all_res.ok();
            let songs_ok = songs_res.ok();
            let videos_ok = videos_res.ok();
            let albums_ok = albums_res.ok();
            let artists_ok = artists_res.ok();
            let playlists_ok = playlists_res.ok();

            let mut raw_tracks = Vec::new();
            if let Some(ref r) = songs_ok {
                raw_tracks.extend(r.tracks.iter().cloned());
            }
            if let Some(ref r) = videos_ok {
                raw_tracks.extend(r.tracks.iter().cloned());
            }
            if raw_tracks.is_empty()
                && let Some(ref r) = all_ok
            {
                raw_tracks.extend(r.tracks.iter().cloned());
            }
            let tracks = rank_and_dedup_tracks(trimmed, raw_tracks, 40);

            let albums = albums_ok
                .map(|r| r.albums)
                .filter(|v| !v.is_empty())
                .or_else(|| all_ok.as_ref().map(|r| r.albums.clone()))
                .unwrap_or_default();
            let artists = artists_ok
                .map(|r| r.artists)
                .filter(|v| !v.is_empty())
                .or_else(|| all_ok.as_ref().map(|r| r.artists.clone()))
                .unwrap_or_default();
            let playlists = playlists_ok
                .map(|r| r.playlists)
                .filter(|v| !v.is_empty())
                .or_else(|| all_ok.as_ref().map(|r| r.playlists.clone()))
                .unwrap_or_default();
            let filters = all_ok
                .as_ref()
                .map(|r| r.filters.clone())
                .unwrap_or_default();
            let summaries = all_ok
                .as_ref()
                .map(|r| r.summaries.clone())
                .unwrap_or_default();
            let top_result = resolve_suggestion_top_result(
                trimmed,
                all_ok.and_then(|r| r.top_result),
                &artists,
                &tracks,
                &albums,
            );

            Ok(SearchResults {
                top_result,
                tracks,
                albums,
                artists,
                playlists,
                filters,
                summaries,
            })
        }
    } else {
        ytm.search(trimmed, filter)
    };

    if let Ok(ref res) = computed
        && let Ok(mut guard) = search_results_cache().lock()
    {
        if guard.len() >= 40 {
            guard.remove(0);
        }
        guard.push((key, Instant::now(), res.clone()));
    }
    computed
}

fn sorted_by_exact_title(query: &str, items: Vec<CatalogItem>) -> Vec<CatalogItem> {
    let mut exact = Vec::new();
    let mut rest = Vec::new();
    for item in items {
        if search_name_matches(query, &item.title) {
            exact.push(item);
        } else {
            rest.push(item);
        }
    }
    exact.extend(rest);
    exact
}

fn emit_live_search_suggestions(
    ytm: &InnerTubeClient,
    query: &str,
    event_tx: &Sender<RuntimeEvent>,
) {
    if rl_jvm::is_blank(query) {
        return;
    }
    let trimmed = rl_jvm::trim(query).to_string();
    let body = json!({
        "context": ytm.current_context(None),
        "input": &trimmed,
    })
    .to_string();
    let url =
        format!("https://music.youtube.com/youtubei/v1/music/get_search_suggestions?key={API_KEY}");

    let mut terms = Vec::new();
    let mut initial_tracks = Vec::new();
    let mut initial_artists = Vec::new();
    let mut initial_albums = Vec::new();

    if let Ok(resp) = ytm.post_json(&url, &body, true, None, false) {
        for renderer in find_objects(&resp, "searchSuggestionRenderer") {
            if let Some(sug) = renderer.get("suggestion") {
                let text = all_run_text(sug);
                if !rl_jvm::is_blank(&text) && !terms.contains(&text) {
                    terms.push(text);
                }
            }
        }
        let mut seen_ids = HashSet::new();
        for renderer in find_objects(&resp, "musicResponsiveListItemRenderer") {
            if let Some(track) = track_from_search_item(renderer, "")
                && seen_ids.insert(track.id.clone())
            {
                initial_tracks.push(track);
            }
        }
        let (a, alb) = split_catalog_artists_albums(catalog_items(&resp));
        initial_artists = a;
        initial_albums = alb;
    }

    terms.truncate(7);
    let initial_ranked = rank_and_dedup_tracks(&trimmed, initial_tracks.clone(), 5);
    let initial_art: Vec<CatalogItem> = initial_artists.iter().take(3).cloned().collect();
    let initial_alb: Vec<CatalogItem> = initial_albums.iter().take(3).cloned().collect();
    let initial_top =
        resolve_suggestion_top_result(&trimmed, None, &initial_art, &initial_ranked, &initial_alb);
    let _ = event_tx.send(RuntimeEvent::SearchSuggestionsLoaded {
        query: query.to_string(),
        suggestions: terms.clone(),
        top_result: initial_top,
        tracks: initial_ranked,
        artists: initial_art,
        albums: initial_alb,
        loading_more: true,
    });

    let search_with_retry = |filter: Option<&str>| -> Option<SearchResults> {
        ytm.search(&trimmed, filter).ok().or_else(|| {
            thread::sleep(Duration::from_millis(60));
            ytm.search(&trimmed, filter).ok()
        })
    };

    let (all_res, songs_res, artists_res, albums_res) = thread::scope(|s| {
        let h_all = s.spawn(|| ytm.search(&trimmed, None).ok());
        let h_songs = s.spawn(|| search_with_retry(Some("songs")));
        let h_artists = s.spawn(|| search_with_retry(Some("artists")));
        let h_albums = s.spawn(|| search_with_retry(Some("albums")));
        (
            h_all.join().ok().flatten(),
            h_songs.join().ok().flatten(),
            h_artists.join().ok().flatten(),
            h_albums.join().ok().flatten(),
        )
    });

    let mut merged_tracks = initial_tracks;
    if let Some(ref sr) = songs_res {
        merged_tracks.extend(sr.tracks.iter().cloned());
    }
    let ranked_tracks = rank_and_dedup_tracks(&trimmed, merged_tracks, 6);

    let mut merged_artists = Vec::new();
    let mut seen_art = HashSet::new();
    for item in artists_res
        .iter()
        .flat_map(|r| r.artists.iter())
        .chain(initial_artists.iter())
        .chain(all_res.iter().flat_map(|r| r.artists.iter()))
    {
        if !is_album_browse_id(&item.browse_id) && seen_art.insert(item.browse_id.clone()) {
            merged_artists.push(item.clone());
        }
    }
    let merged_artists: Vec<CatalogItem> = sorted_by_exact_title(&trimmed, merged_artists)
        .into_iter()
        .take(3)
        .collect();

    let mut merged_albums = Vec::new();
    let mut seen_alb = HashSet::new();
    for item in albums_res
        .iter()
        .flat_map(|r| r.albums.iter())
        .chain(initial_albums.iter())
        .chain(all_res.iter().flat_map(|r| r.albums.iter()))
    {
        if is_album_browse_id(&item.browse_id) && seen_alb.insert(item.browse_id.clone()) {
            merged_albums.push(item.clone());
        }
    }
    let merged_albums: Vec<CatalogItem> = sorted_by_exact_title(&trimmed, merged_albums)
        .into_iter()
        .take(3)
        .collect();

    let mut top_result = resolve_suggestion_top_result(
        &trimmed,
        all_res.as_ref().and_then(|r| r.top_result.clone()),
        &merged_artists,
        &ranked_tracks,
        &merged_albums,
    );
    if let Some(ref mut top) = top_result
        && let Some(ref mut trk) = top.track
        && let Some(enriched) = ranked_tracks.iter().find(|t| t.id == trk.id)
    {
        if trk.album.is_empty() && !enriched.album.is_empty() {
            trk.album = enriched.album.clone();
        }
        if trk.duration_ms <= 0 && enriched.duration_ms > 0 {
            trk.duration_ms = enriched.duration_ms;
        }
    }

    let _ = event_tx.send(RuntimeEvent::SearchSuggestionsLoaded {
        query: query.to_string(),
        suggestions: terms,
        top_result,
        tracks: ranked_tracks,
        artists: merged_artists,
        albums: merged_albums,
        loading_more: false,
    });
}

fn fetch_radio_tracks(ytm: &InnerTubeClient, seed: &Track) -> Vec<Track> {
    fetch_radio_tracks_kmp(ytm, seed, &[], &[], None)
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedRadioHistory {
    #[serde(default)]
    last_by_seed: HashMap<String, Vec<String>>,
    #[serde(default)]
    recent: Vec<String>,
}

fn radio_history_mutex() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn next_radio_rng_seed() -> u64 {
    static CTR: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);
    let ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let c = CTR.fetch_add(1, Ordering::Relaxed);
    let mut z = ns ^ c.rotate_left(17) ^ 0xa076_1d64_78bd_642f;
    z ^= z >> 30;
    z = z.wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z ^= z >> 27;
    z = z.wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

pub(crate) fn mix_fresh_radio_candidates(
    seed_id: &str,
    primary: Vec<Track>,
    secondary: Vec<Track>,
    excluded_ids: &[String],
    previous_for_seed: &HashSet<String>,
    recent_suggestions: &HashSet<String>,
    rng_seed: u64,
) -> Vec<Track> {
    let excluded_set: HashSet<&str> = excluded_ids.iter().map(String::as_str).collect();
    let mut rng = if rng_seed == 0 {
        0x517c_c1b7_2722_0a95
    } else {
        rng_seed
    };
    let mut next_unit_f32 = || -> f32 {
        rng ^= rng >> 12;
        rng ^= rng << 25;
        rng ^= rng >> 27;
        let v = rng.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 40;
        (v as f32) / ((1u32 << 24) as f32)
    };

    let mut scored: HashMap<String, (Track, f32)> = HashMap::new();
    let mut consider = |track: Track, rank: f32| {
        if rl_jvm::is_blank(&track.id)
            || track.id == seed_id
            || excluded_set.contains(track.id.as_str())
        {
            return;
        }
        let mut score = rank + next_unit_f32() * 9.0;
        if previous_for_seed.contains(track.id.as_str()) {
            score += 14.0;
        } else if recent_suggestions.contains(track.id.as_str()) {
            score += 7.0;
        }
        match scored.get_mut(&track.id) {
            Some(existing) if score >= existing.1 => {}
            Some(existing) => *existing = (track, score),
            None => {
                scored.insert(track.id.clone(), (track, score));
            }
        }
    };

    for (idx, track) in primary.into_iter().enumerate() {
        consider(track, idx as f32);
    }
    for (idx, track) in secondary.into_iter().enumerate() {
        consider(track, 2.0 + (idx as f32) * 1.4);
    }

    let mut list: Vec<(Track, f32)> = scored.into_values().collect();
    list.sort_by(|a, b| a.1.total_cmp(&b.1));
    list.into_iter().take(60).map(|(t, _)| t).collect()
}

fn fetch_radio_tracks_kmp(
    ytm: &InnerTubeClient,
    seed: &Track,
    excluded_ids: &[String],
    recent_suggestions: &[String],
    data_dir: Option<&Path>,
) -> Vec<Track> {
    if rl_jvm::is_blank(&seed.id) {
        return Vec::new();
    }
    ytm.ensure_visitor_data();
    let url = format!("https://music.youtube.com/youtubei/v1/next?key={API_KEY}");

    let fetch_next_chain = |seed_id: &str, max_cont: usize| -> Vec<Track> {
        let body = json!({
            "context": ytm.current_context(None),
            "videoId": seed_id,
            "playlistId": format!("RDAMVM{seed_id}"),
            "enablePersistentPlaylistPanel": true,
            "isAudioOnly": true,
        })
        .to_string();
        let Ok(resp) = ytm.post_json(&url, &body, true, None, false) else {
            return Vec::new();
        };
        let mut list = Vec::new();
        let mut seen_local = HashSet::new();
        for obj in find_objects(&resp, "playlistPanelVideoRenderer") {
            if let Some(track) = track_from_playlist_panel_item(obj)
                && seen_local.insert(track.id.clone())
            {
                list.push(track);
            }
        }
        let mut cont = extract_next_continuation(&resp);
        for _ in 0..max_cont {
            if list.len() >= 60 {
                break;
            }
            let Some(tok) = cont.take() else {
                break;
            };
            let cbody = browse_body(ytm.current_context(None), None, Some(&tok), None);
            let Ok(cresp) = ytm.post_json(&url, &cbody, true, None, false) else {
                break;
            };
            let mut added = 0;
            for obj in find_objects(&cresp, "playlistPanelVideoRenderer") {
                if let Some(track) = track_from_playlist_panel_item(obj)
                    && seen_local.insert(track.id.clone())
                {
                    list.push(track);
                    added += 1;
                }
            }
            if added == 0 {
                break;
            }
            cont = extract_next_continuation(&cresp);
        }
        list
    };

    let primary: Vec<Track> = fetch_next_chain(&seed.id, 4)
        .into_iter()
        .filter(|t| t.id != seed.id)
        .collect();
    let rng_seed = next_radio_rng_seed();
    let second_seed = if primary.len() >= 6 {
        let window_end = primary.len().min(12);
        let span = (window_end - 1).max(1);
        let pick_idx = 1 + ((rng_seed as usize) % span);
        primary.get(pick_idx).map(|t| t.id.clone())
    } else {
        primary.first().map(|t| t.id.clone())
    };
    let secondary = second_seed
        .as_deref()
        .map(|id2| fetch_next_chain(id2, 2))
        .unwrap_or_default();

    let mut previous_for_seed = HashSet::new();
    let mut recent_all: HashSet<String> = recent_suggestions.iter().cloned().collect();
    if let Some(dir) = data_dir {
        let path = dir.join("radio_history.json");
        let _guard = radio_history_mutex().lock().ok();
        if let Ok(raw) = fs::read_to_string(&path)
            && let Ok(hist) = serde_json::from_str::<PersistedRadioHistory>(&raw)
        {
            if let Some(prev) = hist.last_by_seed.get(&seed.id) {
                previous_for_seed.extend(prev.iter().cloned());
            }
            recent_all.extend(hist.recent);
        }
    }

    let mixed = mix_fresh_radio_candidates(
        &seed.id,
        primary,
        secondary,
        excluded_ids,
        &previous_for_seed,
        &recent_all,
        rng_seed,
    );

    if let Some(dir) = data_dir
        && !mixed.is_empty()
    {
        let path = dir.join("radio_history.json");
        let _guard = radio_history_mutex().lock().ok();
        let mut hist = fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<PersistedRadioHistory>(&raw).ok())
            .unwrap_or_default();
        hist.last_by_seed.insert(
            seed.id.clone(),
            mixed.iter().take(16).map(|t| t.id.clone()).collect(),
        );
        while hist.last_by_seed.len() > 200 {
            if let Some(first_key) = hist.last_by_seed.keys().next().cloned() {
                hist.last_by_seed.remove(&first_key);
            } else {
                break;
            }
        }
        hist.recent
            .extend(mixed.iter().take(20).map(|t| t.id.clone()));
        if hist.recent.len() > 400 {
            let drain_n = hist.recent.len() - 400;
            hist.recent.drain(0..drain_n);
        }
        if let Ok(bytes) = serde_json::to_vec(&hist) {
            let _ = rl_store::storage::atomic_write(&path, &bytes);
        }
    }

    mixed
}

fn playlist_sync_mutex() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

fn offline_artwork_file_uri(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw
        .strip_prefix(r"\\?\")
        .map(ToString::to_string)
        .unwrap_or_else(|| raw.into_owned());
    let forward = stripped.replace('\\', "/");
    let trimmed = forward.trim_start_matches('/');
    format!("file:///{trimmed}")
}

fn seed_url_artwork_key_from_offline(audio_cache: &AudioCache, track_id: &str, raw_url: &str) {
    let trimmed = rl_store::prefs::sanitize_migrated_url(raw_url);
    if rl_jvm::is_blank(&trimmed) || trimmed.starts_with("file://") {
        return;
    }
    let cache_key = format!("{:x}", rl_jvm::java_string_hash_code(&trimmed) as u32);
    audio_cache.seed_artwork_url_cache(track_id, &cache_key);
}

fn seed_url_artwork_cache_from_offline(audio_cache: &AudioCache, track: &Track) {
    let Some(raw_url) = track.artwork_url.as_deref() else {
        return;
    };
    seed_url_artwork_key_from_offline(audio_cache, &track.id, raw_url);
}

fn compute_library_audio_lists(
    audio_cache: &AudioCache,
    known_tracks: &[Track],
) -> (Vec<Track>, Vec<Track>) {
    let mut downloaded = audio_cache.load_offline_tracks();
    downloaded.retain(|t| !rl_jvm::is_blank(&t.id) && audio_cache.is_downloaded(&t.id));
    let mut dl_seen: HashSet<String> = downloaded.iter().map(|t| t.id.clone()).collect();
    for tr in known_tracks {
        if !rl_jvm::is_blank(&tr.id)
            && audio_cache.is_downloaded(&tr.id)
            && dl_seen.insert(tr.id.clone())
        {
            downloaded.push(tr.clone());
        }
    }
    for tr in &mut downloaded {
        if tr.duration_ms <= 0
            && let Some(path) = audio_cache.playable_local_file(&tr.id)
            && let Some(probed_ms) = probe_file_duration_ms(&path)
        {
            tr.duration_ms = probed_ms;
        }
        if tr.artwork_url.as_deref().is_none_or(rl_jvm::is_blank) {
            if let Some(art_path) = audio_cache.offline_artwork_file(&tr.id) {
                tr.artwork_url = Some(offline_artwork_file_uri(&art_path));
            }
        } else {
            seed_url_artwork_cache_from_offline(audio_cache, tr);
        }
    }
    let mut cached = Vec::new();
    let mut c_seen = HashSet::new();
    for tr in known_tracks {
        if !rl_jvm::is_blank(&tr.id)
            && !audio_cache.is_downloaded(&tr.id)
            && audio_cache.is_cached_on_disk(&tr.id)
            && c_seen.insert(tr.id.clone())
        {
            cached.push(tr.clone());
        }
    }
    (downloaded, cached)
}

fn sync_account_library(
    ytm: &InnerTubeClient,
) -> (Vec<Track>, Vec<WindowsPlaylist>, Vec<Track>, bool, bool) {
    if ytm.session().is_none() {
        return (Vec::new(), Vec::new(), Vec::new(), false, false);
    }
    let (liked, pl_res, history) = thread::scope(|s| {
        let h_liked = s.spawn(|| ytm.browse_account_liked_songs());
        let h_pl = s.spawn(|| ytm.browse_account_liked_playlists());
        let h_hist = s.spawn(|| ytm.browse_account_history());
        (
            h_liked.join().unwrap_or_default(),
            h_pl.join().unwrap_or_default(),
            h_hist.join().unwrap_or_default(),
        )
    });
    let playlists: Vec<WindowsPlaylist> = pl_res
        .playlists
        .into_iter()
        .map(|item| WindowsPlaylist {
            name: item.title,
            tracks: Vec::new(),
            browse_id: Some(item.browse_id),
            description: String::new(),
            privacy: "PRIVATE".into(),
            pinned: false,
            cover_url: item.cover_url,
            collaborative: false,
            remote_count: item.remote_count,
            linked_at_ms: 0,
            seen_on_account: true,
            keep_local: false,
            last_added_artwork: None,
            custom_cover: false,
        })
        .collect();
    (
        liked,
        playlists,
        history,
        pl_res.complete,
        pl_res.account_view,
    )
}

fn sync_remote_like(ytm: &InnerTubeClient, video_id: &str, liked: bool) {
    if ytm.session().is_none() || rl_jvm::is_blank(video_id) {
        return;
    }
    let endpoint = if liked {
        "like/like"
    } else {
        "like/removelike"
    };
    let url = format!("https://music.youtube.com/youtubei/v1/{endpoint}?key={API_KEY}");
    let _ = ytm.account_post_json(
        &url,
        |_| true,
        |ctx| {
            json!({
                "context": ctx,
                "target": { "videoId": video_id },
            })
            .to_string()
        },
    );
}

pub fn lyrics_search_cache_key(title: &str, artist: &str) -> String {
    format!(
        "{}|{}",
        rl_jvm::trim(title).to_ascii_lowercase(),
        rl_jvm::trim(artist).to_ascii_lowercase()
    )
}

fn search_lyrics_candidates(
    track: &Track,
    title: &str,
    artist: &str,
    data_dir: &Path,
    ytm: &InnerTubeClient,
) -> Vec<LyricsCandidate> {
    let mut query_track = track.clone();
    if !rl_jvm::is_blank(title) {
        query_track.title = rl_jvm::trim(title).to_string();
    }
    if !rl_jvm::is_blank(artist) {
        query_track.artist = rl_jvm::trim(artist).to_string();
    }
    let agent = http_agent();
    let qt = &query_track;
    let same_song = rl_jvm::is_blank(title)
        || rl_jvm::trim(title).eq_ignore_ascii_case(rl_jvm::trim(&track.title));

    let (lrcred, pax, better, mxm, kugou, lrclib, ytm_res) = thread::scope(|s| {
        let h_lrcred = s.spawn(|| fetch_lrc_red_candidates_with_writers(&agent, qt, 4));
        let h_pax = s.spawn(|| fetch_paxsenix_candidates_with_writers(&agent, data_dir, qt, 4));
        let h_better = s.spawn(|| fetch_better_lyrics_with_writers(&agent, qt));
        let h_mxm = s.spawn(|| fetch_musixmatch_candidates_for_track(&agent, data_dir, qt, true));
        let h_kugou = s.spawn(|| fetch_kugou_for_track(&agent, qt, 3));
        let h_lrc = s.spawn(|| fetch_lrclib_for_track(&agent, qt, 4));
        let h_ytm = s.spawn(|| {
            if same_song {
                fetch_youtube_music_lyrics(ytm, &track.id)
            } else {
                None
            }
        });
        (
            h_lrcred.join().unwrap_or_default(),
            h_pax.join().unwrap_or_default(),
            h_better.join().ok().flatten(),
            h_mxm.join().unwrap_or_default(),
            h_kugou.join().unwrap_or_default(),
            h_lrc.join().unwrap_or_default(),
            h_ytm.join().ok().flatten(),
        )
    });

    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut push_cand = |provider: &str, lyrics: String, songwriters: Vec<String>| {
        if !has_all_zero_timestamps(&lyrics) && seen.insert(lyrics.clone()) {
            out.push(LyricsCandidate {
                provider: provider.into(),
                lyrics,
                songwriters,
            });
        }
    };
    for (lyrics, writers) in lrcred {
        push_cand("LRC.RED", lyrics, writers);
    }
    for (lyrics, writers) in pax {
        push_cand("Paxsenix", lyrics, writers);
    }
    if let Some((lyrics, writers)) = better {
        push_cand("BetterLyrics", lyrics, writers);
    }
    for lyrics in mxm {
        push_cand("Musixmatch", lyrics, Vec::new());
    }
    for lyrics in kugou {
        push_cand("KuGou", lyrics, Vec::new());
    }
    for lyrics in lrclib {
        push_cand("LRCLIB", lyrics, Vec::new());
    }
    if let Some(lyrics) = ytm_res {
        push_cand("YouTube Music", lyrics, Vec::new());
    }

    out.sort_by_key(|c| std::cmp::Reverse(lyrics_timing_priority(&c.lyrics)));
    out
}

fn contains_word_phrase(haystack_lower: &str, phrase_lower: &str) -> bool {
    if phrase_lower.is_empty() {
        return false;
    }
    let bytes = haystack_lower.as_bytes();
    let plen = phrase_lower.len();
    let mut start = 0;
    while let Some(rel) = haystack_lower[start..].find(phrase_lower) {
        let idx = start + rel;
        let end = idx + plen;
        let left_ok =
            phrase_lower.starts_with('#') || idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn strip_vevo_or_official_spaceless(name: &str) -> String {
    let compact: String = canonical_artist(name)
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    for suffix in ["vevo", "official"] {
        if let Some(stripped) = compact.strip_suffix(suffix)
            && !stripped.is_empty()
        {
            return stripped.to_string();
        }
    }
    compact
}

fn video_artist_matches_name(track_artist: &str, candidate_name: &str) -> bool {
    if artists_refer_to_same_artist(track_artist, candidate_name) {
        return true;
    }
    let cand_norm = strip_vevo_or_official_spaceless(candidate_name);
    if cand_norm.is_empty() {
        return false;
    }
    track_artist
        .split([',', '&', '/', ';'])
        .map(strip_vevo_or_official_spaceless)
        .any(|part| !part.is_empty() && part == cand_norm)
}

fn strip_artist_prefix_from_video_title(video_title: &str, track_artist: &str) -> String {
    for sep in [" - ", " — ", " – ", " | ", ": "] {
        if let Some((left, right)) = video_title.split_once(sep)
            && video_artist_matches_name(track_artist, left)
        {
            let trimmed = right
                .trim()
                .trim_matches(|c| matches!(c, '\'' | '"' | '“' | '”' | '「' | '」' | '『' | '』'));
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    video_title.trim().to_string()
}

fn video_title_matches_song(track_title: &str, track_artist: &str, candidate_title: &str) -> bool {
    if titles_refer_to_same_song(track_title, candidate_title) {
        return true;
    }
    let stripped = strip_artist_prefix_from_video_title(candidate_title, track_artist);
    stripped != candidate_title.trim() && titles_refer_to_same_song(track_title, &stripped)
}

fn video_artist_matches(
    track_artist: &str,
    candidate_artist: &str,
    candidate_title: &str,
) -> (bool, bool) {
    let track_lower = track_artist.to_lowercase();
    let cand_lower = candidate_artist.to_lowercase();

    if (cand_lower.contains(" - topic") || cand_lower.ends_with(" topic"))
        && !track_lower.contains("topic")
    {
        return (false, false);
    }

    const UNOFFICIAL_CHANNEL_MARKERS: &[&str] = &[
        "lyrics",
        "lyric",
        "lirik",
        "letra",
        "letras",
        "7clouds",
        "vibe music",
        "latin hype",
        "cakes & eclairs",
        "unique sound",
        "shadow music",
        "dope lyrics",
        "syrebralvibes",
        "nightcore",
        "karaoke",
        "cover",
        "tribute",
        "instrumental",
        "fan account",
        "fanpage",
        "fan page",
        "edits",
        "amv",
        "fmv",
        "sub español",
        "sub espanol",
        "terjemahan",
        "indo sub",
        "english sub",
        "traducida",
        "reaction",
    ];
    if UNOFFICIAL_CHANNEL_MARKERS.iter().any(|marker| {
        contains_word_phrase(&cand_lower, marker) && !contains_word_phrase(&track_lower, marker)
    }) {
        return (false, false);
    }

    if video_artist_matches_name(track_artist, candidate_artist) {
        let track_canon = canonical_artist(track_artist);
        let cand_canon = canonical_artist(candidate_artist);
        let strong = cand_canon == track_canon
            || cand_lower.contains("vevo")
            || strip_vevo_or_official_spaceless(candidate_artist)
                == strip_vevo_or_official_spaceless(track_artist);
        return (true, strong);
    }

    const OFFICIAL_LABEL_CHANNELS: &[&str] = &[
        "hybe labels",
        "bighit music",
        "smtown",
        "jyp entertainment",
        "yg entertainment",
        "starship",
        "1thek",
        "88rising",
        "dirty hit",
        "atlantic records",
        "fueled by ramen",
        "interscope",
        "republic records",
        "sony music",
        "warner records",
        "columbia records",
        "rca records",
        "sub pop",
        "matador",
        "def jam",
        "universal music",
        "vevo",
    ];
    if OFFICIAL_LABEL_CHANNELS
        .iter()
        .any(|lbl| cand_lower.contains(lbl))
    {
        let stripped = strip_artist_prefix_from_video_title(candidate_title, track_artist);
        let title_lower = candidate_title.to_lowercase();
        let primary_artist = track_artist
            .split([',', '&', '/', ';'])
            .next()
            .map(canonical_artist)
            .unwrap_or_default();
        if stripped != candidate_title.trim()
            || (!primary_artist.is_empty() && contains_word_phrase(&title_lower, &primary_artist))
        {
            return (true, true);
        }
    }

    (false, false)
}

fn is_disallowed_non_mv_title(candidate_title: &str, source_track_title: &str) -> bool {
    let cand_lower = candidate_title.to_lowercase();
    let src_lower = source_track_title.to_lowercase();

    const DISALLOWED_TITLE_PHRASES: &[&str] = &[
        "lyric video",
        "lyrics video",
        "official lyric",
        "lyrics",
        "lyric",
        "lirik",
        "letra",
        "letras",
        "karaoke",
        "sing along",
        "official audio",
        "(audio)",
        "[audio]",
        "audio only",
        "full audio",
        "hq audio",
        "instrumental",
        "acappella",
        "a cappella",
        "nightcore",
        "8d audio",
        "8d",
        "1 hour",
        "10 hours",
        "sped up",
        "speed up",
        "slowed",
        "reverb",
        "bass boosted",
        "chipmunk",
        "fan made",
        "fanmade",
        "fan video",
        "fmv",
        "amv",
        "gmv",
        "reaction",
        "teaser",
        "trailer",
        "preview",
        "snippet",
        "behind the scenes",
        "making of",
        "#shorts",
        "shorts",
        "cover",
        "tutorial",
        "choreography",
        "dance practice",
        "tiktok",
        "live at",
        "live from",
        "live performance",
        "live session",
        "live",
        "tiny desk",
        "colors show",
        "bbc radio",
        "acoustic",
        "unplugged",
        "stripped",
        "demo",
        "remix",
        "mashup",
    ];

    for phrase in DISALLOWED_TITLE_PHRASES {
        let matched = if phrase.starts_with('(') || phrase.starts_with('[') {
            cand_lower.contains(phrase) && !src_lower.contains(phrase)
        } else {
            contains_word_phrase(&cand_lower, phrase) && !contains_word_phrase(&src_lower, phrase)
        };
        if matched {
            return true;
        }
    }
    false
}

fn score_video_counterpart_candidate(track: &Track, candidate: &Track) -> Option<i32> {
    if rl_jvm::is_blank(&candidate.id) || candidate.id == track.id {
        return None;
    }
    match candidate.music_video_type.as_deref() {
        None | Some("MUSIC_VIDEO_TYPE_OMV") | Some("MUSIC_VIDEO_TYPE_UGC") => {}
        Some(_) => return None,
    }
    if !video_title_matches_song(&track.title, &track.artist, &candidate.title) {
        return None;
    }
    if is_disallowed_non_mv_title(&candidate.title, &track.title) {
        return None;
    }
    let (artist_matched, strong_official_artist) =
        video_artist_matches(&track.artist, &candidate.artist, &candidate.title);
    if !artist_matched {
        return None;
    }

    if track.duration_ms > 30_000 && candidate.duration_ms > 0 {
        let too_short = candidate.duration_ms + 30_000 < track.duration_ms;
        let too_long = candidate.duration_ms > track.duration_ms + 240_000;
        if too_short || too_long {
            return None;
        }
    }

    let mut score = match candidate.music_video_type.as_deref() {
        Some("MUSIC_VIDEO_TYPE_OMV") => 40,
        Some("MUSIC_VIDEO_TYPE_UGC") => -35,
        _ => 0,
    };

    let cand_lower = candidate.title.to_lowercase();
    if contains_word_phrase(&cand_lower, "official music video")
        || contains_word_phrase(&cand_lower, "official mv")
        || cand_lower.contains("official m/v")
    {
        score += 65;
    } else if contains_word_phrase(&cand_lower, "official video") {
        score += 55;
    } else if contains_word_phrase(&cand_lower, "music video")
        || cand_lower.contains("(mv)")
        || cand_lower.contains("[mv]")
        || cand_lower.contains("(m/v)")
        || cand_lower.contains("[m/v]")
        || contains_word_phrase(&cand_lower, "mv")
        || cand_lower.contains(" m/v")
    {
        score += 45;
    } else if contains_word_phrase(&cand_lower, "official visualizer")
        || contains_word_phrase(&cand_lower, "visualizer")
    {
        score -= 15;
    } else if contains_word_phrase(&cand_lower, "performance video") {
        score -= 10;
    }

    if strong_official_artist {
        score += 25;
    } else {
        score += 10;
    }

    let src_meta = extract_title_metadata(&track.title);
    let cand_unprefixed = strip_artist_prefix_from_video_title(&candidate.title, &track.artist);
    let cand_meta = extract_title_metadata(&cand_unprefixed);
    if canonical_title(&src_meta.core_title) == canonical_title(&cand_meta.core_title) {
        score += 15;
    }
    if !src_meta.version_tags.is_empty() || !cand_meta.version_tags.is_empty() {
        if src_meta.version_tags == cand_meta.version_tags {
            score += 15;
        } else {
            score -= 50;
        }
    }

    if track.duration_ms > 0 && candidate.duration_ms > 0 {
        let diff = candidate.duration_ms - track.duration_ms;
        if (-12_000..=60_000).contains(&diff) {
            score += 20;
        } else if (-25_000..=150_000).contains(&diff) {
            score += 8;
        }
    }

    (score >= 30).then_some(score)
}

fn fetch_youtube_oembed_metadata(video_id: &str) -> Option<(String, String)> {
    let vid = video_id.trim();
    if vid.is_empty()
        || !vid
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return None;
    }
    let url = format!(
        "https://www.youtube.com/oembed?url=https://www.youtube.com/watch?v={vid}&format=json"
    );
    let mut resp = http_agent()
        .get(&url)
        .header("Accept", "application/json")
        .call()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let text = resp.body_mut().read_to_string().ok()?;
    let val: Value = serde_json::from_str(&text).ok()?;
    let title = val.get("title")?.as_str()?.trim().to_string();
    let author = val.get("author_name")?.as_str()?.trim().to_string();
    if title.is_empty() || author.is_empty() {
        return None;
    }
    Some((title, author))
}

fn score_video_counterpart_with_oembed(
    track: &Track,
    candidate: &Track,
    oembed: Option<(&str, &str)>,
) -> Option<i32> {
    let Some((real_title, real_author)) = oembed else {
        return score_video_counterpart_candidate(track, candidate);
    };
    if is_disallowed_non_mv_title(real_title, &track.title) {
        return None;
    }
    let (artist_matched, strong_official_author) =
        video_artist_matches(&track.artist, real_author, real_title);
    if !artist_matched {
        return None;
    }
    let mut enriched = candidate.clone();
    enriched.title = real_title.to_string();
    enriched.artist = real_author.to_string();
    let mut score = score_video_counterpart_candidate(track, &enriched)?;
    let lower_title = real_title.to_lowercase();
    let has_explicit_official_mv_tag = contains_word_phrase(&lower_title, "official music video")
        || contains_word_phrase(&lower_title, "official video")
        || contains_word_phrase(&lower_title, "official mv")
        || lower_title.contains("official m/v");
    if strong_official_author && has_explicit_official_mv_tag {
        score += 25;
    }
    Some(score)
}

fn rank_video_counterpart_candidates(track: &Track, candidates: Vec<Track>) -> Vec<(Track, i32)> {
    let mut seen_ids = HashSet::new();
    let mut ranked = Vec::new();
    for (idx, cand) in candidates.into_iter().enumerate() {
        if !seen_ids.insert(cand.id.clone()) {
            continue;
        }
        if let Some(score) = score_video_counterpart_candidate(track, &cand) {
            let is_omv = cand.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_OMV");
            ranked.push((is_omv, score, std::cmp::Reverse(idx), cand));
        }
    }
    ranked.sort_by_key(|a| std::cmp::Reverse((a.0, a.1, a.2)));
    ranked
        .into_iter()
        .map(|(_, score, _, cand)| (cand, score))
        .collect()
}

#[cfg(test)]
fn select_best_video_counterpart(track: &Track, candidates: Vec<Track>) -> Option<(Track, i32)> {
    rank_video_counterpart_candidates(track, candidates)
        .into_iter()
        .next()
}

fn is_wide_video_artwork_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if let Some(idx) = lower.find("=w").or_else(|| lower.find("-w")) {
        let rest = &lower[idx + 2..];
        if let Some((w_part, after_w)) = rest.split_once("-h") {
            let w_digits: String = w_part.chars().take_while(|c| c.is_ascii_digit()).collect();
            let h_digits: String = after_w.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let (Ok(w), Ok(h)) = (w_digits.parse::<u32>(), h_digits.parse::<u32>()) {
                return h > 0 && w > (h + h / 6);
            }
        }
    }
    false
}

fn is_video_thumb_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("ytimg.com")
        || lower.contains("img.youtube.com")
        || (lower.contains("lh3.googleusercontent.com") && is_wide_video_artwork_url(url))
}

fn clean_video_title_for_song_search(title: &str, artist: &str) -> (String, String) {
    let mut cleaned = title.trim().to_string();
    let mut changed = true;
    while changed {
        changed = false;
        let trimmed = cleaned.trim();
        for (open, close) in [('(', ')'), ('[', ']')] {
            if trimmed.ends_with(close)
                && let Some(idx) = trimmed.rfind(open)
            {
                let inner = trimmed[idx + 1..trimmed.len() - 1]
                    .trim()
                    .to_ascii_lowercase();
                let is_noise = inner.contains("official")
                    || inner.contains("music video")
                    || inner.contains("lyric video")
                    || inner.contains("lyrics video")
                    || inner.contains("visualizer")
                    || matches!(inner.as_str(), "mv" | "m/v" | "video" | "4k" | "hd" | "uhd");
                if is_noise {
                    cleaned = trimmed[..idx].trim_end_matches([' ', '-', '|']).to_string();
                    changed = true;
                    break;
                }
            }
        }
    }
    if let Some((left, right)) = cleaned.split_once(" - ") {
        let left_t = left.trim();
        let right_t = right.trim();
        let right_lower = right_t.to_ascii_lowercase();
        let is_version_suffix = matches!(
            right_lower.as_str(),
            "acoustic"
                | "live"
                | "remix"
                | "instrumental"
                | "sped up"
                | "slowed"
                | "radio edit"
                | "remastered"
        );
        if !left_t.is_empty() && !right_t.is_empty() && !is_version_suffix {
            let clean_artist = if rl_jvm::is_blank(artist)
                || artists_refer_to_same_artist(artist, left_t)
                || artist.to_ascii_lowercase().contains("vevo")
                || artist.to_ascii_lowercase().contains(" - topic")
            {
                left_t.to_string()
            } else {
                artist.trim().to_string()
            };
            return (right_t.to_string(), clean_artist);
        }
    }
    (cleaned, artist.trim().to_string())
}

fn resolve_official_audio_for_download(ytm: &InnerTubeClient, orig_track: Track) -> Track {
    if orig_track.local_path.is_some() {
        return orig_track;
    }
    let already_official_audio = orig_track.music_video_type.as_deref()
        == Some("MUSIC_VIDEO_TYPE_ATV")
        && orig_track.is_official
        && !orig_track
            .artwork_url
            .as_deref()
            .is_some_and(is_video_thumb_url);
    if already_official_audio {
        return orig_track;
    }
    let orig_id = orig_track.id.clone();
    let (cp_opt, detected_mvt) = resolve_track_counterpart(ytm, &orig_track);
    let selected =
        select_official_audio_download_track(orig_track.clone(), detected_mvt.as_deref(), cp_opt);
    if selected.id != orig_id && selected.is_official {
        return selected;
    }
    let looks_like_video = orig_track.has_music_video()
        || !orig_track.is_official
        || detected_mvt
            .as_deref()
            .is_some_and(is_video_music_video_type)
        || orig_track
            .artwork_url
            .as_deref()
            .is_some_and(is_video_thumb_url);
    if !looks_like_video {
        return selected;
    }
    let (clean_title, clean_artist) =
        clean_video_title_for_song_search(&orig_track.title, &orig_track.artist);
    if rl_jvm::is_blank(&clean_title) {
        return selected;
    }
    let query = if rl_jvm::is_blank(&clean_artist) {
        clean_title.clone()
    } else {
        format!("{clean_title} {clean_artist}")
    };
    if let Ok(res) = ytm.search(&query, Some("songs")) {
        let mut best: Option<(i32, Track)> = None;
        for cand in res.tracks {
            if cand.id == orig_id || rl_jvm::is_blank(&cand.id) {
                continue;
            }
            let cand_official = cand.is_official
                || cand.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV");
            if !cand_official || !titles_refer_to_same_song(&clean_title, &cand.title) {
                continue;
            }
            if !rl_jvm::is_blank(&clean_artist)
                && !artists_refer_to_same_artist(&clean_artist, &cand.artist)
                && !artists_refer_to_same_artist(&orig_track.artist, &cand.artist)
            {
                continue;
            }
            let mut score = 100;
            if cand.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV") {
                score += 20;
            }
            if cand
                .artwork_url
                .as_deref()
                .is_some_and(|u| u.contains("lh3.googleusercontent.com"))
            {
                score += 10;
            }
            if cand.duration_ms > 0 {
                score += 5;
            }
            if best.as_ref().is_none_or(|(b, _)| score > *b) {
                best = Some((score, cand));
            }
        }
        if let Some((_, mut winner)) = best {
            winner.is_official = true;
            if winner.music_video_type.is_none() {
                winner.music_video_type = Some("MUSIC_VIDEO_TYPE_ATV".into());
            }
            return winner;
        }
    }
    selected
}

fn select_official_audio_download_track(
    original: Track,
    detected_mvt: Option<&str>,
    counterpart: Option<TrackCounterpart>,
) -> Track {
    let is_video = original.has_music_video()
        || !original.is_official
        || original
            .artwork_url
            .as_deref()
            .is_some_and(is_video_thumb_url)
        || detected_mvt.is_some_and(is_video_music_video_type);
    if !is_video {
        return original;
    }
    let Some(cp) = counterpart else {
        return original;
    };
    let cp_is_official_audio = cp.track.is_official
        || cp.track.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_ATV");
    if !cp_is_official_audio || rl_jvm::is_blank(&cp.track.id) {
        return original;
    }
    let mut out = cp.track;
    if rl_jvm::is_blank(&out.album) && !rl_jvm::is_blank(&original.album) {
        out.album = original.album;
    }
    if out.artwork_url.as_deref().is_none_or(rl_jvm::is_blank)
        && let Some(orig_art) = original.artwork_url.filter(|u| !is_video_thumb_url(u))
    {
        out.artwork_url = Some(orig_art);
    }
    out.is_official = true;
    if out.music_video_type.is_none() {
        out.music_video_type = Some("MUSIC_VIDEO_TYPE_ATV".into());
    }
    out
}

fn is_video_music_video_type(mv_type: &str) -> bool {
    matches!(
        mv_type,
        "MUSIC_VIDEO_TYPE_OMV" | "MUSIC_VIDEO_TYPE_UGC" | "MUSIC_VIDEO_TYPE_OFFICIAL_SOURCE_MUSIC"
    )
}

fn resolve_track_counterpart(
    ytm: &InnerTubeClient,
    track: &Track,
) -> (Option<TrackCounterpart>, Option<String>) {
    if rl_jvm::is_blank(&track.id) || track.local_path.is_some() {
        return (None, None);
    }
    ytm.ensure_visitor_data();
    let url = format!("https://music.youtube.com/youtubei/v1/next?key={API_KEY}");
    let body = json!({
        "context": client_context("US", None, None),
        "videoId": track.id,
        "isAudioOnly": true,
        "enablePersistentPlaylistPanel": true,
    })
    .to_string();
    let mut detected_music_video_type: Option<String> = None;
    let mut effective_track = track.clone();
    let mut next_fallback: Option<(TrackCounterpart, i32)> = None;
    let mut wrapped_candidates: Vec<TrackCounterpart> = Vec::new();
    if let Ok(resp) = ytm.post_json(&url, &body, false, None, false) {
        if let Some(mvt) = rl_ytm::parse::detect_track_music_video_type_in_next(&resp, &track.id) {
            if effective_track.music_video_type.is_none()
                || (!effective_track.has_music_video() && is_video_music_video_type(&mvt))
            {
                effective_track.music_video_type = Some(mvt.clone());
                effective_track.is_official = mvt == "MUSIC_VIDEO_TYPE_ATV";
            }
            detected_music_video_type = Some(mvt);
        }
        for wrapper in find_objects(&resp, "playlistPanelVideoWrapperRenderer") {
            if let Some(cp) = counterpart_from_wrapper(wrapper, &track.id) {
                wrapped_candidates.push(cp);
            }
        }
    }
    for cp in wrapped_candidates {
        if effective_track.has_music_video() {
            return (Some(cp), detected_music_video_type);
        }
        if score_video_counterpart_candidate(&effective_track, &cp.track).is_some() {
            let oembed = fetch_youtube_oembed_metadata(&cp.track.id);
            if let Some(score) = score_video_counterpart_with_oembed(
                &effective_track,
                &cp.track,
                oembed.as_ref().map(|(t, a)| (t.as_str(), a.as_str())),
            ) {
                if score >= 135 {
                    return (Some(cp), detected_music_video_type);
                }
                if next_fallback.as_ref().is_none_or(|(_, s)| score > *s) {
                    next_fallback = Some((cp, score));
                }
            }
        }
    }
    // Bidirectional search fallback (`counterpartFromSearch` in `WindowsMusicRepository.kt:1100-1134`)
    if effective_track.has_music_video() {
        let q = format!("{} {}", effective_track.title, effective_track.artist);
        if let Ok(res) = ytm.search(&q, Some("songs"))
            && let Some(first) = res.tracks.into_iter().find(|s| {
                s.id != effective_track.id
                    && s.is_official
                    && titles_refer_to_same_song(&effective_track.title, &s.title)
                    && artists_refer_to_same_artist(&effective_track.artist, &s.artist)
            })
        {
            return (
                Some(TrackCounterpart {
                    track: first,
                    segments: Vec::new(),
                }),
                detected_music_video_type,
            );
        }
    } else {
        let meta = extract_title_metadata(&effective_track.title);
        let core_title = if rl_jvm::is_blank(&meta.core_title) {
            effective_track.title.as_str()
        } else {
            meta.core_title.as_str()
        };
        let mut probed_ids = HashSet::new();
        let mut best_verified: Option<(Track, i32)> = None;
        let probe_ranked = |candidates: Vec<(Track, i32)>,
                            limit: usize,
                            probed_ids: &mut HashSet<String>,
                            best_verified: &mut Option<(Track, i32)>| {
            for (cand, _) in candidates.into_iter().take(limit) {
                if !probed_ids.insert(cand.id.clone()) {
                    continue;
                }
                let oembed = fetch_youtube_oembed_metadata(&cand.id);
                let Some(score) = score_video_counterpart_with_oembed(
                    &effective_track,
                    &cand,
                    oembed.as_ref().map(|(t, a)| (t.as_str(), a.as_str())),
                ) else {
                    continue;
                };
                let is_omv = cand.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_OMV");
                let replace = best_verified.as_ref().is_none_or(|(best_t, best_s)| {
                    let best_omv =
                        best_t.music_video_type.as_deref() == Some("MUSIC_VIDEO_TYPE_OMV");
                    (score, is_omv) > (*best_s, best_omv)
                });
                if replace {
                    *best_verified = Some((cand, score));
                }
                if is_omv && score >= 140 {
                    break;
                }
            }
        };

        let mv_q = format!(
            "{core_title} {} official music video",
            effective_track.artist
        );
        if let Ok(res) = ytm.search(&mv_q, Some("videos")) {
            let ranked = rank_video_counterpart_candidates(&effective_track, res.tracks);
            probe_ranked(ranked, 4, &mut probed_ids, &mut best_verified);
        }
        if best_verified.as_ref().is_none_or(|(_, s)| *s < 135) {
            let broad_q = format!("{} {}", effective_track.title, effective_track.artist);
            if broad_q != mv_q
                && let Ok(res) = ytm.search(&broad_q, Some("videos"))
            {
                let ranked = rank_video_counterpart_candidates(&effective_track, res.tracks);
                probe_ranked(ranked, 3, &mut probed_ids, &mut best_verified);
            }
        }
        if let Some((mut best_track, best_score)) = best_verified {
            if let Some((cp, next_score)) = next_fallback
                && next_score >= best_score
            {
                return (Some(cp), detected_music_video_type);
            }
            if best_track.music_video_type.is_none() {
                best_track.music_video_type = Some("MUSIC_VIDEO_TYPE_OMV".into());
            }
            best_track.is_official = false;
            return (
                Some(TrackCounterpart {
                    track: best_track,
                    segments: Vec::new(),
                }),
                detected_music_video_type,
            );
        }
        if let Some((cp, _)) = next_fallback {
            return (Some(cp), detected_music_video_type);
        }
    }
    (None, detected_music_video_type)
}

fn download_stream_chunked(url: &str, user_agent: &str) -> Option<Vec<u8>> {
    const CHUNK_SIZE: usize = 1_048_576;
    const MAX_BYTES: usize = 24 * 1024 * 1024;
    let agent = http_agent();
    let mut out = Vec::new();
    let mut offset = 0_usize;
    while offset < MAX_BYTES {
        let range_url = if url.contains("range=") {
            url.to_string()
        } else {
            let sep = if url.contains('?') { '&' } else { '?' };
            format!("{url}{sep}range={offset}-{}", offset + CHUNK_SIZE - 1)
        };
        let mut resp = agent
            .get(&range_url)
            .header("User-Agent", user_agent)
            .header("Origin", "https://music.youtube.com")
            .header("Referer", "https://music.youtube.com/")
            .call()
            .ok()?;
        if !resp.status().is_success() {
            break;
        }
        let chunk = resp.body_mut().read_to_vec().ok()?;
        let n = chunk.len();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk);
        if n < CHUNK_SIZE || url.contains("range=") {
            break;
        }
        offset += n;
    }
    (!out.is_empty()).then_some(out)
}

pub(crate) fn decode_pcm_8k_mono_bytes(bytes: Vec<u8>) -> Option<Vec<i16>> {
    if bytes.is_empty() {
        return None;
    }
    let bin = find_ffmpeg_binary();
    let fallback_bytes = bin.as_ref().map(|_| bytes.clone());
    if let Ok(pcm) = decode_audio_to_8khz_mono(&AudioSource::Memory(bytes), 900)
        && !pcm.is_empty()
    {
        return Some(pcm);
    }
    let bin = bin?;
    let bytes = fallback_bytes?;
    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    let mut child = cmd
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-i",
            "pipe:0",
            "-vn",
            "-ac",
            "1",
            "-ar",
            &ALIGN_SAMPLE_RATE.to_string(),
            "-f",
            "s16le",
            "pipe:1",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        let writer = thread::spawn(move || {
            let _ = stdin.write_all(&bytes);
        });
        let mut stdout = child.stdout.take()?;
        let mut raw = Vec::new();
        let _ = stdout.read_to_end(&mut raw);
        let _ = writer.join();
        let _ = child.wait();
        if raw.len() < 2 {
            return None;
        }
        return Some(
            raw.as_chunks::<2>()
                .0
                .iter()
                .map(|&[b0, b1]| i16::from_le_bytes([b0, b1]))
                .collect(),
        );
    }
    None
}

fn decode_pcm_8k_mono(url: &str, user_agent: &str) -> Option<Vec<i16>> {
    let bytes = download_stream_chunked(url, user_agent)?;
    decode_pcm_8k_mono_bytes(bytes)
}

fn align_counterpart_streams(
    resolver: &StreamResolver,
    song_id: &str,
    video_id: &str,
) -> Option<Vec<CounterpartSegment>> {
    let (song_url, song_ua) = resolver.resolve_alignment_opus_stream(song_id)?;
    let (video_url, video_ua) = resolver.resolve_alignment_opus_stream(video_id)?;
    let (song_pcm, video_pcm) = thread::scope(|s| {
        let h1 = s.spawn(|| decode_pcm_8k_mono(&song_url, &song_ua));
        let h2 = s.spawn(|| decode_pcm_8k_mono(&video_url, &video_ua));
        (h1.join().ok().flatten(), h2.join().ok().flatten())
    });
    align_pcm_counterparts(&song_pcm?, &video_pcm?)
}

fn lastfm_signed_call(
    method: &str,
    mut params: std::collections::BTreeMap<String, String>,
    api_key: &str,
    api_secret: &str,
    session_key: &str,
) -> (Result<String, String>, bool) {
    if rl_jvm::is_blank(api_key) || rl_jvm::is_blank(api_secret) || rl_jvm::is_blank(session_key) {
        return (Err("Sign in to Last.fm first".into()), false);
    }
    params.insert("api_key".into(), rl_jvm::trim(api_key).into());
    params.insert("method".into(), method.into());
    params.insert("sk".into(), rl_jvm::trim(session_key).into());
    let sig = lastfm_signature(&params, rl_jvm::trim(api_secret));
    params.insert("api_sig".into(), sig);
    params.insert("format".into(), "json".into());

    let form_body: String = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params.iter())
        .finish();
    let agent = http_agent();
    let Ok(mut resp) = agent
        .post(LASTFM_API_URL)
        .header("User-Agent", LASTFM_USER_AGENT)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(form_body.as_str())
    else {
        return (Err("Last.fm connection error".into()), false);
    };
    let Ok(text) = resp.body_mut().read_to_string() else {
        return (Err("Last.fm read error".into()), false);
    };
    let Ok(val) = serde_json::from_str::<Value>(&text) else {
        return (Err("Invalid Last.fm response".into()), false);
    };
    if let Some(err) = lastfm_error_message(&val) {
        let code_9 = val.get("error").and_then(|v| v.as_i64()) == Some(9);
        return (Err(err), code_9);
    }
    let ok_msg = match method {
        "track.updateNowPlaying" => "Updated Now Playing on Last.fm".to_string(),
        "track.scrobble" => "Scrobbled to Last.fm".to_string(),
        _ => "Synced with Last.fm".to_string(),
    };
    (Ok(ok_msg), false)
}

fn lastfm_mobile_session(
    api_key: &str,
    api_secret: &str,
    username: &str,
    password: &str,
) -> Result<(String, String), String> {
    if rl_jvm::is_blank(api_key)
        || rl_jvm::is_blank(api_secret)
        || rl_jvm::is_blank(username)
        || rl_jvm::is_blank(password)
    {
        return Err("Enter your Last.fm API key, secret, username, and password".into());
    }
    let mut params = std::collections::BTreeMap::new();
    params.insert("api_key".into(), rl_jvm::trim(api_key).into());
    params.insert("method".into(), "auth.getMobileSession".into());
    params.insert("password".into(), password.to_string());
    params.insert("username".into(), rl_jvm::trim(username).into());
    let sig = lastfm_signature(&params, rl_jvm::trim(api_secret));
    params.insert("api_sig".into(), sig);
    params.insert("format".into(), "json".into());

    let form_body: String = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(params.iter())
        .finish();
    let agent = http_agent();
    let mut resp = agent
        .post(LASTFM_API_URL)
        .header("User-Agent", LASTFM_USER_AGENT)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .send(form_body.as_str())
        .map_err(|e| format!("Last.fm connection error: {e}"))?;
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("Last.fm read error: {e}"))?;
    let val: Value =
        serde_json::from_str(&text).map_err(|e| format!("Invalid Last.fm response: {e}"))?;
    if let Some(err) = lastfm_error_message(&val) {
        return Err(err);
    }
    let key = find_string(&val, "key").ok_or_else(|| "Missing session key".to_string())?;
    let name = find_string(&val, "name").unwrap_or_else(|| rl_jvm::trim(username).to_string());
    Ok((key, name))
}

fn fetch_public_page(agent: &ureq::Agent, url: &str) -> Result<String, String> {
    let mut resp = agent
        .get(url)
        .header("User-Agent", DEFAULT_USER_AGENT)
        .header("Accept", "text/html,application/json,*/*")
        .call()
        .map_err(|e| format!("Network error: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    resp.body_mut()
        .read_to_string()
        .map_err(|e| format!("Read error: {e}"))
}

fn read_migration_source(ytm: &InnerTubeClient, input: &str) -> Result<MigrationSource, String> {
    let trimmed = rl_jvm::trim(input);
    let agent = http_agent();
    match service_of(trimmed) {
        None => parse_pasted_list(trimmed),
        Some("Spotify") => {
            let id = extract_spotify_playlist_id(trimmed)
                .or_else(|| {
                    fetch_public_page(&agent, trimmed)
                        .ok()
                        .and_then(|p| extract_spotify_playlist_id(&p))
                })
                .ok_or_else(|| "That Spotify link is not a playlist.".to_string())?;
            let embed_url = format!("https://open.spotify.com/embed/playlist/{id}");
            let page = fetch_public_page(&agent, &embed_url)?;
            parse_spotify_embed_html(&page)
        }
        Some("Apple Music") => {
            let page = fetch_public_page(&agent, trimmed)?;
            parse_apple_music_html(&page)
        }
        Some("Deezer") => {
            let id = extract_deezer_playlist_id(trimmed)
                .or_else(|| {
                    fetch_public_page(&agent, trimmed)
                        .ok()
                        .and_then(|p| extract_deezer_playlist_id(&p))
                })
                .ok_or_else(|| "That Deezer link is not a playlist.".to_string())?;
            let api_url = format!("https://api.deezer.com/playlist/{id}");
            let first = fetch_public_page(&agent, &api_url)?;
            let (name, mut tracks, mut next) = parse_deezer_playlist_json(&first)?;
            let mut pages = 0_usize;
            while let Some(next_url) = next.take() {
                if pages >= 25 {
                    break;
                }
                pages += 1;
                let Ok(more_raw) = fetch_public_page(&agent, &next_url) else {
                    break;
                };
                if let Ok((_, more_tracks, next_tok)) = parse_deezer_playlist_json(&more_raw) {
                    tracks.extend(more_tracks);
                    next = next_tok;
                }
            }
            if tracks.is_empty() {
                return Err("This Deezer playlist has no songs to bring over.".into());
            }
            Ok(MigrationSource {
                service: "Deezer".into(),
                name,
                tracks,
                ready: Vec::new(),
            })
        }
        Some("YouTube") => {
            let id = extract_youtube_playlist_id(trimmed)
                .ok_or_else(|| "That YouTube link is not a playlist.".to_string())?;
            let page = ytm.browse_catalog_page(&format!("VL{id}"), "Playlist")?;
            if page.tracks.is_empty() {
                return Err("YouTube did not show the songs of this playlist.".into());
            }
            let ready = page.tracks;
            let tracks = ready
                .iter()
                .map(|t| MigrationTrack {
                    title: t.title.clone(),
                    artist: t.artist.clone(),
                    duration_ms: t.duration_ms,
                })
                .collect();
            Ok(MigrationSource {
                service: "YouTube".into(),
                name: if rl_jvm::is_blank(&page.title) {
                    "YouTube playlist".into()
                } else {
                    page.title
                },
                tracks,
                ready,
            })
        }
        _ => Err("This link is not supported yet. Use a Spotify, Apple Music, Deezer or YouTube playlist link.".into()),
    }
}

fn best_migration_match(ytm: &InnerTubeClient, wanted: &MigrationTrack) -> Option<Track> {
    let primary_artist = wanted.artist.split(',').next().unwrap_or("").trim();
    let q = if rl_jvm::is_blank(primary_artist) {
        wanted.title.clone()
    } else {
        format!("{} {primary_artist}", wanted.title)
    };
    let sr = ytm.search(&q, Some("songs")).ok()?;
    let (best, score) = sr
        .tracks
        .into_iter()
        .take(8)
        .map(|t| {
            let s = match_score(wanted, &t);
            (t, s)
        })
        .max_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))?;
    (score >= 0.45).then_some(best)
}

fn resolve_migration_input_and_emit(
    ytm: &InnerTubeClient,
    input: &str,
    event_tx: &Sender<RuntimeEvent>,
) {
    let _ = event_tx.send(RuntimeEvent::MigrationProgress {
        status: "Reading the playlist…".into(),
        done: 0,
        total: 0,
    });
    let source = match read_migration_source(ytm, input) {
        Ok(s) => s,
        Err(err) => {
            let _ = event_tx.send(RuntimeEvent::MigrationResolved {
                service: String::new(),
                name: String::new(),
                matches: Vec::new(),
                error: Some(err),
            });
            return;
        }
    };
    if !source.ready.is_empty() {
        let total = source.ready.len();
        let matches: Vec<MigrationMatchItem> = source
            .ready
            .into_iter()
            .map(|t| MigrationMatchItem {
                source_title: t.title.clone(),
                source_artist: t.artist.clone(),
                track: Some(t),
            })
            .collect();
        let _ = event_tx.send(RuntimeEvent::MigrationResolved {
            service: source.service,
            name: source.name,
            matches,
            error: None,
        });
        let _ = event_tx.send(RuntimeEvent::MigrationProgress {
            status: format!("Matched {total} of {total}"),
            done: total,
            total,
        });
        return;
    }

    let total = source.tracks.len();
    let _ = event_tx.send(RuntimeEvent::MigrationProgress {
        status: format!("Finding {total} songs…"),
        done: 0,
        total,
    });
    let next_idx = std::sync::atomic::AtomicUsize::new(0);
    let done_count = std::sync::atomic::AtomicUsize::new(0);
    let results: Mutex<Vec<Option<MigrationMatchItem>>> = Mutex::new(vec![None; total]);
    thread::scope(|s| {
        for _ in 0..4.min(total.max(1)) {
            s.spawn(|| {
                loop {
                    let i = next_idx.fetch_add(1, Ordering::Relaxed);
                    if i >= total {
                        break;
                    }
                    let wanted = &source.tracks[i];
                    let found = best_migration_match(ytm, wanted);
                    if let Ok(mut g) = results.lock() {
                        g[i] = Some(MigrationMatchItem {
                            source_title: wanted.title.clone(),
                            source_artist: wanted.artist.clone(),
                            track: found,
                        });
                    }
                    let done = done_count.fetch_add(1, Ordering::Relaxed) + 1;
                    let _ = event_tx.send(RuntimeEvent::MigrationProgress {
                        status: format!("Finding {total} songs… ({done}/{total})"),
                        done,
                        total,
                    });
                }
            });
        }
    });
    let matches = results
        .into_inner()
        .unwrap_or_default()
        .into_iter()
        .flatten()
        .collect();
    let _ = event_tx.send(RuntimeEvent::MigrationResolved {
        service: source.service,
        name: source.name,
        matches,
        error: None,
    });
}

#[cfg(any(target_os = "android", target_os = "ios"))]
fn run_mobile_discord_oauth(ctx: &WorkerContext) {
    ctx.discord_oauth_cancel.store(false, Ordering::Release);
    #[cfg(target_os = "android")]
    let _ = rl_platform::android_os::take_discord_oauth_callback();
    #[cfg(target_os = "ios")]
    let _ = rl_platform::ios_os::take_discord_oauth_callback();
    let req = create_pkce_request();
    let launched = {
        #[cfg(target_os = "android")]
        {
            rl_platform::android_os::launch_discord_oauth(&req.authorize_url)
        }
        #[cfg(target_os = "ios")]
        {
            rl_platform::ios_os::launch_discord_oauth(&req.authorize_url)
        }
    };
    if !launched {
        let _ = ctx.event_tx.send(RuntimeEvent::DiscordStatusUpdated {
            status: "error".into(),
            user: None,
            error: Some("No browser to open Discord's login page".into()),
        });
        return;
    }

    let _ = ctx.event_tx.send(RuntimeEvent::DiscordStatusUpdated {
        status: "connecting".into(),
        user: None,
        error: None,
    });

    let deadline = Instant::now() + Duration::from_secs(180);
    while Instant::now() < deadline {
        if ctx.discord_oauth_cancel.load(Ordering::Acquire) {
            #[cfg(target_os = "ios")]
            rl_platform::ios_os::cancel_discord_oauth();
            return;
        }
        let cb_opt: Option<(String, String, String, String)> = {
            #[cfg(target_os = "android")]
            {
                rl_platform::android_os::take_discord_oauth_callback()
                    .map(|c| (c.code, c.state, c.error, c.error_description))
            }
            #[cfg(target_os = "ios")]
            {
                rl_platform::ios_os::take_discord_oauth_callback()
                    .map(|c| (c.code, c.state, c.error, c.error_description))
            }
        };
        if let Some((cb_code, cb_state, cb_error, cb_error_description)) = cb_opt {
            if !cb_error.is_empty() {
                let msg = if cb_error == "access_denied" || cb_error == "cancelled" {
                    "Discord login was cancelled".to_string()
                } else if !cb_error_description.is_empty() {
                    cb_error_description
                } else {
                    format!("Discord login error: {cb_error}")
                };
                let _ = ctx.event_tx.send(RuntimeEvent::DiscordStatusUpdated {
                    status: "error".into(),
                    user: None,
                    error: Some(msg),
                });
                return;
            }
            if cb_state != req.state {
                let _ = ctx.event_tx.send(RuntimeEvent::DiscordStatusUpdated {
                    status: "error".into(),
                    user: None,
                    error: Some("Discord login state mismatch · try again".into()),
                });
                return;
            }
            if cb_code.is_empty() {
                let _ = ctx.event_tx.send(RuntimeEvent::DiscordStatusUpdated {
                    status: "error".into(),
                    user: None,
                    error: Some("Missing Discord authorization code".into()),
                });
                return;
            }

            let agent = build_http_agent();
            match exchange_authorization_code(&agent, &cb_code, &req.code_verifier) {
                Ok(tokens) => {
                    let _ = ctx.event_tx.send(RuntimeEvent::DiscordOAuthTokensUpdated {
                        access_token: Some(tokens.access_token.clone()),
                        refresh_token: Some(tokens.refresh_token.clone()),
                        expires_at_sec: tokens.expires_at_sec,
                    });
                    if let Some(ref gw) = ctx.discord_gateway {
                        let mut prefs =
                            PreferencesStore::load(ctx.paths.data_dir.join("preferences.json"));
                        let vendor_id = prefs.discord_device_vendor_id();
                        let client_uuid = prefs.discord_client_uuid();
                        gw.set_tokens(Some(tokens), vendor_id, client_uuid);
                    }
                }
                Err(err) => {
                    let _ = ctx.event_tx.send(RuntimeEvent::DiscordStatusUpdated {
                        status: "error".into(),
                        user: None,
                        error: Some(err.to_string()),
                    });
                }
            }
            return;
        }
        thread::sleep(Duration::from_millis(120));
    }

    let _ = ctx.event_tx.send(RuntimeEvent::DiscordStatusUpdated {
        status: "signed_out".into(),
        user: None,
        error: None,
    });
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
fn sync_discord_ipc(
    holder: &Arc<Mutex<Option<DiscordIpcClient>>>,
    enabled: bool,
    settings: &DiscordSettings,
    playback: DiscordPlayback,
    event_tx: &Sender<RuntimeEvent>,
) {
    let Ok(mut guard) = holder.lock() else {
        return;
    };
    if !enabled {
        if let Some(mut client) = guard.take() {
            let _ = client.set_activity(std::process::id(), "clear", None);
        }
        let _ = event_tx.send(RuntimeEvent::DiscordStatusUpdated {
            status: "off".into(),
            user: None,
            error: None,
        });
        return;
    }
    if guard.is_none() {
        match DiscordIpcClient::connect(APPLICATION_ID) {
            Ok(client) => {
                let ready = client.ready.clone();
                *guard = Some(client);
                let _ = event_tx.send(RuntimeEvent::DiscordStatusUpdated {
                    status: "connected".into(),
                    user: Some(ready),
                    error: None,
                });
            }
            Err(e) => {
                let _ = event_tx.send(RuntimeEvent::DiscordStatusUpdated {
                    status: "disconnected".into(),
                    user: None,
                    error: Some(e.to_string()),
                });
                return;
            }
        }
    }
    let Some(client) = guard.as_mut() else {
        return;
    };
    let activity = build_content(&playback, settings, now_ms()).map(|content| {
        payload_for(
            &content,
            status_display_type(&settings.status_display),
            false,
        )
    });
    let nonce = format!("rl-{}", now_ms());
    match client.set_activity(std::process::id(), &nonce, activity.as_ref()) {
        Ok(true) => {
            let _ = event_tx.send(RuntimeEvent::DiscordStatusUpdated {
                status: "connected".into(),
                user: Some(client.ready.clone()),
                error: None,
            });
        }
        Ok(false) => {
            let _ = event_tx.send(RuntimeEvent::DiscordStatusUpdated {
                status: "connected".into(),
                user: Some(client.ready.clone()),
                error: Some("Discord rejected activity payload".into()),
            });
        }
        Err(e) => {
            *guard = None;
            let _ = event_tx.send(RuntimeEvent::DiscordStatusUpdated {
                status: "disconnected".into(),
                user: None,
                error: Some(e.to_string()),
            });
        }
    }
}

fn extract_url_duration_ms(url: &str) -> i64 {
    url.split('?')
        .nth(1)
        .into_iter()
        .flat_map(|q| q.split('&'))
        .find_map(|pair| pair.strip_prefix("dur="))
        .and_then(|val| val.parse::<f64>().ok())
        .filter(|secs| secs.is_finite() && *secs > 0.0)
        .map(|secs| (secs * 1_000.0).round() as i64)
        .unwrap_or(0)
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn dir_total_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0_u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            total = total.saturating_add(dir_total_bytes(&path));
        } else if let Ok(meta) = entry.metadata() {
            total = total.saturating_add(meta.len());
        }
    }
    total
}

fn clear_dir_files(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut freed = 0_u64;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            freed = freed.saturating_add(clear_dir_files(&path));
        } else if let Ok(meta) = entry.metadata()
            && fs::remove_file(&path).is_ok()
        {
            freed = freed.saturating_add(meta.len());
        }
    }
    freed
}

fn compute_storage_sizes_mb(audio_cache: &AudioCache, data_dir: &Path) -> (f64, f64, f64) {
    let to_mb = |bytes: u64| (bytes as f64) / (1024.0 * 1024.0);
    let audio_bytes = audio_cache.cache_bytes();
    let artwork_bytes = dir_total_bytes(&data_dir.join("local-artwork"))
        .saturating_add(dir_total_bytes(&data_dir.join("artist-logos")));
    let lyrics_bytes = dir_total_bytes(&data_dir.join("lyrics"));
    (
        to_mb(audio_bytes),
        to_mb(artwork_bytes),
        to_mb(lyrics_bytes),
    )
}

fn pick_folder_dialog() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-STA",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.FolderBrowserDialog; $d.Description = 'Select Local Music Folder'; if ($d.ShowDialog() -eq 'OK') { Write-Output $d.SelectedPath }",
        ]);
        cmd.creation_flags(0x0800_0000);
        let out = cmd.output().ok()?;
        if !out.status.success() {
            return None;
        }
        let path_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if path_str.is_empty() {
            None
        } else {
            Some(PathBuf::from(path_str))
        }
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("osascript")
            .args([
                "-e",
                r#"POSIX path of (choose folder with prompt "Select Local Music Folder")"#,
            ])
            .output()
            .ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!p.is_empty()).then(|| PathBuf::from(p))
    }
    #[cfg(target_os = "android")]
    {
        rl_platform::android_os::pick_folder()
    }
    #[cfg(target_os = "ios")]
    {
        None
    }
    #[cfg(all(
        not(target_os = "windows"),
        not(target_os = "macos"),
        not(target_os = "android"),
        not(target_os = "ios")
    ))]
    {
        let mut zenity = Command::new("zenity");
        zenity.args([
            "--file-selection",
            "--directory",
            "--title=Select Local Music Folder",
        ]);
        #[cfg(target_os = "linux")]
        restore_wayland_env(&mut zenity);
        let out = zenity
            .output()
            .or_else(|_| {
                let mut kd = Command::new("kdialog");
                kd.args(["--getexistingdirectory"]);
                #[cfg(target_os = "linux")]
                restore_wayland_env(&mut kd);
                kd.output()
            })
            .ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!p.is_empty()).then(|| PathBuf::from(p))
    }
}

pub(crate) fn pick_image_file_dialog() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("powershell");
        cmd.args([
            "-NoProfile",
            "-STA",
            "-Command",
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Title = 'Select Playlist Cover'; $d.Filter = 'Images (*.png;*.jpg;*.jpeg;*.webp)|*.png;*.jpg;*.jpeg;*.webp'; if ($d.ShowDialog() -eq 'OK') { Write-Output $d.FileName }",
        ]);
        cmd.creation_flags(0x0800_0000);
        let out = cmd.output().ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!p.is_empty()).then(|| PathBuf::from(p))
    }
    #[cfg(target_os = "macos")]
    {
        let out = Command::new("osascript")
            .args([
                "-e",
                r#"POSIX path of (choose file of type {"public.image"})"#,
            ])
            .output()
            .ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!p.is_empty()).then(|| PathBuf::from(p))
    }
    #[cfg(target_os = "android")]
    {
        rl_platform::android_os::pick_image_file()
    }
    #[cfg(target_os = "ios")]
    {
        None
    }
    #[cfg(all(
        not(target_os = "windows"),
        not(target_os = "macos"),
        not(target_os = "android"),
        not(target_os = "ios")
    ))]
    {
        let mut zenity = Command::new("zenity");
        zenity.args([
            "--file-selection",
            "--title=Select Playlist Cover",
            "--file-filter=Images | *.png *.jpg *.jpeg *.webp",
        ]);
        #[cfg(target_os = "linux")]
        restore_wayland_env(&mut zenity);
        let out = zenity
            .output()
            .or_else(|_| {
                let mut kd = Command::new("kdialog");
                kd.args(["--getopenfilename"]);
                #[cfg(target_os = "linux")]
                restore_wayland_env(&mut kd);
                kd.output()
            })
            .ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!p.is_empty()).then(|| PathBuf::from(p))
    }
}

pub(crate) fn pick_save_file_dialog(default_name: &str, filter: &str) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let safe_name = default_name.replace('\'', "''");
        let safe_filter = filter.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.SaveFileDialog; $d.FileName = '{safe_name}'; $d.Filter = '{safe_filter}'; if ($d.ShowDialog() -eq 'OK') {{ Write-Output $d.FileName }}"
        );
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-STA", "-Command", &script]);
        cmd.creation_flags(0x0800_0000);
        let out = cmd.output().ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!p.is_empty()).then(|| PathBuf::from(p))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = filter;
        let out = Command::new("osascript")
            .args([
                "-e",
                &format!(
                    r#"POSIX path of (choose file name default name "{}")"#,
                    default_name.replace('"', "")
                ),
            ])
            .output()
            .ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!p.is_empty()).then(|| PathBuf::from(p))
    }
    #[cfg(target_os = "android")]
    {
        let _ = filter;
        rl_platform::android_os::pick_save_file(default_name, "application/octet-stream")
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (default_name, filter);
        None
    }
    #[cfg(all(
        not(target_os = "windows"),
        not(target_os = "macos"),
        not(target_os = "android"),
        not(target_os = "ios")
    ))]
    {
        let _ = filter;
        pick_save_file_dialog_linux(default_name)
    }
}

#[cfg_attr(target_os = "android", allow(dead_code))]
pub(crate) fn ensure_save_extension(path: PathBuf, default_name: &str) -> PathBuf {
    if path.extension().is_none()
        && let Some(ext) = Path::new(default_name).extension()
    {
        return path.with_extension(ext);
    }
    path
}

#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        not(target_os = "macos"),
        not(target_os = "android")
    )
))]
pub(crate) fn classify_linux_dialog_output(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Result<Option<String>, String> {
    if exit_code == Some(0) {
        let p = stdout.trim().to_string();
        if !p.is_empty() {
            return Ok(Some(p));
        }
        return Ok(None);
    }
    if exit_code == Some(1) && stderr.trim().is_empty() {
        return Ok(None);
    }
    Err(format!(
        "dialog exited with {:?}: {}",
        exit_code,
        stderr.trim()
    ))
}

#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        not(target_os = "macos"),
        not(target_os = "android")
    )
))]
fn linux_default_save_dir() -> Option<PathBuf> {
    if let Ok(xdg_pics) = std::env::var("XDG_PICTURES_DIR") {
        let p = PathBuf::from(xdg_pics.trim());
        if p.is_dir() {
            return Some(p.join("RecordLabs"));
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let h = PathBuf::from(home.trim());
        for sub in ["Pictures", "Downloads"] {
            let dir = h.join(sub);
            if dir.is_dir() {
                return Some(dir.join("RecordLabs"));
            }
        }
        if h.is_dir() {
            return Some(h.join("RecordLabs"));
        }
    }
    None
}

#[cfg(any(
    test,
    all(
        not(target_os = "windows"),
        not(target_os = "macos"),
        not(target_os = "android")
    )
))]
pub(crate) fn unique_fallback_save_path(dir: &Path, default_name: &str) -> PathBuf {
    let base_path = Path::new(default_name);
    let stem = base_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("recordlabs-export");
    let ext = base_path.extension().and_then(|s| s.to_str());
    let first = dir.join(default_name);
    if !first.exists() {
        return first;
    }
    for i in 1..1000 {
        let candidate_name = match ext {
            Some(e) => format!("{stem}-{i}.{e}"),
            None => format!("{stem}-{i}"),
        };
        let cand = dir.join(candidate_name);
        if !cand.exists() {
            return cand;
        }
    }
    first
}

#[cfg(all(
    not(target_os = "windows"),
    not(target_os = "macos"),
    not(target_os = "android"),
    not(target_os = "ios")
))]
fn pick_save_file_dialog_linux(default_name: &str) -> Option<PathBuf> {
    let suggested = linux_default_save_dir()
        .map(|d| d.join(default_name).to_string_lossy().into_owned())
        .unwrap_or_else(|| default_name.to_string());

    let mut zenity = Command::new("zenity");
    zenity.args([
        "--file-selection",
        "--save",
        "--title=Save file",
        &format!("--filename={suggested}"),
    ]);
    #[cfg(target_os = "linux")]
    restore_wayland_env(&mut zenity);
    if let Ok(out) = zenity.output() {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        if let Ok(choice) = classify_linux_dialog_output(out.status.code(), &stdout, &stderr) {
            return choice.map(|p| ensure_save_extension(PathBuf::from(p), default_name));
        }
    }

    let mut kd = Command::new("kdialog");
    kd.args(["--getsavefilename", &suggested]);
    #[cfg(target_os = "linux")]
    restore_wayland_env(&mut kd);
    if let Ok(out) = kd.output() {
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        if let Ok(choice) = classify_linux_dialog_output(out.status.code(), &stdout, &stderr) {
            return choice.map(|p| ensure_save_extension(PathBuf::from(p), default_name));
        }
    }

    let fallback_dir = linux_default_save_dir()?;
    let _ = fs::create_dir_all(&fallback_dir);
    Some(ensure_save_extension(
        unique_fallback_save_path(&fallback_dir, default_name),
        default_name,
    ))
}

pub(crate) fn pick_open_file_dialog(title: &str, filter: &str) -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let safe_title = title.replace('\'', "''");
        let safe_filter = filter.replace('\'', "''");
        let script = format!(
            "Add-Type -AssemblyName System.Windows.Forms; $d = New-Object System.Windows.Forms.OpenFileDialog; $d.Title = '{safe_title}'; $d.Filter = '{safe_filter}'; if ($d.ShowDialog() -eq 'OK') {{ Write-Output $d.FileName }}"
        );
        let mut cmd = Command::new("powershell");
        cmd.args(["-NoProfile", "-STA", "-Command", &script]);
        cmd.creation_flags(0x0800_0000);
        let out = cmd.output().ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!p.is_empty()).then(|| PathBuf::from(p))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (title, filter);
        let out = Command::new("osascript")
            .args(["-e", "POSIX path of (choose file)"])
            .output()
            .ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!p.is_empty()).then(|| PathBuf::from(p))
    }
    #[cfg(target_os = "android")]
    {
        let _ = (title, filter);
        rl_platform::android_os::pick_open_file("*/*")
    }
    #[cfg(target_os = "ios")]
    {
        let _ = (title, filter);
        None
    }
    #[cfg(all(
        not(target_os = "windows"),
        not(target_os = "macos"),
        not(target_os = "android"),
        not(target_os = "ios")
    ))]
    {
        let _ = filter;
        let mut zenity = Command::new("zenity");
        zenity.args(["--file-selection", &format!("--title={title}")]);
        #[cfg(target_os = "linux")]
        restore_wayland_env(&mut zenity);
        let out = zenity
            .output()
            .or_else(|_| {
                let mut kd = Command::new("kdialog");
                kd.args(["--getopenfilename"]);
                #[cfg(target_os = "linux")]
                restore_wayland_env(&mut kd);
                kd.output()
            })
            .ok()?;
        let p = String::from_utf8_lossy(&out.stdout).trim().to_string();
        (!p.is_empty()).then(|| PathBuf::from(p))
    }
}

fn open_folder_in_explorer(path: &Path) {
    let _ = fs::create_dir_all(path);
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("explorer.exe");
        cmd.arg(path);
        let _ = cmd.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = Command::new("open").arg(path).spawn();
    }
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        let _ = path;
    }
    #[cfg(all(
        not(target_os = "windows"),
        not(target_os = "macos"),
        not(target_os = "android"),
        not(target_os = "ios")
    ))]
    {
        let mut cmd = Command::new("xdg-open");
        cmd.arg(path);
        #[cfg(target_os = "linux")]
        restore_wayland_env(&mut cmd);
        let _ = cmd.spawn();
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use image::{DynamicImage, Rgba, RgbaImage};
    use rl_core::color::{extract_ambient_palette, extract_vibrant_argb};
    use rl_core::models::Track;
    use rl_ytm::models::HomeItem;

    #[test]
    fn resampled_48x48_grid_preserves_crimson_accent_over_white_border() {
        let mut img = RgbaImage::new(128, 128);
        for (x, _y, px) in img.enumerate_pixels_mut() {
            if x < 48 {
                *px = Rgba([245, 245, 245, 255]);
            } else {
                *px = Rgba([210, 22, 65, 255]);
            }
        }
        let sample_rgba = DynamicImage::ImageRgba8(img)
            .resize_exact(48, 48, image::imageops::FilterType::Triangle)
            .to_rgba8();
        let mut argb_samples = Vec::with_capacity(48 * 48);
        for px in sample_rgba.pixels() {
            let [r, g, b, a] = px.0;
            argb_samples.push(
                (u32::from(a) << 24) | (u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b),
            );
        }
        let vibrant = extract_vibrant_argb(&argb_samples);
        assert_ne!(vibrant, 0xFFFF_FFFF);
        let r = (vibrant >> 16) & 0xFF;
        let g = (vibrant >> 8) & 0xFF;
        let b = vibrant & 0xFF;
        assert!(r > g + 60 && r > b + 40);

        let palette = extract_ambient_palette(&argb_samples);
        let has_warm_point = (0..16).any(|i| palette[i * 4 + 1] > 0.05);
        assert!(has_warm_point);
    }

    #[test]
    fn resolve_suggestion_top_result_promotes_exact_title_match() {
        let track = rl_core::models::Track {
            id: "i_know_1".into(),
            title: "I Know The End".into(),
            artist: "Phoebe Bridgers".into(),
            album: "Punisher".into(),
            ..rl_core::models::Track::default()
        };
        let top =
            super::resolve_suggestion_top_result("  i know the end ", None, &[], &[track], &[])
                .expect("exact track match promotes to top result");
        assert_eq!(top.kind, "Song");
        assert_eq!(top.track.as_ref().map(|t| t.id.as_str()), Some("i_know_1"));
    }

    #[test]
    fn fresh_radio_mixer_varies_order_and_penalizes_previous_seed_results() {
        let mk = |id: &str| rl_core::models::Track {
            id: id.into(),
            title: id.into(),
            artist: "Same Genre Artist".into(),
            ..rl_core::models::Track::default()
        };
        let primary: Vec<_> = (1..=15).map(|i| mk(&format!("p-{i}"))).collect();
        let secondary: Vec<_> = (1..=10).map(|i| mk(&format!("s-{i}"))).collect();

        let empty_set = std::collections::HashSet::new();
        let first_run = super::mix_fresh_radio_candidates(
            "seed-a",
            primary.clone(),
            secondary.clone(),
            &[],
            &empty_set,
            &empty_set,
            101,
        );
        assert!(!first_run.is_empty());
        assert!(first_run.iter().all(|t| t.id != "seed-a"));

        // Second run with a new RNG seed and previous top results penalized produces a fresh queue order.
        let prev: std::collections::HashSet<String> =
            first_run.iter().take(16).map(|t| t.id.clone()).collect();
        let second_run = super::mix_fresh_radio_candidates(
            "seed-a",
            primary,
            secondary,
            &[],
            &prev,
            &empty_set,
            999_999,
        );
        let first_ids: Vec<&str> = first_run.iter().take(6).map(|t| t.id.as_str()).collect();
        let second_ids: Vec<&str> = second_run.iter().take(6).map(|t| t.id.as_str()).collect();
        assert_ne!(first_ids, second_ids);
    }

    #[test]
    fn detects_non_latin_scripts_and_extracts_latin_segments() {
        assert!(super::has_non_latin_script("夜に駆ける"));
        assert!(super::has_non_latin_script("봄날"));
        assert!(super::has_non_latin_script("ความลับ"));
        assert!(super::has_non_latin_script("Группа крови"));
        assert!(!super::has_non_latin_script("Café Tacvba — Eres"));

        assert_eq!(
            super::extract_latin_segment("夜に駆ける (Into The Night)").as_deref(),
            Some("Into The Night")
        );
        assert_eq!(
            super::extract_latin_segment("夜に駆ける (Official MV)"),
            None
        );
        assert_eq!(
            super::extract_latin_segment("YOASOBI (Official MV) / 夜に駆ける").as_deref(),
            Some("YOASOBI (Official MV)")
        );
        assert_eq!(
            super::extract_latin_segment("米津玄師 / Kenshi Yonezu").as_deref(),
            Some("Kenshi Yonezu")
        );
    }

    #[test]
    fn dual_lyrics_candidate_merge_strictly_honors_provider_tier_order() {
        let mk =
            |provider: &str, lyrics: &str, writers: Vec<&str>| rl_lyrics::providers::LyricsResult {
                lyrics: lyrics.into(),
                provider: provider.into(),
                manually_selected: false,
                songwriters: writers.into_iter().map(str::to_string).collect(),
            };

        // Tier 1 Musixmatch vs Tier 3 LRCLIB -> Tier 1 wins regardless of order.
        let picked = super::pick_better_lyrics_candidate(
            Some((3, mk("LRCLIB", "[00:01.00] Hello", vec![]))),
            Some((1, mk("Musixmatch", "[00:01.00]Hello", vec!["Writer A"]))),
        )
        .expect("winner expected");
        assert_eq!(picked.0, 1);
        assert_eq!(picked.1.provider, "Musixmatch");
        assert_eq!(picked.1.songwriters, vec!["Writer A".to_string()]);

        // Same tier 0 -> higher lyrics_timing_priority wins (word-timed <00:01.20> beats line-only).
        let word_timed = "[00:01.00] <00:01.00>Hi <00:01.50>there";
        let line_only = "[00:01.00] Hi there";
        let picked_tie = super::pick_better_lyrics_candidate(
            Some((0, mk("BetterLyrics", line_only, vec!["Songwriter X"]))),
            Some((0, mk("Paxsenix", word_timed, vec![]))),
        )
        .expect("tie winner expected");
        assert_eq!(picked_tie.1.provider, "Paxsenix");
        assert_eq!(picked_tie.1.songwriters, vec!["Songwriter X".to_string()]);
    }

    #[test]
    fn select_moderate_apple_playlists_prefer_sub_720p_renditions() {
        let master = "\
#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=12000000,RESOLUTION=2160x2160,CODECS=\"hvc1.1.6.L150.b0\"
hevc_2160/prog.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=720x720,CODECS=\"hvc1.1.6.L93.b0\"
hevc_720/prog.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1600000,RESOLUTION=540x540,CODECS=\"avc1.64001f\"
avc_540/prog.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=5500000,RESOLUTION=1080x1080,CODECS=\"avc1.640028\"
avc_1080/prog.m3u8
";
        assert_eq!(
            super::select_moderate_apple_hevc_playlist(master).as_deref(),
            Some("hevc_720/prog.m3u8")
        );
        assert_eq!(
            super::select_moderate_apple_avc_playlist(master).as_deref(),
            Some("avc_540/prog.m3u8")
        );
    }

    #[test]
    fn rank_personalized_new_albums_prioritizes_user_artists_and_taste_genres() {
        let mut weights = HashMap::new();
        weights.insert("taylor swift".to_string(), 1.0_f32);
        let genres = vec!["Pop".to_string()];

        let candidates = vec![
            (
                HomeItem {
                    title: "Heavy riffs vol 2".into(),
                    subtitle: "Album • Metallica • 2021".into(),
                    artwork_url: None,
                    track: None,
                    browse_id: Some("MPREb_metal".into()),
                    kind: Some("Album".into()),
                    url: None,
                },
                true,
            ),
            (
                HomeItem {
                    title: "Midnights Pop Edition".into(),
                    subtitle: "Album • Taylor Swift • 2026".into(),
                    artwork_url: None,
                    track: None,
                    browse_id: Some("MPREb_ts_new".into()),
                    kind: Some("Album".into()),
                    url: None,
                },
                true,
            ),
            (
                HomeItem {
                    title: "Summer SynthPop".into(),
                    subtitle: "Album • Dua Lipa • 2026".into(),
                    artwork_url: None,
                    track: None,
                    browse_id: Some("MPREb_dua".into()),
                    kind: Some("Album".into()),
                    url: None,
                },
                false,
            ),
        ];

        let ranked = super::rank_personalized_new_albums(candidates, &weights, &genres, 2026);
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].browse_id.as_deref(), Some("MPREb_ts_new"));
        assert_eq!(ranked[1].browse_id.as_deref(), Some("MPREb_dua"));
        assert_eq!(ranked[2].browse_id.as_deref(), Some("MPREb_metal"));
    }

    #[test]
    fn rank_personalized_trending_tracks_prefers_taste_aligned_discovery() {
        let mut weights = HashMap::new();
        weights.insert("sabrina carpenter".to_string(), 0.9_f32);
        let genres = vec!["Pop".to_string()];
        let mut recent_top = HashSet::new();
        recent_top.insert("already_played".to_string());

        let mk = |id: &str, title: &str, artist: &str| Track {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            ..Default::default()
        };

        let ranked = super::rank_personalized_trending_tracks(
            vec![
                (mk("metal_1", "Master of Puppets", "Metallica"), true),
                (
                    mk("pop_new", "Please Please Please", "Sabrina Carpenter"),
                    true,
                ),
                (mk("already_played", "Espresso", "Sabrina Carpenter"), true),
            ],
            &weights,
            &genres,
            &recent_top,
        );
        assert_eq!(ranked.len(), 3);
        assert_eq!(
            ranked[0].track.as_ref().map(|t| t.id.as_str()),
            Some("pop_new")
        );
        assert_eq!(
            ranked[1].track.as_ref().map(|t| t.id.as_str()),
            Some("already_played")
        );
        assert_eq!(
            ranked[2].track.as_ref().map(|t| t.id.as_str()),
            Some("metal_1")
        );
    }

    #[test]
    fn progressive_lyrics_upgrade_honors_word_priority_then_provider_rank() {
        // Word-by-word beats line-synced even from a lower-ranked provider.
        assert!(super::select_progressive_lyrics_upgrade(None, 2, 0));
        assert!(super::select_progressive_lyrics_upgrade(Some((2, 0)), 3, 1));
        assert!(!super::select_progressive_lyrics_upgrade(
            Some((3, 1)),
            2,
            0
        ));
        // Within the same quality tier, lower provider rank (Paxsenix = 0) wins.
        assert!(super::select_progressive_lyrics_upgrade(Some((3, 1)), 3, 0));
        assert!(!super::select_progressive_lyrics_upgrade(
            Some((3, 0)),
            3,
            1
        ));
        assert!(super::select_progressive_lyrics_upgrade(Some((2, 2)), 2, 1));
        assert!(!super::select_progressive_lyrics_upgrade(
            Some((2, 1)),
            2,
            3
        ));
        // Broken all-00:00 lyrics (tier 0) never replace anything or become selected.
        assert!(!super::select_progressive_lyrics_upgrade(None, 0, 0));
        assert!(!super::select_progressive_lyrics_upgrade(
            Some((1, 4)),
            0,
            0
        ));
    }

    #[test]
    fn avc_playlist_duration_check_rejects_mismatched_hevc_duration() {
        // Same song (~16s HEVC vs ~16s AVC) passes; Beabadoobee Ever Seen (~15.97s HEVC vs ~31.93s AVC) fails.
        assert!(super::avc_playlist_matches_hevc(15.974, 15.974));
        assert!(super::avc_playlist_matches_hevc(16.20, 15.974));
        assert!(!super::avc_playlist_matches_hevc(31.932, 15.974));
    }

    #[test]
    fn linux_save_helpers_preserve_extension_and_distinguish_cancel_vs_cli_error() {
        assert_eq!(
            super::ensure_save_extension(std::path::PathBuf::from("/tmp/recap"), "recap.png"),
            std::path::PathBuf::from("/tmp/recap.png")
        );
        assert_eq!(
            super::ensure_save_extension(
                std::path::PathBuf::from("/tmp/recap.custom"),
                "recap.png"
            ),
            std::path::PathBuf::from("/tmp/recap.custom")
        );
        assert_eq!(
            super::classify_linux_dialog_output(Some(0), "/home/user/Pictures/a.png\n", ""),
            Ok(Some("/home/user/Pictures/a.png".to_string()))
        );
        // Cancel: exit code 1 with empty stderr
        assert_eq!(
            super::classify_linux_dialog_output(Some(1), "", ""),
            Ok(None)
        );
        // Zenity CLI error / GTK failure -> Err so kdialog/fallback runs
        assert!(
            super::classify_linux_dialog_output(
                Some(255),
                "",
                "Unknown option --confirm-overwrite"
            )
            .is_err()
        );
    }

    #[test]
    fn video_counterpart_scorer_prefers_official_mv_and_rejects_lyric_and_fan_videos() {
        let track = Track {
            id: "song_pylon".into(),
            title: "Pylon".into(),
            artist: "beabadoobee".into(),
            duration_ms: 210_000,
            is_official: true,
            ..Default::default()
        };
        let mk_vid = |id: &str, title: &str, artist: &str, mv_type: Option<&str>, dur: i64| Track {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            duration_ms: dur,
            music_video_type: mv_type.map(ToOwned::to_owned),
            ..Default::default()
        };

        let fan_lyric = mk_vid(
            "fan_lyric",
            "Pylon (Lyrics)",
            "7clouds",
            Some("MUSIC_VIDEO_TYPE_OMV"),
            210_000,
        );
        let official_lyric = mk_vid(
            "official_lyric",
            "Pylon (Official Lyric Video)",
            "beabadoobee",
            Some("MUSIC_VIDEO_TYPE_OMV"),
            210_000,
        );
        let official_audio = mk_vid(
            "official_audio",
            "Pylon (Official Audio)",
            "beabadoobee",
            Some("MUSIC_VIDEO_TYPE_OMV"),
            210_000,
        );
        let official_mv = mk_vid(
            "official_mv",
            "beabadoobee - Pylon (Official Music Video)",
            "beabadoobee",
            Some("MUSIC_VIDEO_TYPE_OMV"),
            218_000,
        );

        assert_eq!(
            super::score_video_counterpart_candidate(&track, &fan_lyric),
            None
        );
        assert_eq!(
            super::score_video_counterpart_candidate(&track, &official_lyric),
            None
        );
        assert_eq!(
            super::score_video_counterpart_candidate(&track, &official_audio),
            None
        );
        assert!(super::score_video_counterpart_candidate(&track, &official_mv).is_some());

        let chosen = super::select_best_video_counterpart(
            &track,
            vec![fan_lyric, official_lyric, official_audio, official_mv],
        );
        assert_eq!(chosen.map(|(t, _)| t.id), Some("official_mv".to_string()));
    }

    #[test]
    fn video_counterpart_scorer_handles_vevo_and_rejects_derivatives() {
        let track = Track {
            id: "song_blinding".into(),
            title: "Blinding Lights".into(),
            artist: "The Weeknd".into(),
            duration_ms: 200_000,
            is_official: true,
            ..Default::default()
        };
        let mk_vid = |id: &str, title: &str, artist: &str, mv_type: Option<&str>, dur: i64| Track {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            duration_ms: dur,
            music_video_type: mv_type.map(ToOwned::to_owned),
            ..Default::default()
        };

        let slowed = mk_vid(
            "slowed",
            "Blinding Lights (Slowed + Reverb)",
            "Vibe Music",
            Some("MUSIC_VIDEO_TYPE_OMV"),
            240_000,
        );
        let one_hour = mk_vid(
            "one_hr",
            "Blinding Lights - 1 Hour",
            "The Weeknd",
            Some("MUSIC_VIDEO_TYPE_OMV"),
            3_600_000,
        );
        let live_perf = mk_vid(
            "live_perf",
            "Blinding Lights (Live)",
            "TheWeekndVEVO",
            Some("MUSIC_VIDEO_TYPE_OMV"),
            210_000,
        );
        let vevo_mv = mk_vid(
            "vevo_mv",
            "The Weeknd - Blinding Lights (Official Video)",
            "TheWeekndVEVO",
            Some("MUSIC_VIDEO_TYPE_OMV"),
            262_000,
        );

        assert_eq!(
            super::score_video_counterpart_candidate(&track, &slowed),
            None
        );
        assert_eq!(
            super::score_video_counterpart_candidate(&track, &one_hour),
            None
        );
        assert_eq!(
            super::score_video_counterpart_candidate(&track, &live_perf),
            None
        );

        let chosen = super::select_best_video_counterpart(
            &track,
            vec![slowed, one_hour, live_perf, vevo_mv],
        );
        assert_eq!(chosen.map(|(t, _)| t.id), Some("vevo_mv".to_string()));
    }

    #[test]
    fn video_counterpart_oembed_disambiguates_stripped_ytm_titles_like_sports_car() {
        let track = Track {
            id: "RqeTpaZD9Qo".into(),
            title: "Sports car".into(),
            artist: "Tate McRae".into(),
            duration_ms: 166_000,
            music_video_type: Some("MUSIC_VIDEO_TYPE_ATV".into()),
            is_official: true,
            ..Default::default()
        };
        let mk_vid = |id: &str, title: &str, artist: &str, mv_type: &str, dur: i64| Track {
            id: id.into(),
            title: title.into(),
            artist: artist.into(),
            duration_ms: dur,
            music_video_type: Some(mv_type.into()),
            ..Default::default()
        };

        let official_stripped = mk_vid(
            "7InTkBxPtK4",
            "Sports car",
            "Tate McRae",
            "MUSIC_VIDEO_TYPE_OMV",
            188_000,
        );
        let fan_lyric_stripped = mk_vid(
            "XwGn6fjjDSs",
            "Sports car",
            "Tate McRae",
            "MUSIC_VIDEO_TYPE_OMV",
            168_000,
        );
        let podcast_ep = mk_vid(
            "imWPIbRfGlI",
            "Sports car",
            "Tate McRae",
            "MUSIC_VIDEO_TYPE_PODCAST_EPISODE",
            188_000,
        );
        let fan_edit_ugc = mk_vid(
            "DR-bdpF7kTs",
            "F1 Movie | Sports Car (Tate McRae) | Music Video (ALL HD!!)",
            "RandomEditor",
            "MUSIC_VIDEO_TYPE_UGC",
            175_000,
        );

        // Podcast episode & unrelated uploader fan edit must be rejected pre-oEmbed.
        assert_eq!(
            super::score_video_counterpart_candidate(&track, &podcast_ep),
            None
        );
        assert_eq!(
            super::score_video_counterpart_candidate(&track, &fan_edit_ugc),
            None
        );

        // Before oEmbed, YTM stripped both titles & channels so they look identical.
        let s_off = super::score_video_counterpart_with_oembed(
            &track,
            &official_stripped,
            Some(("Tate McRae - Sports car (Official Video)", "TateMcRaeVEVO")),
        );
        let s_fan = super::score_video_counterpart_with_oembed(
            &track,
            &fan_lyric_stripped,
            Some(("Tate McRae - Sports car (Lyrics)", "bemu")),
        );

        assert!(
            s_off.is_some_and(|s| s >= 140),
            "expected >= 140, got {s_off:?}"
        );
        assert_eq!(s_fan, None);
    }

    #[test]
    fn decode_pcm_8k_mono_bytes_works_in_process_without_ffmpeg() {
        let wav = rl_media::decoder::synthesize_test_wav(440.0, 48_000, 1_200, 0.5);
        let pcm = super::decode_pcm_8k_mono_bytes(wav)
            .expect("in-process Symphonia 8kHz mono decode must succeed without ffmpeg");
        assert!(
            pcm.len() >= 9_000 && pcm.len() <= 10_000,
            "got {} samples",
            pcm.len()
        );
        let peak = pcm.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);
        assert!(peak > 12_000, "unexpected quiet waveform peak {peak}");
    }

    #[test]
    fn select_official_audio_download_track_switches_video_to_atv() {
        let video_track = Track {
            id: "vid123".into(),
            title: "Song Title".into(),
            artist: "Artist Name".into(),
            album: "Original Album".into(),
            artwork_url: Some("https://img.example/video.jpg".into()),
            music_video_type: Some("MUSIC_VIDEO_TYPE_OMV".into()),
            is_official: false,
            ..Default::default()
        };
        let audio_cp = rl_core::models::TrackCounterpart {
            track: Track {
                id: "atv456".into(),
                title: "Song Title".into(),
                artist: "Artist Name".into(),
                album: String::new(),
                artwork_url: None,
                music_video_type: Some("MUSIC_VIDEO_TYPE_ATV".into()),
                is_official: true,
                ..Default::default()
            },
            segments: Vec::new(),
        };
        let selected = super::select_official_audio_download_track(
            video_track,
            Some("MUSIC_VIDEO_TYPE_OMV"),
            Some(audio_cp),
        );
        assert_eq!(selected.id, "atv456");
        assert!(selected.is_official);
        assert_eq!(
            selected.music_video_type.as_deref(),
            Some("MUSIC_VIDEO_TYPE_ATV")
        );
        assert_eq!(selected.album, "Original Album");
        assert_eq!(
            selected.artwork_url.as_deref(),
            Some("https://img.example/video.jpg")
        );

        let plain_atv = Track {
            id: "atv999".into(),
            title: "Audio Track".into(),
            artist: "Artist".into(),
            music_video_type: Some("MUSIC_VIDEO_TYPE_ATV".into()),
            is_official: true,
            ..Default::default()
        };
        let unchanged = super::select_official_audio_download_track(plain_atv, None, None);
        assert_eq!(unchanged.id, "atv999");

        // Official ATV counterpart keeps its official title, square artwork, and duration instead of
        // inheriting noisy video metadata or ytimg thumbnails.
        let mv = Track {
            id: "mv789".into(),
            title: "Phoebe Bridgers - Graceland Too (Official Music Video)".into(),
            artist: "PhoebeBridgersVEVO".into(),
            artwork_url: Some("https://i.ytimg.com/vi/mv789/hqdefault.jpg".into()),
            music_video_type: Some("MUSIC_VIDEO_TYPE_OMV".into()),
            is_official: false,
            duration_ms: 260_000,
            ..Default::default()
        };
        let official_atv = rl_core::models::TrackCounterpart {
            track: Track {
                id: "atv789".into(),
                title: "Graceland Too".into(),
                artist: "Phoebe Bridgers".into(),
                album: "Punisher".into(),
                artwork_url: Some("https://lh3.googleusercontent.com/punisher=w544-h544".into()),
                music_video_type: Some("MUSIC_VIDEO_TYPE_ATV".into()),
                is_official: true,
                duration_ms: 236_000,
                ..Default::default()
            },
            segments: Vec::new(),
        };
        let picked = super::select_official_audio_download_track(mv, None, Some(official_atv));
        assert_eq!(picked.id, "atv789");
        assert_eq!(picked.title, "Graceland Too");
        assert_eq!(picked.artist, "Phoebe Bridgers");
        assert_eq!(picked.duration_ms, 236_000);
        assert_eq!(
            picked.artwork_url.as_deref(),
            Some("https://lh3.googleusercontent.com/punisher=w544-h544")
        );

        let (ct, ca) = super::clean_video_title_for_song_search(
            "Phoebe Bridgers - Graceland Too (Official Music Video)",
            "PhoebeBridgersVEVO",
        );
        assert_eq!(ct, "Graceland Too");
        assert_eq!(ca, "Phoebe Bridgers");
    }
}
