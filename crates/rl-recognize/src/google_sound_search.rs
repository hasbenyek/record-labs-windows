//! Pure-Rust Google Sound Search / Hum-to-Search (S3Bidi gRPC over HTTP/2) client.
//!
//! Encodes 16 kHz mono PCM to RFC 7845 Ogg Opus using `rusty-opus` (zero C/FFI) and streams
//! gRPC protobuf frames directly to Google's `speechs3proto2-pa.googleapis.com` `S3Bidi` endpoint
//! over HTTP/2 (`h2` + `tokio-rustls`). Works for both official music and hummed/sung melodies
//! without requiring OAuth tokens or developer keys.

use std::collections::HashSet;
use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;

use bytes::{BufMut, Bytes, BytesMut};
use flate2::read::GzDecoder;
use rusty_opus::{Application, OpusEncoder};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

const S3_HOST: &str = "speechs3proto2-pa.googleapis.com";
const S3_PORT: u16 = 443;
const S3_PATH: &str = "/speech.s3.S3StubbyClientConnectorService/S3Bidi";
const S3_API_KEY: &str = "AIzaSyDbHU30I-v5OpOJm1-uff09-NJbd6I8InU";
const S3_ANDROID_PACKAGE: &str = "com.google.android.googlequicksearchbox";
const S3_ANDROID_CERT: &str = "58E1C4133F7441EC3D2C270270A14802DA47BA0E";

const MAX_DECOMPRESSED_FRAME_BYTES: usize = 4 * 1024 * 1024;
const OPUS_SAMPLE_RATE: i32 = 16_000;
const OPUS_FRAME_SAMPLES: usize = 320; // 20 ms at 16 kHz
const OPUS_GRANULE_PER_FRAME: u64 = 960; // 20 ms at 48 kHz (RFC 7845)
const OPUS_PRE_SKIP: u16 = 312;
const OPUS_PACKETS_PER_PAGE: usize = 50; // 1000 ms per Ogg page (matches ffmpeg libopus)
const S3_AUDIO_CHUNK_BYTES: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GoogleSoundMatch {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub youtube_id: Option<String>,
    pub thumbnail_url: Option<String>,
    pub score_pct: Option<u8>,
    pub track_offset_ms: Option<i64>,
}

// ---------------------------------------------------------------------------
// RFC 3533 / RFC 7845 Ogg Opus Muxer + Pure-Rust `rusty-opus` Encoder
// ---------------------------------------------------------------------------

/// Standard Ogg CRC-32 (polynomial `0x04C11DB7`, unreflected MSB-first, init 0, xorout 0).
pub fn ogg_crc32(data: &[u8]) -> u32 {
    let mut crc: u32 = 0;
    for &byte in data {
        crc ^= (byte as u32) << 24;
        for _ in 0..8 {
            if (crc & 0x8000_0000) != 0 {
                crc = (crc << 1) ^ 0x04C1_1DB7;
            } else {
                crc <<= 1;
            }
        }
    }
    crc
}

fn append_ogg_page(
    out: &mut Vec<u8>,
    packets: &[Vec<u8>],
    header_type: u8,
    granule_pos: u64,
    serial: u32,
    page_seq: u32,
) {
    let mut lacing = Vec::with_capacity(packets.len() + 4);
    let mut body_len = 0_usize;
    for pkt in packets {
        body_len += pkt.len();
        let mut rem = pkt.len();
        while rem >= 255 {
            lacing.push(255);
            rem -= 255;
        }
        lacing.push(rem as u8);
    }

    let page_start = out.len();
    out.reserve(27 + lacing.len() + body_len);
    out.extend_from_slice(b"OggS");
    out.push(0); // stream structure version
    out.push(header_type);
    out.extend_from_slice(&granule_pos.to_le_bytes());
    out.extend_from_slice(&serial.to_le_bytes());
    out.extend_from_slice(&page_seq.to_le_bytes());
    out.extend_from_slice(&0_u32.to_le_bytes()); // CRC placeholder
    out.push(lacing.len() as u8);
    out.extend_from_slice(&lacing);
    for pkt in packets {
        out.extend_from_slice(pkt);
    }
    let crc = ogg_crc32(&out[page_start..]);
    out[page_start + 22..page_start + 26].copy_from_slice(&crc.to_le_bytes());
}

fn opus_head_packet() -> Vec<u8> {
    let mut p = Vec::with_capacity(19);
    p.extend_from_slice(b"OpusHead");
    p.push(1); // version
    p.push(1); // mono
    p.extend_from_slice(&OPUS_PRE_SKIP.to_le_bytes());
    p.extend_from_slice(&(OPUS_SAMPLE_RATE as u32).to_le_bytes());
    p.extend_from_slice(&0_i16.to_le_bytes()); // output gain
    p.push(0); // channel mapping family 0
    p
}

fn opus_tags_packet() -> Vec<u8> {
    let vendor = b"RecordLabs";
    let mut p = Vec::with_capacity(16 + vendor.len());
    p.extend_from_slice(b"OpusTags");
    p.extend_from_slice(&(vendor.len() as u32).to_le_bytes());
    p.extend_from_slice(vendor);
    p.extend_from_slice(&0_u32.to_le_bytes()); // 0 user comments
    p
}

/// Encodes signed 16-bit 16 kHz mono PCM into a valid RFC 7845 Ogg Opus stream.
pub fn encode_ogg_opus_16k_mono(pcm: &[i16]) -> Result<Vec<u8>, String> {
    if pcm.len() < OPUS_FRAME_SAMPLES {
        return Err("Audio clip is too short to encode".into());
    }

    let mut encoder = OpusEncoder::new(OPUS_SAMPLE_RATE, 1, Application::Audio)
        .map_err(|e| format!("Opus encoder init failed: {e:?}"))?;
    encoder.bitrate_bps = 32_000;

    let serial: u32 = 0x524C_4142; // "RLAB"
    let mut out = Vec::with_capacity(pcm.len() / 2 + 2048);
    let mut page_seq: u32 = 0;

    // Page 0: BOS + OpusHead
    append_ogg_page(&mut out, &[opus_head_packet()], 0x02, 0, serial, page_seq);
    page_seq += 1;
    // Page 1: OpusTags
    append_ogg_page(&mut out, &[opus_tags_packet()], 0x00, 0, serial, page_seq);
    page_seq += 1;

    let mut frame_f32 = [0.0_f32; OPUS_FRAME_SAMPLES];
    let mut pkt_buf = [0_u8; 1500];
    let mut page_packets: Vec<Vec<u8>> = Vec::with_capacity(OPUS_PACKETS_PER_PAGE);
    let mut frame_index: u64 = 0;
    let total_frames = pcm.len().div_ceil(OPUS_FRAME_SAMPLES);

    for f in 0..total_frames {
        let start = f * OPUS_FRAME_SAMPLES;
        let end = (start + OPUS_FRAME_SAMPLES).min(pcm.len());
        let n = end - start;
        for i in 0..n {
            frame_f32[i] = f32::from(pcm[start + i]) / 32_768.0;
        }
        for slot in &mut frame_f32[n..] {
            *slot = 0.0;
        }
        let len = encoder
            .encode(&frame_f32, OPUS_FRAME_SAMPLES, &mut pkt_buf)
            .map_err(|e| format!("Opus encode failed: {e:?}"))?;
        page_packets.push(pkt_buf[..len].to_vec());
        frame_index += 1;

        let is_last = f + 1 == total_frames;
        if page_packets.len() >= OPUS_PACKETS_PER_PAGE || is_last {
            let granule = frame_index * OPUS_GRANULE_PER_FRAME;
            let flags = if is_last { 0x04 } else { 0x00 };
            append_ogg_page(&mut out, &page_packets, flags, granule, serial, page_seq);
            page_seq += 1;
            page_packets.clear();
        }
    }

    Ok(out)
}

// ---------------------------------------------------------------------------
// Minimal Protobuf Wire Codec + gRPC Framing
// ---------------------------------------------------------------------------

fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            break;
        }
        out.push(b | 0x80);
    }
}

fn read_varint(buf: &[u8], idx: &mut usize) -> Result<u64, String> {
    let mut res = 0_u64;
    let mut shift = 0_u32;
    loop {
        if *idx >= buf.len() {
            return Err("truncated protobuf varint".into());
        }
        if shift >= 70 {
            return Err("malformed protobuf varint".into());
        }
        let b = buf[*idx];
        *idx += 1;
        res |= u64::from(b & 0x7F) << shift;
        if (b & 0x80) == 0 {
            return Ok(res);
        }
        shift += 7;
    }
}

fn pb_varint(field: u64, val: u64, out: &mut Vec<u8>) {
    encode_varint((field << 3) | 0, out);
    encode_varint(val, out);
}

fn pb_fixed32_f32(field: u64, val: f32, out: &mut Vec<u8>) {
    encode_varint((field << 3) | 5, out);
    out.extend_from_slice(&val.to_le_bytes());
}

fn pb_bytes(field: u64, val: &[u8], out: &mut Vec<u8>) {
    encode_varint((field << 3) | 2, out);
    encode_varint(val.len() as u64, out);
    out.extend_from_slice(val);
}

#[derive(Debug, Clone)]
enum PbVal<'a> {
    Varint(u64),
    Fixed64,
    Bytes(&'a [u8]),
    Fixed32(&'a [u8]),
}

fn pb_parse(buf: &[u8]) -> Result<Vec<(u64, PbVal<'_>)>, String> {
    let mut idx = 0_usize;
    let mut fields = Vec::new();
    while idx < buf.len() {
        let tag = read_varint(buf, &mut idx)?;
        let field = tag >> 3;
        let wt = tag & 7;
        let val = match wt {
            0 => PbVal::Varint(read_varint(buf, &mut idx)?),
            1 => {
                if idx + 8 > buf.len() {
                    return Err("truncated protobuf fixed64".into());
                }
                idx += 8;
                PbVal::Fixed64
            }
            2 => {
                let n = read_varint(buf, &mut idx)? as usize;
                if n > buf.len() - idx {
                    return Err("truncated protobuf bytes".into());
                }
                let s = &buf[idx..idx + n];
                idx += n;
                PbVal::Bytes(s)
            }
            5 => {
                if idx + 4 > buf.len() {
                    return Err("truncated protobuf fixed32".into());
                }
                let s = &buf[idx..idx + 4];
                idx += 4;
                PbVal::Fixed32(s)
            }
            other => return Err(format!("unsupported protobuf wire type {other}")),
        };
        fields.push((field, val));
    }
    Ok(fields)
}

fn pb_first_bytes<'a>(fields: &[(u64, PbVal<'a>)], num: u64) -> Option<&'a [u8]> {
    fields.iter().find_map(|(f, v)| match v {
        PbVal::Bytes(b) if *f == num => Some(*b),
        _ => None,
    })
}

fn pb_first_str(fields: &[(u64, PbVal<'_>)], num: u64) -> Option<String> {
    pb_first_bytes(fields, num)
        .filter(|b| !b.is_empty())
        .map(|b| String::from_utf8_lossy(b).into_owned())
}

fn pb_first_varint(fields: &[(u64, PbVal<'_>)], num: u64) -> Option<u64> {
    fields.iter().find_map(|(f, v)| match v {
        PbVal::Varint(n) if *f == num => Some(*n),
        _ => None,
    })
}

fn pb_first_f32(fields: &[(u64, PbVal<'_>)], num: u64) -> Option<f32> {
    fields.iter().find_map(|(f, v)| match v {
        PbVal::Fixed32(b) if *f == num && b.len() == 4 => {
            Some(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
        }
        _ => None,
    })
}

fn push_grpc_frame(payload: &[u8], out: &mut Vec<u8>) {
    out.push(0); // uncompressed
    out.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    out.extend_from_slice(payload);
}

fn parse_grpc_frames(buf: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    let mut idx = 0_usize;
    let mut frames = Vec::new();
    while idx + 5 <= buf.len() {
        let compressed = buf[idx];
        let len =
            u32::from_be_bytes([buf[idx + 1], buf[idx + 2], buf[idx + 3], buf[idx + 4]]) as usize;
        if idx + 5 + len > buf.len() {
            break;
        }
        let body = &buf[idx + 5..idx + 5 + len];
        if compressed == 1 {
            let mut dec = GzDecoder::new(body);
            let mut out = Vec::new();
            let mut chunk = [0_u8; 8192];
            loop {
                let n = dec
                    .read(&mut chunk)
                    .map_err(|e| format!("gzip frame decode error: {e}"))?;
                if n == 0 {
                    break;
                }
                if out.len() + n > MAX_DECOMPRESSED_FRAME_BYTES {
                    return Err("decompressed gRPC frame exceeds 4 MB limit".into());
                }
                out.extend_from_slice(&chunk[..n]);
            }
            frames.push(out);
        } else {
            frames.push(body.to_vec());
        }
        idx += 5 + len;
    }
    Ok(frames)
}

/// Builds the full S3Bidi gRPC request payload for a 16 kHz mono Ogg Opus clip.
pub fn build_s3_request(ogg_opus: &[u8], locale: &str, country: &str) -> Vec<u8> {
    let mut audio_info = Vec::with_capacity(24);
    pb_fixed32_f32(2, 16_000.0, &mut audio_info);
    pb_varint(3, 10, &mut audio_info); // OGG_OPUS
    pb_varint(4, 1, &mut audio_info); // mono

    let mut ss_inner_1 = Vec::with_capacity(32);
    pb_varint(2, 0, &mut ss_inner_1);
    pb_bytes(4, locale.as_bytes(), &mut ss_inner_1);
    pb_bytes(7, country.as_bytes(), &mut ss_inner_1);
    pb_varint(13, 34, &mut ss_inner_1);

    let mut ss_inner_2 = Vec::with_capacity(12);
    pb_varint(1, 1, &mut ss_inner_2);
    pb_varint(2, 9, &mut ss_inner_2);

    let mut ss_config = Vec::with_capacity(64);
    pb_bytes(1, &ss_inner_1, &mut ss_config);
    pb_bytes(2, &ss_inner_2, &mut ss_config);
    pb_varint(3, 0, &mut ss_config);
    pb_bytes(10, b"", &mut ss_config);

    let mut initial = Vec::with_capacity(128);
    pb_bytes(1, b"sound-search", &mut initial);
    pb_varint(2, 1, &mut initial);
    pb_bytes(293_100, &audio_info, &mut initial);
    pb_bytes(35_351_945, &ss_config, &mut initial);

    let mut out = Vec::with_capacity(ogg_opus.len() + 256);
    push_grpc_frame(&initial, &mut out);

    for chunk in ogg_opus.chunks(S3_AUDIO_CHUNK_BYTES) {
        let mut audio_chunk = Vec::with_capacity(chunk.len() + 8);
        pb_bytes(1, chunk, &mut audio_chunk);
        let mut frame = Vec::with_capacity(audio_chunk.len() + 12);
        pb_bytes(293_101, &audio_chunk, &mut frame);
        push_grpc_frame(&frame, &mut out);
    }

    let mut end_frame = Vec::with_capacity(8);
    pb_varint(3, 1, &mut end_frame);
    push_grpc_frame(&end_frame, &mut out);
    out
}

/// Parses Google S3Bidi gRPC response frames into deduplicated [`GoogleSoundMatch`] items.
pub fn parse_s3_response(resp_bytes: &[u8]) -> Result<Vec<GoogleSoundMatch>, String> {
    let mut matches = Vec::new();
    let mut seen: HashSet<(String, String)> = HashSet::new();

    for frame in parse_grpc_frames(resp_bytes)? {
        let Ok(top) = pb_parse(&frame) else {
            continue;
        };
        let Some(ext) = pb_first_bytes(&top, 35_351_945) else {
            continue;
        };
        let Ok(ext_f) = pb_parse(ext) else {
            continue;
        };
        let Some(container) = pb_first_bytes(&ext_f, 1) else {
            continue;
        };
        let Ok(container_f) = pb_parse(container) else {
            continue;
        };

        for (field_num, val) in container_f {
            if field_num != 1 {
                continue;
            }
            let PbVal::Bytes(item_bytes) = val else {
                continue;
            };
            let Ok(item) = pb_parse(item_bytes) else {
                continue;
            };
            let score_pct = pb_first_f32(&item, 1).map(|raw| {
                let scaled = if raw > 0.0 && raw <= 1.0 {
                    raw * 100.0
                } else {
                    raw
                };
                scaled.round().clamp(0.0, 100.0) as u8
            });
            let track_offset_ms = pb_first_bytes(&item, 8)
                .and_then(|b| pb_parse(b).ok())
                .and_then(|f| pb_first_varint(&f, 1))
                .map(|v| v as i64);
            let Some(meta_bytes) = pb_first_bytes(&item, 3) else {
                continue;
            };
            let Ok(meta) = pb_parse(meta_bytes) else {
                continue;
            };
            let artist = pb_first_str(&meta, 1)
                .unwrap_or_default()
                .trim()
                .to_string();
            let title = pb_first_str(&meta, 2)
                .unwrap_or_default()
                .trim()
                .to_string();
            if artist.is_empty() && title.is_empty() {
                continue;
            }
            let key = (artist.to_lowercase(), title.to_lowercase());
            if !seen.insert(key) {
                continue;
            }
            matches.push(GoogleSoundMatch {
                title,
                artist,
                album: pb_first_str(&meta, 3)
                    .unwrap_or_default()
                    .trim()
                    .to_string(),
                thumbnail_url: pb_first_str(&meta, 9),
                youtube_id: pb_first_str(&meta, 22),
                score_pct,
                track_offset_ms,
            });
        }
    }

    Ok(matches)
}

// ---------------------------------------------------------------------------
// Pure-Rust HTTP/2 gRPC Transport (`h2` + `tokio-rustls`)
// ---------------------------------------------------------------------------

async fn send_s3_grpc_async(
    payload: Vec<u8>,
    timeout: Duration,
) -> Result<Vec<GoogleSoundMatch>, String> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

    let mut tls_cfg = rustls::ClientConfig::builder()
        .with_root_certificates(roots)
        .with_no_client_auth();
    tls_cfg.alpn_protocols = vec![b"h2".to_vec()];
    let connector = TlsConnector::from(Arc::new(tls_cfg));

    let addr = format!("{S3_HOST}:{S3_PORT}");
    let tcp = tokio::time::timeout(timeout, TcpStream::connect(&addr))
        .await
        .map_err(|_| "Google Sound Search connection timed out".to_string())?
        .map_err(|e| format!("Google Sound Search TCP connect failed: {e}"))?;
    let _ = tcp.set_nodelay(true);

    let server_name = rustls::pki_types::ServerName::try_from(S3_HOST.to_string())
        .map_err(|e| format!("invalid S3 server name: {e}"))?;
    let tls_stream = tokio::time::timeout(timeout, connector.connect(server_name, tcp))
        .await
        .map_err(|_| "Google Sound Search TLS handshake timed out".to_string())?
        .map_err(|e| format!("Google Sound Search TLS failed: {e}"))?;

    let (client, h2_conn) = h2::client::handshake(tls_stream)
        .await
        .map_err(|e| format!("Google Sound Search HTTP/2 handshake failed: {e}"))?;
    tokio::spawn(async move {
        let _ = h2_conn.await;
    });

    let mut client = client
        .ready()
        .await
        .map_err(|e| format!("Google Sound Search HTTP/2 not ready: {e}"))?;

    let req = http::Request::builder()
        .method(http::Method::POST)
        .uri(format!("https://{S3_HOST}{S3_PATH}"))
        .header("content-type", "application/grpc")
        .header("te", "trailers")
        .header("x-goog-api-key", S3_API_KEY)
        .header("x-android-package", S3_ANDROID_PACKAGE)
        .header("x-android-cert", S3_ANDROID_CERT)
        .header("grpc-accept-encoding", "gzip")
        .body(())
        .map_err(|e| format!("build request failed: {e}"))?;

    let (resp_fut, mut send_stream) = client
        .send_request(req, false)
        .map_err(|e| format!("Google Sound Search send failed: {e}"))?;

    // Stream request payload respecting HTTP/2 flow control windows.
    let mut offset = 0_usize;
    let total = payload.len();
    while offset < total {
        let want = (total - offset).min(16_384);
        send_stream.reserve_capacity(want);
        let avail = std::future::poll_fn(|cx| send_stream.poll_capacity(cx))
            .await
            .ok_or_else(|| "Google Sound Search stream closed early".to_string())?
            .map_err(|e| format!("HTTP/2 capacity error: {e}"))?;
        let send_n = avail.min(total - offset).max(1);
        let end = offset + send_n;
        let is_eos = end == total;
        send_stream
            .send_data(Bytes::copy_from_slice(&payload[offset..end]), is_eos)
            .map_err(|e| format!("HTTP/2 send_data error: {e}"))?;
        offset = end;
    }

    let resp = tokio::time::timeout(timeout, resp_fut)
        .await
        .map_err(|_| "Google Sound Search response timed out".to_string())?
        .map_err(|e| format!("Google Sound Search response failed: {e}"))?;

    let mut body = resp.into_body();
    let mut resp_bytes = BytesMut::new();
    while let Some(chunk) = tokio::time::timeout(timeout, body.data())
        .await
        .map_err(|_| "Google Sound Search read timed out".to_string())?
    {
        let chunk = chunk.map_err(|e| format!("HTTP/2 body read error: {e}"))?;
        let len = chunk.len();
        if resp_bytes.len() + len > 8 * 1024 * 1024 {
            return Err("Google Sound Search response exceeded size limit".into());
        }
        resp_bytes.put(chunk);
        let _ = body.flow_control().release_capacity(len);
    }

    let mut grpc_status: i32 = 0;
    let mut grpc_message = String::new();
    if let Ok(Ok(Some(trailers))) =
        tokio::time::timeout(Duration::from_secs(5), body.trailers()).await
    {
        if let Some(st) = trailers
            .get("grpc-status")
            .and_then(|v| v.to_str().ok())
            .and_then(|s| s.trim().parse::<i32>().ok())
        {
            grpc_status = st;
        }
        if let Some(msg) = trailers.get("grpc-message").and_then(|v| v.to_str().ok()) {
            grpc_message = msg.to_string();
        }
    }

    if grpc_status != 0 {
        return Err(if grpc_message.is_empty() {
            format!("Google Sound Search error {grpc_status}")
        } else {
            format!("Google Sound Search error {grpc_status}: {grpc_message}")
        });
    }

    parse_s3_response(&resp_bytes)
}

/// Identifies recorded music **or** hummed/sung melodies using Google Sound Search (S3Bidi)
/// purely in Rust with zero external binaries (`ffmpeg`/`curl`).
pub fn recognize_pcm_google_sound_search(
    pcm: &[i16],
    locale: &str,
    country: &str,
    timeout: Duration,
) -> Result<Vec<GoogleSoundMatch>, String> {
    let ogg = encode_ogg_opus_16k_mono(pcm)?;
    let payload = build_s3_request(&ogg, locale, country);

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|e| format!("tokio runtime init failed: {e}"))?;

    rt.block_on(send_s3_grpc_async(payload, timeout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ogg_opus_encoder_produces_valid_ogg_stream_with_opus_head_and_crc() {
        let mut pcm = Vec::with_capacity(16_000 * 2);
        for i in 0..(16_000 * 2) {
            let t = i as f32 / 16_000.0;
            pcm.push(((2.0 * std::f32::consts::PI * 440.0 * t).sin() * 10_000.0) as i16);
        }
        let ogg = encode_ogg_opus_16k_mono(&pcm).expect("encode ogg opus");
        assert!(ogg.starts_with(b"OggS"), "must start with OggS magic");
        assert!(
            ogg.windows(8).any(|w| w == b"OpusHead"),
            "must contain OpusHead packet"
        );
        assert!(
            ogg.windows(8).any(|w| w == b"OpusTags"),
            "must contain OpusTags packet"
        );
        // Verify CRC on page 0
        let n_segs = ogg[26] as usize;
        let body_len: usize = ogg[27..27 + n_segs].iter().map(|&b| b as usize).sum();
        let page_end = 27 + n_segs + body_len;
        let stored = u32::from_le_bytes([ogg[22], ogg[23], ogg[24], ogg[25]]);
        let mut zeroed = ogg[..page_end].to_vec();
        zeroed[22..26].copy_from_slice(&0_u32.to_le_bytes());
        assert_eq!(stored, ogg_crc32(&zeroed), "page 0 Ogg CRC-32 must match");
        assert!(ogg.len() > 1_000 && ogg.len() < 40_000);
    }

    #[test]
    fn s3_request_and_response_protobuf_roundtrip() {
        let req = build_s3_request(b"OggSfake", "en-US", "US");
        assert_eq!(req[0], 0);
        let init_len = u32::from_be_bytes([req[1], req[2], req[3], req[4]]) as usize;
        let init = pb_parse(&req[5..5 + init_len]).expect("parse initial frame");
        assert_eq!(pb_first_str(&init, 1).as_deref(), Some("sound-search"));
        assert_eq!(pb_first_varint(&init, 2), Some(1));

        // Build a synthetic S3Bidi response matching Google's schema.
        let mut meta = Vec::new();
        pb_bytes(1, b"Addison Rae", &mut meta);
        pb_bytes(2, b"Aquamarine", &mut meta);
        pb_bytes(3, b"Aquamarine - Single", &mut meta);
        pb_bytes(9, b"https://example.com/thumb.jpg", &mut meta);
        pb_bytes(22, b"dQw4w9WgXcQ", &mut meta);

        let mut off = Vec::new();
        pb_varint(1, 12_345, &mut off);

        let mut item = Vec::new();
        pb_fixed32_f32(1, 0.87, &mut item);
        pb_bytes(3, &meta, &mut item);
        pb_bytes(8, &off, &mut item);

        let mut container = Vec::new();
        pb_bytes(1, &item, &mut container);
        pb_bytes(1, &item, &mut container); // duplicate should be deduped

        let mut ext = Vec::new();
        pb_bytes(1, &container, &mut ext);

        let mut top = Vec::new();
        pb_bytes(35_351_945, &ext, &mut top);

        let mut framed = Vec::new();
        push_grpc_frame(&top, &mut framed);

        let parsed = parse_s3_response(&framed).expect("parse s3 response");
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].artist, "Addison Rae");
        assert_eq!(parsed[0].title, "Aquamarine");
        assert_eq!(parsed[0].album, "Aquamarine - Single");
        assert_eq!(parsed[0].youtube_id.as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(
            parsed[0].thumbnail_url.as_deref(),
            Some("https://example.com/thumb.jpg")
        );
        assert_eq!(parsed[0].score_pct, Some(87));
        assert_eq!(parsed[0].track_offset_ms, Some(12_345));
    }

    #[test]
    #[ignore = "hits live Google Sound Search S3Bidi endpoint"]
    fn live_google_sound_search_recognizes_hummed_happy_birthday() {
        let notes: &[(f32, f32)] = &[
            (261.63, 0.35),
            (261.63, 0.25),
            (293.66, 0.55),
            (261.63, 0.55),
            (349.23, 0.55),
            (329.63, 0.95),
            (261.63, 0.35),
            (261.63, 0.25),
            (293.66, 0.55),
            (261.63, 0.55),
            (392.00, 0.55),
            (349.23, 0.95),
            (261.63, 0.35),
            (261.63, 0.25),
            (523.25, 0.55),
            (440.00, 0.55),
            (349.23, 0.55),
            (329.63, 0.55),
            (293.66, 0.80),
        ];
        let sr = 16_000.0_f32;
        let mut pcm = Vec::new();
        let mut phase = 0.0_f32;
        for &(freq, dur) in notes {
            let n = (sr * dur) as usize;
            for i in 0..n {
                let t = i as f32 / sr;
                let env = (i as f32 / 400.0).min(1.0) * ((n - i) as f32 / 600.0).min(1.0);
                let vib = 1.0 + 0.012 * (std::f32::consts::TAU * 5.2 * t).sin();
                phase += std::f32::consts::TAU * (freq * vib) / sr;
                let v =
                    (0.65 * phase.sin() + 0.25 * (2.0 * phase).sin() + 0.10 * (3.0 * phase).sin())
                        * env;
                pcm.push((v * 16_000.0).clamp(-32_767.0, 32_767.0) as i16);
            }
        }
        let matches =
            recognize_pcm_google_sound_search(&pcm, "en-US", "US", Duration::from_secs(20))
                .expect("live Google Sound Search failed");
        println!("PURE RUST LIVE MATCHES: {matches:#?}");
        assert!(
            !matches.is_empty(),
            "expected at least one match from S3Bidi"
        );
    }
}
