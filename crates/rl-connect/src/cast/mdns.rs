//! Pure-Rust RFC 6762 mDNS querier & response parser for Google Cast (`_googlecast._tcp.local.`).

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

use if_addrs::IfAddr;
use socket2::{Domain, Protocol, Socket, Type};

use super::{CastDevice, CastProtocol};

const MDNS_ADDR: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;
const GOOGLE_CAST_SERVICE: &str = "_googlecast._tcp.local";

const NON_LAN_PREFIXES: &[&str] = &[
    "rmnet", "ccmni", "clat", "v4-", "pdp", "ppp", "tun", "dummy", "ipsec", "radio", "seth",
    "vboxnet", "vmnet", "docker", "br-", "virbr", "zt",
];

fn is_lan_ipv4(name: &str, ip: Ipv4Addr) -> bool {
    let lower = name.to_ascii_lowercase();
    if NON_LAN_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return false;
    }
    ip.is_private() || ip.is_link_local()
}

pub(crate) fn lan_ipv4_interfaces() -> Vec<Ipv4Addr> {
    let Ok(ifaces) = if_addrs::get_if_addrs() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for iface in ifaces {
        if iface.is_loopback() {
            continue;
        }
        if let IfAddr::V4(v4) = iface.addr {
            if is_lan_ipv4(&iface.name, v4.ip) && !out.contains(&v4.ip) {
                out.push(v4.ip);
            }
        }
    }
    out
}

/// Builds a DNS/mDNS PTR query packet for `_googlecast._tcp.local.` with the QU bit set.
pub fn build_ptr_query(service: &str) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(64);
    // Header: ID=0, Flags=0, QDCOUNT=1, ANCOUNT=0, NSCOUNT=0, ARCOUNT=0
    pkt.extend_from_slice(&[
        0x00, 0x00, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    ]);
    for label in service.trim_end_matches('.').split('.') {
        let bytes = label.as_bytes();
        pkt.push(bytes.len() as u8);
        pkt.extend_from_slice(bytes);
    }
    pkt.push(0x00);
    // QTYPE = PTR (12)
    pkt.extend_from_slice(&12u16.to_be_bytes());
    // QCLASS = IN (1) | QU (0x8000) to request unicast response
    pkt.extend_from_slice(&0x8001u16.to_be_bytes());
    pkt
}

/// Reads a DNS name supporting RFC 1035 `0xC0` pointer compression.
fn read_dns_name(buf: &[u8], start: usize) -> Option<(String, usize)> {
    let mut labels = Vec::new();
    let mut idx = start;
    let mut end_offset = None;
    let mut jumps = 0;

    loop {
        if idx >= buf.len() || jumps > 32 {
            return None;
        }
        let len = buf[idx];
        if len == 0 {
            if end_offset.is_none() {
                end_offset = Some(idx + 1);
            }
            break;
        }
        if (len & 0xC0) == 0xC0 {
            if idx + 1 >= buf.len() {
                return None;
            }
            let ptr = (((len & 0x3F) as usize) << 8) | (buf[idx + 1] as usize);
            if end_offset.is_none() {
                end_offset = Some(idx + 2);
            }
            idx = ptr;
            jumps += 1;
            continue;
        }
        if (len & 0xC0) != 0 {
            return None;
        }
        let label_len = len as usize;
        let label_start = idx + 1;
        let label_end = label_start.checked_add(label_len)?;
        if label_end > buf.len() {
            return None;
        }
        labels.push(String::from_utf8_lossy(&buf[label_start..label_end]).into_owned());
        idx = label_end;
    }

    Some((labels.join("."), end_offset.unwrap_or(idx)))
}

fn read_u16_be(buf: &[u8], off: usize) -> Option<u16> {
    let slice = buf.get(off..off + 2)?;
    Some(u16::from_be_bytes([slice[0], slice[1]]))
}

fn read_u32_be(buf: &[u8], off: usize) -> Option<u32> {
    let slice = buf.get(off..off + 4)?;
    Some(u32::from_be_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn parse_txt_map(rdata: &[u8]) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let mut i = 0;
    while i < rdata.len() {
        let len = rdata[i] as usize;
        i += 1;
        if i + len > rdata.len() {
            break;
        }
        let entry = String::from_utf8_lossy(&rdata[i..i + len]);
        i += len;
        if let Some((k, v)) = entry.split_once('=') {
            map.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    map
}

#[derive(Default)]
pub(crate) struct MdnsAccumulator {
    ptrs: Vec<String>,
    srvs: HashMap<String, (String, u16)>,
    txts: HashMap<String, HashMap<String, String>>,
    addrs: HashMap<String, Ipv4Addr>,
}

impl MdnsAccumulator {
    pub fn ingest(&mut self, pkt: &[u8]) {
        if pkt.len() < 12 {
            return;
        }
        let qdcount = read_u16_be(pkt, 4).unwrap_or(0) as usize;
        let ancount = read_u16_be(pkt, 6).unwrap_or(0) as usize;
        let nscount = read_u16_be(pkt, 8).unwrap_or(0) as usize;
        let arcount = read_u16_be(pkt, 10).unwrap_or(0) as usize;

        let mut offset = 12;
        for _ in 0..qdcount {
            let Some((_, next)) = read_dns_name(pkt, offset) else {
                return;
            };
            offset = next.saturating_add(4);
            if offset > pkt.len() {
                return;
            }
        }

        let total_rr = ancount.saturating_add(nscount).saturating_add(arcount);
        for _ in 0..total_rr {
            let Some((rr_name, after_name)) = read_dns_name(pkt, offset) else {
                return;
            };
            let Some(rtype) = read_u16_be(pkt, after_name) else {
                return;
            };
            let Some(rdlen) = read_u16_be(pkt, after_name + 8) else {
                return;
            };
            let rdata_start = after_name + 10;
            let rdata_end = rdata_start.saturating_add(rdlen as usize);
            if rdata_end > pkt.len() {
                return;
            }
            let rdata = &pkt[rdata_start..rdata_end];
            let lower_name = rr_name.to_ascii_lowercase();

            match rtype {
                // PTR
                12 => {
                    if lower_name == GOOGLE_CAST_SERVICE {
                        if let Some((instance, _)) = read_dns_name(pkt, rdata_start) {
                            let inst_lower = instance.to_ascii_lowercase();
                            if !self
                                .ptrs
                                .iter()
                                .any(|p| p.eq_ignore_ascii_case(&inst_lower))
                            {
                                self.ptrs.push(instance);
                            }
                        }
                    }
                }
                // SRV
                33 => {
                    if rdata.len() >= 6 {
                        let port = u16::from_be_bytes([rdata[4], rdata[5]]);
                        if let Some((target, _)) = read_dns_name(pkt, rdata_start + 6) {
                            self.srvs
                                .insert(lower_name, (target.to_ascii_lowercase(), port));
                        }
                    }
                }
                // TXT
                16 => {
                    let parsed = parse_txt_map(rdata);
                    self.txts.entry(lower_name).or_default().extend(parsed);
                }
                // A
                1 => {
                    if rdata.len() == 4 {
                        let ip = Ipv4Addr::new(rdata[0], rdata[1], rdata[2], rdata[3]);
                        if !ip.is_unspecified() && !ip.is_loopback() {
                            self.addrs.insert(lower_name, ip);
                        }
                    }
                }
                _ => {}
            }
            let _ = read_u32_be(pkt, after_name + 4);
            offset = rdata_end;
        }
    }

    pub fn into_devices(self) -> Vec<CastDevice> {
        let mut by_id: HashMap<String, CastDevice> = HashMap::new();
        for inst in self.ptrs {
            let inst_lower = inst.to_ascii_lowercase();
            let Some((host, raw_port)) = self.srvs.get(&inst_lower) else {
                continue;
            };
            let Some(&ip) = self.addrs.get(host) else {
                continue;
            };
            let txt = self.txts.get(&inst_lower);
            let id = txt
                .and_then(|t| t.get("id"))
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| format!("cast-{}-{}", ip, raw_port));
            let friendly = txt
                .and_then(|t| t.get("fn"))
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| {
                    inst.split('.')
                        .next()
                        .unwrap_or("Cast Device")
                        .replace('-', " ")
                });
            let model = txt
                .and_then(|t| t.get("md"))
                .filter(|s| !s.is_empty())
                .cloned()
                .unwrap_or_else(|| "Chromecast".to_string());
            let ca = txt
                .and_then(|t| t.get("ca"))
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            let supports_video = (ca & 0x01) != 0;
            let port = if *raw_port == 0 { 8009 } else { *raw_port };

            by_id.insert(
                id.clone(),
                CastDevice {
                    id,
                    name: friendly,
                    model,
                    ip,
                    port,
                    protocol: CastProtocol::GoogleCast,
                    supports_video,
                    location_url: None,
                    control_url: None,
                    rendering_control_url: None,
                },
            );
        }
        let mut out: Vec<CastDevice> = by_id.into_values().collect();
        out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
        out
    }
}

/// Parses a single mDNS response packet into Google Cast devices (used by unit tests).
pub fn parse_mdns_response(pkt: &[u8]) -> Vec<CastDevice> {
    let mut acc = MdnsAccumulator::default();
    acc.ingest(pkt);
    acc.into_devices()
}

fn bind_mdns_socket() -> Option<UdpSocket> {
    let sock = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)).ok()?;
    let _ = sock.set_reuse_address(true);
    let _ = sock.set_multicast_loop_v4(false);
    let _ = sock.set_multicast_ttl_v4(2);
    // Ephemeral port works cleanly with QU unicast responses and avoids port 5353 conflicts.
    sock.bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0).into())
        .ok()?;
    let udp: UdpSocket = sock.into();
    let _ = udp.set_read_timeout(Some(Duration::from_millis(180)));
    Some(udp)
}

/// Discovers Google Cast receivers on the local LAN via mDNS (`_googlecast._tcp.local.`).
pub fn discover_google_cast(timeout: Duration) -> Vec<CastDevice> {
    let Some(udp) = bind_mdns_socket() else {
        return Vec::new();
    };
    let query = build_ptr_query(GOOGLE_CAST_SERVICE);
    let dest = SocketAddr::V4(SocketAddrV4::new(MDNS_ADDR, MDNS_PORT));

    let ifaces = lan_ipv4_interfaces();
    if ifaces.is_empty() {
        let _ = udp.send_to(&query, dest);
    } else {
        for ip in ifaces {
            let _ = udp.join_multicast_v4(&MDNS_ADDR, &ip);
            let _ = socket2::SockRef::from(&udp).set_multicast_if_v4(&ip);
            let _ = udp.send_to(&query, dest);
        }
    }

    let deadline = Instant::now() + timeout;
    let mut second_burst_sent = false;
    let mut acc = MdnsAccumulator::default();
    let mut buf = [0u8; 4096];

    while Instant::now() < deadline {
        if !second_burst_sent && deadline.saturating_duration_since(Instant::now()) < timeout / 2 {
            second_burst_sent = true;
            let _ = udp.send_to(&query, dest);
        }
        match udp.recv_from(&mut buf) {
            Ok((n, src)) => {
                if matches!(src.ip(), IpAddr::V4(_)) && n >= 12 {
                    acc.ingest(&buf[..n]);
                }
            }
            Err(_) => continue,
        }
    }

    acc.into_devices()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn push_labels(buf: &mut Vec<u8>, name: &str) {
        for l in name.split('.') {
            buf.push(l.len() as u8);
            buf.extend_from_slice(l.as_bytes());
        }
        buf.push(0);
    }

    #[test]
    fn parse_mdns_response_handles_compression_and_cast_records() {
        let mut pkt = Vec::new();
        // Header: ANCOUNT = 3, ARCOUNT = 1
        pkt.extend_from_slice(&[
            0x00, 0x00, 0x84, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x00, 0x01,
        ]);

        // Answer 1: PTR _googlecast._tcp.local -> LivingRoom._googlecast._tcp.local
        let service_off = pkt.len();
        push_labels(&mut pkt, "_googlecast._tcp.local");
        pkt.extend_from_slice(&12u16.to_be_bytes()); // PTR
        pkt.extend_from_slice(&1u16.to_be_bytes()); // IN
        pkt.extend_from_slice(&120u32.to_be_bytes()); // TTL
        let ptr_rdata_len_pos = pkt.len();
        pkt.extend_from_slice(&0u16.to_be_bytes());
        let inst_off = pkt.len();
        pkt.push(10);
        pkt.extend_from_slice(b"LivingRoom");
        // Compress pointer to _googlecast._tcp.local
        pkt.push(0xC0 | ((service_off >> 8) as u8));
        pkt.push((service_off & 0xFF) as u8);
        let ptr_len = (pkt.len() - inst_off) as u16;
        pkt[ptr_rdata_len_pos..ptr_rdata_len_pos + 2].copy_from_slice(&ptr_len.to_be_bytes());

        // Answer 2: SRV (instance pointer) -> chromecast-1.local:8009
        pkt.push(0xC0 | ((inst_off >> 8) as u8));
        pkt.push((inst_off & 0xFF) as u8);
        pkt.extend_from_slice(&33u16.to_be_bytes()); // SRV
        pkt.extend_from_slice(&1u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        let srv_len_pos = pkt.len();
        pkt.extend_from_slice(&0u16.to_be_bytes());
        let srv_start = pkt.len();
        pkt.extend_from_slice(&0u16.to_be_bytes()); // prio
        pkt.extend_from_slice(&0u16.to_be_bytes()); // weight
        pkt.extend_from_slice(&8009u16.to_be_bytes()); // port
        let host_off = pkt.len();
        push_labels(&mut pkt, "chromecast-1.local");
        let srv_len = (pkt.len() - srv_start) as u16;
        pkt[srv_len_pos..srv_len_pos + 2].copy_from_slice(&srv_len.to_be_bytes());

        // Answer 3: TXT (instance pointer)
        pkt.push(0xC0 | ((inst_off >> 8) as u8));
        pkt.push((inst_off & 0xFF) as u8);
        pkt.extend_from_slice(&16u16.to_be_bytes()); // TXT
        pkt.extend_from_slice(&1u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        let txts = [
            "id=abc123def",
            "fn=Living Room TV",
            "md=Google TV Streamer",
            "ca=5",
        ];
        let mut txt_data = Vec::new();
        for t in txts {
            txt_data.push(t.len() as u8);
            txt_data.extend_from_slice(t.as_bytes());
        }
        pkt.extend_from_slice(&(txt_data.len() as u16).to_be_bytes());
        pkt.extend_from_slice(&txt_data);

        // Additional 1: A (host pointer) -> 192.168.1.42
        pkt.push(0xC0 | ((host_off >> 8) as u8));
        pkt.push((host_off & 0xFF) as u8);
        pkt.extend_from_slice(&1u16.to_be_bytes()); // A
        pkt.extend_from_slice(&1u16.to_be_bytes());
        pkt.extend_from_slice(&120u32.to_be_bytes());
        pkt.extend_from_slice(&4u16.to_be_bytes());
        pkt.extend_from_slice(&[192, 168, 1, 42]);

        let devices = parse_mdns_response(&pkt);
        assert_eq!(devices.len(), 1);
        let d = &devices[0];
        assert_eq!(d.id, "abc123def");
        assert_eq!(d.name, "Living Room TV");
        assert_eq!(d.model, "Google TV Streamer");
        assert_eq!(d.ip, Ipv4Addr::new(192, 168, 1, 42));
        assert_eq!(d.port, 8009);
        assert_eq!(d.protocol, CastProtocol::GoogleCast);
        assert!(d.supports_video);
    }
}
