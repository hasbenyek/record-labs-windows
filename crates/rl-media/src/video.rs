//! Minimal decode-only video / animated artwork RGBA frame pipeline with strict memory guard
//! and A/V sync decision logic matching `MusicVideoDecoder.kt`.

use std::collections::VecDeque;
use std::io::Read;
#[cfg(windows)]
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde::{Deserialize, Serialize};

const DEFAULT_MAX_MEMORY_BYTES: usize = 24 * 1024 * 1024;
const DEFAULT_MAX_FRAMES: usize = 5;

fn default_max_frames() -> usize {
    DEFAULT_MAX_FRAMES
}

/// Decoded RGBA8 video / animated-artwork frame ready to upload to a GPU texture (`wgpu`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrameRgba {
    pub width: u32,
    pub height: u32,
    pub pts_ms: i64,
    pub rgba: Vec<u8>,
}

impl VideoFrameRgba {
    pub fn byte_len(&self) -> usize {
        self.rgba.len()
    }
}

/// Configuration for the decode-only video / animated artwork decoder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VideoDecoderConfig {
    pub max_width: u32,
    pub max_height: u32,
    pub target_fps: u32,
    pub loop_playback: bool,
    pub max_memory_bytes: usize,
    #[serde(default = "default_max_frames")]
    pub max_frames: usize,
    #[serde(default)]
    pub user_agent: Option<String>,
}

impl Default for VideoDecoderConfig {
    fn default() -> Self {
        Self {
            max_width: 1280,
            max_height: 720,
            target_fps: 30,
            loop_playback: false,
            max_memory_bytes: DEFAULT_MAX_MEMORY_BYTES,
            max_frames: DEFAULT_MAX_FRAMES,
            user_agent: None,
        }
    }
}

/// Computes natural even RGBA dimensions fitting `(src_w, src_h)` within `(max_w, max_h)`
/// so `ffmpeg` produces no black letterbox padding bars.
pub fn fit_video_dimensions(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if src_w == 0 || src_h == 0 {
        return (max_w.clamp(64, 1920) & !1, max_h.clamp(64, 1080) & !1);
    }
    let scale = (max_w as f64 / src_w as f64)
        .min(max_h as f64 / src_h as f64)
        .min(1.0);
    let w = (((src_w as f64 * scale).round() as u32) & !1).clamp(64, 1920);
    let h = (((src_h as f64 * scale).round() as u32) & !1).clamp(64, 1080);
    (w, h)
}

/// A/V synchronization action matching `MusicVideoDecoder.kt`:
/// holds ahead pictures, freezes last picture past shorter video end, and seeks/restarts on drift.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VideoSyncAction {
    HoldFrame,
    AdvanceFrame,
    SeekToFragmentMs(i64),
    EndOfStream,
}

/// Decides how the video picture stays aligned to the audio clock `audio_pos_ms`.
pub fn compute_video_sync_action(
    audio_pos_ms: i64,
    video_pos_ms: i64,
    duration_ms: i64,
    is_playing: bool,
) -> VideoSyncAction {
    if duration_ms > 0 && audio_pos_ms >= duration_ms {
        return VideoSyncAction::EndOfStream;
    }
    if !is_playing {
        return VideoSyncAction::HoldFrame;
    }
    let lead_ms = video_pos_ms.saturating_sub(audio_pos_ms);
    if lead_ms > 4_000 {
        return VideoSyncAction::SeekToFragmentMs(audio_pos_ms.max(0));
    }
    if lead_ms > 80 {
        return VideoSyncAction::HoldFrame;
    }
    let lag_ms = audio_pos_ms.saturating_sub(video_pos_ms);
    if lag_ms > 1_500 {
        return VideoSyncAction::SeekToFragmentMs(audio_pos_ms.max(0));
    }
    VideoSyncAction::AdvanceFrame
}

/// Paced A/V sync decision for live UI polling (`MusicVideoDecoder.kt` parity):
/// prevents 60fps burst-popping when `lead_ms` is between `18ms` and `80ms`, and allows
/// buffered frame catch-up up to `4000ms` lag before restarting FFmpeg.
pub fn compute_video_sync_action_paced(
    audio_pos_ms: i64,
    video_pos_ms: i64,
    duration_ms: i64,
    is_playing: bool,
) -> VideoSyncAction {
    if duration_ms > 0 && audio_pos_ms >= duration_ms {
        return VideoSyncAction::EndOfStream;
    }
    if !is_playing {
        return VideoSyncAction::HoldFrame;
    }
    let lead_ms = video_pos_ms.saturating_sub(audio_pos_ms);
    if lead_ms > 4_000 {
        return VideoSyncAction::SeekToFragmentMs(audio_pos_ms.max(0));
    }
    if lead_ms > 18 {
        return VideoSyncAction::HoldFrame;
    }
    let lag_ms = audio_pos_ms.saturating_sub(video_pos_ms);
    if lag_ms > 4_000 {
        return VideoSyncAction::SeekToFragmentMs(audio_pos_ms.max(0));
    }
    VideoSyncAction::AdvanceFrame
}

/// Bounded FIFO buffer enforcing both max frame count and max cumulative byte ceiling.
#[derive(Debug)]
pub struct VideoMemoryGuard {
    frames: VecDeque<VideoFrameRgba>,
    total_bytes: usize,
    max_frames: usize,
    max_bytes: usize,
}

impl VideoMemoryGuard {
    pub fn new(max_frames: usize, max_bytes: usize) -> Self {
        Self {
            frames: VecDeque::with_capacity(max_frames.max(1)),
            total_bytes: 0,
            max_frames: max_frames.max(1),
            max_bytes: max_bytes.max(1024),
        }
    }

    pub fn default_guarded() -> Self {
        Self::new(DEFAULT_MAX_FRAMES, DEFAULT_MAX_MEMORY_BYTES)
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Pushes a decoded frame, evicting oldest frames until both count and byte limits hold.
    /// Returns `false` if a single frame exceeds `max_bytes`.
    pub fn push(&mut self, frame: VideoFrameRgba) -> bool {
        let incoming_bytes = frame.byte_len();
        if incoming_bytes > self.max_bytes {
            return false;
        }
        while self.frames.len() >= self.max_frames
            || self.total_bytes.saturating_add(incoming_bytes) > self.max_bytes
        {
            if let Some(dropped) = self.frames.pop_front() {
                self.total_bytes = self.total_bytes.saturating_sub(dropped.byte_len());
            } else {
                break;
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(incoming_bytes);
        self.frames.push_back(frame);
        true
    }

    pub fn pop_front(&mut self) -> Option<VideoFrameRgba> {
        let frame = self.frames.pop_front()?;
        self.total_bytes = self.total_bytes.saturating_sub(frame.byte_len());
        Some(frame)
    }

    pub fn latest(&self) -> Option<&VideoFrameRgba> {
        self.frames.back()
    }

    pub fn front(&self) -> Option<&VideoFrameRgba> {
        self.frames.front()
    }

    pub fn clear(&mut self) {
        self.frames.clear();
        self.total_bytes = 0;
    }
}

static HWACCEL_BLACKLISTED: AtomicBool = AtomicBool::new(false);

fn hwaccel_disabled_by_env() -> bool {
    std::env::var("RL_FFMPEG_NO_HWACCEL")
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

fn push_unique_path(out: &mut Vec<PathBuf>, p: PathBuf) {
    if !out.iter().any(|existing| existing == &p) {
        out.push(p);
    }
}

/// Ordered candidate locations for locating the `ffmpeg` binary on the host machine.
pub(crate) fn ffmpeg_candidate_paths_with(
    exe_dir: Option<&std::path::Path>,
    local_app_data: Option<&str>,
    user_profile: Option<&str>,
    path_var: Option<&str>,
) -> Vec<PathBuf> {
    let exe_name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let mut out = Vec::new();
    if let Some(dir) = exe_dir {
        push_unique_path(&mut out, dir.join(exe_name));
        push_unique_path(&mut out, dir.join("bin").join(exe_name));
    }
    if cfg!(windows)
        && let Some(local) = local_app_data.map(str::trim).filter(|s| !s.is_empty())
    {
        push_unique_path(
            &mut out,
            PathBuf::from(local)
                .join("RecordLabs")
                .join("bin")
                .join(exe_name),
        );
    }
    if let Some(pv) = path_var {
        for dir in std::env::split_paths(pv) {
            if !dir.as_os_str().is_empty() {
                push_unique_path(&mut out, dir.join(exe_name));
            }
        }
    }
    if cfg!(windows) {
        if let Some(local) = local_app_data.map(str::trim).filter(|s| !s.is_empty()) {
            push_unique_path(
                &mut out,
                PathBuf::from(local)
                    .join("Microsoft")
                    .join("WinGet")
                    .join("Links")
                    .join(exe_name),
            );
        }
        if let Some(home) = user_profile.map(str::trim).filter(|s| !s.is_empty()) {
            push_unique_path(
                &mut out,
                PathBuf::from(home)
                    .join("scoop")
                    .join("shims")
                    .join(exe_name),
            );
        }
        push_unique_path(
            &mut out,
            PathBuf::from(r"C:\ProgramData\chocolatey\bin\ffmpeg.exe"),
        );
        push_unique_path(&mut out, PathBuf::from(r"C:\ffmpeg\bin\ffmpeg.exe"));
        push_unique_path(
            &mut out,
            PathBuf::from(r"C:\Program Files\ffmpeg\bin\ffmpeg.exe"),
        );
    } else if cfg!(target_os = "macos") {
        push_unique_path(&mut out, PathBuf::from("/opt/homebrew/bin/ffmpeg"));
        push_unique_path(&mut out, PathBuf::from("/usr/local/bin/ffmpeg"));
    } else {
        push_unique_path(&mut out, PathBuf::from("/usr/bin/ffmpeg"));
        push_unique_path(&mut out, PathBuf::from("/usr/local/bin/ffmpeg"));
    }
    out
}

/// Locates `ffmpeg` alongside the executable, in app data, on `PATH`, or in common OS
/// install locations. Caches positive hits in O(1) while re-probing if previously missing.
pub fn find_ffmpeg_binary() -> Option<PathBuf> {
    static FFMPEG_BIN: Mutex<Option<PathBuf>> = Mutex::new(None);
    if let Ok(guard) = FFMPEG_BIN.lock()
        && let Some(ref cached) = *guard
        && cached.is_file()
    {
        return Some(cached.clone());
    }
    let exe_path = std::env::current_exe().ok();
    let exe_dir = exe_path.as_deref().and_then(|p| p.parent());
    let local_app_data = std::env::var("LOCALAPPDATA").ok();
    let user_profile = std::env::var("USERPROFILE").ok();
    let path_var = std::env::var("PATH").ok();
    let found = ffmpeg_candidate_paths_with(
        exe_dir,
        local_app_data.as_deref(),
        user_profile.as_deref(),
        path_var.as_deref(),
    )
    .into_iter()
    .find(|p| p.is_file());
    if let Some(ref bin) = found
        && let Ok(mut guard) = FFMPEG_BIN.lock()
    {
        *guard = Some(bin.clone());
    }
    found
}

/// Generates a deterministic RGBA8 checkerboard gradient frame for tests and GPU shader verification.
pub fn generate_test_rgba_frame(width: u32, height: u32, pts_ms: i64) -> VideoFrameRgba {
    let w = width.clamp(1, 4096);
    let h = height.clamp(1, 4096);
    let mut rgba = Vec::with_capacity((w as usize) * (h as usize) * 4);
    let phase = ((pts_ms / 33) & 0xFF) as u8;
    for y in 0..h {
        for x in 0..w {
            let r = ((x.saturating_mul(255) / w.max(1)) as u8).wrapping_add(phase);
            let g = (y.saturating_mul(255) / h.max(1)) as u8;
            let b = ((x ^ y) & 0xFF) as u8;
            rgba.push(r);
            rgba.push(g);
            rgba.push(b);
            rgba.push(255);
        }
    }
    VideoFrameRgba {
        width: w,
        height: h,
        pts_ms,
        rgba,
    }
}

/// Decode-only `ffmpeg` subprocess feeding fixed-size RGBA8 frames into a [`VideoMemoryGuard`].
pub struct FfmpegVideoDecoder {
    child: Arc<Mutex<Option<Child>>>,
    guard: Arc<Mutex<VideoMemoryGuard>>,
    wake_cv: Arc<Condvar>,
    buf_pool: Arc<Mutex<Vec<Vec<u8>>>>,
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    eof_flag: Arc<AtomicBool>,
    last_error: Arc<Mutex<Option<String>>>,
    reader_thread: Option<JoinHandle<()>>,
    stderr_thread: Option<JoinHandle<()>>,
    config: VideoDecoderConfig,
}

/// Returns `true` if `input_url_or_path` points to an existing local file rather than an HTTP/loopback stream.
pub fn is_local_file_input(input_url_or_path: &str) -> bool {
    !input_url_or_path.starts_with("http://")
        && !input_url_or_path.starts_with("https://")
        && std::path::Path::new(input_url_or_path).is_file()
}

/// Build the FFmpeg `-vf` filter graph string for either Music Video playback or
/// looping animated artwork.
///
/// Music Video (`!config.loop_playback`) keeps timestamp pass-through (`PTS-STARTPTS`)
/// and `fast_bilinear` scaling, whereas looped animated artwork (`config.loop_playback`)
/// generates strictly monotonic frame-index PTS across `-stream_loop -1` boundaries so
/// FFmpeg's `fps` filter never stalls or drops frames when a loop wraps.
pub fn build_video_filter(config: &VideoDecoderConfig, out_w: u32, out_h: u32, fps: u32) -> String {
    build_video_filter_for_input(config, false, out_w, out_h, fps)
}

/// Builds the FFmpeg `-vf` filter graph string, using clean `PTS-STARTPTS` when looping a
/// finite local file pass (`is_local_file = true`) so FFmpeg flushes every trailing frame
/// cleanly at EOF without truncating loop duration.
pub fn build_video_filter_for_input(
    config: &VideoDecoderConfig,
    is_local_file: bool,
    out_w: u32,
    out_h: u32,
    fps: u32,
) -> String {
    let scale_flags = if config.loop_playback {
        "bilinear"
    } else {
        "fast_bilinear"
    };
    if config.loop_playback && !is_local_file {
        format!(
            "setpts=N/(if(isnan(FRAME_RATE)\\,30\\,FRAME_RATE)*TB),fps={fps},scale={out_w}:{out_h}:flags={scale_flags}"
        )
    } else {
        format!("setpts=PTS-STARTPTS,fps={fps},scale={out_w}:{out_h}:flags={scale_flags}")
    }
}

/// Returns FFmpeg thread count (`"1"` for lightweight looped animated artwork, `"2"` for full video).
pub(crate) fn ffmpeg_thread_count_for(config: &VideoDecoderConfig) -> &'static str {
    if config.loop_playback { "1" } else { "2" }
}

/// Returns whether FFmpeg should attempt OS-native hardware acceleration for this decode mode.
pub(crate) fn should_use_ffmpeg_hwaccel(target_os: &str, loop_playback: bool) -> bool {
    match target_os {
        "linux" | "macos" | "windows" => !loop_playback,
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_ffmpeg_child(
    bin: &std::path::Path,
    input_url_or_path: &str,
    pts_base_ms: i64,
    intra_frag_seek_ms: i64,
    seek_input: bool,
    config: &VideoDecoderConfig,
    out_w: u32,
    out_h: u32,
    fps: u32,
    use_local_loop: bool,
    use_hwaccel: bool,
    last_error: &Arc<Mutex<Option<String>>>,
) -> Result<(Child, std::process::ChildStdout), String> {
    let filter = build_video_filter_for_input(config, use_local_loop, out_w, out_h, fps);
    let is_loopback = input_url_or_path.contains("127.0.0.1");
    // Local loopback fMP4 streams already contain `moov` at offset 0 and clean fragments, so
    // 128 KiB / 250ms probing + `-seekable 0` starts decode 3-5x faster without multi-Range scans.
    let (probesize, analyze_us) = if use_local_loop || (!seek_input && is_loopback) {
        ("131072", "250000")
    } else {
        ("1048576", "1000000")
    };

    let mut cmd = Command::new(bin);
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000);
    cmd.arg("-hide_banner")
        .arg("-loglevel")
        .arg("error")
        .arg("-threads")
        .arg(ffmpeg_thread_count_for(config))
        .arg("-filter_threads")
        .arg("1")
        .arg("-probesize")
        .arg(probesize)
        .arg("-analyzeduration")
        .arg(analyze_us);
    if use_hwaccel {
        #[cfg(target_os = "windows")]
        cmd.arg("-hwaccel").arg("d3d11va");
        #[cfg(target_os = "linux")]
        cmd.arg("-hwaccel").arg("auto");
        #[cfg(target_os = "macos")]
        cmd.arg("-hwaccel").arg("videotoolbox");
    }
    if config.loop_playback && !use_local_loop {
        cmd.arg("-fflags").arg("+discardcorrupt+genpts");
    }
    if input_url_or_path.starts_with("http://") || input_url_or_path.starts_with("https://") {
        cmd.arg("-rw_timeout").arg("10000000");
        if is_loopback && !seek_input {
            cmd.arg("-seekable").arg("0");
        } else if !is_loopback {
            cmd.arg("-reconnect")
                .arg("1")
                .arg("-reconnect_streamed")
                .arg("1")
                .arg("-reconnect_delay_max")
                .arg("2");
        }
    }
    if let Some(ref ua) = config.user_agent
        && !ua.trim().is_empty()
        && input_url_or_path.starts_with("http")
    {
        cmd.arg("-user_agent").arg(ua);
    }
    if config.loop_playback && !use_local_loop {
        cmd.arg("-stream_loop").arg("-1");
    }
    let base_clamped = pts_base_ms.max(0);
    if seek_input && base_clamped > 0 {
        let secs = format!("{:.3}", (base_clamped as f64) / 1000.0);
        cmd.arg("-ss").arg(secs);
    }
    cmd.arg("-i").arg(input_url_or_path);
    if intra_frag_seek_ms > 0 {
        let secs = format!("{:.3}", (intra_frag_seek_ms as f64) / 1000.0);
        cmd.arg("-ss").arg(secs);
    }
    cmd.arg("-an")
        .arg("-sn")
        .arg("-vf")
        .arg(&filter)
        .arg("-f")
        .arg("rawvideo")
        .arg("-pix_fmt")
        .arg("rgba")
        .arg("pipe:1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn ffmpeg decoder: {e}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ffmpeg child stdout unavailable".to_string())?;
    if let Some(mut err_pipe) = child.stderr.take() {
        let err_c = Arc::clone(last_error);
        let _ = thread::Builder::new()
            .name("rl-ffmpeg-stderr".into())
            .spawn(move || {
                let mut msg = String::new();
                let mut buf = [0_u8; 1024];
                while let Ok(n) = err_pipe.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    if msg.len() < 4096 {
                        msg.push_str(&String::from_utf8_lossy(&buf[..n]));
                    }
                }
                let trimmed = msg.trim();
                if !trimmed.is_empty()
                    && let Ok(mut g) = err_c.lock()
                {
                    *g = Some(trimmed.to_string());
                }
            });
    }
    Ok((child, stdout))
}

impl FfmpegVideoDecoder {
    /// Spawns `ffmpeg` decoding `input_url_or_path` scaled inside `max_width x max_height` to
    /// raw RGBA frames on stdout.
    pub fn start(input_url_or_path: &str, config: VideoDecoderConfig) -> Result<Self, String> {
        Self::start_with_options(input_url_or_path, 0, 0, true, config)
    }

    pub fn start_at_ms(
        input_url_or_path: &str,
        start_ms: i64,
        config: VideoDecoderConfig,
    ) -> Result<Self, String> {
        Self::start_with_options(input_url_or_path, start_ms, start_ms, true, config)
    }

    /// Starts `ffmpeg` on either a fragment-aligned loopback stream (`seek_input = false`,
    /// `pts_base_ms = frag.start_ms`, `target_start_ms = audio_pos_ms`) or a direct CDN/file
    /// (`seek_input = true`, passing `-ss` before `-i`).
    pub fn start_with_options(
        input_url_or_path: &str,
        pts_base_ms: i64,
        target_start_ms: i64,
        seek_input: bool,
        config: VideoDecoderConfig,
    ) -> Result<Self, String> {
        let bin = find_ffmpeg_binary()
            .ok_or_else(|| "ffmpeg binary not found for video decoding".to_string())?;
        let out_w = config.max_width.clamp(64, 1920) & !1;
        let out_h = config.max_height.clamp(64, 1080) & !1;
        let fps = config.target_fps.clamp(1, 60);
        let max_frames = config.max_frames.clamp(2, 48);
        let pool_cap = max_frames.min(2);
        let use_local_loop = config.loop_playback && is_local_file_input(input_url_or_path);

        let base_clamped = pts_base_ms.max(0);
        let target_clamped = target_start_ms.max(base_clamped);
        let intra_frag_seek_ms = if !seek_input && target_clamped > base_clamped.saturating_add(100)
        {
            target_clamped - base_clamped
        } else {
            0
        };

        let last_error = Arc::new(Mutex::new(None::<String>));
        let initial_hwaccel = should_use_ffmpeg_hwaccel(std::env::consts::OS, config.loop_playback)
            && !HWACCEL_BLACKLISTED.load(Ordering::Relaxed)
            && !hwaccel_disabled_by_env();
        let (child, stdout) = spawn_ffmpeg_child(
            &bin,
            input_url_or_path,
            base_clamped,
            intra_frag_seek_ms,
            seek_input,
            &config,
            out_w,
            out_h,
            fps,
            use_local_loop,
            initial_hwaccel,
            &last_error,
        )?;

        let frame_bytes = (out_w as usize)
            .saturating_mul(out_h as usize)
            .saturating_mul(4);
        let guard = Arc::new(Mutex::new(VideoMemoryGuard::new(
            max_frames,
            config.max_memory_bytes.max(frame_bytes),
        )));
        let wake_cv = Arc::new(Condvar::new());
        let buf_pool = Arc::new(Mutex::new(Vec::<Vec<u8>>::with_capacity(pool_cap)));
        let child_arc = Arc::new(Mutex::new(Some(child)));
        let stop_flag = Arc::new(AtomicBool::new(false));
        let paused_flag = Arc::new(AtomicBool::new(false));
        let eof_flag = Arc::new(AtomicBool::new(false));

        let guard_c = Arc::clone(&guard);
        let wake_c = Arc::clone(&wake_cv);
        let pool_c = Arc::clone(&buf_pool);
        let child_c = Arc::clone(&child_arc);
        let err_c = Arc::clone(&last_error);
        let stop_c = Arc::clone(&stop_flag);
        let paused_c = Arc::clone(&paused_flag);
        let eof_c = Arc::clone(&eof_flag);
        let fps_i64 = i64::from(fps);
        let frame_pts_base = base_clamped.saturating_add(intra_frag_seek_ms);
        let skip_until_ms = target_clamped.saturating_sub(40);
        let input_owned = input_url_or_path.to_string();
        let cfg_clone = config.clone();

        let reader_thread = thread::Builder::new()
            .name("rl-ffmpeg-reader".into())
            .spawn(move || {
            let mut reader = stdout;
            let mut frame_index: i64 = 0;
            let mut pass_frames: u64 = 0;
            let mut use_hwaccel = initial_hwaccel;
            let first_frame_seen = Arc::new(AtomicBool::new(false));
            let watchdog_signal = Arc::new((Mutex::new(false), Condvar::new()));
            let _watchdog_guard = if initial_hwaccel {
                let first_c = Arc::clone(&first_frame_seen);
                let stop_w = Arc::clone(&stop_c);
                let child_w = Arc::clone(&child_c);
                let sig_w = Arc::clone(&watchdog_signal);
                let _ = thread::Builder::new()
                    .name("rl-ffmpeg-hw-watchdog".into())
                    .spawn(move || {
                        let (lock, cv) = &*sig_w;
                        let deadline = std::time::Instant::now() + Duration::from_millis(4_000);
                        let Ok(mut done) = lock.lock() else {
                            return;
                        };
                        while !*done
                            && !stop_w.load(Ordering::Acquire)
                            && !first_c.load(Ordering::Acquire)
                        {
                            let rem = deadline.saturating_duration_since(std::time::Instant::now());
                            if rem.is_zero() {
                                break;
                            }
                            let Ok((next, _)) = cv.wait_timeout(done, rem) else {
                                return;
                            };
                            done = next;
                        }
                        if !*done
                            && !stop_w.load(Ordering::Acquire)
                            && !first_c.load(Ordering::Acquire)
                        {
                            HWACCEL_BLACKLISTED.store(true, Ordering::Release);
                            if let Ok(mut cg) = child_w.lock()
                                && let Some(ref mut hung) = *cg
                            {
                                let _ = hung.kill();
                            }
                        }
                    });
                Some(watchdog_signal)
            } else {
                None
            };
            while !stop_c.load(Ordering::Relaxed) {
                let mut buf = match pool_c
                    .lock()
                    .ok()
                    .and_then(|mut p| p.pop())
                    .filter(|b| b.len() == frame_bytes)
                {
                    Some(b) => b,
                    None => {
                        let mut v = Vec::new();
                        if v.try_reserve_exact(frame_bytes).is_err() {
                            eof_c.store(true, Ordering::Release);
                            return;
                        }
                        v.resize(frame_bytes, 0);
                        v
                    }
                };
                let mut filled = 0;
                let mut pass_ended = false;
                while filled < frame_bytes && !stop_c.load(Ordering::Relaxed) {
                    match reader.read(&mut buf[filled..]) {
                        Ok(0) | Err(_) => {
                            pass_ended = true;
                            break;
                        }
                        Ok(n) => filled += n,
                    }
                }
                if stop_c.load(Ordering::Relaxed) {
                    if let Some(ref sig) = _watchdog_guard
                        && let Ok(mut g) = sig.0.lock()
                    {
                        *g = true;
                        sig.1.notify_all();
                    }
                    return;
                }
                if pass_ended || filled < frame_bytes {
                    if let Ok(mut cg) = child_c.lock()
                        && let Some(mut finished) = cg.take()
                    {
                        let _ = finished.wait();
                    }
                    let should_retry_sw = pass_frames == 0 && use_hwaccel;
                    if should_retry_sw {
                        use_hwaccel = false;
                        HWACCEL_BLACKLISTED.store(true, Ordering::Release);
                        if let Some(ref sig) = _watchdog_guard
                            && let Ok(mut g) = sig.0.lock()
                        {
                            *g = true;
                            sig.1.notify_all();
                        }
                    }
                    if should_retry_sw || (use_local_loop && pass_frames > 0) {
                        if let Ok((next_child, next_stdout)) = spawn_ffmpeg_child(
                            &bin,
                            &input_owned,
                            base_clamped,
                            intra_frag_seek_ms,
                            seek_input,
                            &cfg_clone,
                            out_w,
                            out_h,
                            fps,
                            use_local_loop,
                            use_hwaccel,
                            &err_c,
                        ) {
                            let mut next_child = Some(next_child);
                            let mut stored = false;
                            if let Ok(mut cg) = child_c.lock()
                                && !stop_c.load(Ordering::Acquire)
                            {
                                *cg = next_child.take();
                                stored = true;
                            }
                            if !stored {
                                if let Some(mut doomed) = next_child.take() {
                                    let _ = doomed.kill();
                                    let _ = doomed.wait();
                                }
                                return;
                            }
                            reader = next_stdout;
                            pass_frames = 0;
                            continue;
                        }
                    }
                    if let Some(ref sig) = _watchdog_guard
                        && let Ok(mut g) = sig.0.lock()
                    {
                        *g = true;
                        sig.1.notify_all();
                    }
                    eof_c.store(true, Ordering::Release);
                    return;
                }
                if !first_frame_seen.swap(true, Ordering::AcqRel)
                    && let Some(ref sig) = _watchdog_guard
                    && let Ok(mut g) = sig.0.lock()
                {
                    *g = true;
                    sig.1.notify_all();
                }
                pass_frames = pass_frames.saturating_add(1);
                let pts_ms =
                    frame_pts_base.saturating_add(frame_index.saturating_mul(1_000) / fps_i64);
                frame_index = frame_index.saturating_add(1);
                if pts_ms < skip_until_ms {
                    if let Ok(mut p) = pool_c.lock()
                        && p.len() < pool_cap
                    {
                        p.push(buf);
                    }
                    continue;
                }
                // Wait when buffer is full or paused (keeping at least 1 frame ready for preview)
                // instead of evicting unshown frames or drifting ahead of audio.
                let Ok(mut g) = guard_c.lock() else {
                    return;
                };
                loop {
                    if stop_c.load(Ordering::Relaxed) {
                        return;
                    }
                    let is_paused = paused_c.load(Ordering::Relaxed);
                    let cap_hit = if is_paused {
                        !g.is_empty()
                    } else {
                        g.len() >= max_frames
                            || g.total_bytes().saturating_add(frame_bytes) > g.max_bytes
                    };
                    if !cap_hit {
                        let frame = VideoFrameRgba {
                            width: out_w,
                            height: out_h,
                            pts_ms,
                            rgba: std::mem::take(&mut buf),
                        };
                        let _ = g.push(frame);
                        break;
                    }
                    g = match wake_c.wait_timeout(g, Duration::from_millis(50)) {
                        Ok((next_g, _)) => next_g,
                        Err(_) => return,
                    };
                }
            }
        });

        Ok(Self {
            child: child_arc,
            guard,
            wake_cv,
            buf_pool,
            stop_flag,
            paused_flag,
            eof_flag,
            last_error,
            reader_thread: Some(
                reader_thread
                    .map_err(|e| format!("failed to spawn ffmpeg reader thread: {e}"))?,
            ),
            stderr_thread: None,
            config,
        })
    }

    pub fn set_paused(&self, paused: bool) {
        let was_paused = self.paused_flag.swap(paused, Ordering::Relaxed);
        if was_paused != paused {
            self.wake_cv.notify_all();
        }
    }

    pub fn config(&self) -> &VideoDecoderConfig {
        &self.config
    }

    pub fn is_eof(&self) -> bool {
        self.eof_flag.load(Ordering::Acquire)
            && self.guard.lock().map(|g| g.is_empty()).unwrap_or(true)
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().ok().and_then(|g| g.clone())
    }

    pub fn recycle_buffer(&self, buf: Vec<u8>) {
        let expected = (self.config.max_width.clamp(64, 1920) & !1) as usize
            * (self.config.max_height.clamp(64, 1080) & !1) as usize
            * 4;
        let pool_cap = self.config.max_frames.clamp(2, 16).min(2);
        if buf.len() == expected
            && let Ok(mut p) = self.buf_pool.lock()
            && p.len() < pool_cap
        {
            p.push(buf);
        }
    }

    pub fn pop_frame(&self) -> Option<VideoFrameRgba> {
        let popped = self.guard.lock().ok().and_then(|mut g| g.pop_front());
        if popped.is_some() {
            self.wake_cv.notify_one();
        }
        popped
    }

    pub fn peek_pts_ms(&self) -> Option<i64> {
        self.guard
            .lock()
            .ok()
            .and_then(|g| g.front().map(|f| f.pts_ms))
    }

    pub fn buffered_bytes(&self) -> usize {
        self.guard.lock().map(|g| g.total_bytes()).unwrap_or(0)
    }

    pub fn buffered_frames(&self) -> usize {
        self.guard.lock().map(|g| g.len()).unwrap_or(0)
    }
}

impl Drop for FfmpegVideoDecoder {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        self.wake_cv.notify_all();
        if let Ok(mut g) = self.guard.lock() {
            g.clear();
        }
        if let Ok(mut p) = self.buf_pool.lock() {
            p.clear();
        }
        let child_opt = self.child.lock().ok().and_then(|mut guard| guard.take());
        let reader = self.reader_thread.take();
        let stderr = self.stderr_thread.take();
        if let Some(mut child) = child_opt {
            let _ = child.kill();
            let _ = thread::Builder::new()
                .name("rl-ffmpeg-reap".into())
                .spawn(move || {
                    let _ = child.wait();
                    if let Some(h) = reader {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr {
                        let _ = h.join();
                    }
                });
        } else {
            if let Some(h) = reader {
                let _ = h.join();
            }
            if let Some(h) = stderr {
                let _ = h.join();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_guard_evicts_oldest_frames_within_cap() {
        let single_frame_bytes = 64 * 64 * 4;
        let mut guard = VideoMemoryGuard::new(4, single_frame_bytes * 2);
        for i in 0..5_i64 {
            let frame = generate_test_rgba_frame(64, 64, i * 33);
            assert!(guard.push(frame));
            assert!(guard.total_bytes() <= single_frame_bytes * 2);
            assert!(guard.len() <= 2);
        }
        let first_remaining = guard.pop_front().unwrap();
        assert_eq!(first_remaining.pts_ms, 3 * 33);
        let second_remaining = guard.pop_front().unwrap();
        assert_eq!(second_remaining.pts_ms, 4 * 33);
        assert!(guard.is_empty());

        let oversized = generate_test_rgba_frame(256, 256, 0);
        assert!(!guard.push(oversized));
    }

    #[test]
    fn sync_action_handles_hold_advance_seek_and_eos() {
        assert_eq!(
            compute_video_sync_action(5_000, 5_300, 30_000, true),
            VideoSyncAction::HoldFrame
        );
        assert_eq!(
            compute_video_sync_action(5_000, 10_000, 30_000, true),
            VideoSyncAction::SeekToFragmentMs(5_000)
        );
        assert_eq!(
            compute_video_sync_action(10_000, 8_000, 30_000, true),
            VideoSyncAction::SeekToFragmentMs(10_000)
        );
        assert_eq!(
            compute_video_sync_action(5_000, 4_960, 30_000, true),
            VideoSyncAction::AdvanceFrame
        );
        assert_eq!(
            compute_video_sync_action(31_000, 30_000, 30_000, true),
            VideoSyncAction::EndOfStream
        );
    }

    #[test]
    fn paced_sync_holds_ahead_and_allows_catchup_without_restart() {
        assert_eq!(
            compute_video_sync_action_paced(5_000, 5_040, 30_000, true),
            VideoSyncAction::HoldFrame
        );
        assert_eq!(
            compute_video_sync_action_paced(5_000, 5_015, 30_000, true),
            VideoSyncAction::AdvanceFrame
        );
        assert_eq!(
            compute_video_sync_action_paced(10_000, 8_000, 30_000, true),
            VideoSyncAction::AdvanceFrame
        );
        assert_eq!(
            compute_video_sync_action_paced(12_000, 7_500, 30_000, true),
            VideoSyncAction::SeekToFragmentMs(12_000)
        );
        assert_eq!(
            compute_video_sync_action_paced(29_900, 29_800, 30_000, true),
            VideoSyncAction::AdvanceFrame
        );
    }

    #[test]
    fn default_memory_guard_holds_five_hd_frames() {
        assert_eq!(DEFAULT_MAX_FRAMES, 5);
        let mut guard = VideoMemoryGuard::default_guarded();
        for i in 0..5_i64 {
            // ~3.68 MiB per 1280x720 RGBA frame -> ~18.4 MiB total, fits inside 24 MiB ceiling
            let frame = VideoFrameRgba {
                width: 1280,
                height: 720,
                pts_ms: i * 42,
                rgba: vec![0_u8; 1280 * 720 * 4],
            };
            assert!(guard.push(frame));
        }
        assert_eq!(guard.len(), 5);
    }

    #[test]
    fn build_video_filter_preserves_mv_and_fixes_looped_artwork_pts() {
        let mv_cfg = VideoDecoderConfig {
            loop_playback: false,
            ..VideoDecoderConfig::default()
        };
        let mv_filter = build_video_filter(&mv_cfg, 1280, 720, 30);
        assert_eq!(
            mv_filter,
            "setpts=PTS-STARTPTS,fps=30,scale=1280:720:flags=fast_bilinear"
        );

        let art_cfg = VideoDecoderConfig {
            loop_playback: true,
            ..VideoDecoderConfig::default()
        };
        let art_filter = build_video_filter(&art_cfg, 576, 576, 30);
        assert_eq!(
            art_filter,
            "setpts=N/(if(isnan(FRAME_RATE)\\,30\\,FRAME_RATE)*TB),fps=30,scale=576:576:flags=bilinear"
        );

        let local_art_filter = build_video_filter_for_input(&art_cfg, true, 640, 640, 30);
        assert_eq!(
            local_art_filter,
            "setpts=PTS-STARTPTS,fps=30,scale=640:640:flags=bilinear"
        );
    }

    #[test]
    fn ffmpeg_candidate_paths_prioritize_exe_dir_and_app_data() {
        let exe_dir = std::path::Path::new(if cfg!(windows) {
            r"C:\Portable\RecordLabs"
        } else {
            "/opt/record-labs"
        });
        let cands = ffmpeg_candidate_paths_with(
            Some(exe_dir),
            Some(r"C:\Users\Test\AppData\Local"),
            Some(r"C:\Users\Test"),
            Some(if cfg!(windows) {
                r"C:\Tools;C:\Portable\RecordLabs"
            } else {
                "/custom/bin:/opt/record-labs"
            }),
        );
        let exe_name = if cfg!(windows) {
            "ffmpeg.exe"
        } else {
            "ffmpeg"
        };
        assert_eq!(cands[0], exe_dir.join(exe_name));
        assert_eq!(cands[1], exe_dir.join("bin").join(exe_name));
        let dup_count = cands
            .iter()
            .filter(|p| **p == exe_dir.join(exe_name))
            .count();
        assert_eq!(
            dup_count, 1,
            "candidate list must deduplicate identical paths"
        );
        if cfg!(windows) {
            assert!(
                cands
                    .iter()
                    .any(|p| p.ends_with(r"RecordLabs\bin\ffmpeg.exe")),
                "should search %LOCALAPPDATA%\\RecordLabs\\bin\\ffmpeg.exe"
            );
            assert!(
                cands
                    .iter()
                    .any(|p| p.ends_with(r"Microsoft\WinGet\Links\ffmpeg.exe")),
                "should include WinGet Links fallback"
            );
        }
    }

    #[test]
    fn ffmpeg_threads_and_hwaccel_optimize_linux_animated_artwork() {
        let mut cfg = VideoDecoderConfig::default();
        assert_eq!(ffmpeg_thread_count_for(&cfg), "2");
        cfg.loop_playback = true;
        assert_eq!(ffmpeg_thread_count_for(&cfg), "1");

        assert!(should_use_ffmpeg_hwaccel("windows", false));
        assert!(!should_use_ffmpeg_hwaccel("windows", true));
        assert!(should_use_ffmpeg_hwaccel("linux", false));
        assert!(!should_use_ffmpeg_hwaccel("linux", true));
        assert!(should_use_ffmpeg_hwaccel("macos", false));
        assert!(!should_use_ffmpeg_hwaccel("macos", true));
    }
}
