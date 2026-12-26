//! MP4 `sidx` box -> synthetic HLS v7 byte-range VOD playlist,
//! ported from `shared/src/commonMain/kotlin/com/recordlabs/desktop/data/StreamIndex.kt`.

use std::fmt::Write as _;

fn u16_be(b: &[u8], i: usize) -> Option<u16> {
    let slice = b.get(i..i + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn u32_be(b: &[u8], i: usize) -> Option<u32> {
    let slice = b.get(i..i + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn u64_be(b: &[u8], i: usize) -> Option<u64> {
    let slice = b.get(i..i + 8)?;
    Some(u64::from_be_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn seconds(value: f64) -> String {
    // Matches Kotlin's `roundToLong()` (Math.round: floor(x + 0.5)) for non-negative durations.
    let ms = (value * 1000.0 + 0.5).floor() as i64;
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

/// Builds an HLS media playlist for `url` from its `sidx` box (read at `index_start`);
/// the header is bytes `0..=init_end`. Returns `None` when the box is not a plain
/// one-level `sidx` index.
pub fn playlist(url: &str, init_end: i64, index_start: i64, sidx: &[u8]) -> Option<String> {
    if sidx.len() < 32 || init_end <= 0 {
        return None;
    }
    let box_size = i64::from(u32_be(sidx, 0)?);
    if sidx.get(4..8)? != b"sidx" || box_size < 32 {
        return None;
    }
    let version = sidx[8];
    let mut p: usize = 12 + 4; // version/flags + reference_ID
    let timescale = i64::from(u32_be(sidx, p)?);
    p += 4;
    let first_offset: i64;
    if version == 0 {
        p += 4; // earliest_presentation_time
        first_offset = i64::from(u32_be(sidx, p)?);
        p += 4;
    } else {
        p += 8;
        first_offset = u64_be(sidx, p)? as i64;
        p += 8;
    }
    p += 2; // reserved
    let count = usize::from(u16_be(sidx, p)?);
    p += 2;
    let needed = count.checked_mul(12).and_then(|n| p.checked_add(n))?;
    if timescale <= 0 || count == 0 || sidx.len() < needed {
        return None;
    }

    let mut offset = index_start
        .wrapping_add(box_size)
        .wrapping_add(first_offset);
    let mut longest = 0.0_f64;
    let mut pieces = String::new();
    for _ in 0..count {
        let reference = i64::from(u32_be(sidx, p)?);
        // A reference to another index (two-level index): not used by YouTube audio.
        if (reference & 0x8000_0000_i64) != 0 {
            return None;
        }
        let length = reference & 0x7FFF_FFFF_i64;
        let duration = f64::from(u32_be(sidx, p + 4)?) / (timescale as f64);
        p += 12;
        if length <= 0 {
            return None;
        }
        if duration > longest {
            longest = duration;
        }
        // INFALLIBLE: writing to an in-memory String cannot fail.
        let _ = writeln!(pieces, "#EXTINF:{},", seconds(duration));
        let _ = writeln!(pieces, "#EXT-X-BYTERANGE:{length}@{offset}");
        pieces.push_str(url);
        pieces.push('\n');
        offset = offset.wrapping_add(length);
    }

    let target_duration = (longest.ceil() as i64).max(1);
    let mut out = String::new();
    out.push_str("#EXTM3U\n");
    out.push_str("#EXT-X-VERSION:7\n");
    let _ = writeln!(out, "#EXT-X-TARGETDURATION:{target_duration}");
    out.push_str("#EXT-X-MEDIA-SEQUENCE:0\n");
    out.push_str("#EXT-X-PLAYLIST-TYPE:VOD\n");
    out.push_str("#EXT-X-INDEPENDENT-SEGMENTS\n");
    let _ = writeln!(
        out,
        "#EXT-X-MAP:URI=\"{url}\",BYTERANGE=\"{}@0\"",
        init_end.wrapping_add(1)
    );
    out.push_str(&pieces);
    out.push_str("#EXT-X-ENDLIST\n");
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_v0_sidx(timescale: u32, first_offset: u32, entries: &[(u32, u32)]) -> Vec<u8> {
        let box_size = (32 + entries.len() * 12) as u32;
        let mut buf = Vec::with_capacity(box_size as usize);
        buf.extend_from_slice(&box_size.to_be_bytes());
        buf.extend_from_slice(b"sidx");
        buf.extend_from_slice(&0u32.to_be_bytes()); // v0 + flags
        buf.extend_from_slice(&1u32.to_be_bytes()); // reference_ID
        buf.extend_from_slice(&timescale.to_be_bytes());
        buf.extend_from_slice(&0u32.to_be_bytes()); // earliest_presentation_time
        buf.extend_from_slice(&first_offset.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes()); // reserved
        buf.extend_from_slice(&(entries.len() as u16).to_be_bytes());
        for &(ref_size, dur) in entries {
            buf.extend_from_slice(&ref_size.to_be_bytes());
            buf.extend_from_slice(&dur.to_be_bytes());
            buf.extend_from_slice(&0u32.to_be_bytes());
        }
        buf
    }

    #[test]
    fn builds_hls_playlist_from_v0_sidx() {
        let sidx = make_v0_sidx(1000, 0, &[(500, 2500), (600, 2500)]);
        let hls = playlist("https://example.com/a.m4a", 700, 701, &sidx).expect("valid sidx");
        assert!(hls.contains("#EXT-X-TARGETDURATION:3\n"));
        assert!(hls.contains("#EXT-X-MAP:URI=\"https://example.com/a.m4a\",BYTERANGE=\"701@0\"\n"));
        assert!(hls.contains("#EXTINF:2.500,\n#EXT-X-BYTERANGE:500@757\n"));
    }

    #[test]
    fn rejects_two_level_sidx() {
        let sidx = make_v0_sidx(1000, 0, &[(0x8000_0100, 1000)]);
        assert_eq!(playlist("https://example.com/a.m4a", 700, 701, &sidx), None);
    }
}
