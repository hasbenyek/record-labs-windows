//! Shazam-compatible acoustic fingerprint generator, ported from
//! `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/SongSignature.kt`.

pub mod google_sound_search;
pub mod humming;

use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::LazyLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;

pub const SAMPLE_RATE: usize = 16_000;
const WINDOW: usize = 2048;
const BINS: usize = 1025;
const HISTORY: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SongSignature {
    pub uri: String,
    pub sample_ms: i64,
    pub peak_count: i32,
}

struct Peak {
    fft_pass: i32,
    magnitude: i32,
    bin: i32,
}

static HANNING: LazyLock<Vec<f64>> = LazyLock::new(|| {
    (0..WINDOW)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * ((i + 1) as f64) / ((WINDOW + 1) as f64)).cos())
        .collect()
});

static CRC_TABLE: LazyLock<[u32; 256]> = LazyLock::new(|| {
    let mut table = [0_u32; 256];
    for (n, entry) in table.iter_mut().enumerate() {
        let mut c = n as u32;
        for _ in 0..8 {
            c = if (c & 1) != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
        *entry = c;
    }
    table
});

fn wrap_index(value: isize, by: usize) -> usize {
    value.rem_euclid(by as isize) as usize
}

/// Generates a Shazam-compatible signature from 16 kHz mono `samples` starting at `start_sample`,
/// covering up to `max_seconds` (or until at least 255 peaks are found if more audio exists).
pub fn generate(samples: &[i16], start_sample: usize, max_seconds: f64) -> Option<SongSignature> {
    if samples.len().saturating_sub(start_sample) < 128 {
        return None;
    }
    let mut ring = [0_i32; WINDOW];
    let mut ring_position = 0_usize;
    let mut fft_outputs = vec![[0.0_f64; BINS]; HISTORY];
    let mut fft_position = 0_usize;
    let mut spread = vec![[0.0_f64; BINS]; HISTORY];
    let mut spread_position = 0_usize;
    let mut spread_written = 0_usize;
    let mut bands: HashMap<i32, Vec<Peak>> = HashMap::new();
    let mut peak_total = 0_i32;
    let mut number_samples = 0_usize;
    let mut processed = start_sample;

    let mut real = [0.0_f64; WINDOW];
    let mut imaginary = [0.0_f64; WINDOW];
    let mut spread_last = [0.0_f64; BINS];
    let neighbours = [-10_isize, -7, -4, -3, 1, 2, 5, 8];
    let others = [
        -53_isize, -45, 165, 172, 179, 186, 193, 200, 214, 221, 228, 235, 242, 249,
    ];

    while samples.len() - processed >= 128
        && ((number_samples as f64) / (SAMPLE_RATE as f64) < max_seconds || peak_total < 255)
    {
        number_samples += 128;
        for i in 0..128 {
            ring[ring_position + i] = i32::from(samples[processed + i]);
        }
        processed += 128;
        ring_position = (ring_position + 128) % WINDOW;
        for i in 0..WINDOW {
            real[i] = HANNING[i] * f64::from(ring[(ring_position + i) % WINDOW]);
            imaginary[i] = 0.0;
        }
        fft(&mut real, &mut imaginary);
        let output = &mut fft_outputs[fft_position];
        let scale = f64::from(1_i32 << 17);
        for i in 0..BINS {
            output[i] = ((real[i] * real[i] + imaginary[i] * imaginary[i]) / scale).max(1e-10);
        }
        fft_position = (fft_position + 1) % HISTORY;

        for i in 0..(BINS - 3) {
            spread_last[i] = output[i].max(output[i + 1].max(output[i + 2]));
        }
        spread_last[(BINS - 3)..BINS].copy_from_slice(&output[(BINS - 3)..BINS]);

        let sp = spread_position as isize;
        let i1 = wrap_index(sp - 1, HISTORY);
        let i2 = wrap_index(sp - 3, HISTORY);
        let i3 = wrap_index(sp - 6, HISTORY);
        for (i, &val) in spread_last.iter().enumerate() {
            let a = val.max(spread[i1][i]);
            let b = a.max(spread[i2][i]);
            let c = b.max(spread[i3][i]);
            spread[i1][i] = a;
            spread[i2][i] = b;
            spread[i3][i] = c;
        }
        spread[spread_position] = spread_last;
        spread_position = (spread_position + 1) % HISTORY;
        spread_written += 1;
        if spread_written < 46 {
            continue;
        }

        let f46 = &fft_outputs[wrap_index(fft_position as isize - 46, HISTORY)];
        let s49 = &spread[wrap_index(spread_position as isize - 49, HISTORY)];
        for bin in 10..1015 {
            let value = f46[bin];
            if value < 1.0 / 64.0 || value < s49[bin - 1] {
                continue;
            }
            let mut max_neighbour = 0.0_f64;
            for offset in neighbours {
                max_neighbour = max_neighbour.max(s49[(bin as isize + offset) as usize]);
            }
            if value <= max_neighbour {
                continue;
            }
            let mut max_other = max_neighbour;
            for offset in others {
                let row = wrap_index(spread_position as isize + offset, HISTORY);
                max_other = max_other.max(spread[row][bin - 1]);
            }
            if value <= max_other {
                continue;
            }

            let fft_number = (spread_written - 46) as i32;
            let magnitude = (1.0_f64 / 64.0).max(value).ln() * 1477.3 + 6144.0;
            let before = (1.0_f64 / 64.0).max(f46[bin - 1]).ln() * 1477.3 + 6144.0;
            let after = (1.0_f64 / 64.0).max(f46[bin + 1]).ln() * 1477.3 + 6144.0;
            let variation1 = magnitude * 2.0 - before - after;
            if variation1 <= 0.0 {
                continue;
            }
            let variation2 = (after - before) * 32.0 / variation1;
            let corrected_bin = (bin as f64) * 64.0 + variation2;
            let frequency_hz =
                (corrected_bin * ((SAMPLE_RATE as f64) / 2.0 / 1024.0 / 64.0)) as i32;
            let band = match frequency_hz {
                250..=519 => 0,
                520..=1449 => 1,
                1450..=3499 => 2,
                3500..=5500 => 3,
                _ => continue,
            };
            bands.entry(band).or_default().push(Peak {
                fft_pass: fft_number,
                magnitude: magnitude as i32,
                bin: corrected_bin as i32,
            });
            peak_total += 1;
        }
    }

    if number_samples == 0 {
        return None;
    }
    let binary = encode(&bands, number_samples);
    Some(SongSignature {
        uri: format!(
            "data:audio/vnd.shazam.sig;base64,{}",
            STANDARD.encode(binary)
        ),
        sample_ms: (number_samples as i64) * 1000 / (SAMPLE_RATE as i64),
        peak_count: peak_total,
    })
}

fn encode(bands: &HashMap<i32, Vec<Peak>>, number_samples: usize) -> Vec<u8> {
    let mut keys: Vec<i32> = bands.keys().copied().collect();
    keys.sort_unstable();

    let mut contents = Vec::new();
    for band in keys {
        let Some(peaks) = bands.get(&band) else {
            continue;
        };
        let mut buffer = Vec::new();
        let mut pass = 0_i32;
        for peak in peaks {
            if peak.fft_pass - pass >= 255 {
                buffer.push(0xFF);
                buffer.extend_from_slice(&peak.fft_pass.to_le_bytes());
                pass = peak.fft_pass;
            }
            buffer.push((peak.fft_pass - pass) as u8);
            buffer.extend_from_slice(&(peak.magnitude as i16).to_le_bytes());
            buffer.extend_from_slice(&(peak.bin as i16).to_le_bytes());
            pass = peak.fft_pass;
        }
        contents.extend_from_slice(&(0x6003_0040_i32 + band).to_le_bytes());
        contents.extend_from_slice(&(buffer.len() as i32).to_le_bytes());
        contents.extend_from_slice(&buffer);
        let pad = (-(buffer.len() as isize)).rem_euclid(4) as usize;
        contents.resize(contents.len() + pad, 0);
    }

    let mut body = Vec::new();
    body.extend_from_slice(&(0x9411_9C00_u32 as i32).to_le_bytes());
    body.extend_from_slice(&0_i32.to_le_bytes());
    body.extend_from_slice(&0_i32.to_le_bytes());
    body.extend_from_slice(&0_i32.to_le_bytes());
    body.extend_from_slice(&(3_i32 << 27).to_le_bytes());
    body.extend_from_slice(&0_i32.to_le_bytes());
    body.extend_from_slice(&0_i32.to_le_bytes());
    let adjusted_samples = (number_samples as f64 + (SAMPLE_RATE as f64) * 0.24) as i32;
    body.extend_from_slice(&adjusted_samples.to_le_bytes());
    body.extend_from_slice(&((15_i32 << 19) + 0x40000).to_le_bytes());
    body.extend_from_slice(&0x4000_0000_i32.to_le_bytes());
    body.extend_from_slice(&((contents.len() + 8) as i32).to_le_bytes());
    body.extend_from_slice(&contents);

    let mut checked = Vec::with_capacity(4 + body.len());
    checked.extend_from_slice(&((contents.len() + 8) as i32).to_le_bytes());
    checked.extend_from_slice(&body);

    let mut message = Vec::with_capacity(8 + checked.len());
    message.extend_from_slice(&(0xCAFE_2580_u32 as i32).to_le_bytes());
    message.extend_from_slice(&crc32(&checked).to_le_bytes());
    message.extend_from_slice(&checked);
    message
}

fn fft(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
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
    let mut length = 2_usize;
    while length <= n {
        let angle = -2.0 * PI / (length as f64);
        let w_re = angle.cos();
        let w_im = angle.sin();
        let mut start = 0_usize;
        while start < n {
            let mut cur_re = 1.0_f64;
            let mut cur_im = 0.0_f64;
            for k in 0..(length / 2) {
                let a = start + k;
                let b = a + length / 2;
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
            start += length;
        }
        length <<= 1;
    }
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFF_u32;
    for &b in data {
        crc = CRC_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc ^ 0xFFFF_FFFF
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_input_returns_none() {
        assert_eq!(generate(&[0_i16; 127], 0, 12.0), None);
    }

    #[test]
    fn generates_valid_shazam_container_for_pulsed_tones() {
        // Time-varying bursts across all 4 bands (constant steady tones have no temporal peaks).
        let samples: Vec<i16> = (0..(SAMPLE_RATE * 3))
            .map(|i| {
                let t = i as f64 / SAMPLE_RATE as f64;
                let burst = if ((i / 2048) % 3) == 1 { 1.0 } else { 0.05 };
                let freq_shift = ((i / 6144) as f64) * 180.0;
                let s = (2.0 * PI * (400.0 + freq_shift) * t).sin()
                    + (2.0 * PI * (900.0 + freq_shift) * t).sin()
                    + (2.0 * PI * (2100.0 + freq_shift) * t).sin()
                    + (2.0 * PI * (4000.0 + freq_shift) * t).sin();
                (s * burst * 5000.0) as i16
            })
            .collect();
        let sig = generate(&samples, 0, 12.0).expect("signature");
        assert!(sig.uri.starts_with("data:audio/vnd.shazam.sig;base64,"));
        assert_eq!(sig.sample_ms, 3000);
        assert!(sig.peak_count > 0, "expected peaks, got {}", sig.peak_count);
    }
}
