//! Pure-Rust Humming / Singing recognition helpers:
//! - 16 kHz mono PCM -> RIFF/WAVE encoder
//! - Lightweight YIN-style pitch tracker (`80 Hz..900 Hz`) for live note feedback
//! - Pure-Rust SHA-1 + HMAC-SHA1 signing and multipart builder for ACRCloud Humming (`/v1/identify`)
//! - JSON response parser for `metadata.humming[]` (primary) and `metadata.music[]` (fallback)

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::SAMPLE_RATE;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AcrCloudCredentials {
    pub host: String,
    pub access_key: String,
    pub access_secret: String,
}

impl AcrCloudCredentials {
    pub fn normalized_host(&self) -> String {
        let h = self.host.trim();
        let h = h
            .strip_prefix("https://")
            .or_else(|| h.strip_prefix("http://"))
            .unwrap_or(h);
        h.trim_end_matches('/').to_string()
    }

    pub fn is_configured(&self) -> bool {
        !self.normalized_host().is_empty()
            && !self.access_key.trim().is_empty()
            && !self.access_secret.trim().is_empty()
    }

    pub fn identify_url(&self) -> String {
        format!("https://{}/v1/identify", self.normalized_host())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HummingPitchFrame {
    pub hz: f32,
    pub note_name: String,
    pub confidence: f32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HummingCandidate {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub score_pct: u8,
    pub youtube_video_id: Option<String>,
}

/// Encodes signed 16-bit mono PCM samples at `SAMPLE_RATE` (16 kHz) into a standard RIFF/WAVE file.
pub fn encode_wav_16k_mono(samples: &[i16]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let file_len = 36_u32.saturating_add(data_len);
    let sample_rate = SAMPLE_RATE as u32;
    let byte_rate = sample_rate * 2;

    let mut out = Vec::with_capacity(44 + samples.len() * 2);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&file_len.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1_u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2_u16.to_le_bytes()); // block align
    out.extend_from_slice(&16_u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    for &s in samples {
        out.extend_from_slice(&s.to_le_bytes());
    }
    out
}

/// Converts a fundamental frequency in Hz to the nearest equal-temperament musical note name (e.g. `"A4"`).
pub fn hz_to_note_name(hz: f32) -> String {
    const NAMES: [&str; 12] = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let midi = (69.0 + 12.0 * (hz / 440.0).log2()).round() as i32;
    let idx = midi.rem_euclid(12) as usize;
    let octave = midi.div_euclid(12) - 1;
    format!("{}{}", NAMES[idx], octave)
}

/// Lightweight YIN-style pitch tracker tuned for human humming and singing (`80 Hz..900 Hz`).
/// Returns `None` for silence or unvoiced noise.
pub fn detect_pitch_frame(samples: &[i16]) -> Option<HummingPitchFrame> {
    const WIN: usize = 2048;
    if samples.len() < WIN {
        return None;
    }
    let slice = &samples[samples.len() - WIN..];
    let half = WIN / 2;

    // RMS gate so silence / quiet room hiss never produces bogus notes.
    let mut energy = 0.0_f64;
    for &s in slice {
        let v = f64::from(s) / 32_768.0;
        energy += v * v;
    }
    let rms = (energy / (WIN as f64)).sqrt();
    if rms < 0.012 {
        return None;
    }

    let tau_min = (SAMPLE_RATE / 900).max(2); // ~17 (~941 Hz)
    let tau_max = (SAMPLE_RATE / 80).min(half - 2); // ~200 (~80 Hz)

    // Difference function d(tau)
    let mut diff = vec![0.0_f64; tau_max + 2];
    for tau in 1..=(tau_max + 1) {
        let mut sum = 0.0_f64;
        for j in 0..half {
            let delta = f64::from(slice[j]) - f64::from(slice[j + tau]);
            sum += delta * delta;
        }
        diff[tau] = sum;
    }

    // Cumulative mean normalized difference function d'(tau)
    let mut cmnd = vec![1.0_f64; tau_max + 2];
    let mut running_sum = 0.0_f64;
    for tau in 1..=(tau_max + 1) {
        running_sum += diff[tau];
        cmnd[tau] = if running_sum > 1e-9 {
            diff[tau] * (tau as f64) / running_sum
        } else {
            1.0
        };
    }

    // Absolute threshold search for first dip below 0.28, falling back to global minimum.
    let mut best_tau = None;
    let mut tau = tau_min;
    while tau <= tau_max {
        if cmnd[tau] < 0.28 {
            while tau + 1 <= tau_max && cmnd[tau + 1] < cmnd[tau] {
                tau += 1;
            }
            best_tau = Some(tau);
            break;
        }
        tau += 1;
    }
    let tau_est = match best_tau {
        Some(t) => t,
        None => {
            let (idx, &val) = cmnd[tau_min..=tau_max]
                .iter()
                .enumerate()
                .min_by(|a, b| a.1.total_cmp(b.1))?;
            if val > 0.42 {
                return None;
            }
            tau_min + idx
        }
    };

    // Parabolic interpolation around `tau_est` for sub-sample accuracy.
    let better_tau = if tau_est > 1 && tau_est + 1 < cmnd.len() {
        let s0 = cmnd[tau_est - 1];
        let s1 = cmnd[tau_est];
        let s2 = cmnd[tau_est + 1];
        let denom = 2.0 * (2.0 * s1 - s2 - s0);
        if denom.abs() > 1e-9 {
            (tau_est as f64) + (s2 - s0) / denom
        } else {
            tau_est as f64
        }
    } else {
        tau_est as f64
    };

    let hz = (SAMPLE_RATE as f64 / better_tau) as f32;
    if !(75.0..=950.0).contains(&hz) {
        return None;
    }
    let confidence = (1.0 - cmnd[tau_est]).clamp(0.0, 1.0) as f32;
    Some(HummingPitchFrame {
        hz,
        note_name: hz_to_note_name(hz),
        confidence,
    })
}

/// Pure-Rust FIPS 180-4 SHA-1 (used strictly for ACRCloud `/v1/identify` v1 request HMAC signing).
fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h0: u32 = 0x6745_2301;
    let mut h1: u32 = 0xEFCD_AB89;
    let mut h2: u32 = 0x98BA_DCFE;
    let mut h3: u32 = 0x1032_5476;
    let mut h4: u32 = 0xC3D2_E1F0;

    let bit_len = (data.len() as u64) * 8;
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0_u32; 80];
    for chunk in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }

        let (mut a, mut b, mut c, mut d, mut e) = (h0, h1, h2, h3, h4);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999_u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1_u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC_u32),
                _ => (b ^ c ^ d, 0xCA62_C1D6_u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h0 = h0.wrapping_add(a);
        h1 = h1.wrapping_add(b);
        h2 = h2.wrapping_add(c);
        h3 = h3.wrapping_add(d);
        h4 = h4.wrapping_add(e);
    }

    let mut digest = [0_u8; 20];
    digest[0..4].copy_from_slice(&h0.to_be_bytes());
    digest[4..8].copy_from_slice(&h1.to_be_bytes());
    digest[8..12].copy_from_slice(&h2.to_be_bytes());
    digest[12..16].copy_from_slice(&h3.to_be_bytes());
    digest[16..20].copy_from_slice(&h4.to_be_bytes());
    digest
}

pub fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    let mut k_block = [0_u8; 64];
    if key.len() > 64 {
        let hashed = sha1(key);
        k_block[..20].copy_from_slice(&hashed);
    } else {
        k_block[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36_u8; 64];
    let mut opad = [0x5C_u8; 64];
    for i in 0..64 {
        ipad[i] ^= k_block[i];
        opad[i] ^= k_block[i];
    }
    let mut inner = Vec::with_capacity(64 + message.len());
    inner.extend_from_slice(&ipad);
    inner.extend_from_slice(message);
    let inner_hash = sha1(&inner);

    let mut outer = Vec::with_capacity(64 + 20);
    outer.extend_from_slice(&opad);
    outer.extend_from_slice(&inner_hash);
    sha1(&outer)
}

/// Generates the Base64 HMAC-SHA1 signature required by ACRCloud `/v1/identify` (`signature_version=1`).
pub fn acrcloud_signature(access_key: &str, access_secret: &str, timestamp: u64) -> String {
    let string_to_sign = format!(
        "POST\n/v1/identify\n{}\naudio\n1\n{}",
        access_key.trim(),
        timestamp
    );
    STANDARD.encode(hmac_sha1(
        access_secret.trim().as_bytes(),
        string_to_sign.as_bytes(),
    ))
}

/// Builds a `multipart/form-data` payload for ACRCloud `/v1/identify`.
/// Returns `(content_type_header, body_bytes)`.
pub fn build_acrcloud_multipart(
    wav_bytes: &[u8],
    creds: &AcrCloudCredentials,
    timestamp: u64,
) -> (String, Vec<u8>) {
    let boundary = format!("----RecordLabsHumBoundary{timestamp}");
    let sig = acrcloud_signature(&creds.access_key, &creds.access_secret, timestamp);
    let mut body = Vec::with_capacity(wav_bytes.len() + 1024);

    let mut push_field = |name: &str, value: &str| {
        body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
        body.extend_from_slice(
            format!("Content-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n")
                .as_bytes(),
        );
    };

    push_field("access_key", creds.access_key.trim());
    push_field("data_type", "audio");
    push_field("signature_version", "1");
    push_field("timestamp", &timestamp.to_string());
    push_field("sample_bytes", &wav_bytes.len().to_string());
    push_field("signature", &sig);

    body.extend_from_slice(format!("--{boundary}\r\n").as_bytes());
    body.extend_from_slice(
        b"Content-Disposition: form-data; name=\"sample\"; filename=\"hum.wav\"\r\n\
          Content-Type: audio/wav\r\n\r\n",
    );
    body.extend_from_slice(wav_bytes);
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

    (format!("multipart/form-data; boundary={boundary}"), body)
}

fn normalize_score_pct(raw: &Value) -> u8 {
    let num = if let Some(f) = raw.as_f64() {
        f
    } else if let Some(s) = raw.as_str() {
        s.trim().parse::<f64>().unwrap_or(0.0)
    } else {
        0.0
    };
    let scaled = if num <= 1.0 && num > 0.0 {
        num * 100.0
    } else {
        num
    };
    scaled.round().clamp(0.0, 100.0) as u8
}

fn parse_candidate_array(arr: &[Value]) -> Vec<HummingCandidate> {
    let mut out = Vec::new();
    for item in arr {
        let Some(title) = item
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let artist = item
            .get("artists")
            .and_then(Value::as_array)
            .and_then(|list| {
                let names: Vec<&str> = list
                    .iter()
                    .filter_map(|a| a.get("name").and_then(Value::as_str).map(str::trim))
                    .filter(|s| !s.is_empty())
                    .collect();
                (!names.is_empty()).then(|| names.join(", "))
            })
            .unwrap_or_default();
        let album = item
            .pointer("/album/name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let score_pct = item.get("score").map_or(0, normalize_score_pct);
        let youtube_video_id = item
            .pointer("/external_metadata/youtube/vid")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        out.push(HummingCandidate {
            title: title.to_string(),
            artist,
            album,
            score_pct,
            youtube_video_id,
        });
    }
    out
}

/// Parses an ACRCloud `/v1/identify` JSON response, preferring `metadata.humming[]` then `metadata.music[]`.
pub fn parse_acrcloud_response(json_str: &str) -> Result<Vec<HummingCandidate>, String> {
    let root: Value =
        serde_json::from_str(json_str).map_err(|e| format!("Invalid ACRCloud JSON: {e}"))?;
    let code = root
        .pointer("/status/code")
        .and_then(Value::as_i64)
        .unwrap_or(-1);
    if code == 1001 {
        // 1001 = No result
        return Ok(Vec::new());
    }
    if code != 0 {
        let msg = root
            .pointer("/status/msg")
            .and_then(Value::as_str)
            .unwrap_or("Unknown error");
        return Err(format!("ACRCloud error {code}: {msg}"));
    }

    let mut candidates = Vec::new();
    if let Some(arr) = root.pointer("/metadata/humming").and_then(Value::as_array) {
        candidates.extend(parse_candidate_array(arr));
    }
    if candidates.is_empty()
        && let Some(arr) = root.pointer("/metadata/music").and_then(Value::as_array)
    {
        candidates.extend(parse_candidate_array(arr));
    }
    candidates.sort_by(|a, b| b.score_pct.cmp(&a.score_pct));
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::PI;

    #[test]
    fn wav_header_is_valid_16k_mono() {
        let pcm = [0_i16, 1000, -1000, 32767];
        let wav = encode_wav_16k_mono(&pcm);
        assert_eq!(wav.len(), 44 + 8);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..16], b"WAVEfmt ");
        assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 1); // mono
        assert_eq!(
            u32::from_le_bytes([wav[24], wav[25], wav[26], wav[27]]),
            16_000
        );
        assert_eq!(u16::from_le_bytes([wav[34], wav[35]]), 16); // 16-bit
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(u32::from_le_bytes([wav[40], wav[41], wav[42], wav[43]]), 8);
    }

    #[test]
    fn yin_detects_440hz_as_a4() {
        let samples: Vec<i16> = (0..4096)
            .map(|i| {
                let t = i as f64 / SAMPLE_RATE as f64;
                ((2.0 * PI * 440.0 * t).sin() * 12_000.0) as i16
            })
            .collect();
        let frame = detect_pitch_frame(&samples).expect("detected A4");
        assert!((frame.hz - 440.0).abs() < 4.0, "got {} Hz", frame.hz);
        assert_eq!(frame.note_name, "A4");
        assert!(frame.confidence > 0.85, "got conf {}", frame.confidence);
    }

    #[test]
    fn acrcloud_hmac_sha1_matches_rfc_and_spec() {
        // RFC 2202 test vector #2: key = "Jefe", data = "what do ya want for nothing?"
        let mac = hmac_sha1(b"Jefe", b"what do ya want for nothing?");
        let hex: String = mac.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(hex, "effcdf6ae5eb2fa2d27416d5f184df9c259a7c79");

        let sig = acrcloud_signature("mykey", "mysecret", 1_700_000_000);
        assert!(!sig.is_empty());
        assert!(STANDARD.decode(&sig).is_ok());
    }

    #[test]
    fn parses_acrcloud_humming_candidates_sorted_by_score() {
        let sample = r#"{
            "status": { "msg": "Success", "code": 0 },
            "metadata": {
                "humming": [
                    { "title": "Song Low", "score": "0.62", "artists": [{ "name": "Artist B" }], "album": { "name": "Alb B" } },
                    { "title": "Song Best", "score": "0.91", "artists": [{ "name": "Artist A" }], "album": { "name": "Alb A" }, "external_metadata": { "youtube": { "vid": "abc123XYZ" } } }
                ]
            }
        }"#;
        let out = parse_acrcloud_response(sample).unwrap();
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].title, "Song Best");
        assert_eq!(out[0].score_pct, 91);
        assert_eq!(out[0].youtube_video_id.as_deref(), Some("abc123XYZ"));
        assert_eq!(out[1].score_pct, 62);
    }
}
