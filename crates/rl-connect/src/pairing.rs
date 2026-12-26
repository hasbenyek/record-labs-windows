//! End-to-end encrypted Record Labs Connect QR / pairing-code session handoff
//! (`rl-pair://v1/XXXX-XXXX-XXXX`) and cross-device profile/settings sync models,
//! plus a compact zero-dependency ISO/IEC 18004 QR code matrix encoder (V1-L / V2-L).

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use ring::rand::{SecureRandom, SystemRandom};
use rl_core::models::Track;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::relay::{ConnectRelayClient, RelayPhase};

pub const PAIRING_URI_PREFIX: &str = "rl-pair://v1/";
pub const PAIRING_TIMEOUT_SECS: u64 = 180;

const CROCKFORD_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Allowlist of cross-device preferences synced across Record Labs devices on the
/// same account. Local window bounds, per-device lyrics font sizes, install IDs, and
/// raw auth tokens are excluded.
pub const SYNCABLE_PREF_KEYS: &[&str] = &[
    "lyricsFontStyle",
    "lyricsWaitStyle",
    "lyricsTargetLanguage",
    "lyricsTranslationLanguage",
    "lyricsTranslationEnabled",
    "translateLyrics",
    "lyricsPronunciationEnabled",
    "romanizeLyrics",
    "lyricsOffsetMs",
    "lyricsOffsetsByTrack",
    "customLyricsByTrack",
    "customLyricsProvidersByTrack",
    "customLyricsSongwritersByTrack",
    "themeStyle",
    "flatTheme",
    "liquidGlassMaterial",
    "miniPlayerShape",
    "seekBarStyle",
    "volumeBarStyle",
    "animatedArtworkEnabled",
    "moreContent",
    "autoSync",
    "autoSyncLibrary",
    "listenUsername",
    "listenGuestControls",
    "listenTogetherAutoApprove",
    "listenTogetherAutoApproveSuggestions",
];

/// Cross-device Record Labs preferences & pinned tracks synchronized via Connect `profile_sync`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileSyncPayload {
    pub updated_at_ms: u64,
    #[serde(default)]
    pub request_reply: bool,
    #[serde(default)]
    pub prefs: BTreeMap<String, String>,
    #[serde(default)]
    pub pinned_tracks: Vec<Track>,
}

/// Ephemeral E2EE pairing handoff payload sent from an already signed-in device
/// to a newly signing-in device over the isolated pairing relay room.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairingHandoffPayload {
    pub cookie: String,
    #[serde(default)]
    pub visitor_data: String,
    #[serde(default)]
    pub data_sync_id: String,
    #[serde(default)]
    pub account_name: String,
    #[serde(default)]
    pub account_email: String,
    #[serde(default)]
    pub account_channel_handle: String,
    #[serde(default)]
    pub account_photo_url: Option<String>,
    #[serde(default)]
    pub sender_device_name: String,
    #[serde(default)]
    pub profile_sync: Option<ProfileSyncPayload>,
}

fn random_hex(len_bytes: usize) -> String {
    let rng = SystemRandom::new();
    let mut buf = vec![0_u8; len_bytes];
    if rng.fill(&mut buf).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0xCAFE_BABE_u128, |d| d.as_nanos());
        for (i, slot) in buf.iter_mut().enumerate() {
            *slot = ((nanos >> ((i % 16) * 8)) & 0xFF) as u8;
        }
    }
    let mut out = String::with_capacity(len_bytes * 2);
    for b in buf {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// Generates a 12-character CSPRNG Crockford Base32 pairing code formatted as `XXXX-XXXX-XXXX`.
pub fn generate_pairing_code() -> String {
    let rng = SystemRandom::new();
    let mut bytes = [0_u8; 12];
    if rng.fill(&mut bytes).is_err() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0xA5A5_5A5A_u128, |d| d.as_nanos());
        for (i, b) in bytes.iter_mut().enumerate() {
            *b = ((nanos >> ((i % 12) * 8)) ^ (i as u128 * 37)) as u8;
        }
    }
    let mut out = String::with_capacity(14);
    for (idx, b) in bytes.iter().enumerate() {
        if idx > 0 && idx % 4 == 0 {
            out.push('-');
        }
        out.push(CROCKFORD_ALPHABET[(b & 0x1F) as usize] as char);
    }
    out
}

/// Builds the full QR payload URI (`rl-pair://v1/XXXX-XXXX-XXXX`).
pub fn pairing_qr_uri(code: &str) -> String {
    let canonical = normalize_pairing_code(code).unwrap_or_else(|| code.trim().to_string());
    format!("{PAIRING_URI_PREFIX}{canonical}")
}

/// Normalizes user-entered or QR-scanned pairing codes into canonical `XXXX-XXXX-XXXX` form.
pub fn normalize_pairing_code(raw: &str) -> Option<String> {
    let trimmed = rl_jvm::trim(raw);
    let stripped = if trimmed.len() >= PAIRING_URI_PREFIX.len()
        && trimmed[..PAIRING_URI_PREFIX.len()].eq_ignore_ascii_case(PAIRING_URI_PREFIX)
    {
        &trimmed[PAIRING_URI_PREFIX.len()..]
    } else {
        trimmed
    };

    let mut clean = String::with_capacity(12);
    for ch in stripped.chars() {
        if ch.is_ascii_whitespace() || ch == '-' {
            continue;
        }
        let mapped = match ch.to_ascii_uppercase() {
            'I' | 'L' => '1',
            'O' => '0',
            other => other,
        };
        if !CROCKFORD_ALPHABET.contains(&(mapped as u8)) {
            return None;
        }
        clean.push(mapped);
    }
    if clean.len() != 12 {
        return None;
    }
    Some(format!(
        "{}-{}-{}",
        &clean[0..4],
        &clean[4..8],
        &clean[8..12]
    ))
}

/// Derives the isolated E2EE Connect Relay room secret from a canonical pairing code.
pub fn pairing_relay_secret(canonical_code: &str) -> String {
    format!("rl-pair-v1:{canonical_code}")
}

fn has_sapisid_cookie(cookie: &str) -> bool {
    cookie.split(';').any(|part| {
        let (k, v) = part.split_once('=').unwrap_or((part, ""));
        let name = k.trim();
        (name == "SAPISID" || name == "__Secure-1PAPISID" || name == "__Secure-3PAPISID")
            && !v.trim().is_empty()
    })
}

fn parse_pairing_handoff_message(raw: &str) -> Option<PairingHandoffPayload> {
    let val = serde_json::from_str::<Value>(raw).ok()?;
    if val.get("type").and_then(Value::as_str) != Some("session_handoff") {
        return None;
    }
    let payload_val = val.get("payload")?;
    let payload = serde_json::from_value::<PairingHandoffPayload>(payload_val.clone()).ok()?;
    has_sapisid_cookie(&payload.cookie).then_some(payload)
}

fn is_pairing_handoff_ack(raw: &str) -> bool {
    serde_json::from_str::<Value>(raw)
        .ok()
        .is_some_and(|val| val.get("type").and_then(Value::as_str) == Some("session_handoff_ack"))
}

/// Runs the receiving side of an E2EE device pairing session until cancelled, timed out,
/// or a valid `session_handoff` envelope arrives.
pub fn run_pairing_receiver(
    relay_url: Option<String>,
    code: &str,
    cancel: &AtomicBool,
    on_status: impl Fn(String) + Send + Sync + 'static,
) -> Result<PairingHandoffPayload, String> {
    let canonical =
        normalize_pairing_code(code).ok_or_else(|| "Invalid pairing code".to_string())?;
    let secret = pairing_relay_secret(&canonical);
    let rx_device_id = format!("pair-rx-{}", random_hex(4));

    let relay = Arc::new(ConnectRelayClient::new(relay_url));
    let handoff_slot: Arc<std::sync::Mutex<Option<(String, PairingHandoffPayload)>>> =
        Arc::new(std::sync::Mutex::new(None));

    let slot_cb = Arc::clone(&handoff_slot);
    let relay_cb = Arc::clone(&relay);
    let status_cb = Arc::new(on_status);
    let status_relay = Arc::clone(&status_cb);

    status_cb(format!("Connecting to pairing room ({canonical})…"));

    relay.start_with_changed(
        secret,
        rx_device_id,
        Arc::new(move |raw, sender| {
            if let Some(payload) = parse_pairing_handoff_message(&raw)
                && let Ok(mut guard) = slot_cb.lock()
            {
                *guard = Some((sender, payload));
            }
        }),
        Arc::new(move || match relay_cb.phase() {
            RelayPhase::Connecting => {
                status_relay("Connecting to Record Labs Connect Relay…".into());
            }
            RelayPhase::Connected => {
                if relay_cb.peers().is_empty() {
                    status_relay(
                        "Ready — scan QR or enter the code on another signed-in device.".into(),
                    );
                } else {
                    status_relay("Device joined — waiting for encrypted session approval…".into());
                }
            }
            RelayPhase::Unreachable => {
                status_relay(
                    relay_cb
                        .last_problem()
                        .unwrap_or_else(|| "Relay unreachable — retrying…".into()),
                );
            }
            RelayPhase::Off => {}
        }),
    );

    let deadline = Instant::now() + Duration::from_secs(PAIRING_TIMEOUT_SECS);
    while Instant::now() < deadline {
        if cancel.load(Ordering::Acquire) {
            relay.stop();
            return Err("Pairing cancelled".into());
        }
        if let Ok(mut guard) = handoff_slot.lock()
            && let Some((sender, payload)) = guard.take()
        {
            let ack = json!({ "type": "session_handoff_ack" }).to_string();
            let target = (!sender.is_empty()).then_some(sender.as_str());
            relay.send(&ack, target, true, None);
            thread::sleep(Duration::from_millis(250));
            relay.stop();
            return Ok(payload);
        }
        thread::sleep(Duration::from_millis(200));
    }

    relay.stop();
    Err("Pairing timed out after 3 minutes. Request a new code and try again.".into())
}

/// Sends an encrypted `PairingHandoffPayload` from a signed-in device to a waiting device.
pub fn send_pairing_handoff(
    relay_url: Option<String>,
    raw_code: &str,
    payload: &PairingHandoffPayload,
    timeout: Duration,
) -> Result<(), String> {
    let canonical = normalize_pairing_code(raw_code)
        .ok_or_else(|| "Enter a valid 12-character pairing code (XXXX-XXXX-XXXX)".to_string())?;
    if !has_sapisid_cookie(&payload.cookie) {
        return Err("Sign in on this device before linking another device".into());
    }

    let secret = pairing_relay_secret(&canonical);
    let tx_device_id = format!("pair-tx-{}", random_hex(4));
    let relay = Arc::new(ConnectRelayClient::new(relay_url));
    let ack_flag = Arc::new(AtomicBool::new(false));
    let ack_cb = Arc::clone(&ack_flag);

    relay.start(
        secret,
        tx_device_id,
        Arc::new(move |raw, _sender| {
            if is_pairing_handoff_ack(&raw) {
                ack_cb.store(true, Ordering::Release);
            }
        }),
    );

    let envelope = json!({
        "type": "session_handoff",
        "payload": payload,
    })
    .to_string();

    let total_deadline = Instant::now() + timeout.max(Duration::from_secs(12));
    // Wait briefly for relay connection + target peer presence so encrypted payload sends cleanly.
    let wait_peer_deadline = Instant::now() + Duration::from_secs(8);
    let mut sent = false;
    while Instant::now() < total_deadline {
        if ack_flag.load(Ordering::Acquire) {
            relay.stop();
            return Ok(());
        }
        if relay.phase() == RelayPhase::Unreachable {
            let err = relay
                .last_problem()
                .unwrap_or_else(|| "Could not reach Record Labs Connect Relay".into());
            relay.stop();
            return Err(err);
        }
        let connected = relay.connected();
        let has_peer = !relay.peers().is_empty();
        if !sent && connected && (has_peer || Instant::now() >= wait_peer_deadline) {
            if !has_peer {
                relay.stop();
                return Err(
                    "No device is waiting with this pairing code. Open Google Login on the target device first.".into(),
                );
            }
            relay.send(&envelope, None, true, None);
            sent = true;
        } else if sent && connected && has_peer {
            // Wait for ACK; resend once mid-way if peer hasn't ACKed after ~3s.
            thread::sleep(Duration::from_millis(200));
            continue;
        }
        thread::sleep(Duration::from_millis(150));
    }

    relay.stop();
    if ack_flag.load(Ordering::Acquire) {
        Ok(())
    } else if sent {
        Err(
            "Sent encrypted session, but did not receive confirmation. Check the other device."
                .into(),
        )
    } else {
        Err("Timed out connecting to pairing room".into())
    }
}

// ---------------------------------------------------------------------------
// Zero-dependency ISO/IEC 18004 QR Code Matrix Encoder (Version 1-L & 2-L)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct QrSpec {
    size: usize,
    data_cw: usize,
    ec_cw: usize,
    align_pos: Option<usize>,
}

const QR_V1_L: QrSpec = QrSpec {
    size: 21,
    data_cw: 19,
    ec_cw: 7,
    align_pos: None,
};

const QR_V2_L: QrSpec = QrSpec {
    size: 25,
    data_cw: 34,
    ec_cw: 10,
    align_pos: Some(18),
};

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut res = 0_u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            res ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= 0x1D; // x^8 + x^4 + x^3 + x^2 + 1 (0x11D)
        }
        b >>= 1;
    }
    res
}

fn reed_solomon_ec(data: &[u8], ec_len: usize) -> Vec<u8> {
    let mut gen_poly = vec![0_u8; ec_len + 1];
    gen_poly[0] = 1;
    let mut root = 1_u8;
    for deg in 0..ec_len {
        for j in (1..=deg + 1).rev() {
            gen_poly[j] ^= gf_mul(gen_poly[j - 1], root);
        }
        root = gf_mul(root, 2);
    }
    let mut rem = vec![0_u8; ec_len];
    for &byte in data {
        let factor = byte ^ rem[0];
        rem.copy_within(1..ec_len, 0);
        rem[ec_len - 1] = 0;
        for (i, slot) in rem.iter_mut().enumerate() {
            *slot ^= gf_mul(gen_poly[i + 1], factor);
        }
    }
    rem
}

/// Computes the 15-bit BCH + masked QR format information string for (`ec_bits`, `mask`).
/// For EC Level L (`0b01`) and Mask `0` (`0b000`), returns `0x77C4` (`111011111000100`).
pub(crate) fn compute_format_bits(ec_bits: u16, mask: u16) -> u16 {
    let data = ((ec_bits & 0x3) << 3) | (mask & 0x7);
    let mut rem = data << 10;
    let poly: u16 = 0b101_0011_0111; // 0x537
    for shift in (0..=4).rev() {
        if (rem & (1 << (shift + 10))) != 0 {
            rem ^= poly << shift;
        }
    }
    ((data << 10) | rem) ^ 0b101_0100_0001_0010 // 0x5412
}

/// Encodes `data` into a boolean QR code module matrix (`true` = dark module, `false` = light)
/// using Byte mode + Error Correction Level L (supports up to 32 UTF-8 bytes via Version 1/2).
pub fn encode_qr_matrix(data: &str) -> Option<Vec<Vec<bool>>> {
    let bytes = data.as_bytes();
    let spec = if bytes.len() <= 17 {
        QR_V1_L
    } else if bytes.len() <= 32 {
        QR_V2_L
    } else {
        return None;
    };

    // 1. Build Byte-mode bit stream: mode (0100) + 8-bit length + payload + terminator + pad bytes.
    let mut bits: Vec<u8> = Vec::with_capacity(spec.data_cw * 8);
    let push_bits = |dst: &mut Vec<u8>, val: u32, width: usize| {
        for shift in (0..width).rev() {
            dst.push(((val >> shift) & 1) as u8);
        }
    };
    push_bits(&mut bits, 0b0100, 4);
    push_bits(&mut bits, bytes.len() as u32, 8);
    for &b in bytes {
        push_bits(&mut bits, u32::from(b), 8);
    }
    let total_data_bits = spec.data_cw * 8;
    let term = (total_data_bits - bits.len()).min(4);
    push_bits(&mut bits, 0, term);
    while !bits.len().is_multiple_of(8) {
        bits.push(0);
    }
    let mut pad_toggle = false;
    while bits.len() < total_data_bits {
        push_bits(&mut bits, if pad_toggle { 0x11 } else { 0xEC }, 8);
        pad_toggle = !pad_toggle;
    }

    let mut codewords = Vec::with_capacity(spec.data_cw + spec.ec_cw);
    for chunk in bits.as_chunks::<8>().0 {
        let mut cw = 0_u8;
        for &bit in chunk {
            cw = (cw << 1) | bit;
        }
        codewords.push(cw);
    }
    let ec = reed_solomon_ec(&codewords, spec.ec_cw);
    codewords.extend_from_slice(&ec);

    // 2. Initialize grid & reservation mask for function patterns.
    let n = spec.size;
    let mut grid = vec![vec![false; n]; n];
    let mut is_fn = vec![vec![false; n]; n];

    let set_fn =
        |grid: &mut Vec<Vec<bool>>, is_fn: &mut Vec<Vec<bool>>, r: usize, c: usize, v: bool| {
            grid[r][c] = v;
            is_fn[r][c] = true;
        };

    let draw_finder =
        |grid: &mut Vec<Vec<bool>>, is_fn: &mut Vec<Vec<bool>>, r0: isize, c0: isize| {
            for dr in -1_isize..=7 {
                for dc in -1_isize..=7 {
                    let r = r0 + dr;
                    let c = c0 + dc;
                    if r < 0 || c < 0 || (r as usize) >= n || (c as usize) >= n {
                        continue;
                    }
                    let dark = (0..=6).contains(&dr)
                        && (0..=6).contains(&dc)
                        && (dr == 0
                            || dr == 6
                            || dc == 0
                            || dc == 6
                            || ((2..=4).contains(&dr) && (2..=4).contains(&dc)));
                    set_fn(grid, is_fn, r as usize, c as usize, dark);
                }
            }
        };

    draw_finder(&mut grid, &mut is_fn, 0, 0);
    draw_finder(&mut grid, &mut is_fn, 0, (n - 7) as isize);
    draw_finder(&mut grid, &mut is_fn, (n - 7) as isize, 0);

    // Alignment pattern (Version 2 at (18, 18))
    if let Some(center) = spec.align_pos {
        for dr in -2_isize..=2 {
            for dc in -2_isize..=2 {
                let r = (center as isize + dr) as usize;
                let c = (center as isize + dc) as usize;
                let dark = dr.abs() == 2 || dc.abs() == 2 || (dr == 0 && dc == 0);
                set_fn(&mut grid, &mut is_fn, r, c, dark);
            }
        }
    }

    // Timing patterns
    for i in 8..(n - 8) {
        let dark = i.is_multiple_of(2);
        if !is_fn[6][i] {
            set_fn(&mut grid, &mut is_fn, 6, i, dark);
        }
        if !is_fn[i][6] {
            set_fn(&mut grid, &mut is_fn, i, 6, dark);
        }
    }

    // Dark module & reserve format-info slots before data placement.
    set_fn(&mut grid, &mut is_fn, n - 8, 8, true);
    is_fn[8][..=8].fill(true);
    for row in is_fn.iter_mut().take(9) {
        row[8] = true;
    }
    is_fn[8][(n - 8)..n].fill(true);
    for row in is_fn.iter_mut().skip(n - 7) {
        row[8] = true;
    }

    // 3. Zigzag place codewords + apply Mask 0 ((r + c) % 2 == 0).
    let total_cw_bits = codewords.len() * 8;
    let mut bit_idx = 0_usize;
    let mut upward = true;
    let mut col = (n - 1) as isize;
    while col > 0 {
        if col == 6 {
            col -= 1;
        }
        for step in 0..n {
            let r = if upward { n - 1 - step } else { step };
            for c_off in 0..=1_isize {
                let c = (col - c_off) as usize;
                if is_fn[r][c] {
                    continue;
                }
                let raw_bit = if bit_idx < total_cw_bits {
                    let byte = codewords[bit_idx / 8];
                    ((byte >> (7 - (bit_idx % 8))) & 1) != 0
                } else {
                    false
                };
                bit_idx += 1;
                let mask_bit = (r + c).is_multiple_of(2);
                grid[r][c] = raw_bit ^ mask_bit;
            }
        }
        upward = !upward;
        col -= 2;
    }

    // 4. Write EC-L + Mask 0 format bits into both copies.
    let fmt = compute_format_bits(0b01, 0b000);
    let fbit = |idx: usize| -> bool { ((fmt >> (14 - idx)) & 1) != 0 };
    let tl_row_cols = [0, 1, 2, 3, 4, 5, 7, 8];
    for (i, &c) in tl_row_cols.iter().enumerate() {
        grid[8][c] = fbit(i);
    }
    let tl_col_rows = [7, 5, 4, 3, 2, 1, 0];
    for (offset, &r) in tl_col_rows.iter().enumerate() {
        grid[r][8] = fbit(8 + offset);
    }
    for i in 0..7 {
        grid[n - 1 - i][8] = fbit(i);
    }
    for i in 0..8 {
        grid[8][n - 8 + i] = fbit(7 + i);
    }

    Some(grid)
}

#[cfg(test)]
mod tests {
    use super::{
        PairingHandoffPayload, ProfileSyncPayload, compute_format_bits, encode_qr_matrix,
        generate_pairing_code, normalize_pairing_code, pairing_qr_uri, pairing_relay_secret,
    };
    use crate::relay::{open, seal};
    use rl_core::models::Track;

    #[test]
    fn pairing_code_generation_and_normalization() {
        let code = generate_pairing_code();
        assert_eq!(code.len(), 14);
        assert_eq!(&code[4..5], "-");
        assert_eq!(&code[9..10], "-");
        assert_eq!(normalize_pairing_code(&code), Some(code.clone()));

        let uri = pairing_qr_uri(&code);
        assert_eq!(uri.len(), 27);
        assert_eq!(normalize_pairing_code(&uri), Some(code.clone()));

        // Crockford ambiguous letter normalization (i/l -> 1, o -> 0) and whitespace tolerance
        assert_eq!(
            normalize_pairing_code("rl-pair://v1/ ilo2 - 34ab - cd56 "),
            Some("1102-34AB-CD56".to_string())
        );
        assert_eq!(normalize_pairing_code("SHORT"), None);
    }

    #[test]
    fn pairing_handoff_e2ee_seal_open_roundtrip() {
        let code = generate_pairing_code();
        let secret = pairing_relay_secret(&code);
        let payload = PairingHandoffPayload {
            cookie: "SAPISID=test_secret_value; SID=abc".into(),
            visitor_data: "Cgt2aXNpdG9y".into(),
            data_sync_id: "123456".into(),
            account_name: "Benyek".into(),
            account_email: "benyek@example.com".into(),
            account_channel_handle: "@kebenyek".into(),
            account_photo_url: Some("https://yt3.ggpht.com/avatar=s256".into()),
            sender_device_name: "Desktop-PC".into(),
            profile_sync: Some(ProfileSyncPayload {
                updated_at_ms: 42,
                request_reply: false,
                prefs: [("lyricsTextSize".to_string(), "34".to_string())]
                    .into_iter()
                    .collect(),
                pinned_tracks: vec![Track {
                    id: "pin1".into(),
                    title: "Pinned".into(),
                    ..Track::default()
                }],
            }),
        };

        let json_str = serde_json::to_string(&payload).expect("serialize");
        let sealed = seal(&secret, &json_str).expect("seal");
        assert!(!sealed.contains("test_secret_value"));
        let opened = open(&secret, &sealed).expect("open");
        let decoded: PairingHandoffPayload = serde_json::from_str(&opened).expect("deserialize");
        assert_eq!(decoded, payload);
        assert!(open(&pairing_relay_secret("0000-0000-0000"), &sealed).is_err());
    }

    #[test]
    fn qr_matrix_encodes_pairing_uri_in_version_2_with_valid_finders() {
        assert_eq!(compute_format_bits(0b01, 0b000), 0x77C4);

        let uri = pairing_qr_uri("ABCD-EFGH-2345");
        let matrix = encode_qr_matrix(&uri).expect("27-byte pairing URI fits Version 2");
        assert_eq!(matrix.len(), 25);
        assert!(matrix.iter().all(|row| row.len() == 25));
        // Dark corners of top-left, top-right, bottom-left finders + dark module at (17, 8)
        assert!(matrix[0][0]);
        assert!(matrix[3][3]);
        assert!(!matrix[1][1]);
        assert!(matrix[0][24]);
        assert!(matrix[24][0]);
        assert!(matrix[17][8]);
        // V2 center alignment module at (18, 18)
        assert!(matrix[18][18]);
        assert!(!matrix[17][18]);
    }

    #[test]
    fn relay_callback_contract_parses_raw_first_and_sender_second() {
        let payload = PairingHandoffPayload {
            cookie: "SAPISID=test_secret_value; SID=abc".into(),
            visitor_data: "Cgt2aXNpdG9y".into(),
            data_sync_id: "123456".into(),
            account_name: "Benyek".into(),
            account_email: "benyek@example.com".into(),
            account_channel_handle: "@kebenyek".into(),
            account_photo_url: None,
            sender_device_name: "Desktop-PC".into(),
            profile_sync: None,
        };
        let handoff_json = serde_json::json!({
            "type": "session_handoff",
            "payload": payload,
        })
        .to_string();
        let ack_json = serde_json::json!({ "type": "session_handoff_ack" }).to_string();

        let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
        let slot_cb = std::sync::Arc::clone(&slot);
        let ack_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ack_cb = std::sync::Arc::clone(&ack_flag);

        let rx_cb: crate::relay::RelayMessageCallback = std::sync::Arc::new(move |raw, sender| {
            if let Some(p) = super::parse_pairing_handoff_message(&raw)
                && let Ok(mut g) = slot_cb.lock()
            {
                *g = Some((sender, p));
            }
        });
        let tx_cb: crate::relay::RelayMessageCallback = std::sync::Arc::new(move |raw, _sender| {
            if super::is_pairing_handoff_ack(&raw) {
                ack_cb.store(true, std::sync::atomic::Ordering::Release);
            }
        });

        // Swapped order (`sender` first) must fail safely, matching why old code dropped handoffs.
        assert!(super::parse_pairing_handoff_message("pair-tx-abcd").is_none());
        assert!(!super::is_pairing_handoff_ack("pair-rx-abcd"));

        // Relay invokes callbacks as `(plain, from)`.
        rx_cb(handoff_json, "pair-tx-abcd".to_string());
        tx_cb(ack_json, "pair-rx-abcd".to_string());

        let (sender, parsed) = slot
            .lock()
            .expect("lock")
            .take()
            .expect("handoff parsed in (raw, sender) order");
        assert_eq!(sender, "pair-tx-abcd");
        assert_eq!(parsed.account_name, "Benyek");
        assert!(ack_flag.load(std::sync::atomic::Ordering::Acquire));
    }
}
