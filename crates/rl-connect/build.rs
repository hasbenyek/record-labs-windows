//! Generates `$OUT_DIR/listen_together_key.rs` from `LISTEN_TOGETHER_KEY` in
//! `local.properties` or environment variable, stored XOR-masked (never committed in repo).

use std::fs;
use std::path::PathBuf;

fn read_local_properties_key(path: &PathBuf) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with('!') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=')
            && k.trim() == "LISTEN_TOGETHER_KEY"
        {
            let val = v.trim();
            if !val.is_empty() {
                return Some(val.to_string());
            }
        }
    }
    None
}

fn next_mask_byte(state: &mut u64) -> u8 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    let b = (z & 0xFF) as u8;
    if b == 0 { 0x5A } else { b }
}

fn main() {
    let manifest_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let local_props = manifest_dir
        .join("..")
        .join("..")
        .join("..")
        .join("local.properties");

    println!("cargo:rerun-if-env-changed=LISTEN_TOGETHER_KEY");
    println!("cargo:rerun-if-changed={}", local_props.display());

    let key = read_local_properties_key(&local_props)
        .or_else(|| {
            std::env::var("LISTEN_TOGETHER_KEY")
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_default();

    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").unwrap_or_default());
    let out_path = out_dir.join("listen_together_key.rs");

    let mut seed: u64 = 0x517C_C1B7_2722_0A95 ^ (key.len() as u64);
    for b in out_dir.to_string_lossy().as_bytes() {
        seed = seed.rotate_left(7) ^ u64::from(*b);
    }

    let bytes = key.as_bytes();
    let mut mask = Vec::with_capacity(bytes.len());
    let mut masked = Vec::with_capacity(bytes.len());
    for &b in bytes {
        let m = next_mask_byte(&mut seed);
        mask.push(m);
        masked.push(b ^ m);
    }

    let format_slice = |data: &[u8]| -> String {
        data.iter()
            .map(u8::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    };

    let code = format!(
        "const LISTEN_KEY_MASKED: &[u8] = &[{}];\n\
         const LISTEN_KEY_MASK: &[u8] = &[{}];\n\
         pub(crate) fn listen_together_build_key() -> String {{\n\
             let decoded: Vec<u8> = LISTEN_KEY_MASKED.iter().zip(LISTEN_KEY_MASK.iter()).map(|(a, b)| a ^ b).collect();\n\
             String::from_utf8(decoded).unwrap_or_default()\n\
         }}\n",
        format_slice(&masked),
        format_slice(&mask),
    );
    let _ = fs::write(out_path, code);
}
