//! Android OS integration bridge (`PlaybackService`, `MediaSession`, AudioFocus, SAF pickers,
//! WebView Google Login, Chrome Custom Tabs/Browser Discord OAuth, `MediaCodec` video decoder,
//! `AudioRecord` mic capture, Multicast lock, Safe Insets, & Hardware Back).

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, AtomicU32, Ordering};
use std::sync::{Condvar, Mutex, OnceLock};

use serde::{Deserialize, Serialize};

use crate::{MediaCommand, MediaMetadata};

#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidSafeInsets {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
    pub ime_bottom: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AndroidAudioFocus {
    Gain,
    Loss,
    LossTransient,
    LossTransientCanDuck,
    BecomingNoisy,
}

impl AndroidAudioFocus {
    pub fn from_code(code: i32) -> Option<Self> {
        match code {
            1 => Some(Self::Gain),
            -1 => Some(Self::Loss),
            -2 => Some(Self::LossTransient),
            -3 => Some(Self::LossTransientCanDuck),
            -4 => Some(Self::BecomingNoisy),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AndroidMediaEvent {
    Command(MediaCommand),
    SeekTo(i64),
    AudioFocus(AndroidAudioFocus),
    AudioRouteChanged,
    TaskRemoved,
    BackPressed,
    QrScanned(String),
    PlayCarMediaId(String),
    PlayCarSearch(String),
    SkipToQueueIndex(usize),
    CarConnected(bool),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GoogleLoginResult {
    pub cookie: String,
    pub visitor_data: String,
    pub data_sync_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscordOAuthCallback {
    pub code: String,
    pub state: String,
    pub error: String,
    pub error_description: String,
}

static SAFE_INSETS: Mutex<AndroidSafeInsets> = Mutex::new(AndroidSafeInsets {
    top: 0.0,
    right: 0.0,
    bottom: 0.0,
    left: 0.0,
    ime_bottom: 0.0,
});
static INITIAL_WINDOW_SIZE_DP: Mutex<Option<(f32, f32)>> = Mutex::new(None);
static ANDROID_DISPLAY_REFRESH_HZ: AtomicU32 = AtomicU32::new(60);

pub fn set_initial_window_size_dp(width_dp: f32, height_dp: f32) {
    if width_dp.is_finite() && height_dp.is_finite() && width_dp >= 100.0 && height_dp >= 100.0 {
        if let Ok(mut guard) = INITIAL_WINDOW_SIZE_DP.lock() {
            *guard = Some((width_dp, height_dp));
        }
    }
}

pub fn initial_window_size_dp() -> Option<(f32, f32)> {
    INITIAL_WINDOW_SIZE_DP.lock().ok().and_then(|g| *g)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum AndroidGraphicsTier {
    Low = 0,
    Medium = 1,
    High = 2,
}

impl AndroidGraphicsTier {
    pub fn from_u8(v: u8) -> Self {
        match v {
            2 => Self::High,
            1 => Self::Medium,
            _ => Self::Low,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct AndroidHardwareProfile {
    total_ram_mb: u32,
    cpu_cores: u32,
    is_low_ram: bool,
    media_perf_class: u32,
    soc_info: String,
    initialized: bool,
}

static ANDROID_GRAPHICS_TIER: AtomicU8 = AtomicU8::new(AndroidGraphicsTier::Low as u8);
static ANDROID_HARDWARE_PROFILE: OnceLock<Mutex<AndroidHardwareProfile>> = OnceLock::new();

fn hardware_profile_slot() -> &'static Mutex<AndroidHardwareProfile> {
    ANDROID_HARDWARE_PROFILE.get_or_init(|| Mutex::new(AndroidHardwareProfile::default()))
}

/// Deterministically classifies an Android device into Low / Medium / High graphics tiers
/// so low-end hardware (e.g. Helio G85, <4.2 GB RAM) keeps the ultra-light path while
/// flagship devices and desktop/WSA hosts get desktop-grade blur and fluid ambient FPS.
pub fn classify_android_graphics_tier(
    total_ram_mb: u32,
    cpu_cores: u32,
    is_low_ram: bool,
    media_perf_class: u32,
    soc_info: &str,
    refresh_hz: u32,
) -> AndroidGraphicsTier {
    let soc = soc_info.to_ascii_lowercase();
    let is_wsa_or_desktop_x86 = soc.contains("subsystem for android")
        || soc.contains("windows")
        || soc.contains("wsa")
        || (soc.contains("x86_64") && total_ram_mb >= 4_500);

    if is_low_ram || (total_ram_mb > 0 && total_ram_mb < 4_200) {
        return AndroidGraphicsTier::Low;
    }

    const LOW_SOC_MARKERS: &[&str] = &[
        "mt6769",
        "mt6768",
        "mt6765",
        "mt6762",
        "mt6761",
        "mt6739",
        "mt8168",
        "mt8768",
        "helio g85",
        "helio g88",
        "helio g80",
        "helio g70",
        "helio g35",
        "helio g36",
        "helio g37",
        "helio g25",
        "helio p22",
        "helio p35",
        "helio a22",
        "sc9863",
        "ums9230",
        "unisoc t310",
        "t606",
        "t610",
        "t612",
        "t616",
        "t618",
        "sm4250",
        "sm4350",
        "sm6115",
        "sm6225",
        "sdm439",
        "sdm450",
        "qm215",
        "snapdragon 439",
        "snapdragon 450",
        "snapdragon 460",
        "snapdragon 662",
        "snapdragon 665",
        "snapdragon 680",
        "snapdragon 685",
        "exynos 850",
        "exynos850",
        "s5e3830",
        "exynos 7884",
        "exynos 7885",
        "exynos 9611",
    ];
    if !is_wsa_or_desktop_x86 && LOW_SOC_MARKERS.iter().any(|m| soc.contains(m)) {
        return AndroidGraphicsTier::Low;
    }
    if cpu_cores > 0 && cpu_cores <= 4 && !is_wsa_or_desktop_x86 {
        return AndroidGraphicsTier::Low;
    }

    const HIGH_SOC_MARKERS: &[&str] = &[
        "sm8250",
        "sm8350",
        "sm8450",
        "sm8475",
        "sm8550",
        "sm8635",
        "sm8650",
        "sm8750",
        "sm8850",
        "sm7475",
        "sm7550",
        "sm7675",
        "snapdragon 8",
        "8 gen",
        "8s gen",
        "8 elite",
        "7+ gen",
        "mt6983",
        "mt6985",
        "mt6989",
        "mt6991",
        "mt6895",
        "mt6896",
        "mt6897",
        "mt6899",
        "dimensity 9000",
        "dimensity 9200",
        "dimensity 9300",
        "dimensity 9400",
        "dimensity 8100",
        "dimensity 8200",
        "dimensity 8300",
        "dimensity 8400",
        "tensor",
        "gs101",
        "gs201",
        "zuma",
        "komodo",
        "caiman",
        "exynos 2100",
        "exynos 2200",
        "exynos 2400",
        "exynos 2500",
        "s5e9925",
        "s5e9945",
        "s5e9955",
        "adreno 7",
        "adreno 8",
        "immortalis-g7",
        "immortalis-g9",
        "xclipse 9",
    ];
    if media_perf_class >= 33
        || is_wsa_or_desktop_x86
        || HIGH_SOC_MARKERS.iter().any(|m| soc.contains(m))
        || (total_ram_mb >= 10_500 && cpu_cores >= 8)
        || (total_ram_mb >= 7_500 && cpu_cores >= 8 && refresh_hz >= 90)
    {
        return AndroidGraphicsTier::High;
    }

    AndroidGraphicsTier::Medium
}

pub fn set_hardware_profile(
    total_ram_mb: u32,
    cpu_cores: u32,
    is_low_ram: bool,
    media_perf_class: u32,
    soc_info: &str,
) -> AndroidGraphicsTier {
    let hz = display_refresh_hz();
    let tier = classify_android_graphics_tier(
        total_ram_mb,
        cpu_cores,
        is_low_ram,
        media_perf_class,
        soc_info,
        hz,
    );
    if let Ok(mut guard) = hardware_profile_slot().lock() {
        *guard = AndroidHardwareProfile {
            total_ram_mb,
            cpu_cores,
            is_low_ram,
            media_perf_class,
            soc_info: soc_info.to_string(),
            initialized: true,
        };
    }
    ANDROID_GRAPHICS_TIER.store(tier as u8, Ordering::Release);
    tier
}

pub fn graphics_tier() -> AndroidGraphicsTier {
    AndroidGraphicsTier::from_u8(ANDROID_GRAPHICS_TIER.load(Ordering::Acquire))
}

pub fn set_display_refresh_hz(hz: u32) {
    let clamped = hz.clamp(30, 240);
    ANDROID_DISPLAY_REFRESH_HZ.store(clamped, Ordering::Release);
    if let Ok(guard) = hardware_profile_slot().lock()
        && guard.initialized
    {
        let tier = classify_android_graphics_tier(
            guard.total_ram_mb,
            guard.cpu_cores,
            guard.is_low_ram,
            guard.media_perf_class,
            &guard.soc_info,
            clamped,
        );
        ANDROID_GRAPHICS_TIER.store(tier as u8, Ordering::Release);
    }
}

pub fn display_refresh_hz() -> u32 {
    ANDROID_DISPLAY_REFRESH_HZ.load(Ordering::Acquire)
}

static MEDIA_EVENTS: OnceLock<Mutex<VecDeque<AndroidMediaEvent>>> = OnceLock::new();
static LOGIN_RESULT: Mutex<Option<GoogleLoginResult>> = Mutex::new(None);
static DISCORD_OAUTH_CALLBACK: Mutex<Option<DiscordOAuthCallback>> = Mutex::new(None);

struct PickerWaiter {
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    seq: u64,
    ready: bool,
    path: Option<PathBuf>,
}

static PICKER_WAITER: OnceLock<(Mutex<PickerWaiter>, Condvar)> = OnceLock::new();

fn media_queue() -> &'static Mutex<VecDeque<AndroidMediaEvent>> {
    MEDIA_EVENTS.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn picker_pair() -> &'static (Mutex<PickerWaiter>, Condvar) {
    PICKER_WAITER.get_or_init(|| {
        (
            Mutex::new(PickerWaiter {
                seq: 0,
                ready: false,
                path: None,
            }),
            Condvar::new(),
        )
    })
}

pub fn set_safe_insets(insets: AndroidSafeInsets) {
    if let Ok(mut guard) = SAFE_INSETS.lock() {
        *guard = AndroidSafeInsets {
            top: insets.top.max(0.0),
            right: insets.right.max(0.0),
            bottom: insets.bottom.max(0.0),
            left: insets.left.max(0.0),
            ime_bottom: insets.ime_bottom.max(0.0),
        };
    }
}

pub fn safe_insets() -> AndroidSafeInsets {
    SAFE_INSETS.lock().map(|g| *g).unwrap_or_default()
}

pub fn push_media_event(ev: AndroidMediaEvent) {
    if let Ok(mut q) = media_queue().lock() {
        if q.len() >= 128 {
            q.pop_front();
        }
        q.push_back(ev);
    }
}

pub fn drain_media_events() -> Vec<AndroidMediaEvent> {
    let Ok(mut q) = media_queue().lock() else {
        return Vec::new();
    };
    q.drain(..).collect()
}

pub fn push_google_login_result(res: GoogleLoginResult) {
    if let Ok(mut guard) = LOGIN_RESULT.lock() {
        *guard = Some(res);
    }
}

pub fn take_google_login_result() -> Option<GoogleLoginResult> {
    LOGIN_RESULT.lock().ok().and_then(|mut g| g.take())
}

pub fn push_discord_oauth_callback(cb: DiscordOAuthCallback) {
    if let Ok(mut guard) = DISCORD_OAUTH_CALLBACK.lock() {
        *guard = Some(cb);
    }
}

pub fn take_discord_oauth_callback() -> Option<DiscordOAuthCallback> {
    DISCORD_OAUTH_CALLBACK
        .lock()
        .ok()
        .and_then(|mut g| g.take())
}

pub fn push_file_picker_result(path: Option<PathBuf>) {
    let (lock, cv) = picker_pair();
    if let Ok(mut st) = lock.lock() {
        st.ready = true;
        st.path = path;
        cv.notify_all();
    }
}

#[cfg(target_os = "android")]
mod jni_imp {
    use super::*;
    use jni::objects::{Global, JByteArray, JClass, JFloatArray, JObject, JString};
    use jni::{Env, JavaVM, jni_sig, jni_str};
    use std::time::Duration;

    static BRIDGE_CLASS: OnceLock<Global<JClass<'static>>> = OnceLock::new();

    pub fn init_bridge(env: &Env, class: &JClass<'_>) {
        if BRIDGE_CLASS.get().is_none()
            && let Ok(global) = env.new_global_ref(class)
        {
            let _ = BRIDGE_CLASS.set(global);
        }
    }

    fn ensure_bridge_class(env: &mut Env<'_>) -> Option<&'static Global<JClass<'static>>> {
        if let Some(existing) = BRIDGE_CLASS.get() {
            return Some(existing);
        }
        let cls = env
            .find_class(jni_str!("com/recordlabs/rust/RustBridge"))
            .ok()?;
        let global = env.new_global_ref(&cls).ok()?;
        let _ = BRIDGE_CLASS.set(global);
        BRIDGE_CLASS.get()
    }

    fn with_bridge<T>(
        f: impl FnOnce(&mut Env, &Global<JClass<'static>>) -> jni::errors::Result<T>,
    ) -> Option<T> {
        let vm = JavaVM::singleton().ok()?;
        vm.attach_current_thread(|env| -> jni::errors::Result<Option<T>> {
            let Some(cls) = ensure_bridge_class(env) else {
                return Ok(None);
            };
            Ok(Some(f(env, cls)?))
        })
        .ok()
        .flatten()
    }

    pub fn device_name() -> String {
        with_bridge(|env, cls| {
            let ret = env
                .call_static_method(
                    cls,
                    jni_str!("getDeviceName"),
                    jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            if ret.is_null() {
                return Ok("Android".to_string());
            }
            // SAFETY: Java method signature returns `java/lang/String`.
            let jstr = unsafe { JString::from_raw(env, ret.into_raw()) };
            Ok(jstr.to_string())
        })
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Android".to_string())
    }

    pub fn publish_now_playing(
        meta: Option<&MediaMetadata>,
        is_playing: bool,
        position_ms: i64,
        speed: f32,
        artwork_bytes: Option<&[u8]>,
    ) {
        let _ = with_bridge(|env, cls| {
            let id = JString::new(env, meta.map_or("", |m| m.id.as_str()))?;
            let title = JString::new(env, meta.map_or("", |m| m.title.as_str()))?;
            let artist = JString::new(env, meta.map_or("", |m| m.artist.as_str()))?;
            let album = JString::new(env, meta.map_or("", |m| m.album.as_str()))?;
            let duration_ms = meta.map_or(0_i64, |m| m.duration_ms.max(0));
            let art_arr = if let Some(bytes) = artwork_bytes.filter(|b| !b.is_empty()) {
                env.byte_array_from_slice(bytes)?
            } else {
                JByteArray::default()
            };
            env.call_static_method(
                cls,
                jni_str!("updatePlaybackState"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;JZJF[B)V"),
                &[
                    (&id).into(),
                    (&title).into(),
                    (&artist).into(),
                    (&album).into(),
                    duration_ms.into(),
                    is_playing.into(),
                    position_ms.max(0).into(),
                    speed.into(),
                    (&art_arr).into(),
                ],
            )?;
            Ok(())
        });
    }

    pub fn launch_google_login() {
        let _ = with_bridge(|env, cls| {
            env.call_static_method(cls, jni_str!("launchGoogleLogin"), jni_sig!("()V"), &[])?;
            Ok(())
        });
    }

    pub fn launch_qr_scanner() {
        let _ = with_bridge(|env, cls| {
            env.call_static_method(cls, jni_str!("launchQrScanner"), jni_sig!("()V"), &[])?;
            Ok(())
        });
    }

    pub fn launch_discord_oauth(url: &str) -> bool {
        with_bridge(|env, cls| {
            let jurl = JString::new(env, url)?;
            env.call_static_method(
                cls,
                jni_str!("launchDiscordOAuth"),
                jni_sig!("(Ljava/lang/String;)Z"),
                &[(&jurl).into()],
            )?
            .z()
        })
        .unwrap_or(false)
    }

    pub fn open_external_url(url: &str) {
        let _ = with_bridge(|env, cls| {
            let jurl = JString::new(env, url)?;
            env.call_static_method(
                cls,
                jni_str!("openExternalUrl"),
                jni_sig!("(Ljava/lang/String;)V"),
                &[(&jurl).into()],
            )?;
            Ok(())
        });
    }

    pub fn set_multicast_lock(active: bool) {
        let _ = with_bridge(|env, cls| {
            env.call_static_method(
                cls,
                jni_str!("setMulticastLock"),
                jni_sig!("(Z)V"),
                &[active.into()],
            )?;
            Ok(())
        });
    }

    pub fn launch_google_hum_search() -> bool {
        with_bridge(|env, cls| {
            let res = env.call_static_method(
                cls,
                jni_str!("launchGoogleHumSearch"),
                jni_sig!("()Z"),
                &[],
            )?;
            Ok(res.z()?)
        })
        .unwrap_or(false)
    }

    pub fn move_task_to_back() {
        let _ = with_bridge(|env, cls| {
            env.call_static_method(cls, jni_str!("moveTaskToBack"), jni_sig!("()V"), &[])?;
            Ok(())
        });
    }

    pub fn set_immersive_fullscreen(enabled: bool) {
        let _ = with_bridge(|env, cls| {
            env.call_static_method(
                cls,
                jni_str!("setImmersiveFullscreen"),
                jni_sig!("(Z)V"),
                &[enabled.into()],
            )?;
            Ok(())
        });
    }

    pub fn trigger_haptic() {
        let _ = with_bridge(|env, cls| {
            env.call_static_method(cls, jni_str!("triggerHaptic"), jni_sig!("()V"), &[])?;
            Ok(())
        });
    }

    pub fn set_clipboard_text(text: &str) {
        let _ = with_bridge(|env, cls| {
            let jtxt = JString::new(env, text)?;
            env.call_static_method(
                cls,
                jni_str!("setClipboardText"),
                jni_sig!("(Ljava/lang/String;)V"),
                &[(&jtxt).into()],
            )?;
            Ok(())
        });
    }

    pub fn get_clipboard_text() -> Option<String> {
        with_bridge(|env, cls| {
            let ret = env
                .call_static_method(
                    cls,
                    jni_str!("getClipboardText"),
                    jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            if ret.is_null() {
                return Ok(None);
            }
            // SAFETY: Java method returns nullable `java/lang/String`.
            let jstr = unsafe { JString::from_raw(env, ret.into_raw()) };
            Ok(Some(jstr.to_string()))
        })
        .flatten()
    }

    pub fn pick_document(mode: i32, default_name: &str, mime: &str) -> Option<PathBuf> {
        let (lock, cv) = picker_pair();
        let my_seq = {
            let mut st = lock.lock().ok()?;
            st.seq = st.seq.wrapping_add(1);
            st.ready = false;
            st.path = None;
            st.seq
        };
        let started = with_bridge(|env, cls| {
            let jname = JString::new(env, default_name)?;
            let jmime = JString::new(env, mime)?;
            env.call_static_method(
                cls,
                jni_str!("pickDocument"),
                jni_sig!("(ILjava/lang/String;Ljava/lang/String;)V"),
                &[mode.into(), (&jname).into(), (&jmime).into()],
            )?;
            Ok(())
        });
        started?;
        let mut guard = lock.lock().ok()?;
        let deadline = std::time::Instant::now() + Duration::from_secs(120);
        while guard.seq == my_seq && !guard.ready {
            let rem = deadline.saturating_duration_since(std::time::Instant::now());
            if rem.is_zero() {
                return None;
            }
            let (next, timed_out) = cv.wait_timeout(guard, rem).ok()?;
            guard = next;
            if timed_out.timed_out() && !guard.ready {
                return None;
            }
        }
        if guard.seq == my_seq {
            guard.path.take()
        } else {
            None
        }
    }

    pub fn capture_mic_pcm(duration_ms: u32) -> Result<Vec<f32>, String> {
        let clamped_ms = duration_ms.clamp(500, 12_000) as i32;
        with_bridge(|env, cls| {
            let ret = env
                .call_static_method(
                    cls,
                    jni_str!("captureMicPcm"),
                    jni_sig!("(I)[F"),
                    &[clamped_ms.into()],
                )?
                .l()?;
            if ret.is_null() {
                return Ok(Vec::new());
            }
            // SAFETY: Java method returns `float[]`.
            let arr = unsafe { JFloatArray::from_raw(env, ret.into_raw()) };
            let len = arr.len(env)?;
            if len == 0 {
                return Ok(Vec::new());
            }
            let mut buf = vec![0.0_f32; len];
            arr.get_region(env, 0, &mut buf)?;
            Ok(buf)
        })
        .ok_or_else(|| "Android microphone bridge unavailable or permission denied".to_string())
        .and_then(|samples| {
            if samples.is_empty() {
                Err("No microphone audio captured (check RECORD_AUDIO permission)".to_string())
            } else {
                Ok(samples)
            }
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn video_start(
        url: &str,
        user_agent: Option<&str>,
        max_w: u32,
        max_h: u32,
        base_ms: i64,
        start_ms: i64,
        seek_keyframe: bool,
        target_fps: u32,
        loop_playback: bool,
    ) -> i64 {
        with_bridge(|env, cls| {
            let jurl = JString::new(env, url)?;
            let jua = JString::new(env, user_agent.unwrap_or(""))?;
            env.call_static_method(
                cls,
                jni_str!("startVideoDecoder"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;IIJJZIZ)J"),
                &[
                    (&jurl).into(),
                    (&jua).into(),
                    (max_w as i32).into(),
                    (max_h as i32).into(),
                    base_ms.max(0).into(),
                    start_ms.max(0).into(),
                    seek_keyframe.into(),
                    (target_fps.clamp(12, 30) as i32).into(),
                    loop_playback.into(),
                ],
            )?
            .j()
        })
        .unwrap_or(0)
    }

    pub fn video_poll_frame(handle: i64) -> Option<(u32, u32, i64, Vec<u8>)> {
        if handle == 0 {
            return None;
        }
        with_bridge(|env, cls| {
            let ret = env
                .call_static_method(
                    cls,
                    jni_str!("pollVideoFrame"),
                    jni_sig!("(J)[B"),
                    &[handle.into()],
                )?
                .l()?;
            if ret.is_null() {
                return Ok(None);
            }
            // SAFETY: Java method returns nullable `byte[]` header (32B LE `"I420"` or 16B LE RGBA) + pixels.
            let arr = unsafe { JByteArray::from_raw(env, ret.into_raw()) };
            let raw = env.convert_byte_array(&arr)?;
            if raw.len() >= 32
                && u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]) == I420_PACKET_MAGIC
            {
                let src_w = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
                let src_h = u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]);
                let out_w = u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]);
                let out_h = u32::from_le_bytes([raw[16], raw[17], raw[18], raw[19]]);
                let bt709 = u32::from_le_bytes([raw[20], raw[21], raw[22], raw[23]]) != 0;
                let pts_ms = i64::from_le_bytes([
                    raw[24], raw[25], raw[26], raw[27], raw[28], raw[29], raw[30], raw[31],
                ]);
                let y_len = (src_w as usize).saturating_mul(src_h as usize);
                let chroma_w = (src_w as usize).div_ceil(2);
                let chroma_h = (src_h as usize).div_ceil(2);
                let uv_len = chroma_w.saturating_mul(chroma_h);
                if src_w < 2
                    || src_h < 2
                    || out_w < 2
                    || out_h < 2
                    || raw.len() < 32 + y_len + uv_len * 2
                {
                    return Ok(None);
                }
                let y_plane = &raw[32..32 + y_len];
                let u_plane = &raw[32 + y_len..32 + y_len + uv_len];
                let v_plane = &raw[32 + y_len + uv_len..32 + y_len + uv_len * 2];
                let rgba = i420_to_rgba_scale(
                    y_plane, u_plane, v_plane, src_w, src_h, out_w, out_h, bt709,
                );
                return Ok(Some((out_w, out_h, pts_ms, rgba)));
            }
            if raw.len() < 16 {
                return Ok(None);
            }
            let w = u32::from_le_bytes([raw[0], raw[1], raw[2], raw[3]]);
            let h = u32::from_le_bytes([raw[4], raw[5], raw[6], raw[7]]);
            let pts_ms = i64::from_le_bytes([
                raw[8], raw[9], raw[10], raw[11], raw[12], raw[13], raw[14], raw[15],
            ]);
            let expected = (w as usize).saturating_mul(h as usize).saturating_mul(4);
            if w == 0 || h == 0 || raw.len() < 16 + expected {
                return Ok(None);
            }
            Ok(Some((w, h, pts_ms, raw[16..16 + expected].to_vec())))
        })
        .flatten()
    }

    pub fn video_seek(handle: i64, ms: i64) {
        if handle == 0 {
            return;
        }
        let _ = with_bridge(|env, cls| {
            env.call_static_method(
                cls,
                jni_str!("seekVideoDecoder"),
                jni_sig!("(JJ)V"),
                &[handle.into(), ms.max(0).into()],
            )?;
            Ok(())
        });
    }

    pub fn video_set_paused(handle: i64, paused: bool) {
        if handle == 0 {
            return;
        }
        let _ = with_bridge(|env, cls| {
            env.call_static_method(
                cls,
                jni_str!("setVideoDecoderPaused"),
                jni_sig!("(JZ)V"),
                &[handle.into(), paused.into()],
            )?;
            Ok(())
        });
    }

    pub fn video_is_eof(handle: i64) -> bool {
        if handle == 0 {
            return true;
        }
        with_bridge(|env, cls| {
            env.call_static_method(
                cls,
                jni_str!("isVideoDecoderEof"),
                jni_sig!("(J)Z"),
                &[handle.into()],
            )?
            .z()
        })
        .unwrap_or(true)
    }

    pub fn video_stop(handle: i64) {
        if handle == 0 {
            return;
        }
        let _ = with_bridge(|env, cls| {
            env.call_static_method(
                cls,
                jni_str!("stopVideoDecoder"),
                jni_sig!("(J)V"),
                &[handle.into()],
            )?;
            Ok(())
        });
    }

    pub fn install_update_apk(path: &str) {
        let _ = with_bridge(|env, cls| {
            let jpath = JString::new(env, path)?;
            env.call_static_method(
                cls,
                jni_str!("installApk"),
                jni_sig!("(Ljava/lang/String;)V"),
                &[(&jpath).into()],
            )?;
            Ok(())
        });
    }

    pub fn reset_ime_buffer() {
        let _ = with_bridge(|env, cls| {
            env.call_static_method(cls, jni_str!("resetImeBuffer"), jni_sig!("()V"), &[])?;
            Ok(())
        });
    }

    pub fn record_crash_log(message: &str) {
        let _ = with_bridge(|env, cls| {
            let jmsg = JString::new(env, message)?;
            env.call_static_method(
                cls,
                jni_str!("recordCrashLog"),
                jni_sig!("(Ljava/lang/String;)V"),
                &[(&jmsg).into()],
            )?;
            Ok(())
        });
    }

    pub fn sync_car_state(
        catalog_json: &str,
        enabled: bool,
        show_downloads: bool,
        show_playlists: bool,
        show_queue: bool,
        show_artwork: bool,
    ) {
        let _ = with_bridge(|env, cls| {
            let jjson = JString::new(env, catalog_json)?;
            env.call_static_method(
                cls,
                jni_str!("updateCarCatalog"),
                jni_sig!("(Ljava/lang/String;ZZZZZ)V"),
                &[
                    (&jjson).into(),
                    enabled.into(),
                    show_downloads.into(),
                    show_playlists.into(),
                    show_queue.into(),
                    show_artwork.into(),
                ],
            )?;
            Ok(())
        });
    }

    #[allow(dead_code)]
    fn _unused_marker(_: &JObject<'_>) {}
}

#[cfg(target_os = "android")]
pub use jni_imp::init_bridge;

pub fn device_name() -> String {
    #[cfg(target_os = "android")]
    {
        jni_imp::device_name()
    }
    #[cfg(not(target_os = "android"))]
    {
        "Android".to_string()
    }
}

pub fn publish_now_playing(
    meta: Option<&MediaMetadata>,
    is_playing: bool,
    position_ms: i64,
    speed: f32,
    artwork_bytes: Option<&[u8]>,
) {
    #[cfg(target_os = "android")]
    jni_imp::publish_now_playing(meta, is_playing, position_ms, speed, artwork_bytes);
    #[cfg(not(target_os = "android"))]
    let _ = (meta, is_playing, position_ms, speed, artwork_bytes);
}

pub fn launch_google_login() {
    #[cfg(target_os = "android")]
    jni_imp::launch_google_login();
}

pub fn launch_qr_scanner() {
    #[cfg(target_os = "android")]
    jni_imp::launch_qr_scanner();
}

pub fn launch_discord_oauth(url: &str) -> bool {
    #[cfg(target_os = "android")]
    {
        jni_imp::launch_discord_oauth(url)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = url;
        false
    }
}

pub fn open_external_url(url: &str) {
    #[cfg(target_os = "android")]
    jni_imp::open_external_url(url);
    #[cfg(not(target_os = "android"))]
    let _ = url;
}

pub fn set_multicast_lock(active: bool) {
    #[cfg(target_os = "android")]
    jni_imp::set_multicast_lock(active);
    #[cfg(not(target_os = "android"))]
    let _ = active;
}

pub fn launch_google_hum_search() -> bool {
    #[cfg(target_os = "android")]
    {
        jni_imp::launch_google_hum_search()
    }
    #[cfg(not(target_os = "android"))]
    {
        false
    }
}

pub fn move_task_to_back() {
    #[cfg(target_os = "android")]
    jni_imp::move_task_to_back();
}

pub fn set_immersive_fullscreen(enabled: bool) {
    #[cfg(target_os = "android")]
    jni_imp::set_immersive_fullscreen(enabled);
    #[cfg(not(target_os = "android"))]
    let _ = enabled;
}

pub fn trigger_haptic() {
    #[cfg(target_os = "android")]
    jni_imp::trigger_haptic();
}

pub fn set_clipboard_text(text: &str) {
    #[cfg(target_os = "android")]
    jni_imp::set_clipboard_text(text);
    #[cfg(not(target_os = "android"))]
    let _ = text;
}

pub fn get_clipboard_text() -> Option<String> {
    #[cfg(target_os = "android")]
    {
        jni_imp::get_clipboard_text()
    }
    #[cfg(not(target_os = "android"))]
    {
        None
    }
}

pub fn pick_open_file(mime: &str) -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        jni_imp::pick_document(0, "", mime)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = mime;
        None
    }
}

pub fn pick_save_file(default_name: &str, mime: &str) -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        jni_imp::pick_document(1, default_name, mime)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = (default_name, mime);
        None
    }
}

pub fn pick_image_file() -> Option<PathBuf> {
    pick_open_file("image/*")
}

pub fn pick_folder() -> Option<PathBuf> {
    #[cfg(target_os = "android")]
    {
        jni_imp::pick_document(2, "", "")
    }
    #[cfg(not(target_os = "android"))]
    {
        None
    }
}

pub fn capture_mic_pcm(duration_ms: u32) -> Result<Vec<f32>, String> {
    #[cfg(target_os = "android")]
    {
        jni_imp::capture_mic_pcm(duration_ms)
    }
    #[cfg(not(target_os = "android"))]
    {
        let _ = duration_ms;
        Err("Android microphone bridge is only available on Android".to_string())
    }
}

pub fn install_update_apk(path: &str) {
    #[cfg(target_os = "android")]
    jni_imp::install_update_apk(path);
    #[cfg(not(target_os = "android"))]
    let _ = path;
}

pub fn reset_ime_buffer() {
    #[cfg(target_os = "android")]
    jni_imp::reset_ime_buffer();
}

pub fn record_crash_log(message: &str) {
    #[cfg(target_os = "android")]
    jni_imp::record_crash_log(message);
    #[cfg(not(target_os = "android"))]
    let _ = message;
}

pub fn sync_car_state(
    catalog_json: &str,
    enabled: bool,
    show_downloads: bool,
    show_playlists: bool,
    show_queue: bool,
    show_artwork: bool,
) {
    #[cfg(target_os = "android")]
    jni_imp::sync_car_state(
        catalog_json,
        enabled,
        show_downloads,
        show_playlists,
        show_queue,
        show_artwork,
    );
    #[cfg(not(target_os = "android"))]
    let _ = (
        catalog_json,
        enabled,
        show_downloads,
        show_playlists,
        show_queue,
        show_artwork,
    );
}

#[cfg_attr(not(target_os = "android"), allow(dead_code))]
const I420_PACKET_MAGIC: u32 = 0x3032_3449;

/// Fast fixed-point planar I420 -> tightly packed RGBA8 converter with optional scaling.
#[allow(clippy::too_many_arguments)]
pub fn i420_to_rgba_scale(
    y_plane: &[u8],
    u_plane: &[u8],
    v_plane: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
    bt709: bool,
) -> Vec<u8> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Vec::new();
    }
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;
    let chroma_w = sw.div_ceil(2);
    let chroma_h = sh.div_ceil(2);
    if y_plane.len() < sw.saturating_mul(sh)
        || u_plane.len() < chroma_w.saturating_mul(chroma_h)
        || v_plane.len() < chroma_w.saturating_mul(chroma_h)
    {
        return Vec::new();
    }

    let mut out = vec![0_u8; dw.saturating_mul(dh).saturating_mul(4)];
    let (cr_v, cg_u, cg_v, cb_u) = if bt709 {
        (459_i32, 55_i32, 136_i32, 541_i32)
    } else {
        (409_i32, 100_i32, 208_i32, 516_i32)
    };

    if sw == dw && sh == dh {
        for sy in 0..sh {
            let y_row = &y_plane[sy * sw..(sy + 1) * sw];
            let cy = (sy >> 1) * chroma_w;
            let u_row = &u_plane[cy..cy + chroma_w];
            let v_row = &v_plane[cy..cy + chroma_w];
            let dst_row = &mut out[sy * dw * 4..(sy + 1) * dw * 4];
            for (sx, px) in dst_row.chunks_exact_mut(4).enumerate() {
                let c = (i32::from(y_row[sx]) - 16).max(0);
                let cx = sx >> 1;
                let d = i32::from(u_row[cx]) - 128;
                let e = i32::from(v_row[cx]) - 128;
                let y298 = 298 * c;
                let r = ((y298 + cr_v * e + 128) >> 8).clamp(0, 255) as u8;
                let g = ((y298 - cg_u * d - cg_v * e + 128) >> 8).clamp(0, 255) as u8;
                let b = ((y298 + cb_u * d + 128) >> 8).clamp(0, 255) as u8;
                px[0] = r;
                px[1] = g;
                px[2] = b;
                px[3] = 255;
            }
        }
        return out;
    }

    let x_map: Vec<(usize, usize)> = (0..dw)
        .map(|dx| {
            let sx = ((dx * sw) / dw).min(sw - 1);
            (sx, sx >> 1)
        })
        .collect();
    for dy in 0..dh {
        let sy = ((dy * sh) / dh).min(sh - 1);
        let y_row = &y_plane[sy * sw..(sy + 1) * sw];
        let cy = (sy >> 1) * chroma_w;
        let u_row = &u_plane[cy..cy + chroma_w];
        let v_row = &v_plane[cy..cy + chroma_w];
        let dst_row = &mut out[dy * dw * 4..(dy + 1) * dw * 4];
        for (px, &(sx, cx)) in dst_row.chunks_exact_mut(4).zip(x_map.iter()) {
            let c = (i32::from(y_row[sx]) - 16).max(0);
            let d = i32::from(u_row[cx]) - 128;
            let e = i32::from(v_row[cx]) - 128;
            let y298 = 298 * c;
            let r = ((y298 + cr_v * e + 128) >> 8).clamp(0, 255) as u8;
            let g = ((y298 - cg_u * d - cg_v * e + 128) >> 8).clamp(0, 255) as u8;
            let b = ((y298 + cb_u * d + 128) >> 8).clamp(0, 255) as u8;
            px[0] = r;
            px[1] = g;
            px[2] = b;
            px[3] = 255;
        }
    }
    out
}

#[derive(Debug)]
pub struct AndroidMediaCodecDecoder {
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    handle: i64,
}

impl AndroidMediaCodecDecoder {
    pub fn start(
        url: &str,
        user_agent: Option<&str>,
        max_w: u32,
        max_h: u32,
        start_ms: i64,
        loop_playback: bool,
    ) -> Result<Self, String> {
        Self::start_with_options(
            url,
            user_agent,
            max_w,
            max_h,
            0,
            start_ms,
            start_ms > 0,
            24,
            loop_playback,
        )
    }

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
        #[cfg(target_os = "android")]
        {
            let handle = jni_imp::video_start(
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
            if handle == 0 {
                Err("Failed to start Android MediaCodec decoder".to_string())
            } else {
                Ok(Self { handle })
            }
        }
        #[cfg(not(target_os = "android"))]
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
            Err("Android MediaCodec decoder unavailable outside Android".to_string())
        }
    }

    pub fn poll_frame(&self) -> Option<(u32, u32, i64, Vec<u8>)> {
        #[cfg(target_os = "android")]
        {
            jni_imp::video_poll_frame(self.handle)
        }
        #[cfg(not(target_os = "android"))]
        {
            None
        }
    }

    pub fn seek_ms(&self, ms: i64) {
        #[cfg(target_os = "android")]
        jni_imp::video_seek(self.handle, ms);
        #[cfg(not(target_os = "android"))]
        let _ = ms;
    }

    pub fn set_paused(&self, paused: bool) {
        #[cfg(target_os = "android")]
        jni_imp::video_set_paused(self.handle, paused);
        #[cfg(not(target_os = "android"))]
        let _ = paused;
    }

    pub fn is_eof(&self) -> bool {
        #[cfg(target_os = "android")]
        {
            jni_imp::video_is_eof(self.handle)
        }
        #[cfg(not(target_os = "android"))]
        {
            true
        }
    }
}

impl Drop for AndroidMediaCodecDecoder {
    fn drop(&mut self) {
        #[cfg(target_os = "android")]
        if self.handle != 0 {
            jni_imp::video_stop(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_insets_clamp_non_negative_and_roundtrip() {
        set_safe_insets(AndroidSafeInsets {
            top: 44.0,
            right: 0.0,
            bottom: 24.0,
            left: -8.0,
            ime_bottom: 280.0,
        });
        let got = safe_insets();
        assert_eq!(got.top, 44.0);
        assert_eq!(got.bottom, 24.0);
        assert_eq!(got.left, 0.0);
        assert_eq!(got.ime_bottom, 280.0);
        set_safe_insets(AndroidSafeInsets::default());
    }

    #[test]
    fn audio_focus_codes_and_media_event_queue_roundtrip() {
        assert_eq!(
            AndroidAudioFocus::from_code(1),
            Some(AndroidAudioFocus::Gain)
        );
        assert_eq!(
            AndroidAudioFocus::from_code(-1),
            Some(AndroidAudioFocus::Loss)
        );
        assert_eq!(
            AndroidAudioFocus::from_code(-2),
            Some(AndroidAudioFocus::LossTransient)
        );
        assert_eq!(
            AndroidAudioFocus::from_code(-3),
            Some(AndroidAudioFocus::LossTransientCanDuck)
        );
        assert_eq!(
            AndroidAudioFocus::from_code(-4),
            Some(AndroidAudioFocus::BecomingNoisy)
        );
        assert_eq!(AndroidAudioFocus::from_code(99), None);

        let _ = drain_media_events();
        push_media_event(AndroidMediaEvent::Command(MediaCommand::PlayPause));
        push_media_event(AndroidMediaEvent::SeekTo(12_345));
        push_media_event(AndroidMediaEvent::BackPressed);
        let events = drain_media_events();
        assert_eq!(
            events,
            vec![
                AndroidMediaEvent::Command(MediaCommand::PlayPause),
                AndroidMediaEvent::SeekTo(12_345),
                AndroidMediaEvent::BackPressed,
            ]
        );
    }

    #[test]
    fn i420_to_rgba_scale_converts_colors_and_downscales() {
        // 4x4 limited-range white (Y=235, U=128, V=128) -> (255, 255, 255, 255)
        let y_white = vec![235_u8; 16];
        let u_neutral = vec![128_u8; 4];
        let v_neutral = vec![128_u8; 4];
        let rgba_white = i420_to_rgba_scale(&y_white, &u_neutral, &v_neutral, 4, 4, 2, 2, false);
        assert_eq!(rgba_white.len(), 2 * 2 * 4);
        assert_eq!(&rgba_white[0..4], &[255, 255, 255, 255]);

        // 2x2 limited-range black (Y=16, U=128, V=128) -> (0, 0, 0, 255)
        let y_black = vec![16_u8; 4];
        let u_black = vec![128_u8; 1];
        let v_black = vec![128_u8; 1];
        let rgba_black = i420_to_rgba_scale(&y_black, &u_black, &v_black, 2, 2, 2, 2, true);
        assert_eq!(&rgba_black[0..4], &[0, 0, 0, 255]);

        // 2x2 saturated red-ish (Y=81, U=90, V=240)
        let y_red = vec![81_u8; 4];
        let u_red = vec![90_u8; 1];
        let v_red = vec![240_u8; 1];
        let rgba_red = i420_to_rgba_scale(&y_red, &u_red, &v_red, 2, 2, 2, 2, false);
        assert!(rgba_red[0] > 230);
        assert!(rgba_red[1] < 30);
        assert!(rgba_red[2] < 30);
        assert_eq!(rgba_red[3], 255);
    }

    #[test]
    fn initial_window_size_dp_round_trips_and_rejects_invalid() {
        set_initial_window_size_dp(392.7, 875.6);
        assert_eq!(initial_window_size_dp(), Some((392.7, 875.6)));
        // Invalid or tiny values must not overwrite a valid initial size.
        set_initial_window_size_dp(f32::NAN, 800.0);
        set_initial_window_size_dp(10.0, 10.0);
        assert_eq!(initial_window_size_dp(), Some((392.7, 875.6)));
    }

    #[test]
    fn android_graphics_tier_classifies_low_medium_and_high_devices() {
        // Low-end: Helio G85 (MT6769) even with 6GB RAM stays Low
        assert_eq!(
            classify_android_graphics_tier(6144, 8, false, 0, "MT6769V/CZ Helio G85 arm64-v8a", 90),
            AndroidGraphicsTier::Low
        );
        // Low-RAM flag or <4.2 GB RAM stays Low
        assert_eq!(
            classify_android_graphics_tier(8192, 8, true, 0, "SM8550", 120),
            AndroidGraphicsTier::Low
        );
        assert_eq!(
            classify_android_graphics_tier(3800, 8, false, 0, "MT6877", 60),
            AndroidGraphicsTier::Low
        );
        // Mid-range: Dimensity 7050 / 6GB / 60Hz -> Medium
        assert_eq!(
            classify_android_graphics_tier(6144, 8, false, 0, "MT6877V/TTZA arm64-v8a", 60),
            AndroidGraphicsTier::Medium
        );
        // High-end: Snapdragon 8 Gen 3, MediaPerformanceClass 33, WSA x86_64
        assert_eq!(
            classify_android_graphics_tier(12288, 8, false, 0, "SM8650 arm64-v8a", 120),
            AndroidGraphicsTier::High
        );
        assert_eq!(
            classify_android_graphics_tier(8192, 8, false, 33, "GenericSoC", 60),
            AndroidGraphicsTier::High
        );
        assert_eq!(
            classify_android_graphics_tier(
                8192,
                8,
                false,
                0,
                "Microsoft Corporation Subsystem for Android(TM) x86_64",
                60
            ),
            AndroidGraphicsTier::High
        );
        // Refresh-rate bump recomputes tier cleanly from stored profile
        let _ = set_hardware_profile(8192, 8, false, 0, "MidSoC arm64-v8a");
        set_display_refresh_hz(60);
        assert_eq!(graphics_tier(), AndroidGraphicsTier::Medium);
        set_display_refresh_hz(120);
        assert_eq!(graphics_tier(), AndroidGraphicsTier::High);
    }
}
