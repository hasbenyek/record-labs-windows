//! Cross-platform desktop OS integrations for Record Labs (ADR-010, ADR-011).

pub mod android_os;
pub mod env;
pub mod haptics;
pub mod ios_os;
pub mod linux_os;
pub mod login;
pub mod macos_os;
pub mod windows_os;
#[cfg(target_os = "windows")]
pub mod windows_video;

pub use windows_os::PipOverlayEvent;

/// Queries the OS for whether the primary (left) mouse button is physically pressed,
/// used to unstick captured UI drags if a mouse release event was lost outside the window.
pub fn is_primary_mouse_button_physically_down() -> Option<bool> {
    #[cfg(target_os = "windows")]
    {
        windows_os::is_primary_mouse_button_physically_down()
    }
    #[cfg(not(target_os = "windows"))]
    {
        None
    }
}

/// Releases free allocator pages/extents back to the OS kernel when safe.
pub fn trim_process_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> std::ffi::c_int;
        }
        // SAFETY: `malloc_trim(0)` is thread-safe in glibc and returns unused arenas to the kernel.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetProcessHeap() -> *mut std::ffi::c_void;
            fn GetProcessHeaps(
                number_of_heaps: u32,
                process_heaps: *mut *mut std::ffi::c_void,
            ) -> u32;
            fn HeapCompact(h_heap: *mut std::ffi::c_void, dw_flags: u32) -> usize;
        }
        // SAFETY: Compacts the default heap and any CRT/driver heaps owned by the current process.
        unsafe {
            let mut heaps = [std::ptr::null_mut::<std::ffi::c_void>(); 32];
            let count = GetProcessHeaps(heaps.len() as u32, heaps.as_mut_ptr());
            if count > 0 {
                let n = (count as usize).min(heaps.len());
                for &h in &heaps[..n] {
                    if !h.is_null() {
                        let _ = HeapCompact(h, 0);
                    }
                }
            } else {
                let heap = GetProcessHeap();
                if !heap.is_null() {
                    let _ = HeapCompact(heap, 0);
                }
            }
        }
    }
}

/// Rate-limited working-set trim called on major cold-memory release transitions
/// (leaving Video Mode / Animated Artwork, Home feed load completion, or every >=20s during audio).
pub fn trim_process_working_set() {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    static LAST_TRIM: Mutex<Option<Instant>> = Mutex::new(None);
    if let Ok(mut guard) = LAST_TRIM.lock() {
        if guard.is_some_and(|t| t.elapsed() < Duration::from_secs(15)) {
            return;
        }
        *guard = Some(Instant::now());
    }

    trim_process_memory();

    #[cfg(target_os = "windows")]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetCurrentProcess() -> *mut std::ffi::c_void;
            fn SetProcessWorkingSetSizeEx(
                h_process: *mut std::ffi::c_void,
                dw_minimum_working_set_size: usize,
                dw_maximum_working_set_size: usize,
                flags: u32,
            ) -> i32;
        }
        // SAFETY: Passing `(usize::MAX, usize::MAX)` (`(SIZE_T)-1`) is the documented Win32 API
        // (`EmptyWorkingSet` equivalent inside kernel32) to trim cold standby pages smoothly.
        unsafe {
            let proc_handle = GetCurrentProcess();
            let _ = SetProcessWorkingSetSizeEx(proc_handle, usize::MAX, usize::MAX, 0);
        }
    }
}

/// Returns the primary display vertical refresh rate (Hz), clamped to `30..=360` with `RL_REFRESH_HZ` override.
pub fn primary_display_refresh_hz() -> u32 {
    if let Ok(raw) = std::env::var("RL_REFRESH_HZ")
        && let Ok(hz) = raw.trim().parse::<u32>()
    {
        return hz.clamp(30, 360);
    }
    #[cfg(target_os = "windows")]
    {
        windows_os::primary_display_refresh_hz()
    }
    #[cfg(target_os = "android")]
    {
        android_os::display_refresh_hz()
    }
    #[cfg(target_os = "ios")]
    {
        ios_os::primary_display_refresh_hz()
    }
    #[cfg(not(any(target_os = "windows", target_os = "android", target_os = "ios")))]
    {
        60
    }
}

/// High-resolution per-thread sleeper so periodic UI frame ticks avoid coarse 15.625ms OS quantization.
#[cfg(target_os = "windows")]
pub struct PreciseSleeper(windows_os::PreciseSleeper);

#[cfg(not(target_os = "windows"))]
pub struct PreciseSleeper;

impl PreciseSleeper {
    pub fn new() -> Self {
        #[cfg(target_os = "windows")]
        {
            Self(windows_os::PreciseSleeper::new())
        }
        #[cfg(not(target_os = "windows"))]
        {
            Self
        }
    }

    pub fn sleep(&mut self, dur: std::time::Duration) {
        #[cfg(target_os = "windows")]
        {
            self.0.sleep(dur);
        }
        #[cfg(not(target_os = "windows"))]
        {
            std::thread::sleep(dur);
        }
    }
}

impl Default for PreciseSleeper {
    fn default() -> Self {
        Self::new()
    }
}

use rl_media::video::{
    VideoMemoryGuard, VideoSyncAction, compute_video_sync_action, generate_test_rgba_frame,
};
use serde::{Deserialize, Serialize};

pub const APP_USER_MODEL_ID: &str = "com.recordlabs.desktop";
pub const APP_DISPLAY_NAME: &str = "Record Labs";
pub const APP_DESKTOP_ENTRY: &str = "record-labs";
pub const APP_ICON_NAME: &str = "record-labs";

/// Shared application identity reported to OS media centers (Windows SMTC, Linux MPRIS2,
/// macOS NowPlaying, and future Android/iOS media sessions).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppMediaIdentity {
    pub app_id: String,
    pub display_name: String,
    pub desktop_entry: String,
    pub icon_name: String,
}

pub fn app_media_identity() -> AppMediaIdentity {
    AppMediaIdentity {
        app_id: APP_USER_MODEL_ID.to_string(),
        display_name: APP_DISPLAY_NAME.to_string(),
        desktop_entry: APP_DESKTOP_ENTRY.to_string(),
        icon_name: APP_ICON_NAME.to_string(),
    }
}

/// Returns `true` on Apple platforms (macOS & iOS) where native AirPlay 2 picker APIs exist.
pub fn supports_native_airplay() -> bool {
    cfg!(any(target_os = "macos", target_os = "ios"))
}

/// Opens the native system AirPlay route picker (`AVRoutePickerView`) on macOS or iOS.
pub fn present_airplay_picker() -> bool {
    #[cfg(target_os = "macos")]
    {
        macos_os::present_airplay_picker()
    }
    #[cfg(target_os = "ios")]
    {
        ios_os::present_airplay_picker()
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        false
    }
}

/// Returns the active AirPlay output device name on macOS or iOS, if currently routed via AirPlay.
pub fn current_airplay_route_name() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        macos_os::current_airplay_route_name()
    }
    #[cfg(target_os = "ios")]
    {
        ios_os::current_airplay_route_name()
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaCommand {
    PlayPause,
    Play,
    Pause,
    Next,
    Previous,
    Stop,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaMetadata {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: i64,
    pub artwork_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlatformSelfTestReport {
    pub ok: bool,
    pub capabilities: env::PlatformCapabilities,
    pub discovered_browsers: Vec<login::DetectedBrowser>,
    pub winrt_rfcomm_service_id: Option<String>,
    pub smtc_status: Option<String>,
    pub mpris_bus_name: String,
    pub mac_light_visuals: bool,
    pub video_guard_bytes: usize,
    pub video_sync_ok: bool,
}

/// Exercises platform capability discovery, OS media control models, browser login discovery,
/// WinRT RFCOMM/SMTC/keep-awake probes on Windows, and the `rl-media::video` frame memory guard.
pub fn run_platform_self_test() -> PlatformSelfTestReport {
    let capabilities = env::detect_current_platform();
    let discovered_browsers = login::discover_browsers();

    let meta = MediaMetadata {
        id: "self-test-track".to_string(),
        title: "Record Labs Self Test".to_string(),
        artist: "Record Labs".to_string(),
        album: "Diagnostics".to_string(),
        duration_ms: 180_000,
        artwork_url: None,
    };

    let mut mpris = linux_os::MprisStateTracker::new();
    let mpris_snap = mpris.update(Some(&meta), true, 180_000);
    let mut mac_np = macos_os::MacNowPlayingTracker::new();
    let mac_snap = mac_np.update(Some(&meta), true, 0, 180_000, 1_000);

    let mut video_guard = VideoMemoryGuard::default_guarded();
    let frame = generate_test_rgba_frame(64, 64, 0);
    let _ = video_guard.push(frame);
    let video_sync_ok = compute_video_sync_action(5_000, 5_300, 30_000, true)
        == VideoSyncAction::HoldFrame
        && compute_video_sync_action(10_000, 8_000, 30_000, true)
            == VideoSyncAction::SeekToFragmentMs(10_000);

    #[cfg(target_os = "windows")]
    let (winrt_rfcomm_service_id, smtc_status) = {
        let keep_awake = windows_os::WindowsKeepAwake::new();
        keep_awake.set_playing(true);
        keep_awake.set_playing(false);
        let rfcomm = windows_os::probe_winrt_rfcomm_service_id().ok();
        let (tx, _rx) = std::sync::mpsc::channel();
        let smtc = match windows_os::WindowsSmtcBridge::start(tx) {
            Ok(bridge) => {
                let state = windows_os::WindowsSmtcState::from_playback(Some(&meta), true);
                match bridge.publish(&state) {
                    Ok(()) => Some("published".to_string()),
                    Err(e) => Some(format!("publish-err: {e}")),
                }
            }
            Err(e) => Some(format!("unavailable: {e}")),
        };
        (rfcomm, smtc)
    };

    #[cfg(not(target_os = "windows"))]
    let (winrt_rfcomm_service_id, smtc_status) = (None, None);

    let ok = mpris_snap.is_some()
        && mac_snap.is_some()
        && video_sync_ok
        && video_guard.total_bytes() == 64 * 64 * 4;

    PlatformSelfTestReport {
        ok,
        capabilities,
        discovered_browsers,
        winrt_rfcomm_service_id,
        smtc_status,
        mpris_bus_name: linux_os::MPRIS_BUS_NAME.to_string(),
        mac_light_visuals: macos_os::MacDesktopConfig::for_host(false, 4).light_visuals,
        video_guard_bytes: video_guard.total_bytes(),
        video_sync_ok,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_self_test_succeeds() {
        let report = run_platform_self_test();
        assert!(report.ok);
        assert!(report.video_sync_ok);
        assert_eq!(report.mpris_bus_name, "org.mpris.MediaPlayer2.recordlabs");
    }
}
