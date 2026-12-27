//! Loudness normalization and crossfade envelope calculations, ported from
//! `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/PlaybackEffects.kt`.

use std::collections::{HashMap, HashSet};
use std::f32::consts::PI;
use std::sync::Mutex;

use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EffectsVolumeResult {
    pub volume_micro: i32,
    pub fading_in: bool,
}

/// Attenuation factor from YouTube Music `loudnessDb` (`0..=18` dB downward only).
pub fn normalization_gain(normalize_volume: bool, loudness_db: Option<f64>) -> f32 {
    if !normalize_volume {
        return 1.0;
    }
    let Some(db) = loudness_db else {
        return 1.0;
    };
    if db.is_nan() {
        return 1.0;
    }
    10.0_f64.powf(-db.clamp(0.0, 18.0) / 20.0) as f32
}

/// Equal-power sine fade multiplier (`0.0..=1.0`) and updated `fading_in` flag.
pub fn fade_level(
    crossfade_seconds: i32,
    fading_in: bool,
    position_ms: i64,
    duration_ms: i64,
) -> (f32, bool) {
    if crossfade_seconds <= 0 {
        return (1.0, fading_in);
    }
    let raw_ms = i64::from(crossfade_seconds).saturating_mul(1_000);
    let fade_ms = if duration_ms > 0 {
        raw_ms.min(duration_ms / 3)
    } else {
        raw_ms
    }
    .max(1);

    let mut next_fading_in = fading_in;
    let mut level = 1.0_f32;
    if next_fading_in {
        if position_ms >= fade_ms {
            next_fading_in = false;
        } else {
            level = level.min((position_ms.max(0) as f32) / (fade_ms as f32));
        }
    }
    if duration_ms > 0 {
        let left = duration_ms - position_ms;
        if left < fade_ms {
            level = level.min((left.max(0) as f32) / (fade_ms as f32));
        }
    }
    let curved = (level.clamp(0.0, 1.0) * PI / 2.0).sin();
    (curved, next_fading_in)
}

/// Effective volume (`0.0..=1.0`) and updated `fading_in` state.
pub fn effective_volume(
    user_volume: f32,
    normalize_volume: bool,
    loudness_db: Option<f64>,
    crossfade_seconds: i32,
    fading_in: bool,
    position_ms: i64,
    duration_ms: i64,
) -> (f32, bool) {
    let norm_gain = normalization_gain(normalize_volume, loudness_db);
    let (fade, next_fading_in) = fade_level(crossfade_seconds, fading_in, position_ms, duration_ms);
    let volume = (user_volume.clamp(0.0, 1.0) * norm_gain * fade).clamp(0.0, 1.0);
    (volume, next_fading_in)
}

/// Parity-friendly wrapper returning micro-volume (`0..=1_000_000`) and updated `fading_in`.
pub fn compute_effects_volume(
    user_volume: f32,
    normalize_volume: bool,
    loudness_db: Option<f64>,
    crossfade_seconds: i32,
    fading_in: bool,
    position_ms: i64,
    duration_ms: i64,
) -> EffectsVolumeResult {
    let (volume, next_fading_in) = effective_volume(
        user_volume,
        normalize_volume,
        loudness_db,
        crossfade_seconds,
        fading_in,
        position_ms,
        duration_ms,
    );
    let volume_micro = ((f64::from(volume) * 1_000_000.0) + 0.5).floor() as i32;
    EffectsVolumeResult {
        volume_micro,
        fading_in: next_fading_in,
    }
}

/// Thread-safe per-track loudness registry (`TrackLoudness` in `PlaybackEffects.kt`).
#[derive(Default)]
pub struct TrackLoudnessStore {
    inner: Mutex<TrackLoudnessState>,
}

#[derive(Default)]
struct TrackLoudnessState {
    known: HashMap<String, f64>,
    asked: HashSet<String>,
}

impl TrackLoudnessStore {
    pub fn record(&self, video_id: &str, loudness_db: Option<f64>) {
        let Some(db) = loudness_db else {
            return;
        };
        if db.is_nan() {
            return;
        }
        if let Ok(mut guard) = self.inner.lock() {
            guard.known.insert(video_id.to_string(), db);
        }
    }

    pub fn of(&self, video_id: &str) -> Option<f64> {
        self.inner
            .lock()
            .ok()
            .and_then(|guard| guard.known.get(video_id).copied())
    }

    pub fn mark_if_unasked(&self, video_id: &str) -> bool {
        if video_id.starts_with("local:") {
            return false;
        }
        self.inner.lock().ok().is_some_and(|mut guard| {
            !guard.known.contains_key(video_id) && guard.asked.insert(video_id.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_downward_up_to_18db() {
        let res = compute_effects_volume(1.0, true, Some(6.0), 0, false, 0, 0);
        assert!((res.volume_micro - 501_187).abs() <= 2);
        let clamped = compute_effects_volume(1.0, true, Some(40.0), 0, false, 0, 0);
        let at_18 = compute_effects_volume(1.0, true, Some(18.0), 0, false, 0, 0);
        assert_eq!(clamped.volume_micro, at_18.volume_micro);
    }

    #[test]
    fn crossfade_caps_at_third_of_duration() {
        let res = compute_effects_volume(1.0, false, None, 10, true, 1_500, 9_000);
        // fade_ms = min(10_000, 9_000/3) = 3_000 -> level = 0.5 -> sin(pi/4)
        assert!(res.fading_in);
        assert!((res.volume_micro - 707_107).abs() <= 2);
    }
}
