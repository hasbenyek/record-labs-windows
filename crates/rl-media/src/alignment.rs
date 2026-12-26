//! Song / Music Video audio timeline alignment (16-band log-FFT + Viterbi DP)
//! and EBML WebM/Opus packet extraction, ported from
//! `shared/src/jvmSharedMain/kotlin/com/recordlabs/desktop/data/AudioAlignment.kt`.

use std::f64::consts::PI;

use rl_core::models::CounterpartSegment;

pub const SAMPLE_RATE: usize = 8_000;
const FFT_SIZE: usize = 512;
const HOP: usize = 400;
const BANDS: usize = 16;
const WINDOW: usize = 120;
const WINDOW_STEP: usize = 60;
const SAME_OFFSET: i32 = 2;
const CHANGE_PENALTY: f32 = 1.5;
const BACKWARD_PENALTY: f32 = 50.0;
const MIN_AVERAGE_SCORE: f64 = 0.62;
const CANDIDATES: usize = 6;
const FRAME_MS: i64 = (HOP as i64) * 1_000 / (SAMPLE_RATE as i64);

const ID_SEGMENT: u64 = 0x1853_8067;
const ID_CLUSTER: u64 = 0x1F43_B675;
const ID_BLOCK_GROUP: u64 = 0xA0;
const ID_SIMPLE_BLOCK: u64 = 0xA3;
const ID_BLOCK: u64 = 0xA1;

/// Aligns mono 8 kHz `song` PCM with `video` PCM using Viterbi over 6-second feature windows.
pub fn align(song: &[i16], video: &[i16]) -> Option<Vec<CounterpartSegment>> {
    let s = features(song);
    let v = features(video);
    if s.len() < WINDOW * 2 || v.len() < WINDOW {
        return None;
    }

    let starts: Vec<usize> = (0..=(s.len() - WINDOW)).step_by(WINDOW_STEP).collect();
    let scores: Vec<Vec<f32>> = starts
        .iter()
        .map(|&start| match_scores(&s, start, &v))
        .collect();
    if scores.iter().any(Vec::is_empty) {
        return None;
    }

    let own: Vec<Vec<(i32, f32)>> = starts
        .iter()
        .enumerate()
        .map(|(i, &start)| best_offsets(&scores[i], start))
        .collect();

    let mut all_own: Vec<(i32, f32)> = own.iter().flatten().copied().collect();
    all_own.sort_by(|a, b| b.1.total_cmp(&a.1));

    let mut common: Vec<i32> = Vec::new();
    for (offset, _) in all_own {
        if common
            .iter()
            .all(|&existing| (existing - offset).abs() > SAME_OFFSET)
        {
            common.push(offset);
        }
    }

    let mut candidates: Vec<Vec<(i32, f32)>> = Vec::with_capacity(starts.len());
    for i in 0..starts.len() {
        let mut list = own[i].clone();
        for &offset in &common {
            let position_i32 = (starts[i] as i32) + offset;
            if position_i32 >= 0 {
                let position = position_i32 as usize;
                if position < scores[i].len()
                    && list
                        .iter()
                        .all(|&(existing, _)| (existing - offset).abs() > SAME_OFFSET)
                {
                    list.push((offset, scores[i][position]));
                }
            }
        }
        candidates.push(list);
    }

    let n = starts.len();
    let mut total: Vec<Vec<f32>> = candidates.iter().map(|c| vec![0.0; c.len()]).collect();
    let mut from: Vec<Vec<usize>> = candidates.iter().map(|c| vec![0; c.len()]).collect();

    for (j, &(_, score)) in candidates[0].iter().enumerate() {
        total[0][j] = score;
    }

    for i in 1..n {
        for (j, &(offset, score)) in candidates[i].iter().enumerate() {
            let mut best = f32::NEG_INFINITY;
            let mut best_k = 0usize;
            for (k, &(previous, _)) in candidates[i - 1].iter().enumerate() {
                let penalty = if (previous - offset).abs() <= SAME_OFFSET {
                    0.0
                } else if offset < previous {
                    BACKWARD_PENALTY
                } else {
                    CHANGE_PENALTY
                };
                let value = total[i - 1][k] - penalty;
                if value > best {
                    best = value;
                    best_k = k;
                }
            }
            total[i][j] = best + score;
            from[i][j] = best_k;
        }
    }

    let mut path = vec![0usize; n];
    // Explicit strict `>` loop to match Kotlin `maxBy` first-max tie-breaking.
    let mut best_last_idx = 0usize;
    let mut best_last_val = total[n - 1][0];
    for (idx, &val) in total[n - 1].iter().enumerate().skip(1) {
        if val > best_last_val {
            best_last_val = val;
            best_last_idx = idx;
        }
    }
    path[n - 1] = best_last_idx;
    for i in (1..n).rev() {
        path[i - 1] = from[i][path[i]];
    }

    let chosen: Vec<(i32, f32)> = (0..n).map(|i| candidates[i][path[i]]).collect();
    let avg = chosen.iter().map(|c| f64::from(c.1)).sum::<f64>() / (chosen.len() as f64);
    if avg < MIN_AVERAGE_SCORE {
        return None;
    }

    struct Run {
        first_piece: usize,
        offsets: Vec<i32>,
    }

    fn median_offset(offsets: &[i32]) -> i32 {
        let mut sorted = offsets.to_vec();
        sorted.sort_unstable();
        sorted[sorted.len() / 2]
    }

    let mut runs: Vec<Run> = Vec::new();
    for (i, &(offset, _)) in chosen.iter().enumerate() {
        let append_to_last = runs
            .last()
            .is_some_and(|last| (median_offset(&last.offsets) - offset).abs() <= SAME_OFFSET);
        if append_to_last {
            if let Some(last) = runs.last_mut() {
                last.offsets.push(offset);
            }
        } else {
            runs.push(Run {
                first_piece: i,
                offsets: vec![offset],
            });
        }
    }

    while runs.len() > 1 {
        let mut shortest = 0usize;
        let mut shortest_len = runs[0].offsets.len();
        for (idx, r) in runs.iter().enumerate().skip(1) {
            if r.offsets.len() < shortest_len {
                shortest_len = r.offsets.len();
                shortest = idx;
            }
        }
        if shortest_len >= 3 {
            break;
        }
        let mut neighbors: Vec<usize> = Vec::with_capacity(2);
        if shortest > 0 {
            neighbors.push(shortest - 1);
        }
        if shortest + 1 < runs.len() {
            neighbors.push(shortest + 1);
        }
        let mut neighbour = neighbors[0];
        let mut neighbour_len = runs[neighbour].offsets.len();
        for &cand in neighbors.iter().skip(1) {
            if runs[cand].offsets.len() > neighbour_len {
                neighbour_len = runs[cand].offsets.len();
                neighbour = cand;
            }
        }

        let median = median_offset(&runs[neighbour].offsets);
        let first_piece = runs[neighbour].first_piece.min(runs[shortest].first_piece);
        let mut joined_offsets = runs[neighbour].offsets.clone();
        joined_offsets.resize(joined_offsets.len() + runs[shortest].offsets.len(), median);
        let lo = shortest.min(neighbour);
        let hi = shortest.max(neighbour);
        runs[lo] = Run {
            first_piece,
            offsets: joined_offsets,
        };
        runs.remove(hi);
    }

    let mut idx = 1usize;
    while idx < runs.len() {
        let a = median_offset(&runs[idx - 1].offsets);
        let b = median_offset(&runs[idx].offsets);
        if (a - b).abs() <= SAME_OFFSET {
            let mut merged_offsets = runs[idx - 1].offsets.clone();
            merged_offsets.extend_from_slice(&runs[idx].offsets);
            runs[idx - 1].offsets = merged_offsets;
            runs.remove(idx);
        } else {
            idx += 1;
        }
    }

    let song_end_ms = (song.len() as i64) * 1_000 / (SAMPLE_RATE as i64);
    let mut segments = Vec::with_capacity(runs.len());
    for (index, run) in runs.iter().enumerate() {
        let offset_ms = i64::from(median_offset(&run.offsets)) * FRAME_MS;
        let start_ms = if index == 0 {
            0
        } else {
            (starts[run.first_piece] as i64) * FRAME_MS
        };
        let end_ms = runs.get(index + 1).map_or(song_end_ms, |next_run| {
            (starts[next_run.first_piece] as i64) * FRAME_MS
        });
        let from_ms = start_ms.max(-offset_ms);
        let duration_ms = (end_ms - from_ms).max(0);
        if duration_ms > 0 {
            segments.push(CounterpartSegment {
                from_start_ms: from_ms,
                to_start_ms: from_ms + offset_ms,
                duration_ms,
            });
        }
    }
    Some(segments)
}

fn match_scores(s: &[[f32; BANDS]], start: usize, v: &[[f32; BANDS]]) -> Vec<f32> {
    if v.len() <= WINDOW {
        return Vec::new();
    }
    let positions = v.len() - WINDOW;
    let mut scores = vec![0.0_f32; positions];
    for p in 0..positions {
        let mut sum = 0.0_f32;
        for k in 0..WINDOW {
            let a = &s[start + k];
            let b = &v[p + k];
            for band in 0..BANDS {
                sum += a[band] * b[band];
            }
        }
        scores[p] = sum / (WINDOW as f32);
    }
    scores
}

fn best_offsets(scores: &[f32], start: usize) -> Vec<(i32, f32)> {
    let mut picked: Vec<(i32, f32)> = Vec::new();
    let mut order: Vec<usize> = (0..scores.len()).collect();
    order.sort_by(|&a, &b| scores[b].total_cmp(&scores[a]));
    for p in order {
        if picked.len() >= CANDIDATES {
            break;
        }
        let offset = (p as i32) - (start as i32);
        if picked.iter().any(|&(prev, _)| (prev - offset).abs() < 20) {
            continue;
        }
        picked.push((offset, scores[p]));
    }
    picked
}

/// Computes normalized 16-band log-energy features every 50 ms on 8 kHz mono PCM.
pub fn features(pcm: &[i16]) -> Vec<[f32; BANDS]> {
    let frames = pcm.len().saturating_sub(FFT_SIZE) / HOP;
    let window: Vec<f32> = (0..FFT_SIZE)
        .map(|i| (0.5 - 0.5 * (2.0 * PI * (i as f64) / ((FFT_SIZE - 1) as f64)).cos()) as f32)
        .collect();
    let edges: Vec<usize> = (0..=BANDS)
        .map(|band| {
            let hz = 100.0 * (3800.0_f64 / 100.0).powf((band as f64) / (BANDS as f64));
            ((hz * (FFT_SIZE as f64) / (SAMPLE_RATE as f64)) as usize).clamp(1, FFT_SIZE / 2)
        })
        .collect();

    let mut re = [0.0_f32; FFT_SIZE];
    let mut im = [0.0_f32; FFT_SIZE];
    let mut result = Vec::with_capacity(frames);

    for frame in 0..frames {
        let offset = frame * HOP;
        for i in 0..FFT_SIZE {
            re[i] = (f32::from(pcm[offset + i]) / 32_768.0) * window[i];
            im[i] = 0.0;
        }
        fft(&mut re, &mut im);
        let mut bands = [0.0_f32; BANDS];
        for band in 0..BANDS {
            let mut energy = 0.0_f64;
            let to = edges[band + 1].max(edges[band] + 1);
            for bin in edges[band]..to {
                let r = f64::from(re[bin]);
                let im_v = f64::from(im[bin]);
                energy += r * r + im_v * im_v;
            }
            bands[band] = (energy + 1e-7).ln() as f32;
        }
        let mean = (bands.iter().map(|&v| f64::from(v)).sum::<f64>() / (BANDS as f64)) as f32;
        let mut norm = 0.0_f32;
        for b in &mut bands {
            *b -= mean;
            norm += *b * *b;
        }
        norm = norm.sqrt() + 1e-6;
        for b in &mut bands {
            *b /= norm;
        }
        result.push(bands);
    }
    result
}

fn fft(re: &mut [f32; FFT_SIZE], im: &mut [f32; FFT_SIZE]) {
    let n = FFT_SIZE;
    let mut j = 0usize;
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
    let mut length = 2usize;
    while length <= n {
        let angle = -2.0 * PI / (length as f64);
        let wr = angle.cos() as f32;
        let wi = angle.sin() as f32;
        let mut i = 0usize;
        while i < n {
            let mut cr = 1.0_f32;
            let mut ci = 0.0_f32;
            for k in 0..(length / 2) {
                let a = i + k;
                let b = a + length / 2;
                let xr = re[b] * cr - im[b] * ci;
                let xi = re[b] * ci + im[b] * cr;
                re[b] = re[a] - xr;
                im[b] = im[a] - xi;
                re[a] += xr;
                im[a] += xi;
                let ncr = cr * wr - ci * wi;
                ci = cr * wi + ci * wr;
                cr = ncr;
            }
            i += length;
        }
        length <<= 1;
    }
}

/// Extracts single-frame Opus packets from a WebM / EBML byte stream (`WebmOpusDecoder.forEachBlock`).
pub fn extract_webm_opus_blocks(webm: &[u8]) -> Vec<&[u8]> {
    fn read_id(data: &[u8], at: usize) -> Option<(u64, usize)> {
        let first = *data.get(at)?;
        let length = (first.leading_zeros() as usize) + 1;
        if !(1..=4).contains(&length) || at + length > data.len() {
            return None;
        }
        let mut value = 0_u64;
        for &byte in &data[at..at + length] {
            value = (value << 8) | u64::from(byte);
        }
        Some((value, length))
    }

    fn read_size(data: &[u8], at: usize) -> Option<(i64, usize)> {
        let first = *data.get(at)?;
        let length = (first.leading_zeros() as usize) + 1;
        if !(1..=8).contains(&length) || at + length > data.len() {
            return None;
        }
        let mask = (0xFF_u32 >> length) as u8;
        let mut value = u64::from(first & mask);
        let mut all_ones = value == u64::from(mask);
        for &byte in &data[at + 1..at + length] {
            if byte != 0xFF {
                all_ones = false;
            }
            value = (value << 8) | u64::from(byte);
        }
        let signed = if all_ones { -1 } else { value as i64 };
        Some((signed, length))
    }

    fn walk<'a>(data: &'a [u8], from: usize, to: usize, out: &mut Vec<&'a [u8]>) {
        let mut at = from;
        while at < to {
            let Some((id, id_len)) = read_id(data, at) else {
                return;
            };
            let Some((size, size_len)) = read_size(data, at + id_len) else {
                return;
            };
            let body = at + id_len + size_len;
            let end = if size < 0 {
                to
            } else {
                body.saturating_add(size as usize).min(to)
            };
            match id {
                ID_SEGMENT | ID_CLUSTER | ID_BLOCK_GROUP => {
                    walk(data, body, end, out);
                    if size < 0 {
                        return;
                    }
                }
                ID_SIMPLE_BLOCK | ID_BLOCK => {
                    let Some((_, track_len)) = read_size(data, body) else {
                        return;
                    };
                    let header = body + track_len + 3;
                    let flags = data.get(header.wrapping_sub(1)).copied().unwrap_or(0);
                    if (flags & 0x06) == 0 && end > header {
                        out.push(&data[header..end]);
                    }
                }
                _ => {}
            }
            at = end;
        }
    }

    let mut out = Vec::new();
    walk(webm, 0, webm.len(), &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synth_song(samples: usize) -> Vec<i16> {
        let mut pcm = vec![0_i16; samples];
        for (i, sample) in pcm.iter_mut().enumerate() {
            let t = (i as f64) / (SAMPLE_RATE as f64);
            let f = 220.0 + ((i / 4000) % 7) as f64 * 110.0;
            let val = 0.5 * (2.0 * PI * f * t).sin() + 0.25 * (2.0 * PI * (f * 1.5) * t).sin();
            *sample = (val * 24_000.0) as i16;
        }
        pcm
    }

    #[test]
    fn align_detects_intro_offset_and_rejects_noise() {
        let song = synth_song(16 * SAMPLE_RATE);
        let mut video = vec![0_i16; 2 * SAMPLE_RATE];
        video.extend_from_slice(&song);
        let segments = align(&song, &video).expect("aligned");
        assert!(!segments.is_empty());
        assert!((segments[0].to_start_ms - segments[0].from_start_ms - 2_000).abs() <= 150);

        let noise: Vec<i16> = (0..16 * SAMPLE_RATE)
            .map(|i| ((i.wrapping_mul(2_654_435_761)) >> 17) as i16)
            .collect();
        assert!(align(&song, &noise).is_none());
    }

    #[test]
    fn ebml_extracts_simple_block_packets() {
        // Segment (unknown size: 0x01FFFFFFFFFFFFFF), Cluster (size 10), SimpleBlock (size 6: track 1 + ts 00 00 + flags 00 + 2-byte payload)
        let webm = [
            0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x1F, 0x43,
            0xB6, 0x75, 0x88, // Cluster len = 8
            0xA3, 0x86, // SimpleBlock len = 6
            0x81, 0x00, 0x00, 0x00, 0xAA, 0xBB,
        ];
        let packets = extract_webm_opus_blocks(&webm);
        assert_eq!(packets, vec![&[0xAA, 0xBB][..]]);
    }
}
