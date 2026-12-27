//! Dominant player color extraction (`PlayerColorExtractor.kt`) and OKLab
//! ambient artwork palette extraction (`AmbientArtworkBackground.kt`).

use rl_jvm::JavaRandom;

const THUMBNAIL_SIZE: usize = 48;

/// `java.awt.Color.RGBtoHSB` (`[hue, saturation, brightness]`).
pub fn rgb_to_hsb(r: u8, g: u8, b: u8) -> [f32; 3] {
    let ri = i32::from(r);
    let gi = i32::from(g);
    let bi = i32::from(b);
    let cmax = ri.max(gi).max(bi);
    let cmin = ri.min(gi).min(bi);
    let brightness = (cmax as f32) / 255.0_f32;
    let saturation = if cmax != 0 {
        ((cmax - cmin) as f32) / (cmax as f32)
    } else {
        0.0
    };
    let hue = if saturation == 0.0 {
        0.0
    } else {
        let span = (cmax - cmin) as f32;
        let redc = ((cmax - ri) as f32) / span;
        let greenc = ((cmax - gi) as f32) / span;
        let bluec = ((cmax - bi) as f32) / span;
        let mut h = if ri == cmax {
            bluec - greenc
        } else if gi == cmax {
            2.0 + redc - bluec
        } else {
            4.0 + greenc - redc
        };
        h /= 6.0;
        if h < 0.0 {
            h += 1.0;
        }
        h
    };
    [hue, saturation, brightness]
}

/// `java.awt.Color.HSBtoRGB` (opaque `0xFFRRGGBB` ARGB).
pub fn hsb_to_rgb(hue: f32, saturation: f32, brightness: f32) -> u32 {
    let mut r = 0_i32;
    let mut g = 0_i32;
    let mut b = 0_i32;
    if saturation == 0.0 {
        r = (brightness * 255.0 + 0.5) as i32;
        g = r;
        b = r;
    } else {
        let h = (hue - hue.floor()) * 6.0;
        let f = h - h.floor();
        let p = brightness * (1.0 - saturation);
        let q = brightness * (1.0 - saturation * f);
        let t = brightness * (1.0 - saturation * (1.0 - f));
        match h as i32 {
            0 => {
                r = (brightness * 255.0 + 0.5) as i32;
                g = (t * 255.0 + 0.5) as i32;
                b = (p * 255.0 + 0.5) as i32;
            }
            1 => {
                r = (q * 255.0 + 0.5) as i32;
                g = (brightness * 255.0 + 0.5) as i32;
                b = (p * 255.0 + 0.5) as i32;
            }
            2 => {
                r = (p * 255.0 + 0.5) as i32;
                g = (brightness * 255.0 + 0.5) as i32;
                b = (t * 255.0 + 0.5) as i32;
            }
            3 => {
                r = (p * 255.0 + 0.5) as i32;
                g = (q * 255.0 + 0.5) as i32;
                b = (brightness * 255.0 + 0.5) as i32;
            }
            4 => {
                r = (t * 255.0 + 0.5) as i32;
                g = (p * 255.0 + 0.5) as i32;
                b = (brightness * 255.0 + 0.5) as i32;
            }
            5 => {
                r = (brightness * 255.0 + 0.5) as i32;
                g = (p * 255.0 + 0.5) as i32;
                b = (q * 255.0 + 0.5) as i32;
            }
            _ => {}
        }
    }
    0xFF00_0000 | (((r as u32) & 0xFF) << 16) | (((g as u32) & 0xFF) << 8) | ((b as u32) & 0xFF)
}

/// Extracts the dominant vibrant ARGB color from a `48x48` RGB pixel grid,
/// matching `PlayerColorExtractor.extractVibrantArgb` identically.
pub fn extract_vibrant_argb(pixels: &[u32]) -> u32 {
    if pixels.len() < THUMBNAIL_SIZE * THUMBNAIL_SIZE {
        return 0xFFFF_FFFF;
    }
    const BINS: usize = 24;
    let mut weight = [0.0_f32; BINS];
    let mut sum_r = [0.0_f32; BINS];
    let mut sum_g = [0.0_f32; BINS];
    let mut sum_b = [0.0_f32; BINS];

    for &rgb in &pixels[..(THUMBNAIL_SIZE * THUMBNAIL_SIZE)] {
        let r = ((rgb >> 16) & 0xFF) as u8;
        let gr = ((rgb >> 8) & 0xFF) as u8;
        let b = (rgb & 0xFF) as u8;
        let hsb = rgb_to_hsb(r, gr, b);
        if hsb[1] < 0.18 || hsb[2] < 0.18 || hsb[2] > 0.97 {
            continue;
        }
        let bin = ((hsb[0] * (BINS as f32)) as i32).clamp(0, (BINS - 1) as i32) as usize;
        let w = 0.4_f32 + hsb[1];
        weight[bin] += w;
        sum_r[bin] += f32::from(r) * w;
        sum_g[bin] += f32::from(gr) * w;
        sum_b[bin] += f32::from(b) * w;
    }

    // Match Kotlin's `maxByOrNull` tie-breaking (strictly first maximum).
    let mut best = 0_usize;
    let mut best_score = f32::NEG_INFINITY;
    for i in 0..BINS {
        let score = weight[i] + 0.5_f32 * (weight[(i + 1) % BINS] + weight[(i + BINS - 1) % BINS]);
        if score > best_score {
            best_score = score;
            best = i;
        }
    }

    if weight[best] < ((THUMBNAIL_SIZE * THUMBNAIL_SIZE) as f32) * 0.02 {
        return 0xFFFF_FFFF;
    }
    let r = ((sum_r[best] / weight[best]) as i32).clamp(0, 255) as u8;
    let gr = ((sum_g[best] / weight[best]) as i32).clamp(0, 255) as u8;
    let b = ((sum_b[best] / weight[best]) as i32).clamp(0, 255) as u8;
    let hsb = rgb_to_hsb(r, gr, b);
    let enhanced_sat = (hsb[1] * 1.25_f32).clamp(0.35, 1.0);
    let enhanced_bri = hsb[2].clamp(0.50, 0.90);
    hsb_to_rgb(hsb[0], enhanced_sat, enhanced_bri)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OkLab {
    pub l: f32,
    pub a: f32,
    pub b: f32,
}

impl OkLab {
    pub fn chroma(self) -> f32 {
        (self.a * self.a + self.b * self.b).sqrt()
    }

    pub fn dist(self, other: Self) -> f32 {
        let dl = self.l - other.l;
        let da = self.a - other.a;
        let db = self.b - other.b;
        (dl * dl + da * da + db * db).sqrt()
    }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

pub fn rgb_to_oklab(r: f32, g: f32, b: f32) -> OkLab {
    let lr = srgb_to_linear(r);
    let lg = srgb_to_linear(g);
    let lb = srgb_to_linear(b);
    let l = (0.412_221_47 * lr + 0.536_332_55 * lg + 0.051_445_995 * lb).cbrt();
    let m = (0.211_903_5 * lr + 0.680_699_5 * lg + 0.107_396_96 * lb).cbrt();
    let s = (0.088_302_46 * lr + 0.281_718_85 * lg + 0.629_978_7 * lb).cbrt();
    OkLab {
        l: 0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        a: 1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        b: 0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    }
}

pub fn oklab_to_rgb(c: OkLab) -> [f32; 3] {
    let l_ = c.l + 0.396_337_78 * c.a + 0.215_803_76 * c.b;
    let m_ = c.l - 0.105_561_346 * c.a - 0.063_854_17 * c.b;
    let s_ = c.l - 0.089_484_18 * c.a - 1.291_485_5 * c.b;
    let l = l_ * l_ * l_;
    let m = m_ * m_ * m_;
    let s = s_ * s_ * s_;
    [
        linear_to_srgb(4.076_741_7 * l - 3.307_711_6 * m + 0.230_969_94 * s).clamp(0.0, 1.0),
        linear_to_srgb(-1.268_438 * l + 2.609_757_4 * m - 0.341_319_4 * s).clamp(0.0, 1.0),
        linear_to_srgb(-0.004_196_086_3 * l - 0.703_418_6 * m + 1.707_614_7 * s).clamp(0.0, 1.0),
    ]
}

/// Deterministic 4x4 control-point seeds (`AmbientShader.seeds` in `AmbientArtworkBackground.kt`).
pub fn ambient_seeds() -> [f32; 64] {
    let mut seeds = [0.0_f32; 64];
    let mut random = JavaRandom::new(7);
    for row in 0..4 {
        for col in 0..4 {
            let i = (row * 4 + col) * 4;
            seeds[i] = -0.08 + (col as f32) * 0.387 + (random.next_float() - 0.5) * 0.18;
            seeds[i + 1] = -0.08 + (row as f32) * 0.387 + (random.next_float() - 0.5) * 0.18;
            seeds[i + 2] = random.next_float();
            seeds[i + 3] = random.next_float();
        }
    }
    seeds
}

/// Neutral fallback 16-point OKLab grid when artwork is absent or still loading.
pub fn neutral_ambient_palette() -> [f32; 64] {
    palette_points(&[
        OkLab {
            l: 0.24,
            a: 0.004,
            b: -0.012,
        },
        OkLab {
            l: 0.30,
            a: 0.008,
            b: -0.02,
        },
        OkLab {
            l: 0.20,
            a: 0.0,
            b: -0.006,
        },
        OkLab {
            l: 0.27,
            a: -0.004,
            b: -0.016,
        },
    ])
}

/// Builds a 16-point OKLab palette grid from decoded ARGB pixels (returns neutral if <16 opaque pixels).
pub fn extract_ambient_palette(argb_pixels: &[u32]) -> [f32; 64] {
    let mut pixels = Vec::with_capacity(argb_pixels.len());
    for &c in argb_pixels {
        if (c >> 24) < 128 {
            continue;
        }
        pixels.push(rgb_to_oklab(
            ((c >> 16) & 255) as f32 / 255.0,
            ((c >> 8) & 255) as f32 / 255.0,
            (c & 255) as f32 / 255.0,
        ));
    }
    if pixels.len() < 16 {
        return neutral_ambient_palette();
    }
    palette_points(&pick_oklab_palette(&pixels))
}

fn pick_oklab_palette(px: &[OkLab]) -> Vec<OkLab> {
    const K: usize = 8;
    let mut centers = vec![px[px.len() / 2]];
    while centers.len() < K {
        let mut best_p = px[0];
        let mut best_d = f32::NEG_INFINITY;
        for &p in px {
            let min_c = centers
                .iter()
                .map(|c| c.dist(p))
                .fold(f32::INFINITY, f32::min);
            if min_c > best_d {
                best_d = min_c;
                best_p = p;
            }
        }
        centers.push(best_p);
    }

    let mut assign = vec![0_usize; px.len()];
    for _ in 0..12 {
        for (i, &p) in px.iter().enumerate() {
            let mut best_c = 0_usize;
            let mut best_d = f32::INFINITY;
            for (c_idx, &center) in centers.iter().enumerate() {
                let d = center.dist(p);
                if d < best_d {
                    best_d = d;
                    best_c = c_idx;
                }
            }
            assign[i] = best_c;
        }
        for (c_idx, center) in centers.iter_mut().enumerate() {
            let mut n = 0_usize;
            let (mut sl, mut sa, mut sb) = (0.0_f32, 0.0_f32, 0.0_f32);
            for (i, &p) in px.iter().enumerate() {
                if assign[i] == c_idx {
                    n += 1;
                    sl += p.l;
                    sa += p.a;
                    sb += p.b;
                }
            }
            if n > 0 {
                let nf = n as f32;
                *center = OkLab {
                    l: sl / nf,
                    a: sa / nf,
                    b: sb / nf,
                };
            }
        }
    }

    let total = px.len() as f32;
    let weights: Vec<f32> = (0..K)
        .map(|c| assign.iter().filter(|&&a| a == c).count() as f32 / total)
        .collect();
    let colourful: Vec<usize> = (0..K)
        .filter(|&c| weights[c] > 0.012 && centers[c].chroma() > 0.045)
        .collect();
    let mut pool = if colourful.len() >= 3 {
        let mut out = colourful;
        if let Some(dark) = (0..K)
            .find(|&c| weights[c] > 0.08 && centers[c].chroma() <= 0.045 && centers[c].l < 0.45)
        {
            out.push(dark);
        }
        out
    } else {
        (0..K).filter(|&c| weights[c] > 0.012).collect()
    };

    pool.sort_by(|&a, &b| {
        let sa = weights[a].sqrt() * (0.35 + centers[a].chroma() * 4.0);
        let sb = weights[b].sqrt() * (0.35 + centers[b].chroma() * 4.0);
        sb.total_cmp(&sa)
    });

    let mut chosen: Vec<OkLab> = Vec::new();
    for c in pool {
        if chosen.len() == 5 {
            break;
        }
        if chosen.iter().all(|prev| prev.dist(centers[c]) > 0.09) {
            chosen.push(centers[c]);
        }
    }
    if chosen.is_empty() {
        chosen.push(centers[0]);
    }
    let mut i = 0_usize;
    while chosen.len() < 4 {
        let base = chosen[i % chosen.len()];
        i += 1;
        let factor = if i.is_multiple_of(2) { 0.8 } else { 1.2 };
        chosen.push(OkLab {
            l: base.l * factor,
            a: base.a,
            b: base.b,
        });
    }

    chosen
        .into_iter()
        .map(|c| {
            let boost = if c.chroma() < 0.03 { 1.0 } else { 1.15 };
            OkLab {
                l: c.l.clamp(0.34, 0.70),
                a: c.a * boost,
                b: c.b * boost,
            }
        })
        .collect()
}

fn palette_points(palette: &[OkLab]) -> [f32; 64] {
    let n = palette.len().max(1);
    let mut out = [0.0_f32; 64];
    for row in 0..4 {
        for col in 0..4 {
            let c = palette[(col + row * 2) % n];
            let i = (row * 4 + col) * 4;
            out[i] = c.l;
            out[i + 1] = c.a;
            out[i + 2] = c.b;
            out[i + 3] = 1.0;
        }
    }
    out
}

pub fn mix_ambient_palettes(from: &[f32; 64], to: &[f32; 64], t: f32) -> [f32; 64] {
    if t >= 1.0 {
        return *to;
    }
    if t <= 0.0 {
        return *from;
    }
    let mut out = [0.0_f32; 64];
    for i in 0..64 {
        out[i] = from[i] + (to[i] - from[i]) * t;
    }
    out
}

pub fn average_ambient_rgb(points: &[f32; 64]) -> [f32; 3] {
    let (mut l, mut a, mut b) = (0.0_f32, 0.0_f32, 0.0_f32);
    for i in 0..16 {
        l += points[i * 4];
        a += points[i * 4 + 1];
        b += points[i * 4 + 2];
    }
    oklab_to_rgb(OkLab {
        l: l / 16.0,
        a: a / 16.0,
        b: b / 16.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monochrome_falls_back_to_white() {
        let pixels = vec![0xFF80_8080_u32; THUMBNAIL_SIZE * THUMBNAIL_SIZE];
        assert_eq!(extract_vibrant_argb(&pixels), 0xFFFF_FFFF);
    }

    #[test]
    fn vivid_blue_extracts_blue_accent() {
        let pixels = vec![0xFF10_40E0_u32; THUMBNAIL_SIZE * THUMBNAIL_SIZE];
        let argb = extract_vibrant_argb(&pixels);
        assert_ne!(argb, 0xFFFF_FFFF);
        assert_eq!(argb >> 24, 0xFF);
        assert!((argb & 0xFF) > ((argb >> 16) & 0xFF));
    }

    #[test]
    fn ambient_palette_runs_cleanly() {
        let mut pixels = vec![0xFF20_40C0_u32; 48 * 24];
        pixels.extend(vec![0xFFE0_3050_u32; 48 * 24]);
        let pal = extract_ambient_palette(&pixels);
        assert_eq!(pal[3], 1.0);
        let seeds = ambient_seeds();
        assert_eq!(seeds.len(), 64);
    }
}
