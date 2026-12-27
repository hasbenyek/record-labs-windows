//! Pure-Rust SSDP discovery and UPnP AVTransport / RenderingControl SOAP client for DLNA renderers.

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};

use super::mdns::lan_ipv4_interfaces;
use super::{CastDevice, CastMediaItem, CastProtocol};

const SSDP_ADDR: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 250);
const SSDP_PORT: u16 = 1900;

const SEARCH_TARGETS: &[&str] = &[
    "urn:schemas-upnp-org:service:AVTransport:1",
    "urn:schemas-upnp-org:device:MediaRenderer:1",
];

fn make_agent(timeout: Duration) -> ureq::Agent {
    let config = ureq::config::Config::builder()
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        .build();
    ureq::Agent::new_with_config(config)
}

fn build_msearch(st: &str) -> String {
    format!(
        "M-SEARCH * HTTP/1.1\r\n\
         HOST: 239.255.255.250:1900\r\n\
         MAN: \"ssdp:discover\"\r\n\
         MX: 1\r\n\
         ST: {st}\r\n\
         \r\n"
    )
}

fn parse_ssdp_location(packet: &str) -> Option<String> {
    for line in packet.lines() {
        if let Some((k, v)) = line.split_once(':') {
            if k.trim().eq_ignore_ascii_case("location") {
                let loc = v.trim();
                if loc.starts_with("http://") || loc.starts_with("https://") {
                    return Some(loc.to_string());
                }
            }
        }
    }
    None
}

fn xml_unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

pub fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}

fn extract_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let lower = xml.to_ascii_lowercase();
    let open_l = open.to_ascii_lowercase();
    let close_l = close.to_ascii_lowercase();
    if let Some(start) = lower.find(&open_l) {
        let content_start = start + open_l.len();
        if let Some(rel_end) = lower[content_start..].find(&close_l) {
            let raw = &xml[content_start..content_start + rel_end];
            return Some(xml_unescape(raw.trim()));
        }
    }
    // Handle tags with attributes (e.g. `<tag attr="x">value</tag>`).
    let open_attr = format!("<{tag} ");
    let open_attr_l = open_attr.to_ascii_lowercase();
    if let Some(start) = lower.find(&open_attr_l) {
        if let Some(gt_rel) = lower[start..].find('>') {
            let content_start = start + gt_rel + 1;
            if let Some(rel_end) = lower[content_start..].find(&close_l) {
                let raw = &xml[content_start..content_start + rel_end];
                return Some(xml_unescape(raw.trim()));
            }
        }
    }
    None
}

fn extract_service_control_url(xml: &str, service_needle: &str) -> Option<String> {
    let lower = xml.to_ascii_lowercase();
    let needle = service_needle.to_ascii_lowercase();
    let mut cursor = 0;
    while let Some(rel_start) = lower[cursor..].find("<service>") {
        let s_start = cursor + rel_start;
        let Some(rel_end) = lower[s_start..].find("</service>") else {
            break;
        };
        let block = &xml[s_start..s_start + rel_end + "</service>".len()];
        if block.to_ascii_lowercase().contains(&needle) {
            if let Some(ctrl) = extract_tag(block, "controlURL") {
                if !ctrl.is_empty() {
                    return Some(ctrl);
                }
            }
        }
        cursor = s_start + rel_end + "</service>".len();
    }
    None
}

pub fn resolve_url(base: &str, rel: &str) -> String {
    let rel = rel.trim();
    if rel.starts_with("http://") || rel.starts_with("https://") {
        return rel.to_string();
    }
    let Some(scheme_end) = base.find("://") else {
        return rel.to_string();
    };
    let after_scheme = &base[scheme_end + 3..];
    let origin_end = after_scheme.find('/').unwrap_or(after_scheme.len());
    let origin = &base[..scheme_end + 3 + origin_end];
    if rel.starts_with('/') {
        return format!("{origin}{rel}");
    }
    let base_dir = if let Some(slash) = base.rfind('/') {
        if slash > scheme_end + 2 {
            &base[..=slash]
        } else {
            return format!("{origin}/{rel}");
        }
    } else {
        return format!("{origin}/{rel}");
    };
    format!("{base_dir}{rel}")
}

fn parse_host_port(url: &str) -> Option<(Ipv4Addr, u16)> {
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))?;
    let authority = rest.split('/').next()?;
    let (host, port_str) = match authority.split_once(':') {
        Some((h, p)) => (h, p),
        None => (
            authority,
            if url.starts_with("https://") {
                "443"
            } else {
                "80"
            },
        ),
    };
    let ip: Ipv4Addr = host.parse().ok()?;
    let port: u16 = port_str.parse().ok()?;
    Some((ip, port))
}

/// Parses a UPnP device description XML document into a `CastDevice`.
pub fn parse_device_xml(location_url: &str, xml: &str) -> Option<CastDevice> {
    let raw_av = extract_service_control_url(xml, "AVTransport")?;
    let control_url = resolve_url(location_url, &raw_av);
    let rendering_control_url =
        extract_service_control_url(xml, "RenderingControl").map(|u| resolve_url(location_url, &u));
    let (ip, port) = parse_host_port(location_url)?;
    let name = extract_tag(xml, "friendlyName").unwrap_or_else(|| format!("DLNA ({ip})"));
    let model = extract_tag(xml, "modelName").unwrap_or_else(|| "DLNA Renderer".to_string());
    let udn = extract_tag(xml, "UDN")
        .unwrap_or_else(|| format!("dlna-{ip}-{port}"))
        .trim_start_matches("uuid:")
        .to_string();

    Some(CastDevice {
        id: format!("dlna:{udn}"),
        name,
        model,
        ip,
        port,
        protocol: CastProtocol::Dlna,
        supports_video: true,
        location_url: Some(location_url.to_string()),
        control_url: Some(control_url),
        rendering_control_url,
    })
}

/// Discovers DLNA / UPnP MediaRenderer devices on the local LAN via SSDP.
pub fn discover_dlna(timeout: Duration) -> Vec<CastDevice> {
    let Ok(sock) = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)) else {
        return Vec::new();
    };
    let _ = sock.set_reuse_address(true);
    let _ = sock.set_multicast_ttl_v4(2);
    if sock
        .bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0).into())
        .is_err()
    {
        return Vec::new();
    }
    let udp: UdpSocket = sock.into();
    let _ = udp.set_read_timeout(Some(Duration::from_millis(160)));
    let dest = SocketAddr::V4(SocketAddrV4::new(SSDP_ADDR, SSDP_PORT));

    let ifaces = lan_ipv4_interfaces();
    for st in SEARCH_TARGETS {
        let msg = build_msearch(st);
        if ifaces.is_empty() {
            let _ = udp.send_to(msg.as_bytes(), dest);
        } else {
            for ip in &ifaces {
                let _ = socket2::SockRef::from(&udp).set_multicast_if_v4(ip);
                let _ = udp.send_to(msg.as_bytes(), dest);
            }
        }
    }

    let deadline = Instant::now() + timeout;
    let mut locations: HashSet<String> = HashSet::new();
    let mut buf = [0u8; 4096];

    while Instant::now() < deadline {
        match udp.recv_from(&mut buf) {
            Ok((n, src)) => {
                if !matches!(src.ip(), IpAddr::V4(_)) {
                    continue;
                }
                if let Ok(txt) = std::str::from_utf8(&buf[..n]) {
                    if let Some(loc) = parse_ssdp_location(txt) {
                        locations.insert(loc);
                    }
                }
            }
            Err(_) => continue,
        }
    }

    let agent = make_agent(Duration::from_secs(2));
    let mut by_id: HashMap<String, CastDevice> = HashMap::new();
    for loc in locations {
        let Ok(resp) = agent.get(&loc).call() else {
            continue;
        };
        if resp.status().as_u16() >= 400 {
            continue;
        }
        let Ok(xml) = resp.into_body().read_to_string() else {
            continue;
        };
        if let Some(dev) = parse_device_xml(&loc, &xml) {
            by_id.insert(dev.id.clone(), dev);
        }
    }

    let mut out: Vec<CastDevice> = by_id.into_values().collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

pub fn format_hhmmss(ms: i64) -> String {
    let total_secs = (ms.max(0)) / 1000;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub fn parse_hhmmss_ms(s: &str) -> Option<i64> {
    let trimmed = s.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("NOT_IMPLEMENTED") {
        return None;
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() != 3 {
        return None;
    }
    let h: i64 = parts[0].parse().ok()?;
    let m: i64 = parts[1].parse().ok()?;
    let s_part = parts[2].split('.').next().unwrap_or(parts[2]);
    let sec: i64 = s_part.parse().ok()?;
    Some((h * 3600 + m * 60 + sec) * 1000)
}

pub fn build_didl_lite(item: &CastMediaItem, media_url: &str) -> String {
    let title = xml_escape(&item.title);
    let artist = xml_escape(&item.artist);
    let album = xml_escape(&item.album);
    let mime = xml_escape(&item.content_type);
    let url = xml_escape(media_url);
    let dur_attr = if item.duration_ms > 0 {
        format!(" duration=\"{}\"", format_hhmmss(item.duration_ms))
    } else {
        String::new()
    };
    let art_tag = item
        .artwork_url
        .as_deref()
        .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
        .map(|u| format!("<upnp:albumArtURI>{}</upnp:albumArtURI>", xml_escape(u)))
        .unwrap_or_default();

    format!(
        "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
         xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\">\
         <item id=\"0\" parentID=\"-1\" restricted=\"1\">\
         <dc:title>{title}</dc:title>\
         <upnp:artist>{artist}</upnp:artist>\
         <upnp:album>{album}</upnp:album>\
         {art_tag}\
         <upnp:class>object.item.audioItem.musicTrack</upnp:class>\
         <res protocolInfo=\"http-get:*:{mime}:*\"{dur_attr}>{url}</res>\
         </item></DIDL-Lite>"
    )
}

fn soap_call(
    agent: &ureq::Agent,
    control_url: &str,
    service: &str,
    action: &str,
    body_xml: &str,
) -> Result<String, String> {
    let envelope = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
         <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
         s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
         <s:Body><u:{action} xmlns:u=\"{service}\">{body_xml}</u:{action}></s:Body>\
         </s:Envelope>"
    );
    let soap_action = format!("\"{service}#{action}\"");
    let resp = agent
        .post(control_url)
        .header("Content-Type", "text/xml; charset=\"utf-8\"")
        .header("SOAPAction", &soap_action)
        .send(envelope)
        .map_err(|e| format!("DLNA {action} failed: {e}"))?;
    let status = resp.status().as_u16();
    let text = resp
        .into_body()
        .read_to_string()
        .map_err(|e| format!("DLNA {action} read failed: {e}"))?;
    if status >= 400 {
        return Err(format!("DLNA {action} HTTP {status}"));
    }
    Ok(text)
}

const AV_TRANSPORT: &str = "urn:schemas-upnp-org:service:AVTransport:1";
const RENDERING_CONTROL: &str = "urn:schemas-upnp-org:service:RenderingControl:1";

pub struct DlnaClient {
    agent: ureq::Agent,
    av_url: String,
    rc_url: Option<String>,
}

impl DlnaClient {
    pub fn new(device: &CastDevice) -> Result<Self, String> {
        let av_url = device
            .control_url
            .clone()
            .ok_or_else(|| "DLNA device missing AVTransport controlURL".to_string())?;
        Ok(Self {
            agent: make_agent(Duration::from_secs(4)),
            av_url,
            rc_url: device.rendering_control_url.clone(),
        })
    }

    pub fn set_av_transport_uri(
        &self,
        item: &CastMediaItem,
        media_url: &str,
    ) -> Result<(), String> {
        let didl = build_didl_lite(item, media_url);
        let body = format!(
            "<InstanceID>0</InstanceID>\
             <CurrentURI>{}</CurrentURI>\
             <CurrentURIMetaData>{}</CurrentURIMetaData>",
            xml_escape(media_url),
            xml_escape(&didl)
        );
        soap_call(
            &self.agent,
            &self.av_url,
            AV_TRANSPORT,
            "SetAVTransportURI",
            &body,
        )?;
        Ok(())
    }

    pub fn play(&self) -> Result<(), String> {
        soap_call(
            &self.agent,
            &self.av_url,
            AV_TRANSPORT,
            "Play",
            "<InstanceID>0</InstanceID><Speed>1</Speed>",
        )?;
        Ok(())
    }

    pub fn pause(&self) -> Result<(), String> {
        soap_call(
            &self.agent,
            &self.av_url,
            AV_TRANSPORT,
            "Pause",
            "<InstanceID>0</InstanceID>",
        )?;
        Ok(())
    }

    pub fn stop(&self) -> Result<(), String> {
        soap_call(
            &self.agent,
            &self.av_url,
            AV_TRANSPORT,
            "Stop",
            "<InstanceID>0</InstanceID>",
        )?;
        Ok(())
    }

    pub fn seek_ms(&self, pos_ms: i64) -> Result<(), String> {
        let body = format!(
            "<InstanceID>0</InstanceID><Unit>REL_TIME</Unit><Target>{}</Target>",
            format_hhmmss(pos_ms)
        );
        soap_call(&self.agent, &self.av_url, AV_TRANSPORT, "Seek", &body)?;
        Ok(())
    }

    pub fn get_position_info(&self) -> Result<(i64, i64), String> {
        let xml = soap_call(
            &self.agent,
            &self.av_url,
            AV_TRANSPORT,
            "GetPositionInfo",
            "<InstanceID>0</InstanceID>",
        )?;
        let pos = extract_tag(&xml, "RelTime")
            .and_then(|s| parse_hhmmss_ms(&s))
            .unwrap_or(0);
        let dur = extract_tag(&xml, "TrackDuration")
            .and_then(|s| parse_hhmmss_ms(&s))
            .unwrap_or(0);
        Ok((pos, dur))
    }

    pub fn get_transport_state(&self) -> Result<String, String> {
        let xml = soap_call(
            &self.agent,
            &self.av_url,
            AV_TRANSPORT,
            "GetTransportInfo",
            "<InstanceID>0</InstanceID>",
        )?;
        Ok(extract_tag(&xml, "CurrentTransportState").unwrap_or_default())
    }

    pub fn set_volume(&self, volume: f32) -> Result<(), String> {
        let Some(ref rc_url) = self.rc_url else {
            return Ok(());
        };
        let level = (volume.clamp(0.0, 1.0) * 100.0).round() as u32;
        let body = format!(
            "<InstanceID>0</InstanceID><Channel>Master</Channel><DesiredVolume>{level}</DesiredVolume>"
        );
        soap_call(&self.agent, rc_url, RENDERING_CONTROL, "SetVolume", &body)?;
        Ok(())
    }

    pub fn set_mute(&self, muted: bool) -> Result<(), String> {
        let Some(ref rc_url) = self.rc_url else {
            return Ok(());
        };
        let val = if muted { 1 } else { 0 };
        let body = format!(
            "<InstanceID>0</InstanceID><Channel>Master</Channel><DesiredMute>{val}</DesiredMute>"
        );
        soap_call(&self.agent, rc_url, RENDERING_CONTROL, "SetMute", &body)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cast::CastMediaSource;

    #[test]
    fn parse_device_xml_resolves_relative_control_urls() {
        let xml = r#"<?xml version="1.0"?>
        <root xmlns="urn:schemas-upnp-org:device-1-0">
          <device>
            <friendlyName>Bedroom Smart TV</friendlyName>
            <modelName>LG WebOS</modelName>
            <UDN>uuid:1234-5678</UDN>
            <serviceList>
              <service>
                <serviceType>urn:schemas-upnp-org:service:AVTransport:1</serviceType>
                <controlURL>/upnp/control/AVTransport1</controlURL>
              </service>
              <service>
                <serviceType>urn:schemas-upnp-org:service:RenderingControl:1</serviceType>
                <controlURL>control/RenderingControl1</controlURL>
              </service>
            </serviceList>
          </device>
        </root>"#;

        let dev = parse_device_xml("http://192.168.1.55:1990/desc/device.xml", xml).unwrap();
        assert_eq!(dev.id, "dlna:1234-5678");
        assert_eq!(dev.name, "Bedroom Smart TV");
        assert_eq!(dev.model, "LG WebOS");
        assert_eq!(dev.ip, Ipv4Addr::new(192, 168, 1, 55));
        assert_eq!(dev.port, 1990);
        assert_eq!(dev.protocol, CastProtocol::Dlna);
        assert_eq!(
            dev.control_url.as_deref(),
            Some("http://192.168.1.55:1990/upnp/control/AVTransport1")
        );
        assert_eq!(
            dev.rendering_control_url.as_deref(),
            Some("http://192.168.1.55:1990/desc/control/RenderingControl1")
        );
    }

    #[test]
    fn didl_lite_escapes_xml_and_formats_duration() {
        let item = CastMediaItem {
            track_id: "t1".into(),
            title: "Tom & Jerry <Remix>".into(),
            artist: "A \"B\"".into(),
            album: "Greatest's".into(),
            artwork_url: Some("https://img.example.com/a.jpg?w=500&h=500".into()),
            duration_ms: 3_723_000,
            content_type: "audio/mp4".into(),
            source: CastMediaSource::Url {
                url: "https://example.com/s".into(),
                headers: HashMap::new(),
            },
            start_position_ms: 0,
        };
        let didl = build_didl_lite(&item, "http://192.168.1.10:45924/media/abc.m4a");
        assert!(didl.contains("Tom &amp; Jerry &lt;Remix&gt;"));
        assert!(didl.contains("A &quot;B&quot;"));
        assert!(didl.contains("Greatest&apos;s"));
        assert!(didl.contains("duration=\"01:02:03\""));
        assert!(didl.contains("https://img.example.com/a.jpg?w=500&amp;h=500"));
        assert_eq!(parse_hhmmss_ms("01:02:03"), Some(3_723_000));
        assert_eq!(parse_hhmmss_ms("00:03:45.500"), Some(225_000));
        assert_eq!(parse_hhmmss_ms("NOT_IMPLEMENTED"), None);
    }
}
