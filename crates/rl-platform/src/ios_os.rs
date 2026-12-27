//! iOS UIKit screen metrics, safe area insets, keyboard inset, ProMotion refresh rate,
//! device name, landscape fullscreen rotation, native WKWebView Google sign-in,
//! ASWebAuthenticationSession Discord OAuth2, MPNowPlayingInfoCenter media controls,
//! and AVFoundation hardware video decoder bridges.

use serde::{Deserialize, Serialize};

use crate::{MediaCommand, MediaMetadata};

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IosSafeInsets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
    pub ime_bottom: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IosGoogleLoginPoll {
    Pending,
    Success {
        cookie: String,
        visitor_data: Option<String>,
        data_sync_id: Option<String>,
    },
    Cancelled,
    Error(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IosDiscordOAuthCallback {
    pub code: String,
    pub state: String,
    pub error: String,
    pub error_description: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IosMediaEvent {
    Command(MediaCommand),
    SeekTo(i64),
    PlayCarMediaId(String),
    SkipToQueueIndex(usize),
    CarConnected(bool),
}

#[cfg(target_os = "ios")]
unsafe extern "C" {
    fn rl_ios_get_screen_metrics(out_w: *mut f32, out_h: *mut f32, out_scale: *mut f32);
    fn rl_ios_get_safe_insets(
        out_top: *mut f32,
        out_right: *mut f32,
        out_bottom: *mut f32,
        out_left: *mut f32,
    );
    fn rl_ios_get_ime_bottom() -> f32;
    fn rl_ios_max_refresh_hz() -> u32;
    fn rl_ios_device_name(out_buf: *mut std::ffi::c_char, out_cap: usize);
    fn rl_ios_set_landscape_fullscreen(enabled: bool);

    fn rl_ios_launch_google_login() -> bool;
    fn rl_ios_cancel_google_login();
    fn rl_ios_take_google_login_result(
        out_cookie: *mut *mut std::ffi::c_char,
        out_visitor_data: *mut *mut std::ffi::c_char,
        out_data_sync_id: *mut *mut std::ffi::c_char,
        out_error: *mut *mut std::ffi::c_char,
    ) -> std::ffi::c_int;
    fn rl_ios_free_cstring(ptr: *mut std::ffi::c_char);

    fn rl_ios_launch_discord_oauth(authorize_url: *const std::ffi::c_char) -> bool;
    fn rl_ios_cancel_discord_oauth();
    fn rl_ios_take_discord_oauth_callback(
        out_code: *mut *mut std::ffi::c_char,
        out_state: *mut *mut std::ffi::c_char,
        out_error: *mut *mut std::ffi::c_char,
        out_error_desc: *mut *mut std::ffi::c_char,
    ) -> bool;

    fn rl_ios_media_init();
    fn rl_ios_media_publish(
        track_id: *const std::ffi::c_char,
        title: *const std::ffi::c_char,
        artist: *const std::ffi::c_char,
        album: *const std::ffi::c_char,
        duration_ms: i64,
        position_ms: i64,
        is_playing: bool,
        playback_rate: f32,
        artwork_ptr: *const u8,
        artwork_len: usize,
    );
    fn rl_ios_media_poll_event(out_kind: *mut std::ffi::c_int, out_pos_ms: *mut i64) -> bool;
    fn rl_ios_present_airplay_picker() -> bool;
    fn rl_ios_current_airplay_route(out_buf: *mut std::ffi::c_char, out_cap: usize) -> bool;
    fn rl_ios_car_sync(
        catalog_json: *const std::ffi::c_char,
        enabled: bool,
        show_downloads: bool,
        show_playlists: bool,
        show_queue: bool,
        show_artwork: bool,
    );
    fn rl_ios_car_poll_event(
        out_kind: *mut std::ffi::c_int,
        out_buf: *mut std::ffi::c_char,
        out_cap: usize,
        out_index: *mut std::ffi::c_int,
    ) -> bool;

    fn rl_ios_video_start(
        url: *const std::ffi::c_char,
        user_agent: *const std::ffi::c_char,
        max_w: u32,
        max_h: u32,
        base_ms: i64,
        start_ms: i64,
        seek_keyframe: bool,
        target_fps: u32,
        loop_playback: bool,
    ) -> i64;
    fn rl_ios_video_poll_frame(
        handle: i64,
        out_w: *mut u32,
        out_h: *mut u32,
        out_pts_ms: *mut i64,
        out_rgba: *mut *mut u8,
        out_len: *mut usize,
    ) -> bool;
    fn rl_ios_video_free_buffer(ptr: *mut u8);
    fn rl_ios_video_set_paused(handle: i64, paused: bool);
    fn rl_ios_video_is_eof(handle: i64) -> bool;
    fn rl_ios_video_stop(handle: i64);
}

#[cfg(target_os = "ios")]
fn take_owned_cstring(ptr: *mut std::ffi::c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: `ptr` was allocated by `strdup` in Obj-C and is freed immediately below.
    let s = unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned();
    unsafe {
        rl_ios_free_cstring(ptr);
    }
    if s.is_empty() { None } else { Some(s) }
}

/// Returns the initial logical window size in iOS points (`width`, `height`).
pub fn initial_window_size_pt() -> Option<(f32, f32)> {
    #[cfg(target_os = "ios")]
    {
        let mut w = 0.0_f32;
        let mut h = 0.0_f32;
        let mut scale = 1.0_f32;
        // SAFETY: Output pointers refer to initialized local `f32` values for the duration of the call.
        unsafe {
            rl_ios_get_screen_metrics(&mut w, &mut h, &mut scale);
        }
        if w.is_finite() && h.is_finite() && w >= 100.0 && h >= 100.0 {
            Some((w, h))
        } else {
            None
        }
    }
    #[cfg(not(target_os = "ios"))]
    {
        None
    }
}

/// Returns current iOS safe area insets (Dynamic Island / Notch / Home Indicator / landscape rails)
/// plus the active software keyboard overlap (`ime_bottom`) in logical points.
pub fn safe_insets() -> IosSafeInsets {
    #[cfg(target_os = "ios")]
    {
        let mut top = 0.0_f32;
        let mut right = 0.0_f32;
        let mut bottom = 0.0_f32;
        let mut left = 0.0_f32;
        // SAFETY: Output pointers refer to initialized local `f32` values for the duration of the call.
        let ime_bottom = unsafe {
            rl_ios_get_safe_insets(&mut top, &mut right, &mut bottom, &mut left);
            rl_ios_get_ime_bottom()
        };
        IosSafeInsets {
            top: top.max(0.0),
            right: right.max(0.0),
            bottom: bottom.max(0.0),
            left: left.max(0.0),
            ime_bottom: ime_bottom.max(0.0),
        }
    }
    #[cfg(not(target_os = "ios"))]
    {
        IosSafeInsets::default()
    }
}

/// Returns the iOS display's maximum refresh rate (60 Hz standard, 120 Hz on ProMotion iPhones).
pub fn primary_display_refresh_hz() -> u32 {
    #[cfg(target_os = "ios")]
    {
        // SAFETY: `rl_ios_max_refresh_hz` takes no pointers and returns a plain `u32`.
        let hz = unsafe { rl_ios_max_refresh_hz() };
        hz.clamp(60, 120)
    }
    #[cfg(not(target_os = "ios"))]
    {
        60
    }
}

/// Returns the user-facing iOS device name (e.g. `"iPhone"` or `"Benyek's iPhone"`).
pub fn device_name() -> Option<String> {
    #[cfg(target_os = "ios")]
    {
        let mut buf = [0u8; 256];
        // SAFETY: `buf` is valid writable storage of `buf.len()` bytes and NUL-terminated by Obj-C.
        unsafe {
            rl_ios_device_name(buf.as_mut_ptr() as *mut std::ffi::c_char, buf.len());
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let s = String::from_utf8_lossy(&buf[..end]).trim().to_string();
        (!s.is_empty()).then_some(s)
    }
    #[cfg(not(target_os = "ios"))]
    {
        None
    }
}

/// Rotates iOS between landscape-right (fullscreen video) and portrait.
pub fn set_landscape_fullscreen(enabled: bool) {
    #[cfg(target_os = "ios")]
    {
        // SAFETY: Dispatches UIKit orientation update cleanly to the main queue.
        unsafe {
            rl_ios_set_landscape_fullscreen(enabled);
        }
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = enabled;
    }
}

/// Launches the native iOS in-app `WKWebView` Google sign-in sheet.
pub fn launch_google_login() -> bool {
    #[cfg(target_os = "ios")]
    {
        // SAFETY: `rl_ios_launch_google_login` dispatches UI presentation to the main queue.
        unsafe { rl_ios_launch_google_login() }
    }
    #[cfg(not(target_os = "ios"))]
    {
        false
    }
}

/// Dismisses any active iOS Google sign-in sheet and marks the attempt cancelled.
pub fn cancel_google_login() {
    #[cfg(target_os = "ios")]
    {
        // SAFETY: `rl_ios_cancel_google_login` safely dispatches dismissal to the main queue.
        unsafe { rl_ios_cancel_google_login() };
    }
}

/// Polls and consumes the latest native iOS Google sign-in result, if ready.
pub fn take_google_login_result() -> IosGoogleLoginPoll {
    #[cfg(target_os = "ios")]
    {
        let mut cookie_ptr: *mut std::ffi::c_char = std::ptr::null_mut();
        let mut vd_ptr: *mut std::ffi::c_char = std::ptr::null_mut();
        let mut ds_ptr: *mut std::ffi::c_char = std::ptr::null_mut();
        let mut err_ptr: *mut std::ffi::c_char = std::ptr::null_mut();
        // SAFETY: Output pointers refer to initialized local variables for the duration of the call.
        let status = unsafe {
            rl_ios_take_google_login_result(&mut cookie_ptr, &mut vd_ptr, &mut ds_ptr, &mut err_ptr)
        };
        let cookie = take_owned_cstring(cookie_ptr).unwrap_or_default();
        let visitor_data = take_owned_cstring(vd_ptr);
        let data_sync_id = take_owned_cstring(ds_ptr);
        let err = take_owned_cstring(err_ptr);
        match status {
            1 => IosGoogleLoginPoll::Success {
                cookie,
                visitor_data,
                data_sync_id,
            },
            2 => IosGoogleLoginPoll::Cancelled,
            3 => IosGoogleLoginPoll::Error(err.unwrap_or_else(|| "Google sign-in failed".into())),
            _ => IosGoogleLoginPoll::Pending,
        }
    }
    #[cfg(not(target_os = "ios"))]
    {
        IosGoogleLoginPoll::Error("Google login WebView is only available on iOS".into())
    }
}

/// Starts native `ASWebAuthenticationSession` Discord OAuth2 sign-in on iOS.
pub fn launch_discord_oauth(authorize_url: &str) -> bool {
    #[cfg(target_os = "ios")]
    {
        let Ok(c_url) = std::ffi::CString::new(authorize_url) else {
            return false;
        };
        // SAFETY: `c_url` remains valid for the duration of the call.
        unsafe { rl_ios_launch_discord_oauth(c_url.as_ptr()) }
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = authorize_url;
        false
    }
}

/// Cancels any active iOS Discord OAuth2 authentication session.
pub fn cancel_discord_oauth() {
    #[cfg(target_os = "ios")]
    {
        // SAFETY: Safely dispatches cancel to the main queue.
        unsafe { rl_ios_cancel_discord_oauth() };
    }
}

/// Consumes any pending iOS Discord OAuth2 callback result.
pub fn take_discord_oauth_callback() -> Option<IosDiscordOAuthCallback> {
    #[cfg(target_os = "ios")]
    {
        let mut code_ptr: *mut std::ffi::c_char = std::ptr::null_mut();
        let mut state_ptr: *mut std::ffi::c_char = std::ptr::null_mut();
        let mut err_ptr: *mut std::ffi::c_char = std::ptr::null_mut();
        let mut desc_ptr: *mut std::ffi::c_char = std::ptr::null_mut();
        // SAFETY: Output pointers refer to valid local variables; allocated strings are freed by `take_owned_cstring`.
        let has = unsafe {
            rl_ios_take_discord_oauth_callback(
                &mut code_ptr,
                &mut state_ptr,
                &mut err_ptr,
                &mut desc_ptr,
            )
        };
        if !has {
            return None;
        }
        Some(IosDiscordOAuthCallback {
            code: take_owned_cstring(code_ptr).unwrap_or_default(),
            state: take_owned_cstring(state_ptr).unwrap_or_default(),
            error: take_owned_cstring(err_ptr).unwrap_or_default(),
            error_description: take_owned_cstring(desc_ptr).unwrap_or_default(),
        })
    }
    #[cfg(not(target_os = "ios"))]
    {
        None
    }
}

/// Initializes `MPRemoteCommandCenter` & audio interruption observers (idempotent).
pub fn init_media_controls() {
    #[cfg(target_os = "ios")]
    {
        // SAFETY: Idempotent `dispatch_once` setup dispatching UIKit/MediaPlayer registration to main queue.
        unsafe { rl_ios_media_init() };
    }
}

/// Drains queued iOS Control Center / Lock Screen / AirPods / interruption events.
pub fn drain_media_events() -> Vec<IosMediaEvent> {
    #[cfg(target_os = "ios")]
    {
        let mut out = Vec::new();
        let mut kind: std::ffi::c_int = 0;
        let mut pos_ms: i64 = 0;
        // SAFETY: Output pointers are valid local variables for each call.
        while unsafe { rl_ios_media_poll_event(&mut kind, &mut pos_ms) } {
            let ev = match kind {
                1 => IosMediaEvent::Command(MediaCommand::PlayPause),
                2 => IosMediaEvent::Command(MediaCommand::Play),
                3 => IosMediaEvent::Command(MediaCommand::Pause),
                4 => IosMediaEvent::Command(MediaCommand::Next),
                5 => IosMediaEvent::Command(MediaCommand::Previous),
                6 => IosMediaEvent::Command(MediaCommand::Stop),
                7 => IosMediaEvent::SeekTo(pos_ms.max(0)),
                _ => continue,
            };
            out.push(ev);
        }
        let mut car_kind: std::ffi::c_int = 0;
        let mut car_idx: std::ffi::c_int = 0;
        let mut car_buf = [0_u8; 512];
        while unsafe {
            rl_ios_car_poll_event(
                &mut car_kind,
                car_buf.as_mut_ptr() as *mut std::ffi::c_char,
                car_buf.len(),
                &mut car_idx,
            )
        } {
            let end = car_buf
                .iter()
                .position(|&b| b == 0)
                .unwrap_or(car_buf.len());
            let s = String::from_utf8_lossy(&car_buf[..end]).into_owned();
            let ev = match car_kind {
                1 if !s.is_empty() => IosMediaEvent::PlayCarMediaId(s),
                2 if car_idx >= 0 => IosMediaEvent::SkipToQueueIndex(car_idx as usize),
                3 => IosMediaEvent::CarConnected(true),
                4 => IosMediaEvent::CarConnected(false),
                _ => continue,
            };
            out.push(ev);
        }
        out
    }
    #[cfg(not(target_os = "ios"))]
    {
        Vec::new()
    }
}

/// Updates iOS Lock Screen, Control Center, and Dynamic Island Now Playing metadata & state.
pub fn publish_now_playing(
    meta: Option<&MediaMetadata>,
    is_playing: bool,
    position_ms: i64,
    playback_rate: f32,
    artwork_bytes: Option<&[u8]>,
) {
    #[cfg(target_os = "ios")]
    {
        let Some(m) = meta else {
            // SAFETY: Passing NULL title clears `MPNowPlayingInfoCenter`.
            unsafe {
                rl_ios_media_publish(
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    0,
                    false,
                    1.0,
                    std::ptr::null(),
                    0,
                );
            }
            return;
        };
        let c_id = std::ffi::CString::new(m.id.as_str()).unwrap_or_default();
        let c_title = std::ffi::CString::new(m.title.as_str()).unwrap_or_default();
        let c_artist = std::ffi::CString::new(m.artist.as_str()).unwrap_or_default();
        let c_album = std::ffi::CString::new(m.album.as_str()).unwrap_or_default();
        let (art_ptr, art_len) = artwork_bytes
            .filter(|b| !b.is_empty())
            .map_or((std::ptr::null(), 0), |b| (b.as_ptr(), b.len()));
        // SAFETY: All CStrings and optional artwork slice live for the duration of the call; Obj-C copies them.
        unsafe {
            rl_ios_media_publish(
                c_id.as_ptr(),
                c_title.as_ptr(),
                c_artist.as_ptr(),
                c_album.as_ptr(),
                m.duration_ms.max(0),
                position_ms.max(0),
                is_playing,
                playback_rate,
                art_ptr,
                art_len,
            );
        }
    }
    #[cfg(not(target_os = "ios"))]
    {
        let _ = (meta, is_playing, position_ms, playback_rate, artwork_bytes);
    }
}

/// Handle to a muted hardware-accelerated iOS `AVFoundation` video decoder.
pub struct IosAvFoundationDecoder {
    handle: i64,
}

impl IosAvFoundationDecoder {
    #[allow(clippy::too_many_arguments)]
    pub fn start_with_options(
        url: &str,
        user_agent: Option<&str>,
        max_w: u32,
        max_h: u32,
        base_ms: i64,
        start_ms: i64,
        seek_keyframe: bool,
        target_fps: u32,
        loop_playback: bool,
    ) -> Result<Self, String> {
        #[cfg(target_os = "ios")]
        {
            let c_url = std::ffi::CString::new(url)
                .map_err(|_| "Video URL contains unexpected NUL byte".to_string())?;
            let c_ua = user_agent.and_then(|ua| std::ffi::CString::new(ua).ok());
            let ua_ptr = c_ua.as_ref().map_or(std::ptr::null(), |s| s.as_ptr());
            // SAFETY: `c_url` and optional `c_ua` remain alive for the duration of the call.
            let handle = unsafe {
                rl_ios_video_start(
                    c_url.as_ptr(),
                    ua_ptr,
                    max_w,
                    max_h,
                    base_ms,
                    start_ms,
                    seek_keyframe,
                    target_fps,
                    loop_playback,
                )
            };
            if handle > 0 {
                Ok(Self { handle })
            } else {
                Err("Failed to initialize AVFoundation video decoder".into())
            }
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = (
                url,
                user_agent,
                max_w,
                max_h,
                base_ms,
                start_ms,
                seek_keyframe,
                target_fps,
                loop_playback,
            );
            Err("AVFoundation video decoder is only available on iOS".into())
        }
    }

    pub fn poll_frame(&self) -> Option<(u32, u32, i64, Vec<u8>)> {
        #[cfg(target_os = "ios")]
        {
            let mut w = 0_u32;
            let mut h = 0_u32;
            let mut pts_ms = 0_i64;
            let mut rgba_ptr: *mut u8 = std::ptr::null_mut();
            let mut len = 0_usize;
            // SAFETY: All output pointers are valid local variables; buffer is freed via
            // `rl_ios_video_free_buffer` after copying into a `Vec<u8>`.
            let ok = unsafe {
                rl_ios_video_poll_frame(
                    self.handle,
                    &mut w,
                    &mut h,
                    &mut pts_ms,
                    &mut rgba_ptr,
                    &mut len,
                )
            };
            if !ok || rgba_ptr.is_null() || len == 0 {
                if !rgba_ptr.is_null() {
                    unsafe {
                        rl_ios_video_free_buffer(rgba_ptr);
                    }
                }
                return None;
            }
            let buf = unsafe { std::slice::from_raw_parts(rgba_ptr, len).to_vec() };
            unsafe {
                rl_ios_video_free_buffer(rgba_ptr);
            }
            Some((w, h, pts_ms, buf))
        }
        #[cfg(not(target_os = "ios"))]
        {
            None
        }
    }

    pub fn set_paused(&self, paused: bool) {
        #[cfg(target_os = "ios")]
        {
            // SAFETY: `self.handle` is managed by the Obj-C handle table and guarded by `NSLock`.
            unsafe {
                rl_ios_video_set_paused(self.handle, paused);
            }
        }
        #[cfg(not(target_os = "ios"))]
        {
            let _ = paused;
        }
    }

    pub fn is_eof(&self) -> bool {
        #[cfg(target_os = "ios")]
        {
            // SAFETY: `self.handle` is managed by the Obj-C handle table and guarded by `NSLock`.
            unsafe { rl_ios_video_is_eof(self.handle) }
        }
        #[cfg(not(target_os = "ios"))]
        {
            true
        }
    }
}

impl Drop for IosAvFoundationDecoder {
    fn drop(&mut self) {
        #[cfg(target_os = "ios")]
        {
            if self.handle > 0 {
                // SAFETY: Releases the decoder entry once on drop.
                unsafe {
                    rl_ios_video_stop(self.handle);
                }
                self.handle = 0;
            }
        }
    }
}

pub fn present_airplay_picker() -> bool {
    #[cfg(target_os = "ios")]
    {
        // SAFETY: Dispatches onto the main queue inside `ios_media.m` and presents `AVRoutePickerView`.
        unsafe { rl_ios_present_airplay_picker() }
    }
    #[cfg(not(target_os = "ios"))]
    {
        false
    }
}

pub fn current_airplay_route_name() -> Option<String> {
    #[cfg(target_os = "ios")]
    {
        let mut buf = [0_u8; 256];
        // SAFETY: Writes a NUL-terminated UTF-8 route name into `buf`.
        let ok = unsafe {
            rl_ios_current_airplay_route(buf.as_mut_ptr() as *mut std::ffi::c_char, buf.len())
        };
        if !ok {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let name = String::from_utf8_lossy(&buf[..end]).trim().to_string();
        (!name.is_empty()).then_some(name)
    }
    #[cfg(not(target_os = "ios"))]
    {
        None
    }
}

pub fn sync_car_state(
    catalog_json: &str,
    enabled: bool,
    show_downloads: bool,
    show_playlists: bool,
    show_queue: bool,
    show_artwork: bool,
) {
    #[cfg(target_os = "ios")]
    {
        let c_json = std::ffi::CString::new(catalog_json).unwrap_or_default();
        // SAFETY: `c_json` is NUL-terminated and live for the duration of the call.
        unsafe {
            rl_ios_car_sync(
                c_json.as_ptr(),
                enabled,
                show_downloads,
                show_playlists,
                show_queue,
                show_artwork,
            );
        }
    }
    #[cfg(not(target_os = "ios"))]
    let _ = (
        catalog_json,
        enabled,
        show_downloads,
        show_playlists,
        show_queue,
        show_artwork,
    );
}
