//! 16 kHz mono microphone collector, quiet-mic AGC boost, and `cpal` desktop capture
//! with silent-device fallback parity matching `Microphone.kt` and `MicrophoneDesktop.kt`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{SampleFormat, Stream, StreamConfig};
use serde::{Deserialize, Serialize};

pub const MIC_TARGET_SAMPLE_RATE: u32 = 16_000;
pub const MIC_SPECTRUM_BARS: usize = 20;
pub const SYSTEM_LOOPBACK_DEVICE_ID: &str = "__system_loopback__";
const SILENT_PROBE_MS: u64 = 1_000;
const SILENT_RAW_THRESHOLD: i32 = 12;
const SPECTRUM_FFT_SIZE: usize = 256;

/// Metadata for an available audio capture input device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MicDeviceInfo {
    pub name: String,
    pub default_sample_rate: u32,
    pub channels: u16,
}

/// Collects mono audio at any hardware rate, measures live RMS/peak meter levels (`0.0..=1.0`),
/// tracks a 20-band real-time frequency spectrum, tracks `loudest_raw` for silent-device fallback,
/// and downsamples to 16 kHz mono `i16`.
pub struct PcmCollector {
    input_rate: u32,
    max_target_samples: usize,
    downsample_accum: Vec<f32>,
    target_pcm: Vec<i16>,
    resample_cursor: f64,
    recent_16k: Vec<f32>,
    spectrum: [f32; MIC_SPECTRUM_BARS],
    level: f32,
    raw_peak: f32,
    loudest_raw: i32,
}

impl PcmCollector {
    pub fn new(input_rate: u32, max_seconds: usize) -> Self {
        Self {
            input_rate: input_rate.max(8_000),
            max_target_samples: max_seconds
                .max(1)
                .saturating_mul(MIC_TARGET_SAMPLE_RATE as usize),
            downsample_accum: Vec::new(),
            target_pcm: Vec::with_capacity(
                max_seconds
                    .max(1)
                    .saturating_mul(MIC_TARGET_SAMPLE_RATE as usize),
            ),
            resample_cursor: 0.0,
            recent_16k: Vec::with_capacity(SPECTRUM_FFT_SIZE * 2),
            spectrum: [0.0; MIC_SPECTRUM_BARS],
            level: 0.0,
            raw_peak: 0.0,
            loudest_raw: 0,
        }
    }

    pub fn level(&self) -> f32 {
        self.level
    }

    pub fn spectrum(&self) -> [f32; MIC_SPECTRUM_BARS] {
        self.spectrum
    }

    pub fn raw_peak(&self) -> f32 {
        self.raw_peak
    }

    pub fn loudest_raw(&self) -> i32 {
        self.loudest_raw
    }

    pub fn collected_len(&self) -> usize {
        self.target_pcm.len()
    }

    /// Pushes interleaved hardware PCM (`i16`) with `channels` count into the 16 kHz mono collector.
    pub fn push_interleaved_i16(&mut self, samples: &[i16], channels: usize) {
        let ch = channels.max(1);
        let frames = samples.len() / ch;
        if frames == 0 {
            return;
        }
        let mono = mix_interleaved_to_mono_f32(frames, ch, |idx| {
            f32::from(samples[idx]) / f32::from(i16::MAX)
        });
        self.push_mono_f32(&mono);
    }

    /// Pushes interleaved hardware PCM (`f32`) with `channels` count into the 16 kHz mono collector.
    pub fn push_interleaved_f32(&mut self, samples: &[f32], channels: usize) {
        let ch = channels.max(1);
        let frames = samples.len() / ch;
        if frames == 0 {
            return;
        }
        let mono = mix_interleaved_to_mono_f32(frames, ch, |idx| samples[idx]);
        self.push_mono_f32(&mono);
    }

    /// Pushes mono `f32` samples (`-1.0..=1.0`), updates `level`/`raw_peak`/`loudest_raw`/`spectrum`,
    /// and resamples cleanly to 16 kHz mono `i16`.
    pub fn push_mono_f32(&mut self, mono: &[f32]) {
        if mono.is_empty() {
            return;
        }

        let mut peak = 0.0_f32;
        let mut sq_sum = 0.0_f64;
        for &sample in mono {
            let s = sample.clamp(-1.0, 1.0);
            let abs = s.abs();
            if abs > peak {
                peak = abs;
            }
            sq_sum += f64::from(s) * f64::from(s);
            let raw_i16 = (abs * f32::from(i16::MAX)).round() as i32;
            if raw_i16 > self.loudest_raw {
                self.loudest_raw = raw_i16;
            }
        }

        let rms = (sq_sum / (mono.len() as f64)).sqrt() as f32;
        self.raw_peak = peak;
        self.level = (rms * 10.0).max(peak * 1.8).clamp(0.0, 1.0);

        if self.target_pcm.len() >= self.max_target_samples {
            return;
        }

        self.downsample_accum.extend_from_slice(mono);
        let ratio = f64::from(self.input_rate) / f64::from(MIC_TARGET_SAMPLE_RATE);

        while (self.resample_cursor + ratio) <= (self.downsample_accum.len() as f64)
            && self.target_pcm.len() < self.max_target_samples
        {
            let win_start = self.resample_cursor;
            let win_end = win_start + ratio;
            let i_start = win_start.floor() as usize;
            let i_end = (win_end.ceil() as usize)
                .min(self.downsample_accum.len())
                .max(i_start + 1);
            let mut weighted_sum = 0.0_f64;
            let mut weight_total = 0.0_f64;
            for (k, &v) in self.downsample_accum[i_start..i_end].iter().enumerate() {
                let pos = (i_start + k) as f64;
                let overlap = (win_end.min(pos + 1.0) - win_start.max(pos)).max(0.0);
                weighted_sum += f64::from(v) * overlap;
                weight_total += overlap;
            }
            let avg = if weight_total > 1e-6 {
                (weighted_sum / weight_total) as f32
            } else {
                self.downsample_accum[i_start]
            }
            .clamp(-1.0, 1.0);
            let pcm = (avg * f32::from(i16::MAX)).round() as i16;
            self.target_pcm.push(pcm);
            self.recent_16k.push(avg);
            self.resample_cursor += ratio;
        }

        if self.recent_16k.len() >= SPECTRUM_FFT_SIZE {
            let excess = self.recent_16k.len() - SPECTRUM_FFT_SIZE;
            if excess > 0 {
                self.recent_16k.drain(..excess);
            }
            update_spectrum_bands(&self.recent_16k, &mut self.spectrum);
        }

        let drop_count = (self.resample_cursor.floor() as usize).min(self.downsample_accum.len());
        if drop_count > 1024 {
            self.downsample_accum.drain(..drop_count);
            self.resample_cursor -= drop_count as f64;
        }
    }

    pub fn reset_for_device(&mut self, input_rate: u32) {
        self.input_rate = input_rate.max(8_000);
        self.downsample_accum.clear();
        self.target_pcm.clear();
        self.resample_cursor = 0.0;
        self.recent_16k.clear();
        self.spectrum = [0.0; MIC_SPECTRUM_BARS];
        self.level = 0.0;
        self.raw_peak = 0.0;
        self.loudest_raw = 0;
    }

    pub fn snapshot_raw(&self) -> Vec<i16> {
        self.target_pcm.clone()
    }

    pub fn snapshot_with_agc(&self) -> Vec<i16> {
        let mut pcm = self.target_pcm.clone();
        amplify_quiet_samples(&mut pcm);
        pcm
    }

    pub fn take_pcm_with_agc(&mut self) -> Vec<i16> {
        let mut pcm = std::mem::take(&mut self.target_pcm);
        self.downsample_accum.clear();
        self.resample_cursor = 0.0;
        amplify_quiet_samples(&mut pcm);
        pcm
    }
}

/// Mixes interleaved channels to mono while guarding against stereo mic-array phase cancellation
/// or single-wired multi-channel interfaces.
fn mix_interleaved_to_mono_f32<F: Fn(usize) -> f32>(
    frames: usize,
    channels: usize,
    sample_at: F,
) -> Vec<f32> {
    if channels <= 1 {
        return (0..frames).map(&sample_at).collect();
    }
    let mut avg_out = Vec::with_capacity(frames);
    let mut avg_sq = 0.0_f64;
    let mut ch_sq = vec![0.0_f64; channels];
    let inv_ch = 1.0 / (channels as f32);
    for f in 0..frames {
        let base = f * channels;
        let mut sum = 0.0_f32;
        for (c, sq) in ch_sq.iter_mut().enumerate() {
            let v = sample_at(base + c).clamp(-1.0, 1.0);
            sum += v;
            *sq += f64::from(v) * f64::from(v);
        }
        let avg = sum * inv_ch;
        avg_sq += f64::from(avg) * f64::from(avg);
        avg_out.push(avg);
    }
    let (best_ch, best_sq) = ch_sq
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(idx, &sq)| (idx, sq))
        .unwrap_or((0, 0.0));
    if best_sq > 1e-9 && avg_sq < best_sq * 0.30 {
        for (f, dst) in avg_out.iter_mut().enumerate() {
            *dst = sample_at(f * channels + best_ch).clamp(-1.0, 1.0);
        }
    }
    avg_out
}

fn update_spectrum_bands(samples: &[f32], spectrum: &mut [f32; MIC_SPECTRUM_BARS]) {
    if samples.len() < SPECTRUM_FFT_SIZE {
        return;
    }
    let mut re = [0.0_f32; SPECTRUM_FFT_SIZE];
    let mut im = [0.0_f32; SPECTRUM_FFT_SIZE];
    let denom = (SPECTRUM_FFT_SIZE - 1) as f32;
    for i in 0..SPECTRUM_FFT_SIZE {
        let hann = 0.5 * (1.0 - (2.0 * std::f32::consts::PI * (i as f32) / denom).cos());
        re[i] = samples[i] * hann;
    }

    // In-place radix-2 Cooley-Tukey FFT on 256 samples.
    let n = SPECTRUM_FFT_SIZE;
    let mut j = 0_usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut len = 2_usize;
    while len <= n {
        let angle = -2.0 * std::f32::consts::PI / (len as f32);
        let w_re = angle.cos();
        let w_im = angle.sin();
        let mut start = 0_usize;
        while start < n {
            let mut cur_re = 1.0_f32;
            let mut cur_im = 0.0_f32;
            let half = len / 2;
            for k in 0..half {
                let a = start + k;
                let b = a + half;
                let t_re = re[b] * cur_re - im[b] * cur_im;
                let t_im = re[b] * cur_im + im[b] * cur_re;
                re[b] = re[a] - t_re;
                im[b] = im[a] - t_im;
                re[a] += t_re;
                im[a] += t_im;
                let next_re = cur_re * w_re - cur_im * w_im;
                cur_im = cur_re * w_im + cur_im * w_re;
                cur_re = next_re;
            }
            start += len;
        }
        len <<= 1;
    }

    let bin_hz = (MIC_TARGET_SAMPLE_RATE as f32) / (n as f32);
    let min_hz = 125.0_f32;
    let max_hz = 6_000.0_f32;
    let ratio = max_hz / min_hz;
    for (bar_idx, dst) in spectrum.iter_mut().enumerate() {
        let f_lo = min_hz * ratio.powf((bar_idx as f32) / (MIC_SPECTRUM_BARS as f32));
        let f_hi = min_hz * ratio.powf(((bar_idx + 1) as f32) / (MIC_SPECTRUM_BARS as f32));
        let b_lo = ((f_lo / bin_hz).floor() as usize).clamp(2, 95);
        let b_hi = ((f_hi / bin_hz).ceil() as usize).clamp(b_lo + 1, 97);
        let mut peak_mag = 0.0_f32;
        for bin in b_lo..b_hi {
            let mag = (re[bin] * re[bin] + im[bin] * im[bin]).sqrt() / 128.0;
            if mag > peak_mag {
                peak_mag = mag;
            }
        }
        let db = 20.0 * peak_mag.max(1e-6).log10();
        let norm = ((db + 62.0) / 50.0).clamp(0.0, 1.0).powf(0.85);
        if norm > *dst {
            *dst = *dst * 0.35 + norm * 0.65;
        } else {
            *dst = *dst * 0.70 + norm * 0.30;
        }
    }
}

/// Removes strong DC offset and applies click-immune automatic gain control (up to `48x`)
/// using the 99th-percentile sample magnitude and 90th-percentile 100ms chunk RMS so an initial
/// mic-open pop does not suppress amplification of quiet music.
pub fn amplify_quiet_samples(samples: &mut [i16]) -> f32 {
    if samples.is_empty() {
        return 1.0;
    }
    let mean = samples.iter().map(|&s| f64::from(s)).sum::<f64>() / (samples.len() as f64);
    let remove_dc = mean.abs() >= 16.0;
    let dc = if remove_dc { mean } else { 0.0 };

    let mut chunk_rms: Vec<f32> = samples
        .chunks(1_600)
        .map(|chunk| {
            let sq = chunk
                .iter()
                .map(|&s| {
                    let d = f64::from(s) - dc;
                    d * d
                })
                .sum::<f64>();
            (sq / (chunk.len() as f64)).sqrt() as f32
        })
        .collect();
    let p90_chunk_rms = if chunk_rms.is_empty() {
        0.0
    } else {
        let p90_idx = ((chunk_rms.len() * 90) / 100).min(chunk_rms.len() - 1);
        let (_, r, _) = chunk_rms.select_nth_unstable_by(p90_idx, f32::total_cmp);
        *r
    };

    let mut abs_vals: Vec<f32> = samples
        .iter()
        .map(|&s| (f64::from(s) - dc).abs() as f32)
        .collect();
    let p99_idx = ((abs_vals.len() * 99) / 100).min(abs_vals.len() - 1);
    let (_, p99_ref, _) = abs_vals.select_nth_unstable_by(p99_idx, f32::total_cmp);
    let p99_abs = *p99_ref;

    if p99_abs < 1.0 && p90_chunk_rms < 1.0 {
        return 1.0;
    }

    let mut gain = if p99_abs >= 5.0 {
        (26_000.0 / p99_abs).clamp(1.0, 48.0)
    } else {
        (10_000.0 / p90_chunk_rms.max(1.0)).clamp(1.0, 48.0)
    };
    if p90_chunk_rms > 1.0 {
        gain = gain.min((18_000.0 / p90_chunk_rms).max(1.0));
    }

    if gain <= 1.15 && !remove_dc {
        return 1.0;
    }
    let effective_gain = if gain > 1.15 { gain } else { 1.0 };
    for sample in samples {
        let centered = f64::from(*sample) - dc;
        let boosted = (centered * f64::from(effective_gain))
            .round()
            .clamp(f64::from(i16::MIN), f64::from(i16::MAX));
        *sample = boosted as i16;
    }
    effective_gain
}

/// Lists available desktop microphone capture devices (default input first when present).
pub fn list_input_devices() -> Vec<MicDeviceInfo> {
    let host = cpal::default_host();
    let mut out = Vec::new();
    let default_name = host
        .default_input_device()
        .and_then(|d| d.description().ok())
        .map(|desc| desc.name().to_string());

    if let Some(default_dev) = host.default_input_device()
        && let Some(info) = device_info(&default_dev)
    {
        out.push(info);
    }

    if let Ok(devs) = host.input_devices() {
        for dev in devs {
            if let Some(info) = device_info(&dev)
                && default_name.as_deref() != Some(info.name.as_str())
                && !out.iter().any(|existing| existing.name == info.name)
            {
                out.push(info);
            }
        }
    }
    out
}

fn device_info(dev: &cpal::Device) -> Option<MicDeviceInfo> {
    let desc = dev.description().ok()?;
    let cfg = dev.default_input_config().ok()?;
    Some(MicDeviceInfo {
        name: desc.name().to_string(),
        default_sample_rate: cfg.sample_rate(),
        channels: cfg.channels(),
    })
}

/// Returns `true` when Windows WASAPI system-audio loopback capture is available on the default output device.
pub fn has_system_loopback() -> bool {
    #[cfg(target_os = "windows")]
    {
        cpal::default_host()
            .default_output_device()
            .and_then(|d| d.default_output_config().ok())
            .is_some()
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Live desktop microphone capture session with silent-device auto-switch and optional Windows loopback.
pub struct DesktopMicrophone {
    collector: Arc<Mutex<PcmCollector>>,
    stream: Arc<Mutex<Option<Stream>>>,
    stop_flag: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
    active_device: Arc<Mutex<Option<String>>>,
}

impl DesktopMicrophone {
    /// Starts capturing into a 16 kHz mono buffer (`max_seconds` capacity) using automatic microphone selection.
    pub fn start(max_seconds: usize) -> Result<Self, String> {
        Self::start_with_device(max_seconds, None)
    }

    /// Starts capturing from an explicitly chosen device name, `__system_loopback__` (Windows system audio),
    /// or `None` (automatic default microphone with silent-device fallback across available inputs).
    pub fn start_with_device(
        max_seconds: usize,
        preferred_device: Option<&str>,
    ) -> Result<Self, String> {
        let host = cpal::default_host();
        let collector = Arc::new(Mutex::new(PcmCollector::new(48_000, max_seconds)));

        if preferred_device == Some(SYSTEM_LOOPBACK_DEVICE_ID) {
            #[cfg(target_os = "windows")]
            {
                let out_dev = host.default_output_device().ok_or_else(|| {
                    "no default audio output device for system capture".to_string()
                })?;
                let (loop_stream, out_name) =
                    open_loopback_stream(&out_dev, Arc::clone(&collector))?;
                return Ok(Self {
                    collector,
                    stream: Arc::new(Mutex::new(Some(loop_stream))),
                    stop_flag: Arc::new(AtomicBool::new(false)),
                    worker: None,
                    active_device: Arc::new(Mutex::new(Some(format!("System Audio ({out_name})")))),
                });
            }
            #[cfg(not(target_os = "windows"))]
            {
                return Err("System audio loopback capture is only supported on Windows".into());
            }
        }

        let mut candidates = Vec::new();
        let mut seen_names = Vec::new();

        if let Some(dev) = host.default_input_device() {
            if let Ok(desc) = dev.description() {
                seen_names.push(desc.name().to_string());
            }
            candidates.push(dev);
        }
        if let Ok(devs) = host.input_devices() {
            for dev in devs {
                let name = dev
                    .description()
                    .map(|d| d.name().to_string())
                    .unwrap_or_default();
                if !name.is_empty() && !seen_names.contains(&name) {
                    seen_names.push(name);
                    candidates.push(dev);
                }
            }
        }

        if let Some(pref_name) = preferred_device
            && !pref_name.trim().is_empty()
            && let Some(pos) = candidates.iter().position(|d| {
                d.description()
                    .map(|desc| desc.name() == pref_name)
                    .unwrap_or(false)
            })
        {
            let chosen = candidates.remove(pos);
            candidates.insert(0, chosen);
        }

        if candidates.is_empty() {
            return Err("no microphone input devices available".to_string());
        }

        let explicit_choice = preferred_device.is_some_and(|s| !s.trim().is_empty());
        let (first_stream, first_name) = open_input_stream(&candidates[0], Arc::clone(&collector))?;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stream_holder = Arc::new(Mutex::new(Some(first_stream)));
        let active_device = Arc::new(Mutex::new(Some(first_name.clone())));

        let worker = if !explicit_choice && candidates.len() > 1 {
            let stop_c = Arc::clone(&stop_flag);
            let collector_c = Arc::clone(&collector);
            let holder_c = Arc::clone(&stream_holder);
            let active_c = Arc::clone(&active_device);
            Some(std::thread::spawn(move || {
                let wait_for_signal = |ms: u64| -> bool {
                    let start = Instant::now();
                    while start.elapsed() < Duration::from_millis(ms) {
                        if stop_c.load(Ordering::Relaxed) {
                            return false;
                        }
                        if collector_c
                            .lock()
                            .map(|c| c.loudest_raw() > SILENT_RAW_THRESHOLD)
                            .unwrap_or(false)
                        {
                            return true;
                        }
                        std::thread::sleep(Duration::from_millis(40));
                    }
                    collector_c
                        .lock()
                        .map(|c| c.loudest_raw() > SILENT_RAW_THRESHOLD)
                        .unwrap_or(false)
                };

                if wait_for_signal(SILENT_PROBE_MS) || stop_c.load(Ordering::Relaxed) {
                    return;
                }

                let mut found_active = false;
                for alt_dev in candidates.iter().skip(1) {
                    if stop_c.load(Ordering::Relaxed) {
                        return;
                    }
                    if let Ok(mut guard) = holder_c.lock() {
                        *guard = None;
                    }
                    if let Ok((alt_stream, alt_name)) =
                        open_input_stream(alt_dev, Arc::clone(&collector_c))
                    {
                        if let Ok(mut guard) = holder_c.lock() {
                            *guard = Some(alt_stream);
                        }
                        if let Ok(mut name_g) = active_c.lock() {
                            *name_g = Some(alt_name);
                        }
                        if wait_for_signal(750) {
                            found_active = true;
                            break;
                        }
                    }
                }

                if !found_active && !stop_c.load(Ordering::Relaxed) {
                    if let Ok(mut guard) = holder_c.lock() {
                        *guard = None;
                    }
                    if let Ok((def_stream, def_name)) =
                        open_input_stream(&candidates[0], Arc::clone(&collector_c))
                    {
                        if let Ok(mut guard) = holder_c.lock() {
                            *guard = Some(def_stream);
                        }
                        if let Ok(mut name_g) = active_c.lock() {
                            *name_g = Some(def_name);
                        }
                    }
                }
            }))
        } else {
            None
        };

        Ok(Self {
            collector,
            stream: stream_holder,
            stop_flag,
            worker,
            active_device,
        })
    }

    pub fn active_device(&self) -> Option<String> {
        self.active_device.lock().ok().and_then(|g| g.clone())
    }

    pub fn level(&self) -> f32 {
        self.collector.lock().map(|c| c.level()).unwrap_or(0.0)
    }

    pub fn spectrum(&self) -> [f32; MIC_SPECTRUM_BARS] {
        self.collector
            .lock()
            .map(|c| c.spectrum())
            .unwrap_or([0.0; MIC_SPECTRUM_BARS])
    }

    pub fn loudest_raw(&self) -> i32 {
        self.collector.lock().map(|c| c.loudest_raw()).unwrap_or(0)
    }

    pub fn collected_samples(&self) -> usize {
        self.collector
            .lock()
            .map(|c| c.collected_len())
            .unwrap_or(0)
    }

    pub fn samples_snapshot_raw(&self) -> Vec<i16> {
        self.collector
            .lock()
            .map(|c| c.snapshot_raw())
            .unwrap_or_default()
    }

    pub fn samples_snapshot_with_agc(&self) -> Vec<i16> {
        self.collector
            .lock()
            .map(|c| c.snapshot_with_agc())
            .unwrap_or_default()
    }

    pub fn stop_and_take_pcm(mut self) -> Vec<i16> {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = self.stream.lock() {
            *guard = None;
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        self.collector
            .lock()
            .map(|mut c| c.take_pcm_with_agc())
            .unwrap_or_default()
    }
}

impl Drop for DesktopMicrophone {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Ok(mut guard) = self.stream.lock() {
            *guard = None;
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

fn build_input_stream_for_config(
    device: &cpal::Device,
    name: &str,
    config: StreamConfig,
    sample_format: SampleFormat,
    collector: &Arc<Mutex<PcmCollector>>,
) -> Result<Stream, String> {
    let sample_rate = config.sample_rate;
    let channels = usize::from(config.channels.max(1));

    if let Ok(mut guard) = collector.lock() {
        guard.reset_for_device(sample_rate);
    }

    let err_cb = |_err: cpal::Error| {};
    let stream = match sample_format {
        SampleFormat::F32 => {
            let c = Arc::clone(collector);
            device.build_input_stream(
                config,
                move |data: &[f32], _| {
                    if let Ok(mut guard) = c.try_lock() {
                        guard.push_interleaved_f32(data, channels);
                    }
                },
                err_cb,
                None,
            )
        }
        SampleFormat::I16 => {
            let c = Arc::clone(collector);
            device.build_input_stream(
                config,
                move |data: &[i16], _| {
                    if let Ok(mut guard) = c.try_lock() {
                        guard.push_interleaved_i16(data, channels);
                    }
                },
                err_cb,
                None,
            )
        }
        SampleFormat::I32 => {
            let c = Arc::clone(collector);
            device.build_input_stream(
                config,
                move |data: &[i32], _| {
                    let converted: Vec<f32> = data
                        .iter()
                        .map(|&v| ((f64::from(v)) / f64::from(i32::MAX)) as f32)
                        .collect();
                    if let Ok(mut guard) = c.try_lock() {
                        guard.push_interleaved_f32(&converted, channels);
                    }
                },
                err_cb,
                None,
            )
        }
        SampleFormat::U16 => {
            let c = Arc::clone(collector);
            device.build_input_stream(
                config,
                move |data: &[u16], _| {
                    let converted: Vec<i16> = data
                        .iter()
                        .map(|&v| (i32::from(v) - 32_768) as i16)
                        .collect();
                    if let Ok(mut guard) = c.try_lock() {
                        guard.push_interleaved_i16(&converted, channels);
                    }
                },
                err_cb,
                None,
            )
        }
        SampleFormat::I8 => {
            let c = Arc::clone(collector);
            device.build_input_stream(
                config,
                move |data: &[i8], _| {
                    let converted: Vec<f32> = data.iter().map(|&v| f32::from(v) / 128.0).collect();
                    if let Ok(mut guard) = c.try_lock() {
                        guard.push_interleaved_f32(&converted, channels);
                    }
                },
                err_cb,
                None,
            )
        }
        SampleFormat::U8 => {
            let c = Arc::clone(collector);
            device.build_input_stream(
                config,
                move |data: &[u8], _| {
                    let converted: Vec<f32> = data
                        .iter()
                        .map(|&v| (f32::from(v) - 128.0) / 128.0)
                        .collect();
                    if let Ok(mut guard) = c.try_lock() {
                        guard.push_interleaved_f32(&converted, channels);
                    }
                },
                err_cb,
                None,
            )
        }
        other => {
            return Err(format!(
                "unsupported microphone sample format {other:?} on {name}"
            ));
        }
    }
    .map_err(|e| format!("failed to build input stream on {name}: {e}"))?;

    stream
        .play()
        .map_err(|e| format!("failed to start input stream on {name}: {e}"))?;

    Ok(stream)
}

fn open_input_stream(
    device: &cpal::Device,
    collector: Arc<Mutex<PcmCollector>>,
) -> Result<(Stream, String), String> {
    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "unknown-input".to_string());
    if let Ok(supported) = device.default_input_config() {
        let sample_format = supported.sample_format();
        let config: StreamConfig = supported.into();
        if let Ok(stream) =
            build_input_stream_for_config(device, &name, config, sample_format, &collector)
        {
            return Ok((stream, name));
        }
    }

    let mut fallback_candidates = Vec::new();
    if let Ok(ranges) = device.supported_input_configs() {
        for range in ranges {
            let fmt = range.sample_format();
            if !matches!(
                fmt,
                SampleFormat::F32
                    | SampleFormat::I16
                    | SampleFormat::I32
                    | SampleFormat::U16
                    | SampleFormat::I8
                    | SampleFormat::U8
            ) {
                continue;
            }
            let min_r = range.min_sample_rate();
            let max_r = range.max_sample_rate();
            let chosen_rate = [16_000_u32, 48_000, 44_100]
                .into_iter()
                .find(|r| *r >= min_r && *r <= max_r)
                .unwrap_or(max_r.min(48_000).max(min_r));
            let fmt_rank = match fmt {
                SampleFormat::F32 => 0_u8,
                SampleFormat::I16 => 1,
                SampleFormat::I32 => 2,
                _ => 3,
            };
            let rate_rank = match chosen_rate {
                16_000 => 0_u8,
                48_000 | 44_100 => 1,
                _ => 2,
            };
            fallback_candidates.push((
                (fmt_rank, rate_rank, range.channels()),
                range.with_sample_rate(chosen_rate),
            ));
        }
    }
    fallback_candidates.sort_by_key(|(rank, _)| *rank);

    let mut last_err = format!("failed to open microphone input on {name}");
    for (_, cfg) in fallback_candidates {
        let fmt = cfg.sample_format();
        let sc: StreamConfig = cfg.into();
        match build_input_stream_for_config(device, &name, sc, fmt, &collector) {
            Ok(stream) => return Ok((stream, name)),
            Err(e) => last_err = e,
        }
    }
    Err(last_err)
}

#[cfg(target_os = "windows")]
fn open_loopback_stream(
    device: &cpal::Device,
    collector: Arc<Mutex<PcmCollector>>,
) -> Result<(Stream, String), String> {
    let name = device
        .description()
        .map(|d| d.name().to_string())
        .unwrap_or_else(|_| "Default Output".to_string());
    let supported = device
        .default_output_config()
        .map_err(|e| format!("failed to query loopback format on {name}: {e}"))?;
    let sample_format = supported.sample_format();
    let config: StreamConfig = supported.into();
    let stream = build_input_stream_for_config(device, &name, config, sample_format, &collector)?;
    Ok((stream, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsamples_48khz_stereo_to_16khz_mono_and_boosts_quiet_signal() {
        let mut collector = PcmCollector::new(48_000, 16);
        let frames = 48_000 / 2;
        let mut stereo = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let v = (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / 48_000.0).sin() * 0.03;
            stereo.push(v);
            stereo.push(v);
        }
        collector.push_interleaved_f32(&stereo, 2);
        assert!(collector.level() > 0.05);
        assert!(collector.loudest_raw() > 500);

        let len = collector.collected_len();
        assert!((7_800..=8_100).contains(&len));

        let boosted = collector.take_pcm_with_agc();
        let new_peak = boosted
            .iter()
            .map(|&s| i32::from(s).abs())
            .max()
            .unwrap_or(0);
        assert!(new_peak >= 20_000);
    }

    #[test]
    fn resamples_44100hz_cleanly_supports_snapshot_and_resets_for_alt_device() {
        let mut collector = PcmCollector::new(44_100, 16);
        let one_sec_44k: Vec<f32> = (0..44_100)
            .map(|i| (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / 44_100.0).sin() * 0.04)
            .collect();
        collector.push_mono_f32(&one_sec_44k);
        let len = collector.collected_len();
        assert!((15_950..=16_010).contains(&len), "got {len}");

        let snap = collector.snapshot_with_agc();
        assert_eq!(snap.len(), len);
        // snapshot_with_agc must preserve the live buffer.
        assert_eq!(collector.collected_len(), len);

        collector.reset_for_device(48_000);
        assert_eq!(collector.collected_len(), 0);
        assert_eq!(collector.loudest_raw(), 0);
        assert_eq!(collector.spectrum(), [0.0; MIC_SPECTRUM_BARS]);
    }

    #[test]
    fn click_spike_does_not_suppress_quiet_signal_agc() {
        let mut samples: Vec<i16> = (0..(MIC_TARGET_SAMPLE_RATE * 2))
            .map(|i| {
                ((2.0 * std::f32::consts::PI * 440.0 * (i as f32)
                    / (MIC_TARGET_SAMPLE_RATE as f32))
                    .sin()
                    * 500.0) as i16
            })
            .collect();
        // Simulate an initial microphone open pop / click spike.
        samples[10] = 30_000;
        samples[11] = -30_000;
        let gain = amplify_quiet_samples(&mut samples);
        assert!(gain > 10.0, "click spike must not block AGC, got {gain}");
        let body_peak = samples[200..]
            .iter()
            .map(|&s| i32::from(s).abs())
            .max()
            .unwrap_or(0);
        assert!(
            body_peak >= 15_000,
            "expected boosted body peak >= 15_000, got {body_peak}"
        );
    }

    #[test]
    fn live_spectrum_tracks_audio_tone_and_resets() {
        let mut collector = PcmCollector::new(48_000, 8);
        let frames = 48_000 / 4;
        let tone: Vec<f32> = (0..frames)
            .map(|i| (2.0 * std::f32::consts::PI * 1000.0 * (i as f32) / 48_000.0).sin() * 0.08)
            .collect();
        collector.push_mono_f32(&tone);
        let spec = collector.spectrum();
        let max_bar = spec.iter().copied().fold(0.0_f32, f32::max);
        assert!(
            max_bar > 0.25,
            "expected active mid-band spectrum bar > 0.25 for 1 kHz tone, got {max_bar} ({spec:?})"
        );

        collector.reset_for_device(48_000);
        assert_eq!(collector.spectrum(), [0.0; MIC_SPECTRUM_BARS]);
    }

    #[test]
    fn anti_phase_stereo_guard_recovers_cancelled_signal() {
        let mut collector = PcmCollector::new(48_000, 4);
        let frames = 4_800;
        let mut stereo = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (2.0 * std::f32::consts::PI * 440.0 * (i as f32) / 48_000.0).sin() * 0.10;
            stereo.push(s);
            stereo.push(-s);
        }
        collector.push_interleaved_f32(&stereo, 2);
        assert!(
            collector.loudest_raw() > 1_500,
            "anti-phase stereo channels must not cancel to zero, got {}",
            collector.loudest_raw()
        );
    }
}
