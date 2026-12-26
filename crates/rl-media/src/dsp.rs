//! Independent tempo (`0.5..=2.0`) and pitch (`-12..=+12` semitones) WSOLA + resampler DSP,
//! loudness normalization gain helpers, and additive soft-clipper for dual-deck crossfades.

use std::collections::VecDeque;

use rl_core::playback_effects::effective_volume as core_effective_volume;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioTuning {
    pub tempo: f32,
    pub pitch_semitones: i32,
}

impl Default for AudioTuning {
    fn default() -> Self {
        Self {
            tempo: 1.0,
            pitch_semitones: 0,
        }
    }
}

impl AudioTuning {
    pub fn clamped(tempo: f32, pitch_semitones: i32) -> Self {
        Self {
            tempo: tempo.clamp(0.5, 2.0),
            pitch_semitones: pitch_semitones.clamp(-12, 12),
        }
    }
}

/// Real-time stereo WSOLA time-stretcher paired with a linear stereo resampler so tempo and
/// pitch can be adjusted independently without libVLC or external native helpers.
pub struct TempoPitchDsp {
    in_rate: u32,
    out_rate: u32,
    tempo: f32,
    pitch_semitones: i32,
    mono_acc: Vec<f32>,
    out_fifo: VecDeque<f32>,
    resample_buf: Vec<f32>,
    resample_pos: f64,
}

impl TempoPitchDsp {
    pub fn new(in_rate: u32, out_rate: u32) -> Self {
        Self {
            in_rate: in_rate.max(8000),
            out_rate: out_rate.max(8000),
            tempo: 1.0,
            pitch_semitones: 0,
            mono_acc: Vec::new(),
            out_fifo: VecDeque::new(),
            resample_buf: Vec::new(),
            resample_pos: 0.0,
        }
    }

    pub fn set_sample_rates(&mut self, in_rate: u32, out_rate: u32) {
        self.in_rate = in_rate.max(8000);
        self.out_rate = out_rate.max(8000);
    }

    pub fn set_tuning(&mut self, tempo: f32, pitch_semitones: i32) {
        let clamped = AudioTuning::clamped(tempo, pitch_semitones);
        self.tempo = clamped.tempo;
        self.pitch_semitones = clamped.pitch_semitones;
    }

    pub fn reset(&mut self) {
        self.mono_acc.clear();
        self.out_fifo.clear();
        self.resample_buf.clear();
        self.resample_pos = 0.0;
    }

    /// Approximate source-track milliseconds currently buffered inside DSP staging queues.
    pub fn buffered_source_ms(&self) -> f64 {
        let in_frames =
            (self.mono_acc.len() / 2) + (self.out_fifo.len() / 2) + (self.resample_buf.len() / 2);
        (in_frames as f64) * 1_000.0 / f64::from(self.in_rate.max(8_000))
    }

    /// Processes interleaved stereo `f32` frames (`[L0, R0, L1, R1, ...]`) and returns processed
    /// interleaved stereo `f32` frames at `out_rate`.
    pub fn process(&mut self, stereo_in: &[f32]) -> Vec<f32> {
        let pairs = stereo_in.len() / 2;
        if pairs == 0 {
            return Vec::new();
        }
        let aligned_in = &stereo_in[..pairs * 2];

        if (self.tempo - 1.0).abs() < 1e-4
            && self.pitch_semitones == 0
            && self.in_rate == self.out_rate
        {
            return aligned_in.to_vec();
        }

        let pitch_scale = 2.0_f64.powf(f64::from(self.pitch_semitones) / 12.0);
        let resample_step = (f64::from(self.in_rate) / f64::from(self.out_rate)) * pitch_scale;
        let stretch_speed = (f64::from(self.tempo) / pitch_scale).clamp(0.25, 4.0);

        // Stage 1: WSOLA time stretch at input sample rate (interleaved stereo).
        if (stretch_speed - 1.0).abs() < 1e-3 {
            self.resample_buf.extend_from_slice(aligned_in);
        } else {
            self.push_wsola_stretch(aligned_in, stretch_speed);
        }

        // Stage 2: Stereo linear resampler producing output at `out_rate` with desired pitch.
        if (resample_step - 1.0).abs() < 1e-4 {
            let out = std::mem::take(&mut self.resample_buf);
            self.resample_pos = 0.0;
            return out;
        }

        let avail_frames = self.resample_buf.len() / 2;
        if avail_frames < 2 {
            return Vec::new();
        }

        let mut out = Vec::new();
        let max_idx = (avail_frames - 1) as f64;
        while self.resample_pos < max_idx {
            let i0 = self.resample_pos.floor() as usize;
            let frac = (self.resample_pos - i0 as f64) as f32;
            let i1 = i0 + 1;
            let l = self.resample_buf[i0 * 2] * (1.0 - frac) + self.resample_buf[i1 * 2] * frac;
            let r =
                self.resample_buf[i0 * 2 + 1] * (1.0 - frac) + self.resample_buf[i1 * 2 + 1] * frac;
            out.push(l);
            out.push(r);
            self.resample_pos += resample_step;
        }

        let consumed_frames = self.resample_pos.floor() as usize;
        let drain_elems = consumed_frames.min(avail_frames - 1) * 2;
        if drain_elems > 0 {
            self.resample_buf.drain(..drain_elems);
            self.resample_pos -= (drain_elems / 2) as f64;
        }
        out
    }

    fn push_wsola_stretch(&mut self, aligned_in: &[f32], speed: f64) {
        self.mono_acc.extend_from_slice(aligned_in);

        // 20 ms analysis/synthesis window, 10 ms hop -> low latency + smooth pitch coherence.
        let win_frames = ((self.in_rate as usize) / 50).clamp(128, 2048);
        let ha = (win_frames / 2).max(64);
        let search_rad = (ha / 2).max(16);
        let input_hop = ((ha as f64) * speed).round().max(16.0) as usize;
        let needed_frames = win_frames + search_rad + input_hop;

        while self.mono_acc.len() / 2 >= needed_frames {
            let synth_tail: Vec<f32> = if self.out_fifo.len() >= ha * 2 {
                self.out_fifo
                    .iter()
                    .rev()
                    .take(ha * 2)
                    .copied()
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect()
            } else {
                Vec::new()
            };

            let best_shift = if synth_tail.len() == ha * 2 {
                find_best_wsola_offset(&self.mono_acc, &synth_tail, ha, search_rad)
            } else {
                search_rad
            };

            for i in 0..win_frames {
                let phase = std::f32::consts::PI * (i as f32) / (win_frames as f32);
                let w = 0.5 * (1.0 - (2.0 * phase).cos());
                let src_idx = (best_shift + i) * 2;
                let l = self.mono_acc[src_idx] * w;
                let r = self.mono_acc[src_idx + 1] * w;

                if i < ha && self.out_fifo.len() >= (ha - i) * 2 {
                    let pos = self.out_fifo.len() - (ha - i) * 2;
                    self.out_fifo[pos] += l;
                    self.out_fifo[pos + 1] += r;
                } else {
                    self.out_fifo.push_back(l);
                    self.out_fifo.push_back(r);
                }
            }

            let emit_elems = (ha * 2).min(self.out_fifo.len());
            for _ in 0..emit_elems {
                if let Some(s) = self.out_fifo.pop_front() {
                    self.resample_buf.push(s);
                }
            }
            let drop_elems = (input_hop * 2).min(self.mono_acc.len());
            self.mono_acc.drain(..drop_elems);
        }
    }
}

fn find_best_wsola_offset(
    src: &[f32],
    reference: &[f32],
    compare_frames: usize,
    max_off: usize,
) -> usize {
    let mut best_off = max_off / 2;
    let mut best_score = f32::NEG_INFINITY;
    let total_frames = src.len() / 2;
    let upper = max_off.min(total_frames.saturating_sub(compare_frames));

    for off in (0..=upper).step_by(2) {
        let mut dot = 0.0_f32;
        let mut norm_a = 0.0_f32;
        let mut norm_b = 0.0_f32;
        for i in (0..compare_frames).step_by(2) {
            let a = (src[(off + i) * 2] + src[(off + i) * 2 + 1]) * 0.5;
            let b = (reference[i * 2] + reference[i * 2 + 1]) * 0.5;
            dot += a * b;
            norm_a += a * a;
            norm_b += b * b;
        }
        let denom = (norm_a * norm_b).sqrt();
        let score = if denom > 1e-6 { dot / denom } else { 0.0 };
        if score > best_score {
            best_score = score;
            best_off = off;
        }
    }
    best_off
}

/// Applies `gain` and soft-limits peaks above `0.95` using a smooth `tanh` knee.
pub fn apply_gain_and_soft_clip(samples: &mut [f32], gain: f32) {
    for sample in samples {
        let v = *sample * gain;
        let abs = v.abs();
        *sample = if abs <= 0.95 {
            v
        } else {
            let excess = (abs - 0.95) * 20.0;
            v.signum() * (0.95 + 0.05 * excess.tanh())
        };
    }
}

/// Computes effective playback volume using `rl-core`'s parity-verified loudness/crossfade curve.
pub fn effective_volume(
    user_volume: f32,
    normalize_volume: bool,
    loudness_db: Option<f64>,
    crossfade_seconds: i32,
    fading_in: bool,
    position_ms: i64,
    duration_ms: i64,
) -> f32 {
    core_effective_volume(
        user_volume,
        normalize_volume,
        loudness_db,
        crossfade_seconds,
        fading_in,
        position_ms,
        duration_ms,
    )
    .0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine_stereo(rate: u32, freq: f32, ms: u32) -> Vec<f32> {
        let frames = (rate as usize * ms as usize) / 1000;
        let mut out = Vec::with_capacity(frames * 2);
        for i in 0..frames {
            let s = (2.0 * std::f32::consts::PI * freq * (i as f32) / (rate as f32)).sin() * 0.4;
            out.push(s);
            out.push(s);
        }
        out
    }

    #[test]
    fn passthrough_returns_identical_samples() {
        let mut dsp = TempoPitchDsp::new(48_000, 48_000);
        let input = sine_stereo(48_000, 440.0, 20);
        assert_eq!(dsp.process(&input), input);
    }

    #[test]
    fn tempo_and_pitch_produce_expected_frame_ratios() {
        let input = sine_stereo(48_000, 440.0, 500);
        let in_frames = input.len() / 2;

        let mut fast = TempoPitchDsp::new(48_000, 48_000);
        fast.set_tuning(1.5, 0);
        let fast_out = fast.process(&input);
        let fast_frames = fast_out.len() / 2;
        assert!(fast_frames < in_frames && fast_frames > in_frames / 3);

        let mut pitched = TempoPitchDsp::new(48_000, 48_000);
        pitched.set_tuning(1.0, 4);
        let pitched_out = pitched.process(&input);
        let pitched_frames = pitched_out.len() / 2;
        assert!(pitched_frames > in_frames / 2 && pitched_frames < in_frames * 2);
    }

    #[test]
    fn soft_clip_caps_excessive_peaks_smoothly() {
        let mut buf = vec![0.5, -0.5, 2.5, -3.0];
        apply_gain_and_soft_clip(&mut buf, 1.0);
        assert!((buf[0] - 0.5).abs() < 1e-6);
        assert!((buf[1] + 0.5).abs() < 1e-6);
        assert!(buf[2] > 0.95 && buf[2] <= 1.0);
        assert!(buf[3] < -0.95 && buf[3] >= -1.0);
    }
}
