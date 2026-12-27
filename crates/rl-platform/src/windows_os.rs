//! Windows OS integrations replacing `RecordLabs.NativePlayer.exe` and JNA shims:
//! Direct WinRT SMTC (`SystemMediaTransportControls`), `WH_KEYBOARD_LL` media keys hook,
//! WinRT Bluetooth RFCOMM (`8d865bce-0b1f-4ee0-a85d-81d53b6f70a2`), DWM dark titlebar,
//! and `SetThreadExecutionState` keep-awake worker.

#[cfg(target_os = "windows")]
use std::sync::mpsc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::{MediaCommand, MediaMetadata};

pub const RFCOMM_SERVICE_UUID_STR: &str = "8d865bce-0b1f-4ee0-a85d-81d53b6f70a2";

/// Events emitted by the native layered Floating Lyrics overlay window.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PipOverlayEvent {
    HoverChanged(bool),
    BackdropLightChanged(bool),
    Moved { x: f32, y: f32 },
    Resized { width: f32, height: f32 },
    WheelScrolled(f32),
    PointerDown { x: f32, y: f32 },
    PointerMove { x: f32, y: f32 },
    PointerUp { x: f32, y: f32 },
    Closed,
}

/// Evaluates whether PiP lyrics should switch to dark ink on bright backgrounds,
/// using a `[0.50, 0.62]` hysteresis band to prevent flickering while scrolling pages.
pub fn next_backdrop_light_mode(current_light: bool, avg_luma: f32) -> bool {
    if !current_light && avg_luma > 0.62 {
        true
    } else if current_light && avg_luma < 0.50 {
        false
    } else {
        current_light
    }
}
pub const RFCOMM_SERVICE_UUID_U128: u128 = 0x8d865bce_0b1f_4ee0_a85d_81d53b6f70a2;
pub const DWMWA_USE_IMMUTABLE_DARK_MODE: u32 = 20;
pub const DEFAULT_MEDIA_KEY_DEBOUNCE_MS: u64 = 180;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SmtcPlaybackStatus {
    Closed,
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowsSmtcState {
    pub status: SmtcPlaybackStatus,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub artwork_url: Option<String>,
}

impl WindowsSmtcState {
    pub fn from_playback(track: Option<&MediaMetadata>, is_playing: bool) -> Self {
        match track {
            None => Self {
                status: SmtcPlaybackStatus::Closed,
                title: String::new(),
                artist: String::new(),
                album: String::new(),
                artwork_url: None,
            },
            Some(meta) => Self {
                status: if is_playing {
                    SmtcPlaybackStatus::Playing
                } else {
                    SmtcPlaybackStatus::Paused
                },
                title: meta.title.clone(),
                artist: meta.artist.clone(),
                album: meta.album.clone(),
                artwork_url: meta
                    .artwork_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BluetoothRfcommConfig {
    pub service_uuid: String,
    pub allow_null_authentication: bool,
    pub scan_interval_ms: u64,
}

impl Default for BluetoothRfcommConfig {
    fn default() -> Self {
        Self {
            service_uuid: RFCOMM_SERVICE_UUID_STR.to_string(),
            allow_null_authentication: true,
            scan_interval_ms: 5_000,
        }
    }
}

/// 180 ms debouncer matching `RecordLabs.NativePlayer` `EmitExternalCommand` for `VK_MEDIA_*` / SMTC.
#[derive(Debug)]
pub struct MediaKeyDebouncer {
    window: Duration,
    last_command: Option<MediaCommand>,
    last_at: Option<Instant>,
}

impl MediaKeyDebouncer {
    pub fn new(window_ms: u64) -> Self {
        Self {
            window: Duration::from_millis(window_ms),
            last_command: None,
            last_at: None,
        }
    }

    pub fn accept(&mut self, command: MediaCommand, now: Instant) -> bool {
        if let (Some(prev), Some(prev_at)) = (self.last_command, self.last_at)
            && prev == command
            && now.saturating_duration_since(prev_at) < self.window
        {
            return false;
        }
        self.last_command = Some(command);
        self.last_at = Some(now);
        true
    }
}

pub fn map_virtual_media_key(vk_code: u32) -> Option<MediaCommand> {
    match vk_code {
        176 => Some(MediaCommand::Next),      // VK_MEDIA_NEXT_TRACK
        177 => Some(MediaCommand::Previous),  // VK_MEDIA_PREV_TRACK
        178 => Some(MediaCommand::Stop),      // VK_MEDIA_STOP
        179 => Some(MediaCommand::PlayPause), // VK_MEDIA_PLAY_PAUSE
        _ => None,
    }
}

pub const THUMB_BTN_PREV: u32 = 1001;
pub const THUMB_BTN_PLAY_PAUSE: u32 = 1002;
pub const THUMB_BTN_NEXT: u32 = 1003;
pub const THUMB_NOTIFY_CLICKED: u32 = 0x1800; // Win32 THBN_CLICKED

pub fn map_taskbar_thumb_command(notify_code: u32, button_id: u32) -> Option<MediaCommand> {
    if notify_code != THUMB_NOTIFY_CLICKED {
        return None;
    }
    match button_id {
        THUMB_BTN_PREV => Some(MediaCommand::Previous),
        THUMB_BTN_PLAY_PAUSE => Some(MediaCommand::PlayPause),
        THUMB_BTN_NEXT => Some(MediaCommand::Next),
        _ => None,
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU32, Ordering};
    use std::sync::{Arc, Condvar, Mutex, OnceLock};
    use std::thread::{self, JoinHandle};

    use windows::Devices::Bluetooth::Rfcomm::RfcommServiceId;
    use windows::Foundation::{TypedEventHandler, Uri};
    use windows::Media::Playback::MediaPlayer;
    use windows::Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls,
        SystemMediaTransportControlsButton, SystemMediaTransportControlsButtonPressedEventArgs,
    };
    use windows::Storage::Streams::RandomAccessStreamReference;
    use windows::Win32::Foundation::{
        COLORREF, CloseHandle, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, PROPERTYKEY, RECT,
        SIZE, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{DWMWINDOWATTRIBUTE, DwmSetWindowAttribute};
    use windows::Win32::Graphics::Gdi::{
        AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
        COLORONCOLOR, CreateBitmap, CreateCompatibleDC, CreateDIBSection, DEVMODEW, DIB_RGB_COLORS,
        DeleteDC, DeleteObject, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetDC, GetDeviceCaps,
        GetMonitorInfoW, HBITMAP, HDC, HGDIOBJ, HMONITOR, LOGPIXELSX, MONITOR_DEFAULTTONEAREST,
        MONITORINFO, MonitorFromRect, ReleaseDC, SRCCOPY, SelectObject, SetStretchBltMode,
        StretchBlt,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        IPersistFile,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Power::{
        ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED, SetThreadExecutionState,
    };
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey,
        RegCreateKeyExW, RegSetValueExW,
    };
    use windows::Win32::System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, GetCurrentThreadId,
        INFINITE, SetWaitableTimer, TIMER_ALL_ACCESS, WaitForSingleObject,
    };
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, ReleaseCapture, SetCapture, TME_LEAVE, TME_NONCLIENT, TRACKMOUSEEVENT,
        TrackMouseEvent, VK_LBUTTON, VK_RBUTTON,
    };
    use windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyStore, SHGetPropertyStoreForWindow,
    };
    use windows::Win32::UI::Shell::{
        IShellLinkW, ITaskbarList3, SHCNE_ASSOCCHANGED, SHCNF_IDLIST, SHChangeNotify,
        SetCurrentProcessExplicitAppUserModelID, ShellLink, THB_FLAGS, THB_ICON, THB_TOOLTIP,
        THBF_DISABLED, THBF_ENABLED, THUMBBUTTON, TaskbarList,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, CallNextHookEx, CallWindowProcW, CreateIconIndirect, CreateWindowExW,
        DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GWLP_WNDPROC,
        GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, HHOOK,
        HICON, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP,
        HTTOPLEFT, HTTOPRIGHT, HWND_TOPMOST, ICONINFO, IDC_ARROW, KBDLLHOOKSTRUCT, KillTimer,
        LoadCursorW, MA_NOACTIVATE, MINMAXINFO, MSG, PostMessageW, PostQuitMessage,
        PostThreadMessageW, RegisterClassExW, RegisterWindowMessageW, SM_SWAPBUTTON,
        SPI_GETWORKAREA, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE, SetTimer, SetWindowLongPtrW,
        SetWindowPos, SetWindowsHookExW, ShowWindow, SystemParametersInfoW, TranslateMessage,
        ULW_ALPHA, UnhookWindowsHookEx, UpdateLayeredWindow, WH_KEYBOARD_LL, WM_APP, WM_CLOSE,
        WM_COMMAND, WM_DESTROY, WM_EXITSIZEMOVE, WM_GETMINMAXINFO, WM_KEYDOWN, WM_LBUTTONDOWN,
        WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY,
        WM_NCHITTEST, WM_NCMOUSELEAVE, WM_NCMOUSEMOVE, WM_QUIT, WM_SIZE, WM_SYSKEYDOWN, WM_TIMER,
        WNDCLASSEXW, WNDPROC, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_POPUP,
    };
    use windows::core::{GUID, HSTRING, Interface, PCWSTR, PWSTR};

    use super::*;

    /// Single-thread Windows display/system sleep preventer matching `PlaybackKeepAwake.kt`.
    pub struct WindowsKeepAwake {
        tx: Option<mpsc::Sender<bool>>,
        worker: Option<JoinHandle<()>>,
    }

    impl WindowsKeepAwake {
        pub fn new() -> Self {
            let (tx, rx) = mpsc::channel::<bool>();
            let worker = thread::spawn(move || {
                while let Ok(mut awake) = rx.recv() {
                    while let Ok(newer) = rx.try_recv() {
                        awake = newer;
                    }
                    let flags = if awake {
                        ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
                    } else {
                        ES_CONTINUOUS
                    };
                    // SAFETY: `SetThreadExecutionState` is thread-local Win32 call with value flags only.
                    let _ = unsafe { SetThreadExecutionState(flags) };
                }
                // SAFETY: Reset execution state cleanly when keep-awake worker exits.
                let _ = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
            });
            Self {
                tx: Some(tx),
                worker: Some(worker),
            }
        }

        pub fn set_playing(&self, playing: bool) {
            if let Some(tx) = self.tx.as_ref() {
                let _ = tx.send(playing);
            }
        }
    }

    impl Default for WindowsKeepAwake {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for WindowsKeepAwake {
        fn drop(&mut self) {
            if let Some(tx) = self.tx.take() {
                let _ = tx.send(false);
                drop(tx);
            }
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
        }
    }

    /// Applies Windows 11/10 dark titlebar styling (`DWMWA_USE_IMMUTABLE_DARK_MODE`) to `hwnd_raw`.
    pub fn apply_dark_titlebar(hwnd_raw: isize, dark: bool) -> Result<(), String> {
        if hwnd_raw == 0 {
            return Err("invalid null HWND".to_string());
        }
        let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
        let value: i32 = i32::from(dark);
        // SAFETY: `hwnd` comes from window handle integer and `value` is a stack Win32 `BOOL` (4-byte `i32`).
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWINDOWATTRIBUTE(DWMWA_USE_IMMUTABLE_DARK_MODE as i32),
                (&raw const value).cast(),
                u32::try_from(std::mem::size_of::<i32>()).unwrap_or(4),
            )
        }
        .map_err(|e| format!("DwmSetWindowAttribute failed: {e}"))
    }

    static HOOK_SENDER: Mutex<Option<(mpsc::Sender<MediaCommand>, MediaKeyDebouncer)>> =
        Mutex::new(None);

    unsafe extern "system" fn keyboard_hook_proc(
        code: i32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if code >= 0 {
            let msg = u32::try_from(wparam.0).unwrap_or(0);
            if (msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN) && lparam.0 != 0 {
                // SAFETY: Win32 guarantees `lparam` points to `KBDLLHOOKSTRUCT` when `code >= 0`.
                let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
                if let Some(cmd) = map_virtual_media_key(kb.vkCode)
                    && let Ok(mut guard) = HOOK_SENDER.try_lock()
                    && let Some((tx, debouncer)) = guard.as_mut()
                    && debouncer.accept(cmd, Instant::now())
                {
                    let _ = tx.send(cmd);
                }
            }
        }
        // SAFETY: Forwarding unhandled/inspected hook events preserves Windows keyboard chain.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    /// Global `WH_KEYBOARD_LL` listener capturing hardware media keys cleanly without `.NET`.
    pub struct WindowsMediaKeyHook {
        thread_id: Arc<AtomicU32>,
        stopped: Arc<AtomicBool>,
        worker: Option<JoinHandle<()>>,
    }

    impl WindowsMediaKeyHook {
        pub fn start(tx: mpsc::Sender<MediaCommand>) -> Result<Self, String> {
            if let Ok(mut guard) = HOOK_SENDER.lock() {
                *guard = Some((tx, MediaKeyDebouncer::new(DEFAULT_MEDIA_KEY_DEBOUNCE_MS)));
            }
            let thread_id = Arc::new(AtomicU32::new(0));
            let stopped = Arc::new(AtomicBool::new(false));
            let tid_c = Arc::clone(&thread_id);
            let stopped_c = Arc::clone(&stopped);
            let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

            let worker = thread::spawn(move || {
                // SAFETY: Win32 thread query and module handle lookup require no external invariants.
                let tid = unsafe { GetCurrentThreadId() };
                tid_c.store(tid, Ordering::Release);
                // SAFETY: Passing `None` queries the current executable `HMODULE`.
                let hmod = unsafe { GetModuleHandleW(None) }.ok().map(Into::into);
                // SAFETY: Installs process-wide low-level hook on this thread that immediately pumps `GetMessageW`.
                let hook_res =
                    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_hook_proc), hmod, 0) };
                let hook: HHOOK = match hook_res {
                    Ok(h) => {
                        let _ = ready_tx.send(Ok(()));
                        h
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!("SetWindowsHookExW failed: {e}")));
                        return;
                    }
                };

                let mut msg = MSG::default();
                // SAFETY: Standard Win32 message loop for low-level hook callbacks on this thread.
                while !stopped_c.load(Ordering::Acquire)
                    && unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool()
                {
                    // SAFETY: Dispatches retrieved `MSG` safely within the owning thread.
                    unsafe {
                        let _ = TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                }
                // SAFETY: `hook` was validly returned by `SetWindowsHookExW` above.
                let _ = unsafe { UnhookWindowsHookEx(hook) };
            });

            match ready_rx.recv() {
                Ok(Ok(())) => Ok(Self {
                    thread_id,
                    stopped,
                    worker: Some(worker),
                }),
                Ok(Err(e)) => Err(e),
                Err(_) => Err("keyboard hook thread aborted unexpectedly".to_string()),
            }
        }
    }

    impl Drop for WindowsMediaKeyHook {
        fn drop(&mut self) {
            self.stopped.store(true, Ordering::Release);
            let tid = self.thread_id.load(Ordering::Acquire);
            if tid != 0 {
                // SAFETY: Posting `WM_QUIT` wakes `GetMessageW` cleanly for thread shutdown.
                let _ = unsafe { PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0)) };
            }
            if let Ok(mut guard) = HOOK_SENDER.lock() {
                *guard = None;
            }
            if let Some(handle) = self.worker.take() {
                let _ = handle.join();
            }
        }
    }

    fn reg_set_hkcu_sz(subkey: &str, name: Option<&str>, value: &str) -> Result<(), String> {
        let mut hkey = HKEY::default();
        let subkey_h = HSTRING::from(subkey);
        // SAFETY: `subkey_h` is valid NUL-terminated UTF-16 and `hkey` receives the opened handle.
        let open_res = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                &subkey_h,
                None,
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            )
        };
        open_res
            .ok()
            .map_err(|e| format!("RegCreateKeyExW({subkey}) failed: {e}"))?;

        let name_h = name.map(HSTRING::from);
        let name_pcwstr = name_h
            .as_ref()
            .map_or(PCWSTR::null(), |s| PCWSTR(s.as_ptr()));
        let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is live UTF-16 with NUL terminator; byte length fits `u32` for registry strings.
        let set_res = unsafe {
            let bytes = std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2);
            RegSetValueExW(hkey, name_pcwstr, None, REG_SZ, Some(bytes))
        };
        // SAFETY: `hkey` was validly created/opened by `RegCreateKeyExW` above.
        let _ = unsafe { RegCloseKey(hkey) };
        set_res
            .ok()
            .map_err(|e| format!("RegSetValueExW({subkey}) failed: {e}"))
    }

    const PKEY_APP_USER_MODEL_ID: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 5,
    };
    const PKEY_APP_USER_MODEL_RELAUNCH_ICON: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 3,
    };
    const PKEY_APP_USER_MODEL_RELAUNCH_DISPLAY_NAME: PROPERTYKEY = PROPERTYKEY {
        fmtid: GUID::from_u128(0x9f4c2855_9f79_4b39_a8d0_e1d42de1d5f3),
        pid: 4,
    };

    fn set_prop_lpwstr(
        store: &IPropertyStore,
        key: &PROPERTYKEY,
        value: &str,
    ) -> Result<(), String> {
        let mut wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
        let pv = std::mem::ManuallyDrop::new(PROPVARIANT {
            Anonymous: PROPVARIANT_0 {
                Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                    vt: VT_LPWSTR,
                    wReserved1: 0,
                    wReserved2: 0,
                    wReserved3: 0,
                    Anonymous: PROPVARIANT_0_0_0 {
                        pwszVal: PWSTR(wide.as_mut_ptr()),
                    },
                }),
            },
        });
        // SAFETY: `wide` stays alive and NUL-terminated across `SetValue`; `ManuallyDrop` prevents
        // `PropVariantClear`/`CoTaskMemFree` from freeing Rust-owned heap memory.
        unsafe { store.SetValue(key, &*pv) }
            .map_err(|e| format!("IPropertyStore::SetValue failed: {e}"))
    }

    fn lnk_fingerprint(path: &std::path::Path) -> String {
        let Ok(meta) = std::fs::metadata(path) else {
            return String::new();
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs());
        format!("{}:{mtime}", meta.len())
    }

    /// Binds `PKEY_AppUserModel_ID`, relaunch display name, and relaunch icon directly onto the
    /// live main HWND so Windows 11 SMTC resolves "Record Labs" instead of "Unknown app" even if
    /// launched from a portable folder or mismatched shortcut.
    pub fn bind_windows_window_identity(hwnd_raw: isize, icon_dir: Option<&std::path::Path>) {
        if hwnd_raw == 0 {
            return;
        }
        let icon_target = icon_dir
            .map(|d| d.join("record-labs-icon.ico"))
            .filter(|p| p.is_file())
            .or_else(|| std::env::current_exe().ok());
        let icon_ref = icon_target.map(|p| format!("{},0", p.to_string_lossy()));
        let hwnd = HWND(hwnd_raw as *mut c_void);
        // SAFETY: Best-effort STA COM init and `SHGetPropertyStoreForWindow` on the live main HWND.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if let Ok(store) = SHGetPropertyStoreForWindow::<IPropertyStore>(hwnd) {
                let _ = set_prop_lpwstr(&store, &PKEY_APP_USER_MODEL_ID, crate::APP_USER_MODEL_ID);
                let _ = set_prop_lpwstr(
                    &store,
                    &PKEY_APP_USER_MODEL_RELAUNCH_DISPLAY_NAME,
                    crate::APP_DISPLAY_NAME,
                );
                if let Some(ref ic) = icon_ref {
                    let _ = set_prop_lpwstr(&store, &PKEY_APP_USER_MODEL_RELAUNCH_ICON, ic);
                }
                let _ = store.Commit();
            }
        }
    }

    fn write_icon_asset_if_needed(
        dir: Option<&std::path::Path>,
        bytes: Option<&[u8]>,
        file_name: &str,
    ) -> Option<std::path::PathBuf> {
        let (bytes, dir) = (bytes?, dir?);
        let _ = std::fs::create_dir_all(dir);
        let target = dir.join(file_name);
        let needs_write = std::fs::metadata(&target)
            .map(|m| m.len() != u64::try_from(bytes.len()).unwrap_or(0))
            .unwrap_or(true);
        if (!needs_write || std::fs::write(&target, bytes).is_ok()) && target.is_file() {
            Some(target)
        } else {
            None
        }
    }

    /// Creates/updates `%APPDATA%\Microsoft\Windows\Start Menu\Programs\Record Labs\Record Labs.lnk`
    /// with `PKEY_AppUserModel_ID = "com.recordlabs.desktop"` so Windows 11 Quick Settings SMTC
    /// resolves "Record Labs" and its icon even when running `record-labs.exe` from a terminal.
    /// Placed inside `Programs\Record Labs\` so it does not overwrite any separate top-level `.lnk`.
    pub(super) fn ensure_windows_start_menu_shortcut_in_dir(
        folder: &std::path::Path,
        exe_path: &std::path::Path,
        ico_path: Option<&std::path::Path>,
        stamp_dir: Option<&std::path::Path>,
    ) -> Result<(), String> {
        let lnk_path = folder.join(format!("{}.lnk", crate::APP_DISPLAY_NAME));
        let icon_location = ico_path.unwrap_or(exe_path);
        let stamp_base = format!(
            "{}|{}|{}",
            exe_path.display(),
            icon_location.display(),
            crate::APP_USER_MODEL_ID
        );
        let stamp_path = stamp_dir.map(|d| d.join("record-labs-shortcut.stamp"));
        if lnk_path.is_file()
            && let Some(ref sp) = stamp_path
            && let Ok(existing) = std::fs::read_to_string(sp)
        {
            let expected = format!("{stamp_base}|{}", lnk_fingerprint(&lnk_path));
            if existing == expected {
                return Ok(());
            }
        }

        std::fs::create_dir_all(folder)
            .map_err(|e| format!("create_dir_all({}) failed: {e}", folder.display()))?;

        // SAFETY: Best-effort STA COM initialization before creating `ShellLink` on this thread.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }

        // SAFETY: `ShellLink` is a standard in-proc COM class implementing `IShellLinkW`, `IPropertyStore`, and `IPersistFile`.
        let link: IShellLinkW = unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| format!("CoCreateInstance(ShellLink) failed: {e}"))?;

        let exe_hstr = HSTRING::from(exe_path.as_os_str());
        // SAFETY: `exe_hstr` is a valid NUL-terminated UTF-16 `HSTRING`.
        unsafe { link.SetPath(&exe_hstr) }
            .map_err(|e| format!("IShellLinkW::SetPath failed: {e}"))?;

        if let Some(work_dir) = exe_path.parent() {
            let work_hstr = HSTRING::from(work_dir.as_os_str());
            // SAFETY: `work_hstr` is a valid NUL-terminated UTF-16 string.
            let _ = unsafe { link.SetWorkingDirectory(&work_hstr) };
        }
        let desc_hstr = HSTRING::from(crate::APP_DISPLAY_NAME);
        // SAFETY: `desc_hstr` is a valid NUL-terminated UTF-16 string.
        let _ = unsafe { link.SetDescription(&desc_hstr) };
        let icon_hstr = HSTRING::from(icon_location.as_os_str());
        // SAFETY: `icon_hstr` is a valid NUL-terminated UTF-16 string.
        let _ = unsafe { link.SetIconLocation(&icon_hstr, 0) };

        let store: IPropertyStore = link
            .cast()
            .map_err(|e| format!("QueryInterface(IPropertyStore) failed: {e}"))?;
        set_prop_lpwstr(&store, &PKEY_APP_USER_MODEL_ID, crate::APP_USER_MODEL_ID)?;
        // SAFETY: `store` was validly queried from our `ShellLink` COM instance.
        unsafe {
            store
                .Commit()
                .map_err(|e| format!("IPropertyStore::Commit failed: {e}"))?;
        }

        let persist: IPersistFile = link
            .cast()
            .map_err(|e| format!("QueryInterface(IPersistFile) failed: {e}"))?;
        let lnk_hstr = HSTRING::from(lnk_path.as_os_str());
        // SAFETY: `lnk_hstr` is a valid NUL-terminated UTF-16 file path.
        unsafe { persist.Save(&lnk_hstr, true) }
            .map_err(|e| format!("IPersistFile::Save({}) failed: {e}", lnk_path.display()))?;

        // SAFETY: Notifies Windows Shell / Start Menu index that shortcut associations updated.
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        }

        if let Some(sp) = stamp_path {
            if let Some(parent) = sp.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            let stamp_value = format!("{stamp_base}|{}", lnk_fingerprint(&lnk_path));
            let _ = std::fs::write(sp, stamp_value);
        }
        Ok(())
    }

    fn ensure_windows_start_menu_shortcut(
        exe_path: &std::path::Path,
        ico_path: Option<&std::path::Path>,
        stamp_dir: Option<&std::path::Path>,
    ) -> Result<(), String> {
        let Some(appdata) = std::env::var_os("APPDATA") else {
            return Ok(());
        };
        let folder = std::path::PathBuf::from(appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join(crate::APP_DISPLAY_NAME);
        ensure_windows_start_menu_shortcut_in_dir(&folder, exe_path, ico_path, stamp_dir)
    }

    /// Sets the process `AppUserModelID` (`com.recordlabs.desktop`) and writes best-effort
    /// HKCU AUMID + Start Menu `.lnk` + executable icon registrations so Windows SMTC displays "Record Labs" and its logo.
    pub fn register_windows_app_identity(
        icon_png_bytes: Option<&[u8]>,
        icon_ico_bytes: Option<&[u8]>,
        icon_dir: Option<&std::path::Path>,
    ) -> Result<(), String> {
        let aumid = HSTRING::from(crate::APP_USER_MODEL_ID);
        // SAFETY: `aumid` is a valid NUL-terminated UTF-16 string.
        let aumid_res = unsafe { SetCurrentProcessExplicitAppUserModelID(&aumid) };

        let icon_png_path =
            write_icon_asset_if_needed(icon_dir, icon_png_bytes, "record-labs-icon.png");
        let icon_ico_path =
            write_icon_asset_if_needed(icon_dir, icon_ico_bytes, "record-labs-icon.ico");

        let aumid_key = format!(
            "Software\\Classes\\AppUserModelId\\{}",
            crate::APP_USER_MODEL_ID
        );
        let _ = reg_set_hkcu_sz(&aumid_key, Some("DisplayName"), crate::APP_DISPLAY_NAME);
        let _ = reg_set_hkcu_sz(&aumid_key, Some("IconBackgroundColor"), "0");
        if let Some(ref icon_path) = icon_png_path {
            let _ = reg_set_hkcu_sz(&aumid_key, Some("IconUri"), &icon_path.to_string_lossy());
        }

        if let Ok(exe_path) = std::env::current_exe() {
            if let Some(exe_name) = exe_path.file_name().and_then(|n| n.to_str()) {
                let app_key = format!("Software\\Classes\\Applications\\{exe_name}");
                let _ = reg_set_hkcu_sz(&app_key, Some("FriendlyAppName"), crate::APP_DISPLAY_NAME);
                let default_icon_key = format!("{app_key}\\DefaultIcon");
                let icon_target = icon_ico_path.as_deref().unwrap_or(&exe_path);
                let icon_ref = format!("{},0", icon_target.to_string_lossy());
                let _ = reg_set_hkcu_sz(&default_icon_key, None, &icon_ref);
            }
            let _ =
                ensure_windows_start_menu_shortcut(&exe_path, icon_ico_path.as_deref(), icon_dir);
        }

        aumid_res.map_err(|e| format!("SetCurrentProcessExplicitAppUserModelID failed: {e}"))
    }

    /// Queries the primary desktop monitor's current vertical refresh rate in Hz.
    pub fn primary_display_refresh_hz() -> u32 {
        let mut dm = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        // SAFETY: `dm` is zero-initialized with `dmSize` set to `size_of::<DEVMODEW>()`.
        if unsafe { EnumDisplaySettingsW(None, ENUM_CURRENT_SETTINGS, &mut dm).as_bool() }
            && (30..=360).contains(&dm.dmDisplayFrequency)
        {
            dm.dmDisplayFrequency
        } else {
            60
        }
    }

    #[derive(Default)]
    struct SmtcSlot {
        latest: Option<WindowsSmtcState>,
        quit: bool,
    }

    /// Direct WinRT `SystemMediaTransportControls` metadata + hardware transport bridge
    /// hosted on a dedicated background STA worker so `explorer.exe` / WinRT RPC stalls
    /// never freeze the UI thread (`AppHangXProcB1`).
    pub struct WindowsSmtcBridge {
        shared: Arc<(Mutex<SmtcSlot>, Condvar)>,
        worker: Option<JoinHandle<()>>,
    }

    impl WindowsSmtcBridge {
        pub fn start(cmd_tx: mpsc::Sender<MediaCommand>) -> Result<Self, String> {
            let shared = Arc::new((Mutex::new(SmtcSlot::default()), Condvar::new()));
            let shared_bg = Arc::clone(&shared);
            let worker = thread::Builder::new()
                .name("rl-win-smtc".into())
                .spawn(move || {
                    // SAFETY: Dedicated STA thread for WinRT `MediaPlayer` + SMTC.
                    unsafe {
                        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                        let _ = SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(
                            crate::APP_USER_MODEL_ID,
                        ));
                    }
                    let Ok(player) = MediaPlayer::new() else {
                        return;
                    };
                    let Ok(smtc) = player.SystemMediaTransportControls() else {
                        return;
                    };
                    if smtc.SetIsEnabled(true).is_err() {
                        return;
                    }
                    let _ = smtc.SetIsPlayEnabled(true);
                    let _ = smtc.SetIsPauseEnabled(true);
                    let _ = smtc.SetIsNextEnabled(true);
                    let _ = smtc.SetIsPreviousEnabled(true);
                    let _ = smtc.SetIsStopEnabled(true);

                    let debouncer_c = Arc::new(Mutex::new(MediaKeyDebouncer::new(
                        DEFAULT_MEDIA_KEY_DEBOUNCE_MS,
                    )));
                    let handler = TypedEventHandler::<
                        SystemMediaTransportControls,
                        SystemMediaTransportControlsButtonPressedEventArgs,
                    >::new(move |_, args| {
                        if let Some(args) = args.as_ref()
                            && let Ok(btn) = args.Button()
                        {
                            let mapped = match btn {
                                SystemMediaTransportControlsButton::Play => {
                                    Some(MediaCommand::Play)
                                }
                                SystemMediaTransportControlsButton::Pause => {
                                    Some(MediaCommand::Pause)
                                }
                                SystemMediaTransportControlsButton::Next => {
                                    Some(MediaCommand::Next)
                                }
                                SystemMediaTransportControlsButton::Previous => {
                                    Some(MediaCommand::Previous)
                                }
                                SystemMediaTransportControlsButton::Stop => {
                                    Some(MediaCommand::Stop)
                                }
                                _ => None,
                            };
                            if let Some(cmd) = mapped
                                && let Ok(mut guard) = debouncer_c.lock()
                                && guard.accept(cmd, Instant::now())
                            {
                                let _ = cmd_tx.send(cmd);
                            }
                        }
                        Ok(())
                    });
                    let _ = smtc.ButtonPressed(&handler);

                    let mut last_artwork_url: Option<String> = None;
                    let (lock, cvar) = &*shared_bg;
                    loop {
                        let next_state = {
                            let Ok(mut guard) = lock.lock() else {
                                break;
                            };
                            while guard.latest.is_none() && !guard.quit {
                                guard = match cvar.wait(guard) {
                                    Ok(g) => g,
                                    Err(_) => return,
                                };
                            }
                            if guard.quit {
                                break;
                            }
                            guard.latest.take()
                        };
                        let Some(state) = next_state else {
                            continue;
                        };
                        let status = match state.status {
                            SmtcPlaybackStatus::Closed => MediaPlaybackStatus::Closed,
                            SmtcPlaybackStatus::Stopped => MediaPlaybackStatus::Stopped,
                            SmtcPlaybackStatus::Playing => MediaPlaybackStatus::Playing,
                            SmtcPlaybackStatus::Paused => MediaPlaybackStatus::Paused,
                        };
                        let _ = smtc.SetPlaybackStatus(status);
                        if let Ok(updater) = smtc.DisplayUpdater() {
                            let _ = updater.SetType(MediaPlaybackType::Music);
                            if let Ok(props) = updater.MusicProperties() {
                                let _ = props.SetTitle(&HSTRING::from(state.title.as_str()));
                                let _ = props.SetArtist(&HSTRING::from(state.artist.as_str()));
                                let _ = props.SetAlbumTitle(&HSTRING::from(state.album.as_str()));
                                let _ = props.SetAlbumArtist(&HSTRING::from(state.artist.as_str()));
                            }
                            if last_artwork_url != state.artwork_url {
                                let mut applied = false;
                                if let Some(ref raw_url) = state.artwork_url
                                    && (raw_url.starts_with("https://")
                                        || raw_url.starts_with("http://"))
                                    && let Ok(uri) =
                                        Uri::CreateUri(&HSTRING::from(raw_url.as_str()))
                                    && let Ok(stream_ref) =
                                        RandomAccessStreamReference::CreateFromUri(&uri)
                                {
                                    let _ = updater.SetThumbnail(&stream_ref);
                                    applied = true;
                                }
                                if !applied {
                                    let _ = updater.SetThumbnail(None);
                                }
                                last_artwork_url = state.artwork_url.clone();
                            }
                            let _ = updater.Update();
                        }
                    }
                    drop(player);
                })
                .map_err(|e| format!("Failed spawning SMTC worker: {e}"))?;

            Ok(Self {
                shared,
                worker: Some(worker),
            })
        }

        pub fn publish(&self, state: &WindowsSmtcState) -> Result<(), String> {
            let (lock, cvar) = &*self.shared;
            if let Ok(mut guard) = lock.lock() {
                guard.latest = Some(state.clone());
                cvar.notify_one();
            }
            Ok(())
        }
    }

    impl Drop for WindowsSmtcBridge {
        fn drop(&mut self) {
            let (lock, cvar) = &*self.shared;
            if let Ok(mut guard) = lock.lock() {
                guard.quit = true;
                cvar.notify_one();
            }
            // Drop handle without blocking UI shutdown if WinRT RPC is stalling.
            let _ = self.worker.take();
        }
    }

    /// High-resolution sleeper backed by `CREATE_WAITABLE_TIMER_HIGH_RESOLUTION` on Windows
    /// so `16ms`/`33ms` UI ticks do not snap to the coarse 15.625ms OS timer tick.
    pub struct PreciseSleeper {
        timer: Option<HANDLE>,
    }

    impl PreciseSleeper {
        pub fn new() -> Self {
            // SAFETY: Creates an unnamed per-thread high-resolution manual/synchronization waitable timer.
            let timer = unsafe {
                CreateWaitableTimerExW(
                    None,
                    PCWSTR::null(),
                    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                    TIMER_ALL_ACCESS.0,
                )
            }
            .ok();
            Self { timer }
        }

        pub fn sleep(&mut self, dur: Duration) {
            if dur.is_zero() {
                return;
            }
            if let Some(handle) = self.timer {
                let ticks_100ns = i64::try_from((dur.as_nanos() / 100).max(1)).unwrap_or(i64::MAX);
                let due_time = -ticks_100ns;
                // SAFETY: `handle` is a valid waitable timer owned by `self`; `due_time` is non-null.
                let ok = unsafe { SetWaitableTimer(handle, &due_time, 0, None, None, false) };
                if ok.is_ok() {
                    // SAFETY: `handle` is valid and signaled once the relative timer expires.
                    unsafe {
                        let _ = WaitForSingleObject(handle, INFINITE);
                    }
                    return;
                }
            }
            std::thread::sleep(dur);
        }
    }

    impl Default for PreciseSleeper {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for PreciseSleeper {
        fn drop(&mut self) {
            if let Some(handle) = self.timer.take() {
                // SAFETY: Closes our owned waitable timer handle exactly once.
                unsafe {
                    let _ = CloseHandle(handle);
                }
            }
        }
    }

    /// Returns whether the OS primary mouse button (`VK_LBUTTON` or `VK_RBUTTON` when swapped) is held
    /// in the thread's synchronized message-queue state (`GetKeyState`), avoiding races with `WM_MOUSEMOVE`.
    pub fn is_primary_mouse_button_physically_down() -> Option<bool> {
        // SAFETY: Read-only query of system button-swap flag and message-synchronized key state.
        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let vk = if swapped { VK_RBUTTON } else { VK_LBUTTON };
        let state = unsafe { GetKeyState(i32::from(vk.0)) } as u16;
        Some((state & 0x8000) != 0)
    }

    /// Probes WinRT Bluetooth RFCOMM service ID creation for `8d865bce-0b1f-4ee0-a85d-81d53b6f70a2`.
    pub fn probe_winrt_rfcomm_service_id() -> Result<String, String> {
        let guid = GUID::from_u128(RFCOMM_SERVICE_UUID_U128);
        let service_id = RfcommServiceId::FromUuid(guid)
            .map_err(|e| format!("RfcommServiceId::FromUuid failed: {e}"))?;
        let s = service_id
            .AsString()
            .map_err(|e| format!("RfcommServiceId::AsString failed: {e}"))?;
        Ok(s.to_string())
    }

    const WM_APP_OVERLAY_SYNC: u32 = WM_APP + 17;
    const WM_MOUSELEAVE_MSG: u32 = 0x02A3;
    const HOVER_POLL_TIMER_ID: usize = 1;
    const LUMA_POLL_TIMER_ID: usize = 2;
    const LUMA_SAMPLE_W: i32 = 16;
    const LUMA_SAMPLE_H: i32 = 8;

    enum OverlayCmd {
        Show {
            x_dip: Option<i32>,
            y_dip: Option<i32>,
            w_dip: f32,
            h_dip: f32,
        },
        Hide,
        Quit,
    }

    type PendingOverlayFrame = Arc<Mutex<Option<(u32, u32, Vec<u8>)>>>;

    struct OverlayState {
        event_tx: mpsc::Sender<PipOverlayEvent>,
        cmd_rx: mpsc::Receiver<OverlayCmd>,
        pending_frame: PendingOverlayFrame,
        hwnd: HWND,
        mem_dc: HDC,
        dib: HBITMAP,
        dib_bits: *mut u8,
        dib_w: u32,
        dib_h: u32,
        luma_dc: HDC,
        luma_dib: HBITMAP,
        luma_bits: *mut u8,
        backdrop_light: bool,
        luma_timer_active: bool,
        scale: f32,
        hovered: bool,
        last_hover_seen: Option<Instant>,
        tracking_client: bool,
        tracking_nc: bool,
        hover_timer_active: bool,
        is_dragging_capture: bool,
        visible: bool,
        presented_once: bool,
        quitting: bool,
    }

    impl OverlayState {
        fn free_dib(&mut self) {
            if !self.dib.is_invalid() {
                // SAFETY: `self.dib` is owned by this struct and deselected when freed or replaced.
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(self.dib.0));
                }
                self.dib = HBITMAP::default();
            }
            self.dib_bits = ptr::null_mut();
            self.dib_w = 0;
            self.dib_h = 0;
        }

        fn ensure_dib(&mut self, w: u32, h: u32) -> bool {
            if w == 0 || h == 0 {
                return false;
            }
            if self.dib_w == w
                && self.dib_h == h
                && !self.dib_bits.is_null()
                && !self.mem_dc.is_invalid()
            {
                return true;
            }
            if self.mem_dc.is_invalid() {
                // SAFETY: Creating a memory DC compatible with the desktop screen for `UpdateLayeredWindow`.
                self.mem_dc = unsafe { CreateCompatibleDC(None) };
                if self.mem_dc.is_invalid() {
                    return false;
                }
            }
            self.free_dib();
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32), // Top-down DIB matches row-major RGBA buffer.
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = ptr::null_mut();
            // SAFETY: `bmi` is valid initialized header; `bits` receives pointer to `w * h * 4` bytes owned by `dib`.
            let Ok(dib) = (unsafe {
                CreateDIBSection(Some(self.mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            }) else {
                return false;
            };
            if dib.is_invalid() || bits.is_null() {
                return false;
            }
            // SAFETY: Selecting newly created DIB into our owned `mem_dc`.
            unsafe {
                let _ = SelectObject(self.mem_dc, HGDIOBJ(dib.0));
            }
            self.dib = dib;
            self.dib_bits = bits as *mut u8;
            self.dib_w = w;
            self.dib_h = h;
            true
        }

        fn present_rgba(&mut self, w: u32, h: u32, premul_rgba: &[u8]) {
            if self.hwnd.is_invalid() || !self.visible {
                return;
            }
            let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
            if expected == 0 || premul_rgba.len() < expected || !self.ensure_dib(w, h) {
                return;
            }
            // SAFETY: `dib_bits` points to `w * h * 4` writable bytes for `self.dib`.
            let dst = unsafe { std::slice::from_raw_parts_mut(self.dib_bits, expected) };
            for (s, d) in premul_rgba[..expected]
                .as_chunks::<4>()
                .0
                .iter()
                .zip(dst.as_chunks_mut::<4>().0.iter_mut())
            {
                // GDI 32bpp BI_RGB expects premultiplied little-endian BGRA `[B, G, R, A]`.
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
                d[3] = s[3];
            }
            let size = SIZE {
                cx: w as i32,
                cy: h as i32,
            };
            let src_pt = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            // SAFETY: `hwnd` and `mem_dc` are valid on the owner Win32 thread; `size` matches the DIB.
            let ok = unsafe {
                let screen_dc = GetDC(None);
                let res = UpdateLayeredWindow(
                    self.hwnd,
                    (!screen_dc.is_invalid()).then_some(screen_dc),
                    None,
                    Some(&size),
                    Some(self.mem_dc),
                    Some(&src_pt),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                );
                if !screen_dc.is_invalid() {
                    let _ = ReleaseDC(None, screen_dc);
                }
                res
            };
            if ok.is_ok() && !self.presented_once {
                self.presented_once = true;
                // SAFETY: Presenting non-activating topmost window right after the first alpha surface commit.
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        w as i32,
                        h as i32,
                        SWP_NOACTIVATE | windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE,
                    );
                }
            }
        }
        fn free_luma_resources(&mut self) {
            if !self.luma_dib.is_invalid() {
                // SAFETY: `self.luma_dib` is owned by `OverlayState`.
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(self.luma_dib.0));
                }
                self.luma_dib = HBITMAP::default();
            }
            self.luma_bits = ptr::null_mut();
            if !self.luma_dc.is_invalid() {
                // SAFETY: `self.luma_dc` is owned by `OverlayState`.
                unsafe {
                    let _ = DeleteDC(self.luma_dc);
                }
                self.luma_dc = HDC::default();
            }
        }

        fn ensure_luma_dib(&mut self) -> bool {
            if !self.luma_dib.is_invalid()
                && !self.luma_bits.is_null()
                && !self.luma_dc.is_invalid()
            {
                return true;
            }
            if self.luma_dc.is_invalid() {
                // SAFETY: Creating lightweight memory DC for 16x8 backdrop luminance probe.
                self.luma_dc = unsafe { CreateCompatibleDC(None) };
                if self.luma_dc.is_invalid() {
                    return false;
                }
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: LUMA_SAMPLE_W,
                    biHeight: -LUMA_SAMPLE_H,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut c_void = ptr::null_mut();
            // SAFETY: Stack `bmi` and out `bits` for 16x8 top-down 32bpp DIB.
            let Ok(dib) = (unsafe {
                CreateDIBSection(Some(self.luma_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
            }) else {
                return false;
            };
            if dib.is_invalid() || bits.is_null() {
                return false;
            }
            // SAFETY: Selecting owned 16x8 DIB into `self.luma_dc`.
            unsafe {
                let _ = SelectObject(self.luma_dc, HGDIOBJ(dib.0));
            }
            self.luma_dib = dib;
            self.luma_bits = bits as *mut u8;
            true
        }

        fn probe_backdrop_luma(&mut self) {
            if !self.visible || self.hwnd.is_invalid() || self.hovered {
                return;
            }
            let mut rect = RECT::default();
            // SAFETY: Querying window screen coordinates to sample underlying desktop area.
            if unsafe { GetWindowRect(self.hwnd, &mut rect) }.is_err() {
                return;
            }
            let w = (rect.right - rect.left).max(16);
            let h = (rect.bottom - rect.top).max(16);
            let sx = rect.left + w / 8;
            let sy = rect.top + h / 4;
            let sw = (w * 3 / 4).max(16);
            let sh = (h * 5 / 8).max(16);
            if !self.ensure_luma_dib() {
                return;
            }
            // SAFETY: `StretchBlt(..., SRCCOPY)` without `CAPTUREBLT` reads the screen behind our
            // `WS_EX_LAYERED` PiP window cleanly without hiding or flickering the overlay.
            let ok = unsafe {
                let screen_dc = GetDC(None);
                if screen_dc.is_invalid() {
                    return;
                }
                let _ = SetStretchBltMode(self.luma_dc, COLORONCOLOR);
                let res = StretchBlt(
                    self.luma_dc,
                    0,
                    0,
                    LUMA_SAMPLE_W,
                    LUMA_SAMPLE_H,
                    Some(screen_dc),
                    sx,
                    sy,
                    sw,
                    sh,
                    SRCCOPY,
                );
                let _ = ReleaseDC(None, screen_dc);
                res.as_bool()
            };
            if !ok {
                return;
            }
            let count = (LUMA_SAMPLE_W * LUMA_SAMPLE_H) as usize;
            // SAFETY: `self.luma_bits` points to `count * 4` BGRA bytes in our 16x8 DIB.
            let px_bytes = unsafe { std::slice::from_raw_parts(self.luma_bits, count * 4) };
            let mut sum = 0.0_f32;
            for px in px_bytes.as_chunks::<4>().0 {
                let b = f32::from(px[0]);
                let g = f32::from(px[1]);
                let r = f32::from(px[2]);
                sum += (0.2126 * r + 0.7152 * g + 0.0722 * b) / 255.0;
            }
            let avg_luma = sum / (count as f32).max(1.0);
            let next = next_backdrop_light_mode(self.backdrop_light, avg_luma);
            if next != self.backdrop_light {
                self.backdrop_light = next;
                let _ = self
                    .event_tx
                    .send(PipOverlayEvent::BackdropLightChanged(next));
            }
        }
    }

    impl Drop for OverlayState {
        fn drop(&mut self) {
            self.free_dib();
            self.free_luma_resources();
            if !self.mem_dc.is_invalid() {
                // SAFETY: `mem_dc` is owned by `OverlayState` and no longer used after drop.
                unsafe {
                    let _ = DeleteDC(self.mem_dc);
                }
                self.mem_dc = HDC::default();
            }
        }
    }

    fn work_area_for_rect(target: RECT) -> RECT {
        let mut work = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        // SAFETY: Reading desktop work area / monitor work area into stack-allocated Win32 structs.
        unsafe {
            let hmon: HMONITOR = MonitorFromRect(&target, MONITOR_DEFAULTTONEAREST);
            if !hmon.is_invalid() {
                let mut mi = MONITORINFO {
                    cbSize: size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(hmon, &mut mi).as_bool() {
                    return mi.rcWork;
                }
            }
            let _ = SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                Some((&mut work as *mut RECT).cast::<c_void>()),
                windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        work
    }

    fn process_overlay_commands(state: &mut OverlayState) {
        while let Ok(cmd) = state.cmd_rx.try_recv() {
            match cmd {
                OverlayCmd::Show {
                    x_dip,
                    y_dip,
                    w_dip,
                    h_dip,
                } => {
                    let w_px = (w_dip.max(260.0) * state.scale).round() as i32;
                    let h_px = (h_dip.max(100.0) * state.scale).round() as i32;
                    let default_margin = (24.0 * state.scale).round() as i32;
                    let initial_work = work_area_for_rect(RECT {
                        left: 0,
                        top: 0,
                        right: w_px,
                        bottom: h_px,
                    });
                    let raw_x = x_dip
                        .filter(|&v| v > -4000)
                        .map(|v| (v as f32 * state.scale).round() as i32)
                        .unwrap_or(initial_work.right - w_px - default_margin);
                    let raw_y = y_dip
                        .filter(|&v| v > -4000)
                        .map(|v| (v as f32 * state.scale).round() as i32)
                        .unwrap_or(initial_work.bottom - h_px - default_margin);
                    let work = work_area_for_rect(RECT {
                        left: raw_x,
                        top: raw_y,
                        right: raw_x + w_px,
                        bottom: raw_y + h_px,
                    });
                    let clamped_x = raw_x.clamp(work.left, (work.right - w_px).max(work.left));
                    let clamped_y = raw_y.clamp(work.top, (work.bottom - h_px).max(work.top));
                    state.visible = true;
                    state.presented_once = false;
                    // SAFETY: Positioning our owned overlay window without stealing focus or flashing empty frame.
                    unsafe {
                        let _ = SetWindowPos(
                            state.hwnd,
                            Some(HWND_TOPMOST),
                            clamped_x,
                            clamped_y,
                            w_px,
                            h_px,
                            SWP_NOACTIVATE,
                        );
                    }
                    let _ = state.event_tx.send(PipOverlayEvent::Moved {
                        x: clamped_x as f32 / state.scale,
                        y: clamped_y as f32 / state.scale,
                    });
                    if !state.luma_timer_active {
                        state.luma_timer_active = true;
                        // SAFETY: Sampling underlying backdrop luminance at ~2Hz while overlay is visible.
                        unsafe {
                            let _ = SetTimer(Some(state.hwnd), LUMA_POLL_TIMER_ID, 500, None);
                        }
                    }
                    state.probe_backdrop_luma();
                }
                OverlayCmd::Hide => {
                    state.visible = false;
                    state.presented_once = false;
                    state.last_hover_seen = None;
                    state.tracking_client = false;
                    state.tracking_nc = false;
                    state.backdrop_light = false;
                    if state.hover_timer_active {
                        state.hover_timer_active = false;
                        // SAFETY: Stopping hover poll timer on hidden overlay window.
                        unsafe {
                            let _ = KillTimer(Some(state.hwnd), HOVER_POLL_TIMER_ID);
                        }
                    }
                    if state.luma_timer_active {
                        state.luma_timer_active = false;
                        // SAFETY: Stopping luma poll timer on hidden overlay window.
                        unsafe {
                            let _ = KillTimer(Some(state.hwnd), LUMA_POLL_TIMER_ID);
                        }
                    }
                    if state.hovered {
                        state.hovered = false;
                        let _ = state.event_tx.send(PipOverlayEvent::HoverChanged(false));
                    }
                    if state.is_dragging_capture {
                        state.is_dragging_capture = false;
                        // SAFETY: Releasing pointer capture owned by `state.hwnd`.
                        unsafe {
                            let _ = ReleaseCapture();
                        }
                    }
                    // SAFETY: Hiding owned overlay window without activating other windows.
                    unsafe {
                        let _ = ShowWindow(state.hwnd, SW_HIDE);
                    }
                }
                OverlayCmd::Quit => {
                    state.quitting = true;
                    // SAFETY: Destroying owned overlay window from its creator thread.
                    unsafe {
                        let _ = DestroyWindow(state.hwnd);
                    }
                    return;
                }
            }
        }
        if state.visible {
            let next_frame = state.pending_frame.lock().ok().and_then(|mut s| s.take());
            if let Some((w, h, rgba)) = next_frame {
                state.present_rgba(w, h, &rgba);
            }
        }
    }

    fn cursor_inside_window(hwnd: HWND, margin_px: i32) -> bool {
        let mut pt = POINT::default();
        let mut rect = RECT::default();
        // SAFETY: Querying cursor screen position and window screen bounds on Win32 thread.
        unsafe {
            GetCursorPos(&mut pt).is_ok()
                && GetWindowRect(hwnd, &mut rect).is_ok()
                && pt.x >= rect.left - margin_px
                && pt.x < rect.right + margin_px
                && pt.y >= rect.top - margin_px
                && pt.y < rect.bottom + margin_px
        }
    }

    fn set_hover_true(hwnd: HWND, state: &mut OverlayState, nonclient: bool) {
        state.last_hover_seen = Some(Instant::now());
        let already_tracking = if nonclient {
            state.tracking_nc
        } else {
            state.tracking_client
        };
        if !already_tracking {
            let mut tme = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: if nonclient {
                    TME_LEAVE | TME_NONCLIENT
                } else {
                    TME_LEAVE
                },
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            // SAFETY: Valid stack `TRACKMOUSEEVENT` for `hwnd`.
            unsafe {
                let _ = TrackMouseEvent(&mut tme);
            }
            if nonclient {
                state.tracking_nc = true;
            } else {
                state.tracking_client = true;
            }
        }
        if !state.hover_timer_active {
            state.hover_timer_active = true;
            // SAFETY: Starting hover leave poll timer on owned `hwnd`.
            unsafe {
                let _ = SetTimer(Some(hwnd), HOVER_POLL_TIMER_ID, 60, None);
            }
        }
        if !state.hovered {
            state.hovered = true;
            let _ = state.event_tx.send(PipOverlayEvent::HoverChanged(true));
        }
    }

    fn check_cursor_left(hwnd: HWND, state: &mut OverlayState) {
        if state.is_dragging_capture || cursor_inside_window(hwnd, 2) {
            state.last_hover_seen = Some(Instant::now());
            return;
        }
        if state
            .last_hover_seen
            .is_none_or(|t| t.elapsed() >= Duration::from_millis(140))
        {
            if state.hover_timer_active {
                state.hover_timer_active = false;
                // SAFETY: Stopping hover poll timer after cursor genuinely left window.
                unsafe {
                    let _ = KillTimer(Some(hwnd), HOVER_POLL_TIMER_ID);
                }
            }
            if state.hovered {
                state.hovered = false;
                let _ = state.event_tx.send(PipOverlayEvent::HoverChanged(false));
            }
        }
    }

    unsafe extern "system" fn overlay_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_NCCREATE {
            // SAFETY: `lparam` points to `CREATESTRUCTW` passed by `CreateWindowExW`.
            let cs = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
            let ptr_val = cs.lpCreateParams as isize;
            // SAFETY: Storing `OverlayState` pointer in window user data for lifetime until `WM_DESTROY`.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, ptr_val);
            }
            if ptr_val != 0 {
                // SAFETY: `ptr_val` came from `Box::into_raw` and has not been freed.
                let st = unsafe { &mut *(ptr_val as *mut OverlayState) };
                st.hwnd = hwnd;
            }
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        // SAFETY: Reading `OverlayState` pointer previously stored during `WM_NCCREATE`.
        let st_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut OverlayState;
        if st_ptr.is_null() {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        // SAFETY: Single-threaded Win32 window procedure; pointer remains live until `WM_DESTROY`.
        let state = unsafe { &mut *st_ptr };

        match msg {
            WM_APP_OVERLAY_SYNC => {
                process_overlay_commands(state);
                LRESULT(0)
            }
            WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
            WM_GETMINMAXINFO => {
                // SAFETY: `lparam` points to `MINMAXINFO` allocated by Windows.
                let mmi = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                mmi.ptMinTrackSize.x = (260.0 * state.scale).round() as i32;
                mmi.ptMinTrackSize.y = (100.0 * state.scale).round() as i32;
                LRESULT(0)
            }
            WM_NCHITTEST => {
                let sx = ((lparam.0 & 0xFFFF) as u16 as i16) as i32;
                let sy = (((lparam.0 >> 16) & 0xFFFF) as u16 as i16) as i32;
                let mut rect = RECT::default();
                // SAFETY: Querying window bounds for client hit-test calculation.
                if unsafe { GetWindowRect(hwnd, &mut rect) }.is_err() {
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                }
                let cx = sx - rect.left;
                let cy = sy - rect.top;
                let w = rect.right - rect.left;
                let h = rect.bottom - rect.top;
                if cx < 0 || cy < 0 || cx >= w || cy >= h {
                    return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
                }
                state.last_hover_seen = Some(Instant::now());
                if !state.hovered || !state.hover_timer_active {
                    set_hover_true(hwnd, state, true);
                }
                let edge = (8.0 * state.scale).round() as i32;
                let left = cx < edge;
                let right = cx >= w - edge;
                let top = cy < edge;
                let bottom = cy >= h - edge;
                if top && left {
                    return LRESULT(HTTOPLEFT as isize);
                }
                if top && right {
                    return LRESULT(HTTOPRIGHT as isize);
                }
                if bottom && left {
                    return LRESULT(HTBOTTOMLEFT as isize);
                }
                if bottom && right {
                    return LRESULT(HTBOTTOMRIGHT as isize);
                }
                if left {
                    return LRESULT(HTLEFT as isize);
                }
                if right {
                    return LRESULT(HTRIGHT as isize);
                }
                if top {
                    return LRESULT(HTTOP as isize);
                }
                if bottom {
                    return LRESULT(HTBOTTOM as isize);
                }
                let top_bar_h = (34.0 * state.scale).round() as i32;
                let buttons_w = (156.0 * state.scale).round() as i32;
                if cy <= top_bar_h && cx < w - buttons_w {
                    return LRESULT(HTCAPTION as isize);
                }
                LRESULT(HTCLIENT as isize)
            }
            WM_MOUSEMOVE => {
                set_hover_true(hwnd, state, false);
                if state.is_dragging_capture {
                    let x = ((lparam.0 & 0xFFFF) as u16 as i16) as f32 / state.scale;
                    let y = (((lparam.0 >> 16) & 0xFFFF) as u16 as i16) as f32 / state.scale;
                    let _ = state.event_tx.send(PipOverlayEvent::PointerMove { x, y });
                }
                LRESULT(0)
            }
            WM_NCMOUSEMOVE => {
                set_hover_true(hwnd, state, true);
                unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
            }
            WM_MOUSELEAVE_MSG => {
                state.tracking_client = false;
                check_cursor_left(hwnd, state);
                LRESULT(0)
            }
            WM_NCMOUSELEAVE => {
                state.tracking_nc = false;
                check_cursor_left(hwnd, state);
                LRESULT(0)
            }
            WM_TIMER => {
                if wparam.0 == HOVER_POLL_TIMER_ID {
                    if !state.visible && state.hover_timer_active {
                        state.hover_timer_active = false;
                        // SAFETY: Stopping hover poll timer while overlay is hidden.
                        unsafe {
                            let _ = KillTimer(Some(hwnd), HOVER_POLL_TIMER_ID);
                        }
                    } else {
                        check_cursor_left(hwnd, state);
                    }
                } else if wparam.0 == LUMA_POLL_TIMER_ID {
                    if !state.visible && state.luma_timer_active {
                        state.luma_timer_active = false;
                        // SAFETY: Stopping luma poll timer while overlay is hidden.
                        unsafe {
                            let _ = KillTimer(Some(hwnd), LUMA_POLL_TIMER_ID);
                        }
                    } else if !state.hovered {
                        state.probe_backdrop_luma();
                    }
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let raw_delta = ((wparam.0 >> 16) as u16 as i16) as f32;
                let _ = state
                    .event_tx
                    .send(PipOverlayEvent::WheelScrolled(raw_delta / 120.0 * 44.0));
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                let x = ((lparam.0 & 0xFFFF) as u16 as i16) as f32 / state.scale;
                let y = (((lparam.0 >> 16) & 0xFFFF) as u16 as i16) as f32 / state.scale;
                state.is_dragging_capture = true;
                // SAFETY: Capturing mouse on owned `hwnd` until `WM_LBUTTONUP` or `Hide`.
                unsafe {
                    SetCapture(hwnd);
                }
                let _ = state.event_tx.send(PipOverlayEvent::PointerDown { x, y });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let x = ((lparam.0 & 0xFFFF) as u16 as i16) as f32 / state.scale;
                let y = (((lparam.0 >> 16) & 0xFFFF) as u16 as i16) as f32 / state.scale;
                if state.is_dragging_capture {
                    state.is_dragging_capture = false;
                    // SAFETY: Releasing mouse capture held by `hwnd`.
                    unsafe {
                        let _ = ReleaseCapture();
                    }
                }
                let _ = state.event_tx.send(PipOverlayEvent::PointerUp { x, y });
                LRESULT(0)
            }
            WM_SIZE => {
                let nw = (lparam.0 & 0xFFFF) as u32;
                let nh = ((lparam.0 >> 16) & 0xFFFF) as u32;
                if nw > 0 && nh > 0 && state.visible {
                    let _ = state.event_tx.send(PipOverlayEvent::Resized {
                        width: nw as f32 / state.scale,
                        height: nh as f32 / state.scale,
                    });
                }
                LRESULT(0)
            }
            WM_EXITSIZEMOVE => {
                let mut rect = RECT::default();
                if unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok() {
                    let _ = state.event_tx.send(PipOverlayEvent::Moved {
                        x: rect.left as f32 / state.scale,
                        y: rect.top as f32 / state.scale,
                    });
                    let _ = state.event_tx.send(PipOverlayEvent::Resized {
                        width: (rect.right - rect.left) as f32 / state.scale,
                        height: (rect.bottom - rect.top) as f32 / state.scale,
                    });
                }
                state.probe_backdrop_luma();
                LRESULT(0)
            }
            WM_CLOSE => {
                state.visible = false;
                state.last_hover_seen = None;
                state.tracking_client = false;
                state.tracking_nc = false;
                state.backdrop_light = false;
                if state.hover_timer_active {
                    state.hover_timer_active = false;
                    // SAFETY: Stopping hover poll timer on closed overlay window.
                    unsafe {
                        let _ = KillTimer(Some(hwnd), HOVER_POLL_TIMER_ID);
                    }
                }
                if state.luma_timer_active {
                    state.luma_timer_active = false;
                    // SAFETY: Stopping luma poll timer on closed overlay window.
                    unsafe {
                        let _ = KillTimer(Some(hwnd), LUMA_POLL_TIMER_ID);
                    }
                }
                if state.hovered {
                    state.hovered = false;
                    let _ = state.event_tx.send(PipOverlayEvent::HoverChanged(false));
                }
                // SAFETY: Hiding overlay instead of destroying so user can reopen cleanly.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                let _ = state.event_tx.send(PipOverlayEvent::Closed);
                LRESULT(0)
            }
            WM_DESTROY => {
                if state.hover_timer_active {
                    state.hover_timer_active = false;
                    // SAFETY: Stopping hover poll timer before destroying overlay window.
                    unsafe {
                        let _ = KillTimer(Some(hwnd), HOVER_POLL_TIMER_ID);
                    }
                }
                if state.luma_timer_active {
                    state.luma_timer_active = false;
                    // SAFETY: Stopping luma poll timer before destroying overlay window.
                    unsafe {
                        let _ = KillTimer(Some(hwnd), LUMA_POLL_TIMER_ID);
                    }
                }
                // SAFETY: Disassociating user pointer and dropping boxed `OverlayState` once.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(st_ptr));
                    PostQuitMessage(0);
                }
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    /// True per-pixel transparent Win32 `WS_EX_LAYERED` topmost Floating Lyrics window.
    pub struct WindowsLayeredOverlay {
        cmd_tx: mpsc::Sender<OverlayCmd>,
        pending_frame: PendingOverlayFrame,
        hwnd_raw: Arc<AtomicIsize>,
        scale_bits: Arc<AtomicU32>,
        worker: Option<JoinHandle<()>>,
    }

    impl WindowsLayeredOverlay {
        pub fn new(event_tx: mpsc::Sender<PipOverlayEvent>) -> Result<Self, String> {
            let (cmd_tx, cmd_rx) = mpsc::channel::<OverlayCmd>();
            let pending_frame = Arc::new(Mutex::new(None));
            let pending_clone = Arc::clone(&pending_frame);
            let hwnd_raw = Arc::new(AtomicIsize::new(0));
            let hwnd_clone = Arc::clone(&hwnd_raw);
            let scale_bits = Arc::new(AtomicU32::new(1.0_f32.to_bits()));
            let scale_clone = Arc::clone(&scale_bits);
            let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

            let worker = thread::Builder::new()
                .name("rl-pip-overlay".to_string())
                .spawn(move || {
                    // SAFETY: Querying desktop horizontal DPI cleanly.
                    let scale = unsafe {
                        let screen_dc = GetDC(None);
                        let dpi = if !screen_dc.is_invalid() {
                            let d = GetDeviceCaps(Some(screen_dc), LOGPIXELSX);
                            let _ = ReleaseDC(None, screen_dc);
                            d
                        } else {
                            96
                        };
                        (dpi.max(96) as f32 / 96.0).clamp(1.0, 3.0)
                    };
                    scale_clone.store(scale.to_bits(), Ordering::Release);

                    let cls_name: Vec<u16> =
                        "RecordLabsFloatingLyricsOverlay\0".encode_utf16().collect();
                    let win_title: Vec<u16> = "Floating Lyrics\0".encode_utf16().collect();
                    // SAFETY: Retrieving module instance handle for window class registration.
                    let hinst: Option<HINSTANCE> =
                        unsafe { GetModuleHandleW(None).ok().map(Into::into) };
                    // SAFETY: Loading standard arrow cursor for overlay client area.
                    let hcursor = unsafe { LoadCursorW(None, IDC_ARROW).unwrap_or_default() };
                    let wc = WNDCLASSEXW {
                        cbSize: size_of::<WNDCLASSEXW>() as u32,
                        lpfnWndProc: Some(overlay_wndproc),
                        hInstance: hinst.unwrap_or_default(),
                        hCursor: hcursor,
                        lpszClassName: PCWSTR(cls_name.as_ptr()),
                        ..Default::default()
                    };
                    // SAFETY: Class name is valid null-terminated UTF-16 string; ignores duplicate registration.
                    unsafe {
                        let _ = RegisterClassExW(&wc);
                    }

                    let state = Box::new(OverlayState {
                        event_tx,
                        cmd_rx,
                        pending_frame: pending_clone,
                        hwnd: HWND::default(),
                        mem_dc: HDC::default(),
                        dib: HBITMAP::default(),
                        dib_bits: ptr::null_mut(),
                        dib_w: 0,
                        dib_h: 0,
                        luma_dc: HDC::default(),
                        luma_dib: HBITMAP::default(),
                        luma_bits: ptr::null_mut(),
                        backdrop_light: false,
                        luma_timer_active: false,
                        scale,
                        hovered: false,
                        last_hover_seen: None,
                        tracking_client: false,
                        tracking_nc: false,
                        hover_timer_active: false,
                        is_dragging_capture: false,
                        visible: false,
                        presented_once: false,
                        quitting: false,
                    });
                    let state_raw = Box::into_raw(state);

                    // SAFETY: Creating hidden topmost layered popup window; `WM_NCCREATE`/`WM_DESTROY` manages `state_raw`.
                    let hwnd_res = unsafe {
                        CreateWindowExW(
                            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                            PCWSTR(cls_name.as_ptr()),
                            PCWSTR(win_title.as_ptr()),
                            WS_POPUP,
                            0,
                            0,
                            (420.0 * scale).round() as i32,
                            (140.0 * scale).round() as i32,
                            None,
                            None,
                            hinst,
                            Some(state_raw.cast::<c_void>()),
                        )
                    };
                    let Ok(hwnd) = hwnd_res else {
                        // SAFETY: Window creation failed before `WM_DESTROY` could run, so drop `state_raw` here.
                        unsafe {
                            drop(Box::from_raw(state_raw));
                        }
                        let _ = ready_tx.send(Err("CreateWindowExW failed for PiP overlay".into()));
                        return;
                    };

                    hwnd_clone.store(hwnd.0 as isize, Ordering::Release);
                    let _ = ready_tx.send(Ok(()));

                    let mut msg = MSG::default();
                    // SAFETY: Standard Win32 message pump for the owned layered overlay window.
                    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
                        unsafe {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                    hwnd_clone.store(0, Ordering::Release);
                })
                .map_err(|e| format!("Failed to spawn PiP overlay thread: {e}"))?;

            match ready_rx.recv() {
                Ok(Ok(())) => Ok(Self {
                    cmd_tx,
                    pending_frame,
                    hwnd_raw,
                    scale_bits,
                    worker: Some(worker),
                }),
                Ok(Err(e)) => {
                    let _ = worker.join();
                    Err(e)
                }
                Err(_) => {
                    let _ = worker.join();
                    Err("PiP overlay initialization aborted".into())
                }
            }
        }

        pub fn scale_factor(&self) -> f32 {
            f32::from_bits(self.scale_bits.load(Ordering::Acquire)).max(1.0)
        }

        fn wake(&self) {
            let raw = self.hwnd_raw.load(Ordering::Acquire);
            if raw != 0 {
                let hwnd = HWND(raw as *mut c_void);
                // SAFETY: Posting custom wake message to the live overlay HWND owned by the worker thread.
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_APP_OVERLAY_SYNC, WPARAM(0), LPARAM(0));
                }
            }
        }

        pub fn show(
            &self,
            x_dip: Option<i32>,
            y_dip: Option<i32>,
            width_dip: f32,
            height_dip: f32,
        ) {
            let _ = self.cmd_tx.send(OverlayCmd::Show {
                x_dip,
                y_dip,
                w_dip: width_dip,
                h_dip: height_dip,
            });
            self.wake();
        }

        pub fn hide(&self) {
            let _ = self.cmd_tx.send(OverlayCmd::Hide);
            self.wake();
        }

        pub fn present(&self, width_px: u32, height_px: u32, premul_rgba: Vec<u8>) {
            if let Ok(mut slot) = self.pending_frame.lock() {
                *slot = Some((width_px, height_px, premul_rgba));
            }
            self.wake();
        }
    }

    impl Drop for WindowsLayeredOverlay {
        fn drop(&mut self) {
            let _ = self.cmd_tx.send(OverlayCmd::Quit);
            self.wake();
            if let Some(worker) = self.worker.take() {
                let _ = worker.join();
            }
        }
    }

    const WM_APP_SYNC_THUMBBAR: u32 = WM_APP + 0x41;

    struct TaskbarSubclassState {
        hwnd_raw: isize,
        orig_proc: isize,
        wm_taskbar_created: u32,
        cmd_tx: mpsc::Sender<MediaCommand>,
        icons: [isize; 4], // Previous, Play, Pause, Next
    }

    #[derive(Default)]
    struct TaskbarWork {
        dirty: bool,
        reset_buttons: bool,
        hwnd_raw: isize,
        icons: [isize; 4],
    }

    static TASKBAR_STATE: OnceLock<Mutex<Option<TaskbarSubclassState>>> = OnceLock::new();
    static TASKBAR_WORK: OnceLock<Arc<(Mutex<TaskbarWork>, Condvar)>> = OnceLock::new();
    static TASKBAR_WORKER_STARTED: AtomicBool = AtomicBool::new(false);
    static TASKBAR_HWND: AtomicIsize = AtomicIsize::new(0);
    // bit 0 = is_playing, bit 1 = has_track
    static TASKBAR_PLAYBACK_BITS: AtomicU8 = AtomicU8::new(0);

    fn taskbar_state_lock() -> &'static Mutex<Option<TaskbarSubclassState>> {
        TASKBAR_STATE.get_or_init(|| Mutex::new(None))
    }

    fn taskbar_work_signal() -> &'static Arc<(Mutex<TaskbarWork>, Condvar)> {
        TASKBAR_WORK.get_or_init(|| Arc::new((Mutex::new(TaskbarWork::default()), Condvar::new())))
    }

    fn ensure_taskbar_worker_started() {
        if TASKBAR_WORKER_STARTED.swap(true, Ordering::AcqRel) {
            return;
        }
        let shared = Arc::clone(taskbar_work_signal());
        let _ = thread::Builder::new()
            .name("rl-win-taskbar".into())
            .spawn(move || {
                // SAFETY: Dedicated STA COM thread so `ITaskbarList3` RPC calls to `explorer.exe`
                // never block the UI window procedure (`AppHangXProcB1`).
                unsafe {
                    let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                }
                let mut list_opt: Option<ITaskbarList3> = None;
                let mut buttons_added = false;
                let mut added_hwnd: isize = 0;

                let (lock, cvar) = &*shared;
                loop {
                    let (hwnd_raw, icons, reset) = {
                        let Ok(mut guard) = lock.lock() else {
                            break;
                        };
                        while !guard.dirty {
                            guard = match cvar.wait(guard) {
                                Ok(g) => g,
                                Err(_) => return,
                            };
                        }
                        guard.dirty = false;
                        let r = guard.reset_buttons;
                        guard.reset_buttons = false;
                        (guard.hwnd_raw, guard.icons, r)
                    };
                    if hwnd_raw == 0 {
                        buttons_added = false;
                        added_hwnd = 0;
                        continue;
                    }
                    if reset || added_hwnd != hwnd_raw {
                        buttons_added = false;
                        added_hwnd = hwnd_raw;
                    }
                    let list = match list_opt {
                        Some(ref l) => l.clone(),
                        None => {
                            // SAFETY: Creating in-proc `TaskbarList` on this dedicated STA thread.
                            let created = unsafe {
                                CoCreateInstance::<_, ITaskbarList3>(
                                    &TaskbarList,
                                    None,
                                    CLSCTX_INPROC_SERVER,
                                )
                                .ok()
                                .filter(|l| l.HrInit().is_ok())
                            };
                            match created {
                                Some(l) => {
                                    list_opt = Some(l.clone());
                                    l
                                }
                                None => continue,
                            }
                        }
                    };
                    let bits = TASKBAR_PLAYBACK_BITS.load(Ordering::Acquire);
                    let is_playing = (bits & 1) != 0;
                    let has_track = (bits & 2) != 0;
                    let flags = if has_track {
                        THBF_ENABLED
                    } else {
                        THBF_DISABLED
                    };
                    let mut btns = [THUMBBUTTON::default(); 3];
                    btns[0].dwMask = THB_ICON | THB_TOOLTIP | THB_FLAGS;
                    btns[0].iId = THUMB_BTN_PREV;
                    btns[0].hIcon = HICON(icons[0] as *mut c_void);
                    copy_wide_tip(&mut btns[0].szTip, "Previous");
                    btns[0].dwFlags = flags;

                    btns[1].dwMask = THB_ICON | THB_TOOLTIP | THB_FLAGS;
                    btns[1].iId = THUMB_BTN_PLAY_PAUSE;
                    btns[1].hIcon = HICON(icons[if is_playing { 2 } else { 1 }] as *mut c_void);
                    copy_wide_tip(
                        &mut btns[1].szTip,
                        if is_playing { "Pause" } else { "Play" },
                    );
                    btns[1].dwFlags = flags;

                    btns[2].dwMask = THB_ICON | THB_TOOLTIP | THB_FLAGS;
                    btns[2].iId = THUMB_BTN_NEXT;
                    btns[2].hIcon = HICON(icons[3] as *mut c_void);
                    copy_wide_tip(&mut btns[2].szTip, "Next");
                    btns[2].dwFlags = flags;

                    let hwnd = HWND(hwnd_raw as *mut c_void);
                    // SAFETY: `list` is initialized on this STA thread and `btns` holds live HICONs.
                    unsafe {
                        if !buttons_added {
                            if list.ThumbBarAddButtons(hwnd, &btns).is_ok() {
                                buttons_added = true;
                            } else {
                                let _ = list.ThumbBarUpdateButtons(hwnd, &btns);
                                buttons_added = true;
                            }
                        } else if list.ThumbBarUpdateButtons(hwnd, &btns).is_err()
                            && list.ThumbBarAddButtons(hwnd, &btns).is_ok()
                        {
                            buttons_added = true;
                        }
                    }
                }
            });
    }

    fn signal_taskbar_sync(hwnd_raw: isize, icons: Option<[isize; 4]>, reset_buttons: bool) {
        ensure_taskbar_worker_started();
        let (lock, cvar) = &**taskbar_work_signal();
        if let Ok(mut guard) = lock.lock() {
            guard.hwnd_raw = hwnd_raw;
            if let Some(ic) = icons {
                guard.icons = ic;
            }
            if reset_buttons {
                guard.reset_buttons = true;
            }
            guard.dirty = true;
            cvar.notify_one();
        }
    }

    fn copy_wide_tip(dst: &mut [u16; 260], text: &str) {
        dst.fill(0);
        for (i, unit) in text
            .encode_utf16()
            .take(dst.len().saturating_sub(1))
            .enumerate()
        {
            dst[i] = unit;
        }
    }

    fn rect_coverage(x: f32, y: f32, x0: f32, y0: f32, x1: f32, y1: f32) -> f32 {
        let dx = (x0 - x).max(x - x1).max(0.0);
        let dy = (y0 - y).max(y - y1).max(0.0);
        let dist = (dx * dx + dy * dy).sqrt();
        (1.0 - dist).clamp(0.0, 1.0)
    }

    fn right_tri_coverage(x: f32, y: f32, x0: f32, x1: f32, cy: f32, max_half_h: f32) -> f32 {
        if x < x0 - 1.0 || x > x1 + 1.0 {
            return 0.0;
        }
        let span = (x1 - x0).max(1.0);
        let frac = ((x1 - x) / span).clamp(0.0, 1.0);
        let half_h = max_half_h * frac;
        let dx = (x0 - x).max(x - x1).max(0.0);
        let dy = ((y - cy).abs() - half_h).max(0.0);
        let dist = (dx * dx + dy * dy).sqrt();
        (1.0 - dist).clamp(0.0, 1.0)
    }

    fn left_tri_coverage(x: f32, y: f32, x0: f32, x1: f32, cy: f32, max_half_h: f32) -> f32 {
        if x < x0 - 1.0 || x > x1 + 1.0 {
            return 0.0;
        }
        let span = (x1 - x0).max(1.0);
        let frac = ((x - x0) / span).clamp(0.0, 1.0);
        let half_h = max_half_h * frac;
        let dx = (x0 - x).max(x - x1).max(0.0);
        let dy = ((y - cy).abs() - half_h).max(0.0);
        let dist = (dx * dx + dy * dy).sqrt();
        (1.0 - dist).clamp(0.0, 1.0)
    }

    fn build_taskbar_media_icon(kind: u8) -> isize {
        const S: i32 = 32;
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: S,
                biHeight: -S,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            bmiColors: [Default::default()],
        };
        let mut bits_ptr: *mut c_void = ptr::null_mut();
        // SAFETY: Valid 32bpp top-down DIB allocation; lifetime managed locally and freed below.
        let hbm_color = unsafe {
            let hdc = GetDC(None);
            let bm = CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0);
            ReleaseDC(None, hdc);
            bm
        };
        let Ok(hbm_color) = hbm_color else {
            return 0;
        };
        if bits_ptr.is_null() {
            // SAFETY: Valid GDI handle created above.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(hbm_color.0));
            }
            return 0;
        }
        // SAFETY: `bits_ptr` points to `32 * 32 * 4` bytes from `CreateDIBSection`.
        let pixels =
            unsafe { std::slice::from_raw_parts_mut(bits_ptr as *mut u8, (S * S * 4) as usize) };
        for py in 0..S {
            for px in 0..S {
                let x = px as f32 + 0.5;
                let y = py as f32 + 0.5;
                let cov = match kind {
                    0 => {
                        // Previous: bar + left triangle
                        rect_coverage(x, y, 7.0, 8.5, 10.0, 23.5)
                            .max(left_tri_coverage(x, y, 11.0, 24.0, 16.0, 7.8))
                    }
                    1 => {
                        // Play: crisp centered right triangle
                        right_tri_coverage(x, y, 10.0, 24.5, 16.0, 8.2)
                    }
                    2 => {
                        // Pause: two vertical bars
                        rect_coverage(x, y, 9.0, 8.0, 13.5, 24.0)
                            .max(rect_coverage(x, y, 18.5, 8.0, 23.0, 24.0))
                    }
                    _ => {
                        // Next: right triangle + bar
                        right_tri_coverage(x, y, 8.0, 21.0, 16.0, 7.8)
                            .max(rect_coverage(x, y, 22.0, 8.5, 25.0, 23.5))
                    }
                };
                let a = (cov * 255.0).round().clamp(0.0, 255.0) as u8;
                let idx = ((py * S + px) * 4) as usize;
                // Premultiplied BGRA white glyph
                pixels[idx] = a;
                pixels[idx + 1] = a;
                pixels[idx + 2] = a;
                pixels[idx + 3] = a;
            }
        }
        let mask_zeros = [0_u8; (32 / 8) * 32];
        // SAFETY: Valid 32x32 1bpp mask bitmap backed by stack buffer.
        let hbm_mask = unsafe { CreateBitmap(S, S, 1, 1, Some(mask_zeros.as_ptr().cast())) };
        let ii = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        // SAFETY: Both `hbmMask` and `hbmColor` are valid bitmaps for `CreateIconIndirect`.
        let hicon = unsafe { CreateIconIndirect(&ii) }.ok();
        // SAFETY: `CreateIconIndirect` copies the bitmaps, so delete our temporary bitmaps immediately.
        unsafe {
            let _ = DeleteObject(HGDIOBJ(hbm_color.0));
            if !hbm_mask.0.is_null() {
                let _ = DeleteObject(HGDIOBJ(hbm_mask.0));
            }
        }
        hicon.map_or(0, |h| h.0 as isize)
    }

    unsafe extern "system" fn taskbar_wndproc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let mut orig_proc: isize = 0;
        let mut wm_taskbar_created: u32 = 0;
        if let Ok(guard) = taskbar_state_lock().try_lock()
            && let Some(ref st) = *guard
            && st.hwnd_raw == hwnd.0 as isize
        {
            orig_proc = st.orig_proc;
            wm_taskbar_created = st.wm_taskbar_created;
        }

        if msg == WM_APP_SYNC_THUMBBAR {
            signal_taskbar_sync(hwnd.0 as isize, None, false);
            return LRESULT(0);
        }
        if wm_taskbar_created != 0 && msg == wm_taskbar_created {
            signal_taskbar_sync(hwnd.0 as isize, None, true);
        } else if msg == WM_COMMAND {
            let notify = ((wparam.0 >> 16) & 0xFFFF) as u32;
            let btn_id = (wparam.0 & 0xFFFF) as u32;
            if let Some(cmd) = map_taskbar_thumb_command(notify, btn_id) {
                if let Ok(guard) = taskbar_state_lock().try_lock()
                    && let Some(ref st) = *guard
                {
                    let _ = st.cmd_tx.send(cmd);
                }
                return LRESULT(0);
            }
        } else if msg == WM_NCDESTROY {
            TASKBAR_HWND.store(0, Ordering::Release);
            signal_taskbar_sync(0, Some([0; 4]), true);
            if let Ok(mut guard) = taskbar_state_lock().lock()
                && let Some(st) = guard.take()
            {
                for raw in st.icons {
                    if raw != 0 {
                        // SAFETY: Owned HICON allocated in `attach_taskbar_playback_controls`.
                        unsafe {
                            let _ = DestroyIcon(HICON(raw as *mut c_void));
                        }
                    }
                }
            }
        }

        if orig_proc != 0 {
            // SAFETY: Valid original WNDPROC captured by `SetWindowLongPtrW(GWLP_WNDPROC)`.
            unsafe {
                let prev: WNDPROC = std::mem::transmute(orig_proc);
                CallWindowProcW(prev, hwnd, msg, wparam, lparam)
            }
        } else {
            // SAFETY: Fallback to standard default window procedure.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }
    }

    pub fn attach_taskbar_playback_controls(
        hwnd_raw: isize,
        cmd_tx: mpsc::Sender<MediaCommand>,
        has_track: bool,
        is_playing: bool,
    ) {
        if hwnd_raw == 0 {
            return;
        }
        let bits = (u8::from(has_track) << 1) | u8::from(is_playing);
        TASKBAR_PLAYBACK_BITS.store(bits, Ordering::Release);

        let hwnd = HWND(hwnd_raw as *mut c_void);
        let mut icons_to_sync: Option<[isize; 4]> = None;
        if let Ok(mut guard) = taskbar_state_lock().lock() {
            if let Some(ref mut existing) = *guard
                && existing.hwnd_raw == hwnd_raw
            {
                existing.cmd_tx = cmd_tx;
                icons_to_sync = Some(existing.icons);
            } else {
                let wm_taskbar_created =
                    unsafe { RegisterWindowMessageW(windows::core::w!("TaskbarButtonCreated")) };
                let icons = [
                    build_taskbar_media_icon(0),
                    build_taskbar_media_icon(1),
                    build_taskbar_media_icon(2),
                    build_taskbar_media_icon(3),
                ];
                let new_proc = taskbar_wndproc as *const () as isize;
                // SAFETY: Subclassing the live main window HWND on its owning UI thread.
                let orig_proc = unsafe { SetWindowLongPtrW(hwnd, GWLP_WNDPROC, new_proc) };
                *guard = Some(TaskbarSubclassState {
                    hwnd_raw,
                    orig_proc,
                    wm_taskbar_created,
                    cmd_tx,
                    icons,
                });
                TASKBAR_HWND.store(hwnd_raw, Ordering::Release);
                icons_to_sync = Some(icons);
            }
        }
        signal_taskbar_sync(hwnd_raw, icons_to_sync, false);
    }

    pub fn update_taskbar_playback_controls(has_track: bool, is_playing: bool) {
        let bits = (u8::from(has_track) << 1) | u8::from(is_playing);
        let prev = TASKBAR_PLAYBACK_BITS.swap(bits, Ordering::AcqRel);
        if prev == bits {
            return;
        }
        let raw = TASKBAR_HWND.load(Ordering::Acquire);
        if raw != 0 {
            signal_taskbar_sync(raw, None, false);
        }
    }
}

#[cfg(target_os = "windows")]
pub use imp::{
    PreciseSleeper, WindowsKeepAwake, WindowsLayeredOverlay, WindowsMediaKeyHook,
    WindowsSmtcBridge, apply_dark_titlebar, attach_taskbar_playback_controls,
    bind_windows_window_identity, is_primary_mouse_button_physically_down,
    primary_display_refresh_hz, probe_winrt_rfcomm_service_id, register_windows_app_identity,
    update_taskbar_playback_controls,
};

#[cfg(target_os = "windows")]
pub use crate::windows_video::WindowsMfVideoDecoder;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debouncer_suppresses_rapid_duplicate_media_keys() {
        let mut debouncer = MediaKeyDebouncer::new(180);
        let t0 = Instant::now();
        assert!(debouncer.accept(MediaCommand::PlayPause, t0));
        assert!(!debouncer.accept(MediaCommand::PlayPause, t0 + Duration::from_millis(80)));
        assert!(debouncer.accept(MediaCommand::Next, t0 + Duration::from_millis(90)));
        assert!(debouncer.accept(MediaCommand::Next, t0 + Duration::from_millis(300)));
    }

    #[test]
    fn maps_vk_codes_and_builds_smtc_state() {
        assert_eq!(map_virtual_media_key(179), Some(MediaCommand::PlayPause));
        assert_eq!(map_virtual_media_key(176), Some(MediaCommand::Next));
        assert_eq!(map_virtual_media_key(177), Some(MediaCommand::Previous));
        assert_eq!(map_virtual_media_key(178), Some(MediaCommand::Stop));
        assert_eq!(map_virtual_media_key(65), None);

        let meta = MediaMetadata {
            id: "1".to_string(),
            title: "Song".to_string(),
            artist: "Artist".to_string(),
            album: "Album".to_string(),
            duration_ms: 10_000,
            artwork_url: Some("https://example.com/art.jpg".to_string()),
        };
        let state = WindowsSmtcState::from_playback(Some(&meta), true);
        assert_eq!(state.status, SmtcPlaybackStatus::Playing);
        assert_eq!(state.title, "Song");
        assert_eq!(
            state.artwork_url.as_deref(),
            Some("https://example.com/art.jpg")
        );
    }

    #[test]
    fn backdrop_light_mode_hysteresis_prevents_flicker() {
        assert!(!next_backdrop_light_mode(false, 0.55));
        assert!(next_backdrop_light_mode(false, 0.65));
        assert!(next_backdrop_light_mode(true, 0.55));
        assert!(!next_backdrop_light_mode(true, 0.45));
    }

    #[test]
    fn taskbar_thumb_command_maps_prev_playpause_next_only_for_thbn_clicked() {
        assert_eq!(
            map_taskbar_thumb_command(THUMB_NOTIFY_CLICKED, THUMB_BTN_PREV),
            Some(MediaCommand::Previous)
        );
        assert_eq!(
            map_taskbar_thumb_command(THUMB_NOTIFY_CLICKED, THUMB_BTN_PLAY_PAUSE),
            Some(MediaCommand::PlayPause)
        );
        assert_eq!(
            map_taskbar_thumb_command(THUMB_NOTIFY_CLICKED, THUMB_BTN_NEXT),
            Some(MediaCommand::Next)
        );
        assert_eq!(map_taskbar_thumb_command(0, THUMB_BTN_PLAY_PAUSE), None);
        assert_eq!(map_taskbar_thumb_command(THUMB_NOTIFY_CLICKED, 9999), None);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn winrt_rfcomm_and_keep_awake_work_on_windows() {
        let rfcomm = probe_winrt_rfcomm_service_id().unwrap();
        assert!(
            rfcomm
                .to_ascii_lowercase()
                .contains("8d865bce-0b1f-4ee0-a85d-81d53b6f70a2")
        );
        let keep_awake = WindowsKeepAwake::new();
        keep_awake.set_playing(true);
        keep_awake.set_playing(false);
        let mut sleeper = PreciseSleeper::new();
        sleeper.sleep(Duration::from_millis(16));
        let hz = crate::primary_display_refresh_hz();
        assert!((30..=360).contains(&hz), "unexpected refresh rate {hz}");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn start_menu_shortcut_writes_lnk_and_stamp_without_double_free() {
        let unique = format!(
            "rl-shortcut-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let folder = root.join("Programs");
        let stamp_dir = root.join("stamp");
        let exe_path = std::env::current_exe().unwrap();

        let res = super::imp::ensure_windows_start_menu_shortcut_in_dir(
            &folder,
            &exe_path,
            None,
            Some(&stamp_dir),
        );
        assert!(res.is_ok(), "shortcut creation failed: {res:?}");
        assert!(
            folder
                .join(format!("{}.lnk", crate::APP_DISPLAY_NAME))
                .is_file()
        );
        assert!(stamp_dir.join("record-labs-shortcut.stamp").is_file());

        let _ = std::fs::remove_dir_all(&root);
    }
}
