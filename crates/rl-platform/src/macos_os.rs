//! macOS `MPNowPlayingInfoCenter`, `MPRemoteCommandCenter`, and `MacDesktop` configuration parity
//! matching `MacNowPlaying.kt` and `MacDesktop.kt`.

use serde::{Deserialize, Serialize};

use crate::{MediaCommand, MediaMetadata};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MacDesktopConfig {
    pub appearance: String,
    pub use_screen_menu_bar: bool,
    pub application_name: String,
    pub window_bg_rgb: [u8; 3],
    pub light_visuals: bool,
}

impl MacDesktopConfig {
    pub fn for_host(is_apple_silicon: bool, cpu_threads: usize) -> Self {
        Self {
            appearance: "system".to_string(),
            use_screen_menu_bar: true,
            application_name: "Record Labs".to_string(),
            window_bg_rgb: [0x0E, 0x0E, 0x10],
            light_visuals: crate::env::recommend_mac_light_visuals(is_apple_silicon, cpu_threads),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MacNowPlayingPayload {
    pub app_name: String,
    pub bundle_id: String,
    pub active: bool,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork_url: Option<String>,
    pub playback_rate: u8,
    pub position_ms: i64,
    pub duration_ms: i64,
}

/// Coalesces `MPNowPlayingInfoCenter` publishes identically to `MacNowPlaying.kt`:
/// updates only when track, playing state, duration, or position extrapolation drifts `> 1500 ms`.
#[derive(Debug, Default)]
pub struct MacNowPlayingTracker {
    last_track_id: Option<String>,
    last_playing: bool,
    last_duration_ms: i64,
    last_position_ms: i64,
    last_sent_ms: i64,
}

impl MacNowPlayingTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn update(
        &mut self,
        track: Option<&MediaMetadata>,
        is_playing: bool,
        position_ms: i64,
        duration_ms: i64,
        now_ms: i64,
    ) -> Option<MacNowPlayingPayload> {
        let track_id = track.map(|t| t.id.clone());
        let expected = if self.last_playing {
            self.last_position_ms
                .saturating_add(now_ms.saturating_sub(self.last_sent_ms))
        } else {
            self.last_position_ms
        };
        let changed = track_id != self.last_track_id
            || is_playing != self.last_playing
            || (duration_ms > 0 && duration_ms != self.last_duration_ms)
            || (position_ms - expected).abs() > 1_500;

        if !changed {
            return None;
        }

        self.last_track_id = track_id;
        self.last_playing = is_playing;
        self.last_duration_ms = duration_ms;
        self.last_position_ms = position_ms;
        self.last_sent_ms = now_ms;

        Some(MacNowPlayingPayload {
            app_name: crate::APP_DISPLAY_NAME.to_string(),
            bundle_id: crate::APP_USER_MODEL_ID.to_string(),
            active: track.is_some(),
            title: track.map(|t| t.title.clone()).unwrap_or_default(),
            artist: track.map(|t| t.artist.clone()).unwrap_or_default(),
            album: track.map(|t| t.album.clone()).unwrap_or_default(),
            artwork_url: track
                .and_then(|t| t.artwork_url.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            playback_rate: u8::from(is_playing),
            position_ms: position_ms.max(0),
            duration_ms: duration_ms.max(0),
        })
    }

    pub fn parse_remote_command(name: &str) -> Option<MediaCommand> {
        match name {
            "play_pause" => Some(MediaCommand::PlayPause),
            "play" => Some(MediaCommand::Play),
            "pause" => Some(MediaCommand::Pause),
            "next" => Some(MediaCommand::Next),
            "previous" => Some(MediaCommand::Previous),
            "stop" => Some(MediaCommand::Stop),
            _ => None,
        }
    }
}

#[cfg(target_os = "macos")]
mod native {
    use std::sync::{Mutex, mpsc};
    use std::time::{Duration, Instant};

    use souvlaki::{
        MediaControlEvent, MediaControls, MediaMetadata as SouvlakiMetadata, MediaPlayback,
        MediaPosition, PlatformConfig,
    };

    use crate::{MediaCommand, MediaMetadata};

    /// Native macOS `MPNowPlayingInfoCenter` + `MPRemoteCommandCenter` bridge (via `souvlaki`).
    /// Enables AirPods / TWS / Bluetooth headset / Touch Bar / keyboard media controls.
    pub struct MacNowPlayingBridge {
        controls: Mutex<MediaControls>,
    }

    impl MacNowPlayingBridge {
        pub fn start(cmd_tx: mpsc::Sender<MediaCommand>) -> Result<Self, String> {
            let config = PlatformConfig {
                dbus_name: "recordlabs",
                display_name: crate::APP_DISPLAY_NAME,
                hwnd: None,
            };
            let mut controls = MediaControls::new(config)
                .map_err(|e| format!("macOS MediaControls init: {e:?}"))?;
            let last_cmd: Mutex<Option<(MediaCommand, Instant)>> = Mutex::new(None);
            controls
                .attach(move |event: MediaControlEvent| {
                    let mapped = match event {
                        MediaControlEvent::Toggle => Some(MediaCommand::PlayPause),
                        MediaControlEvent::Play => Some(MediaCommand::Play),
                        MediaControlEvent::Pause => Some(MediaCommand::Pause),
                        MediaControlEvent::Next => Some(MediaCommand::Next),
                        MediaControlEvent::Previous => Some(MediaCommand::Previous),
                        MediaControlEvent::Stop => Some(MediaCommand::Stop),
                        _ => None,
                    };
                    if let Some(cmd) = mapped {
                        let now = Instant::now();
                        let accept = if let Ok(mut guard) = last_cmd.lock() {
                            let duplicate = guard.is_some_and(|(prev, at)| {
                                prev == cmd && now.duration_since(at) < Duration::from_millis(150)
                            });
                            if !duplicate {
                                *guard = Some((cmd, now));
                            }
                            !duplicate
                        } else {
                            true
                        };
                        if accept {
                            let _ = cmd_tx.send(cmd);
                        }
                    }
                })
                .map_err(|e| format!("macOS MediaControls attach: {e:?}"))?;
            Ok(Self {
                controls: Mutex::new(controls),
            })
        }

        pub fn publish(&self, track: Option<&MediaMetadata>, is_playing: bool, position_ms: i64) {
            let Ok(mut controls) = self.controls.lock() else {
                return;
            };
            if let Some(t) = track {
                let dur = (t.duration_ms > 0).then(|| Duration::from_millis(t.duration_ms as u64));
                let cover = t
                    .artwork_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| s.starts_with("https://") || s.starts_with("http://"));
                let _ = controls.set_metadata(SouvlakiMetadata {
                    title: Some(t.title.as_str()),
                    artist: (!t.artist.trim().is_empty()).then_some(t.artist.as_str()),
                    album: (!t.album.trim().is_empty()).then_some(t.album.as_str()),
                    cover_url: cover,
                    duration: dur,
                });
                let progress = Some(MediaPosition(Duration::from_millis(
                    position_ms.max(0) as u64
                )));
                let playback = if is_playing {
                    MediaPlayback::Playing { progress }
                } else {
                    MediaPlayback::Paused { progress }
                };
                let _ = controls.set_playback(playback);
            } else {
                let _ = controls.set_playback(MediaPlayback::Stopped);
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use native::MacNowPlayingBridge;

/// Result of polling the native macOS Safari/WebKit (`WKWebView`) Google sign-in window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacGoogleLoginPoll {
    Pending,
    Cancelled,
    Error(String),
    Success {
        cookie: String,
        visitor_data: Option<String>,
        data_sync_id: Option<String>,
    },
}

/// Actions emitted by the native macOS top menu bar (`NSApplication.mainMenu`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacMenuAction {
    OpenAbout,
    CheckForUpdates,
    OpenSettings,
    OpenProfile,
    SignInOrSwitchAccount,
    MusicRecap,
    RecognitionHistory,
    Integrations,
    DiscordIntegration,
    LastFmIntegration,
    ListenTogether,
    SettingsAppearance,
    SettingsPlayback,
    SettingsStreamSources,
    SettingsContent,
    SettingsLyrics,
    SettingsPrivacy,
    SettingsStorage,
    SettingsBackup,
    Home,
    Library,
    Search,
    PlayPause,
    NextTrack,
    PreviousTrack,
    TogglePip,
}

impl MacMenuAction {
    pub const ALL: &'static [MacMenuAction] = &[
        Self::OpenAbout,
        Self::CheckForUpdates,
        Self::OpenSettings,
        Self::OpenProfile,
        Self::SignInOrSwitchAccount,
        Self::MusicRecap,
        Self::RecognitionHistory,
        Self::Integrations,
        Self::DiscordIntegration,
        Self::LastFmIntegration,
        Self::ListenTogether,
        Self::SettingsAppearance,
        Self::SettingsPlayback,
        Self::SettingsStreamSources,
        Self::SettingsContent,
        Self::SettingsLyrics,
        Self::SettingsPrivacy,
        Self::SettingsStorage,
        Self::SettingsBackup,
        Self::Home,
        Self::Library,
        Self::Search,
        Self::PlayPause,
        Self::NextTrack,
        Self::PreviousTrack,
        Self::TogglePip,
    ];

    pub fn tag(self) -> i32 {
        match self {
            Self::OpenAbout => 1,
            Self::CheckForUpdates => 2,
            Self::OpenSettings => 3,
            Self::OpenProfile => 4,
            Self::SignInOrSwitchAccount => 5,
            Self::MusicRecap => 6,
            Self::RecognitionHistory => 7,
            Self::Integrations => 8,
            Self::DiscordIntegration => 9,
            Self::LastFmIntegration => 10,
            Self::ListenTogether => 11,
            Self::SettingsAppearance => 12,
            Self::SettingsPlayback => 13,
            Self::SettingsStreamSources => 14,
            Self::SettingsContent => 15,
            Self::SettingsLyrics => 16,
            Self::SettingsPrivacy => 17,
            Self::SettingsStorage => 18,
            Self::SettingsBackup => 19,
            Self::Home => 20,
            Self::Library => 21,
            Self::Search => 22,
            Self::PlayPause => 23,
            Self::NextTrack => 24,
            Self::PreviousTrack => 25,
            Self::TogglePip => 26,
        }
    }

    pub fn from_tag(tag: i32) -> Option<Self> {
        match tag {
            1 => Some(Self::OpenAbout),
            2 => Some(Self::CheckForUpdates),
            3 => Some(Self::OpenSettings),
            4 => Some(Self::OpenProfile),
            5 => Some(Self::SignInOrSwitchAccount),
            6 => Some(Self::MusicRecap),
            7 => Some(Self::RecognitionHistory),
            8 => Some(Self::Integrations),
            9 => Some(Self::DiscordIntegration),
            10 => Some(Self::LastFmIntegration),
            11 => Some(Self::ListenTogether),
            12 => Some(Self::SettingsAppearance),
            13 => Some(Self::SettingsPlayback),
            14 => Some(Self::SettingsStreamSources),
            15 => Some(Self::SettingsContent),
            16 => Some(Self::SettingsLyrics),
            17 => Some(Self::SettingsPrivacy),
            18 => Some(Self::SettingsStorage),
            19 => Some(Self::SettingsBackup),
            20 => Some(Self::Home),
            21 => Some(Self::Library),
            22 => Some(Self::Search),
            23 => Some(Self::PlayPause),
            24 => Some(Self::NextTrack),
            25 => Some(Self::PreviousTrack),
            26 => Some(Self::TogglePip),
            _ => None,
        }
    }
}

#[cfg(target_os = "macos")]
mod native_ui {
    use std::ffi::{CStr, c_char, c_int};
    use std::ptr;

    use super::{MacGoogleLoginPoll, MacMenuAction};

    unsafe extern "C" {
        fn rl_macos_launch_google_login() -> bool;
        fn rl_macos_cancel_google_login();
        fn rl_macos_clear_google_login_data();
        fn rl_macos_take_google_login_result(
            out_cookie: *mut *mut c_char,
            out_visitor_data: *mut *mut c_char,
            out_data_sync_id: *mut *mut c_char,
            out_error: *mut *mut c_char,
        ) -> c_int;
        fn rl_macos_free_cstring(ptr: *mut c_char);
        fn rl_macos_install_menu_bar();
        fn rl_macos_wait_menu_action() -> c_int;
        fn rl_macos_present_airplay_picker() -> bool;
        fn rl_macos_current_airplay_route(out_buf: *mut c_char, out_cap: usize) -> bool;
    }

    fn take_cstring(ptr: *mut c_char) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: `ptr` was allocated with `strdup` by `macos_native.m` and is freed once here.
        let s = unsafe { CStr::from_ptr(ptr).to_string_lossy().into_owned() };
        unsafe {
            rl_macos_free_cstring(ptr);
        }
        (!s.is_empty()).then_some(s)
    }

    pub fn launch_google_login() -> bool {
        // SAFETY: Thread-safe FFI dispatch onto AppKit main queue.
        unsafe { rl_macos_launch_google_login() }
    }

    pub fn cancel_google_login() {
        // SAFETY: Thread-safe FFI dispatch onto AppKit main queue.
        unsafe { rl_macos_cancel_google_login() }
    }

    pub fn clear_google_login_data() {
        // SAFETY: Thread-safe FFI dispatch onto AppKit main queue.
        unsafe { rl_macos_clear_google_login_data() }
    }

    pub fn take_google_login_result() -> MacGoogleLoginPoll {
        let mut cookie = ptr::null_mut();
        let mut visitor_data = ptr::null_mut();
        let mut data_sync_id = ptr::null_mut();
        let mut error = ptr::null_mut();
        // SAFETY: Out-pointers are valid stack variables; returned C strings are freed via `take_cstring`.
        let status = unsafe {
            rl_macos_take_google_login_result(
                &mut cookie,
                &mut visitor_data,
                &mut data_sync_id,
                &mut error,
            )
        };
        match status {
            1 => {
                let cookie_str = take_cstring(cookie).unwrap_or_default();
                let vd = take_cstring(visitor_data);
                let ds = take_cstring(data_sync_id);
                let _ = take_cstring(error);
                MacGoogleLoginPoll::Success {
                    cookie: cookie_str,
                    visitor_data: vd,
                    data_sync_id: ds,
                }
            }
            2 => {
                let _ = (
                    take_cstring(cookie),
                    take_cstring(visitor_data),
                    take_cstring(data_sync_id),
                    take_cstring(error),
                );
                MacGoogleLoginPoll::Cancelled
            }
            3 => {
                let _ = (
                    take_cstring(cookie),
                    take_cstring(visitor_data),
                    take_cstring(data_sync_id),
                );
                MacGoogleLoginPoll::Error(
                    take_cstring(error).unwrap_or_else(|| "Google sign-in failed".into()),
                )
            }
            _ => {
                let _ = (
                    take_cstring(cookie),
                    take_cstring(visitor_data),
                    take_cstring(data_sync_id),
                    take_cstring(error),
                );
                MacGoogleLoginPoll::Pending
            }
        }
    }

    pub fn install_menu_bar() {
        // SAFETY: Thread-safe FFI dispatch onto AppKit main queue.
        unsafe { rl_macos_install_menu_bar() }
    }

    pub fn wait_menu_action() -> Option<MacMenuAction> {
        // SAFETY: Blocks on an `NSCondition` inside `macos_native.m` and returns an integer tag.
        let tag = unsafe { rl_macos_wait_menu_action() };
        MacMenuAction::from_tag(tag)
    }

    pub fn present_airplay_picker() -> bool {
        // SAFETY: Dispatches onto the main queue inside `macos_native.m` and presents `AVRoutePickerView`.
        unsafe { rl_macos_present_airplay_picker() }
    }

    pub fn current_airplay_route_name() -> Option<String> {
        let mut buf = [0_u8; 256];
        // SAFETY: Writes a NUL-terminated UTF-8 device name into `buf`.
        let ok =
            unsafe { rl_macos_current_airplay_route(buf.as_mut_ptr() as *mut c_char, buf.len()) };
        if !ok {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let name = String::from_utf8_lossy(&buf[..end]).trim().to_string();
        (!name.is_empty()).then_some(name)
    }
}

#[cfg(not(target_os = "macos"))]
mod native_ui {
    use super::{MacGoogleLoginPoll, MacMenuAction};

    pub fn launch_google_login() -> bool {
        false
    }
    pub fn cancel_google_login() {}
    pub fn clear_google_login_data() {}
    pub fn take_google_login_result() -> MacGoogleLoginPoll {
        MacGoogleLoginPoll::Pending
    }
    pub fn install_menu_bar() {}
    pub fn wait_menu_action() -> Option<MacMenuAction> {
        None
    }
    pub fn present_airplay_picker() -> bool {
        false
    }
    pub fn current_airplay_route_name() -> Option<String> {
        None
    }
}

pub use native_ui::{
    cancel_google_login, clear_google_login_data, current_airplay_route_name, install_menu_bar,
    launch_google_login, present_airplay_picker, take_google_login_result, wait_menu_action,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mac_menu_action_tags_round_trip() {
        assert_eq!(MacMenuAction::ALL.len(), 26);
        for action in MacMenuAction::ALL {
            assert_eq!(MacMenuAction::from_tag(action.tag()), Some(*action));
        }
        assert_eq!(MacMenuAction::from_tag(0), None);
        assert_eq!(MacMenuAction::from_tag(999), None);
    }

    #[test]
    fn coalesces_extrapolated_position_updates_within_1500ms() {
        let mut tracker = MacNowPlayingTracker::new();
        let meta = MediaMetadata {
            id: "track-1".to_string(),
            title: "Night".to_string(),
            artist: "Sun".to_string(),
            album: "Sky".to_string(),
            duration_ms: 210_000,
            artwork_url: None,
        };
        assert!(
            tracker
                .update(Some(&meta), true, 10_000, 210_000, 1_000)
                .is_some()
        );
        // After 500ms at position 10_500ms, macOS extrapolates automatically -> skip.
        assert!(
            tracker
                .update(Some(&meta), true, 10_500, 210_000, 1_500)
                .is_none()
        );
        // Seek jump of +5000ms exceeds 1500ms threshold -> emit update.
        let jumped = tracker
            .update(Some(&meta), true, 15_500, 210_000, 1_600)
            .unwrap();
        assert_eq!(jumped.app_name, crate::APP_DISPLAY_NAME);
        assert_eq!(jumped.bundle_id, crate::APP_USER_MODEL_ID);
        assert_eq!(jumped.position_ms, 15_500);
        assert_eq!(
            MacNowPlayingTracker::parse_remote_command("play_pause"),
            Some(MediaCommand::PlayPause)
        );
    }
}
