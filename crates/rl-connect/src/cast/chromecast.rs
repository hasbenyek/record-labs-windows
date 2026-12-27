//! Pure-Rust Google Cast v2 protocol client over TLS + minimal protobuf `CastMessage` framing.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, SignatureScheme, StreamOwned};
use serde_json::{Value, json};

use super::CastMediaItem;

pub const NS_CONNECTION: &str = "urn:x-cast:com.google.cast.tp.connection";
pub const NS_HEARTBEAT: &str = "urn:x-cast:com.google.cast.tp.heartbeat";
pub const NS_RECEIVER: &str = "urn:x-cast:com.google.cast.receiver";
pub const NS_MEDIA: &str = "urn:x-cast:com.google.cast.media";

pub const DEFAULT_MEDIA_RECEIVER_APP_ID: &str = "CC1AD845";
const SENDER_ID: &str = "sender-0";
const RECEIVER_ID: &str = "receiver-0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CastMessage {
    pub protocol_version: u32,
    pub source_id: String,
    pub destination_id: String,
    pub namespace: String,
    pub payload_type: u32,
    pub payload_utf8: String,
}

fn encode_varint(buf: &mut Vec<u8>, mut v: u64) {
    loop {
        let mut b = (v & 0x7F) as u8;
        v >>= 7;
        if v != 0 {
            b |= 0x80;
        }
        buf.push(b);
        if v == 0 {
            break;
        }
    }
}

fn decode_varint(data: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    loop {
        let b = *data.get(*pos)?;
        *pos += 1;
        val |= u64::from(b & 0x7F) << shift;
        if (b & 0x80) == 0 {
            return Some(val);
        }
        shift += 7;
        if shift >= 64 {
            return None;
        }
    }
}

fn encode_string_field(buf: &mut Vec<u8>, field: u64, val: &str) {
    encode_varint(buf, (field << 3) | 2);
    encode_varint(buf, val.len() as u64);
    buf.extend_from_slice(val.as_bytes());
}

pub fn encode_cast_message(msg: &CastMessage) -> Vec<u8> {
    let mut body = Vec::with_capacity(
        32 + msg.source_id.len()
            + msg.destination_id.len()
            + msg.namespace.len()
            + msg.payload_utf8.len(),
    );
    // field 1: protocol_version (varint, CASTV2_1_0 = 0)
    encode_varint(&mut body, (1 << 3) | 0);
    encode_varint(&mut body, u64::from(msg.protocol_version));
    // field 2: source_id
    encode_string_field(&mut body, 2, &msg.source_id);
    // field 3: destination_id
    encode_string_field(&mut body, 3, &msg.destination_id);
    // field 4: namespace
    encode_string_field(&mut body, 4, &msg.namespace);
    // field 5: payload_type (0 = STRING)
    encode_varint(&mut body, (5 << 3) | 0);
    encode_varint(&mut body, u64::from(msg.payload_type));
    // field 6: payload_utf8
    encode_string_field(&mut body, 6, &msg.payload_utf8);

    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_be_bytes());
    frame.extend_from_slice(&body);
    frame
}

pub fn decode_cast_message(body: &[u8]) -> Option<CastMessage> {
    let mut msg = CastMessage {
        protocol_version: 0,
        source_id: String::new(),
        destination_id: String::new(),
        namespace: String::new(),
        payload_type: 0,
        payload_utf8: String::new(),
    };
    let mut pos = 0;
    while pos < body.len() {
        let tag = decode_varint(body, &mut pos)?;
        let field = tag >> 3;
        let wire = tag & 0x07;
        match (field, wire) {
            (1, 0) => msg.protocol_version = decode_varint(body, &mut pos)? as u32,
            (5, 0) => msg.payload_type = decode_varint(body, &mut pos)? as u32,
            (f, 2) => {
                let len = decode_varint(body, &mut pos)? as usize;
                let end = pos.checked_add(len)?;
                let slice = body.get(pos..end)?;
                pos = end;
                let s = String::from_utf8_lossy(slice).into_owned();
                match f {
                    2 => msg.source_id = s,
                    3 => msg.destination_id = s,
                    4 => msg.namespace = s,
                    6 => msg.payload_utf8 = s,
                    _ => {}
                }
            }
            (_, 0) => {
                let _ = decode_varint(body, &mut pos)?;
            }
            (_, 1) => pos = pos.checked_add(8)?,
            (_, 5) => pos = pos.checked_add(4)?,
            _ => return None,
        }
    }
    Some(msg)
}

#[derive(Debug)]
struct CastNoVerify {
    schemes: Vec<SignatureScheme>,
}

impl ServerCertVerifier for CastNoVerify {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.schemes.clone()
    }
}

fn build_tls_config() -> Result<Arc<ClientConfig>, String> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let schemes = provider
        .signature_verification_algorithms
        .supported_schemes();
    let cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("Cast TLS init failed: {e}"))?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(CastNoVerify { schemes }))
        .with_no_client_auth();
    Ok(Arc::new(cfg))
}

#[derive(Debug, Clone)]
pub struct CastMediaStatus {
    pub media_session_id: Option<i64>,
    pub player_state: String,
    pub idle_reason: Option<String>,
    pub current_time_ms: i64,
    pub duration_ms: i64,
}

pub struct ChromecastClient {
    tls: StreamOwned<ClientConnection, TcpStream>,
    request_id: i64,
    pub transport_id: Option<String>,
    pub session_id: Option<String>,
    pub media_session_id: Option<i64>,
    pub volume: f32,
    pub muted: bool,
    pub last_ping: Instant,
}

impl ChromecastClient {
    pub fn connect(ip: Ipv4Addr, port: u16) -> Result<Self, String> {
        let addr = SocketAddr::from((ip, port));
        let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(4))
            .map_err(|e| format!("Cast connect to {addr} failed: {e}"))?;
        let _ = tcp.set_read_timeout(Some(Duration::from_millis(250)));
        let _ = tcp.set_write_timeout(Some(Duration::from_secs(4)));

        let cfg = build_tls_config()?;
        let server_name = ServerName::IpAddress(ip.into());
        let conn = ClientConnection::new(cfg, server_name)
            .map_err(|e| format!("Cast TLS client failed: {e}"))?;
        let mut client = Self {
            tls: StreamOwned::new(conn, tcp),
            request_id: 1,
            transport_id: None,
            session_id: None,
            media_session_id: None,
            volume: 1.0,
            muted: false,
            last_ping: Instant::now(),
        };
        // Complete TLS handshake immediately while socket is blocking.
        while client.tls.conn.is_handshaking() {
            client
                .tls
                .conn
                .complete_io(&mut client.tls.sock)
                .map_err(|e| format!("Cast TLS handshake failed: {e}"))?;
        }
        client.send_json(NS_CONNECTION, RECEIVER_ID, json!({ "type": "CONNECT" }))?;
        let req_id = client.next_req_id();
        client.send_json(
            NS_RECEIVER,
            RECEIVER_ID,
            json!({ "type": "GET_STATUS", "requestId": req_id }),
        )?;
        Ok(client)
    }

    pub fn next_req_id(&mut self) -> i64 {
        let id = self.request_id;
        self.request_id += 1;
        id
    }

    pub fn send_json(&mut self, namespace: &str, dest: &str, payload: Value) -> Result<(), String> {
        let msg = CastMessage {
            protocol_version: 0,
            source_id: SENDER_ID.to_string(),
            destination_id: dest.to_string(),
            namespace: namespace.to_string(),
            payload_type: 0,
            payload_utf8: payload.to_string(),
        };
        let bytes = encode_cast_message(&msg);
        self.tls
            .write_all(&bytes)
            .map_err(|e| format!("Cast write failed: {e}"))?;
        self.tls
            .flush()
            .map_err(|e| format!("Cast flush failed: {e}"))?;
        Ok(())
    }

    /// Reads the next `CastMessage` if available within the socket read timeout.
    pub fn try_read(&mut self) -> Result<Option<CastMessage>, String> {
        let mut len_buf = [0u8; 4];
        match self.tls.read(&mut len_buf[..1]) {
            Ok(0) => return Err("Cast connection closed".to_string()),
            Ok(1) => {}
            Ok(_) => unreachable!(),
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::TimedOut => {
                return Ok(None);
            }
            Err(e) => return Err(format!("Cast read failed: {e}")),
        }
        // Once the first byte arrives, read the rest of the frame with a slightly longer timeout.
        let _ = self.tls.sock.set_read_timeout(Some(Duration::from_secs(3)));
        let res = (|| -> Result<CastMessage, String> {
            self.tls
                .read_exact(&mut len_buf[1..])
                .map_err(|e| format!("Cast frame header read failed: {e}"))?;
            let frame_len = u32::from_be_bytes(len_buf) as usize;
            if frame_len == 0 || frame_len > 2 * 1024 * 1024 {
                return Err(format!("Cast invalid frame length: {frame_len}"));
            }
            let mut body = vec![0u8; frame_len];
            self.tls
                .read_exact(&mut body)
                .map_err(|e| format!("Cast frame body read failed: {e}"))?;
            decode_cast_message(&body).ok_or_else(|| "Cast malformed protobuf".to_string())
        })();
        let _ = self
            .tls
            .sock
            .set_read_timeout(Some(Duration::from_millis(250)));
        res.map(Some)
    }

    pub fn send_ping_if_due(&mut self) -> Result<(), String> {
        if self.last_ping.elapsed() >= Duration::from_secs(5) {
            self.last_ping = Instant::now();
            self.send_json(NS_HEARTBEAT, RECEIVER_ID, json!({ "type": "PING" }))?;
        }
        Ok(())
    }

    pub fn handle_system_message(&mut self, msg: &CastMessage) -> Option<CastMediaStatus> {
        let json: Value = serde_json::from_str(&msg.payload_utf8).ok()?;
        let msg_type = json.get("type").and_then(Value::as_str).unwrap_or("");
        match msg.namespace.as_str() {
            NS_HEARTBEAT if msg_type == "PING" => {
                let _ = self.send_json(NS_HEARTBEAT, RECEIVER_ID, json!({ "type": "PONG" }));
            }
            NS_RECEIVER if msg_type == "RECEIVER_STATUS" => {
                if let Some(vol) = json.pointer("/status/volume/level").and_then(Value::as_f64) {
                    self.volume = (vol as f32).clamp(0.0, 1.0);
                }
                if let Some(muted) = json
                    .pointer("/status/volume/muted")
                    .and_then(Value::as_bool)
                {
                    self.muted = muted;
                }
                if let Some(apps) = json
                    .pointer("/status/applications")
                    .and_then(Value::as_array)
                {
                    if let Some(app) = apps.iter().find(|a| {
                        a.get("appId").and_then(Value::as_str)
                            == Some(DEFAULT_MEDIA_RECEIVER_APP_ID)
                    }) {
                        let new_tid = app
                            .get("transportId")
                            .and_then(Value::as_str)
                            .map(ToString::to_string);
                        let new_sid = app
                            .get("sessionId")
                            .and_then(Value::as_str)
                            .map(ToString::to_string);
                        if new_tid.is_some() && new_tid != self.transport_id {
                            if let Some(ref tid) = new_tid {
                                let _ = self.send_json(
                                    NS_CONNECTION,
                                    tid,
                                    json!({ "type": "CONNECT" }),
                                );
                            }
                            self.transport_id = new_tid;
                        }
                        if new_sid.is_some() {
                            self.session_id = new_sid;
                        }
                    }
                }
            }
            NS_MEDIA if msg_type == "MEDIA_STATUS" => {
                let st = json.get("status").and_then(Value::as_array)?.first()?;
                let media_session_id = st.get("mediaSessionId").and_then(Value::as_i64);
                if media_session_id.is_some() {
                    self.media_session_id = media_session_id;
                }
                let player_state = st
                    .get("playerState")
                    .and_then(Value::as_str)
                    .unwrap_or("IDLE")
                    .to_string();
                let idle_reason = st
                    .get("idleReason")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let current_time_ms = st
                    .get("currentTime")
                    .and_then(Value::as_f64)
                    .map(|s| (s * 1000.0).round() as i64)
                    .unwrap_or(0)
                    .max(0);
                let duration_ms = st
                    .pointer("/media/duration")
                    .and_then(Value::as_f64)
                    .map(|s| (s * 1000.0).round() as i64)
                    .unwrap_or(0)
                    .max(0);
                return Some(CastMediaStatus {
                    media_session_id,
                    player_state,
                    idle_reason,
                    current_time_ms,
                    duration_ms,
                });
            }
            _ => {}
        }
        None
    }

    pub fn launch_media_receiver(&mut self) -> Result<String, String> {
        let req_id = self.next_req_id();
        self.send_json(
            NS_RECEIVER,
            RECEIVER_ID,
            json!({
                "type": "LAUNCH",
                "appId": DEFAULT_MEDIA_RECEIVER_APP_ID,
                "requestId": req_id,
            }),
        )?;
        let deadline = Instant::now() + Duration::from_secs(12);
        while Instant::now() < deadline {
            self.send_ping_if_due()?;
            if let Some(msg) = self.try_read()? {
                let _ = self.handle_system_message(&msg);
                if let Some(ref tid) = self.transport_id {
                    return Ok(tid.clone());
                }
            }
        }
        Err("Timed out launching Google Cast receiver app".to_string())
    }

    pub fn load_media(&mut self, item: &CastMediaItem, media_url: &str) -> Result<(), String> {
        let tid = match self.transport_id.clone() {
            Some(t) => t,
            None => self.launch_media_receiver()?,
        };
        let mut metadata = json!({
            "metadataType": 3,
            "title": item.title,
            "artist": item.artist,
            "albumName": item.album,
        });
        if let Some(ref art) = item.artwork_url {
            if art.starts_with("http://") || art.starts_with("https://") {
                metadata["images"] = json!([{ "url": art }]);
            }
        }
        let mut media = json!({
            "contentId": media_url,
            "contentType": item.content_type,
            "streamType": "BUFFERED",
            "metadata": metadata,
        });
        if item.duration_ms > 0 {
            media["duration"] = json!((item.duration_ms as f64) / 1000.0);
        }
        let payload = json!({
            "type": "LOAD",
            "requestId": self.next_req_id(),
            "autoplay": true,
            "currentTime": (item.start_position_ms.max(0) as f64) / 1000.0,
            "media": media,
        });
        self.send_json(NS_MEDIA, &tid, payload)
    }

    pub fn send_media_status_request(&mut self) -> Result<(), String> {
        let Some(tid) = self.transport_id.clone() else {
            return Ok(());
        };
        let req_id = self.next_req_id();
        self.send_json(
            NS_MEDIA,
            &tid,
            json!({ "type": "GET_STATUS", "requestId": req_id }),
        )
    }

    pub fn set_playing(&mut self, playing: bool) -> Result<(), String> {
        let Some(tid) = self.transport_id.clone() else {
            return Ok(());
        };
        let Some(msid) = self.media_session_id else {
            return Ok(());
        };
        let req_id = self.next_req_id();
        self.send_json(
            NS_MEDIA,
            &tid,
            json!({
                "type": if playing { "PLAY" } else { "PAUSE" },
                "mediaSessionId": msid,
                "requestId": req_id,
            }),
        )
    }

    pub fn seek_ms(&mut self, pos_ms: i64) -> Result<(), String> {
        let Some(tid) = self.transport_id.clone() else {
            return Ok(());
        };
        let Some(msid) = self.media_session_id else {
            return Ok(());
        };
        let req_id = self.next_req_id();
        self.send_json(
            NS_MEDIA,
            &tid,
            json!({
                "type": "SEEK",
                "mediaSessionId": msid,
                "currentTime": (pos_ms.max(0) as f64) / 1000.0,
                "requestId": req_id,
            }),
        )
    }

    pub fn set_volume(&mut self, volume: f32, muted: bool) -> Result<(), String> {
        let req_id = self.next_req_id();
        self.volume = volume.clamp(0.0, 1.0);
        self.muted = muted;
        self.send_json(
            NS_RECEIVER,
            RECEIVER_ID,
            json!({
                "type": "SET_VOLUME",
                "requestId": req_id,
                "volume": {
                    "level": self.volume,
                    "muted": self.muted,
                }
            }),
        )
    }

    pub fn stop_and_close(&mut self) {
        if let Some(sid) = self.session_id.clone() {
            let req_id = self.next_req_id();
            let _ = self.send_json(
                NS_RECEIVER,
                RECEIVER_ID,
                json!({ "type": "STOP", "sessionId": sid, "requestId": req_id }),
            );
        }
        let _ = self.send_json(NS_CONNECTION, RECEIVER_ID, json!({ "type": "CLOSE" }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cast_message_protobuf_round_trip() {
        let orig = CastMessage {
            protocol_version: 0,
            source_id: "sender-0".into(),
            destination_id: "receiver-0".into(),
            namespace: NS_RECEIVER.into(),
            payload_type: 0,
            payload_utf8: r#"{"type":"LAUNCH","appId":"CC1AD845","requestId":7}"#.into(),
        };
        let framed = encode_cast_message(&orig);
        let len = u32::from_be_bytes([framed[0], framed[1], framed[2], framed[3]]) as usize;
        assert_eq!(len, framed.len() - 4);
        let decoded = decode_cast_message(&framed[4..]).unwrap();
        assert_eq!(decoded, orig);
    }
}
