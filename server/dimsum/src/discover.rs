//! Announces the server on the local network (Bonjour), so apps find it without an address.
//! Needs the host's network: inside a bridged container the announcement never leaves it.
//!
//! mdns-sd answers by multicast only. Mesh Wi-Fi (seen on TP-Link Deco) can drop
//! multicast from wired hosts to phones, while phones ask for a unicast reply
//! (the QU bit, RFC 6762 §5.4); so those questions also get a direct answer here.

use std::net::{Ipv4Addr, SocketAddr, UdpSocket};

use anyhow::Result;
use mdns_sd::{IfKind, IfPredicate, ServiceDaemon, ServiceInfo};
use socket2::{Domain, Protocol, Socket, Type};

pub const SERVICE: &str = "_dimsum._tcp.local.";
const MDNS: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;

/// Container bridges and VPN tunnels hand out addresses a phone on Wi-Fi can't reach.
fn unreachable(interface: &str) -> bool {
    ["docker", "veth", "br-", "virbr", "tailscale", "tun", "wg"].iter().any(|p| interface.starts_with(p))
}

/// Keep it alive for as long as the server should be found.
pub struct Announcement {
    _daemon: ServiceDaemon,
}

/// `url`, when set, is the address apps should use instead of `http://<ip>:<port>`.
pub fn announce(name: &str, port: u16, url: Option<&str>) -> Result<Announcement> {
    let daemon = ServiceDaemon::new()?;
    daemon.disable_interface(IfKind::IPv6)?;
    daemon.disable_interface(IfKind::Predicate(IfPredicate::new(|i| unreachable(&i.name))))?;
    let host = hostname();
    let records = Records { instance: name.to_string(), host, port, url: url.map(str::to_string) };
    let txt = records.txt();
    let info = ServiceInfo::new(SERVICE, name, &format!("{}.local.", records.host), (), port, &txt[..])?.enable_addr_auto();
    daemon.register(info)?;

    let socket = direct_socket()?;
    std::thread::spawn(move || answer_directly(socket, records));
    Ok(Announcement { _daemon: daemon })
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "dimsum".into())
}

/// The port part of a listen address like "0.0.0.0:8096".
pub fn port(listen: &str) -> Option<u16> {
    listen.rsplit_once(':')?.1.parse().ok()
}

struct Records {
    instance: String,
    host: String,
    port: u16,
    url: Option<String>,
}

impl Records {
    /// The TXT entries: the version, and the address to use when one is set.
    fn txt(&self) -> Vec<(&'static str, &str)> {
        let mut out = vec![("version", env!("CARGO_PKG_VERSION"))];
        if let Some(url) = &self.url {
            out.push(("url", url));
        }
        out
    }
}

/// Shares port 5353 with mdns-sd (and avahi, if running); every socket gets each multicast query.
fn direct_socket() -> Result<UdpSocket> {
    let s = Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP))?;
    s.set_reuse_address(true)?;
    #[cfg(unix)]
    s.set_reuse_port(true)?;
    s.bind(&SocketAddr::from((Ipv4Addr::UNSPECIFIED, MDNS_PORT)).into())?;
    for i in if_addrs::get_if_addrs()? {
        if let std::net::IpAddr::V4(ip) = i.ip()
            && !i.is_loopback()
            && !unreachable(&i.name)
        {
            s.join_multicast_v4(&MDNS, &ip)?;
        }
    }
    Ok(s.into())
}

fn answer_directly(socket: UdpSocket, records: Records) {
    let mut buf = [0u8; 9000];
    loop {
        let Ok((n, SocketAddr::V4(from))) = socket.recv_from(&mut buf) else { continue };
        let Some(ip) = local_ip(*from.ip()) else { continue };
        if ip == *from.ip() {
            continue;
        }
        if let Some(reply) = reply(&buf[..n], &records, ip)
            && let Err(e) = socket.send_to(&reply, (*from.ip(), MDNS_PORT))
        {
            tracing::debug!("direct mDNS reply to {from} failed: {e}");
        }
    }
}

/// This host's address on the way to `to`.
fn local_ip(to: Ipv4Addr) -> Option<Ipv4Addr> {
    let probe = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    probe.connect((to, 9)).ok()?;
    match probe.local_addr().ok()? {
        SocketAddr::V4(a) => Some(*a.ip()),
        SocketAddr::V6(_) => None,
    }
}

/// A unicast answer to a query that asks one about this server with the QU bit set.
fn reply(packet: &[u8], records: &Records, ip: Ipv4Addr) -> Option<Vec<u8>> {
    let u16_at = |o: usize| Some(u16::from_be_bytes([*packet.get(o)?, *packet.get(o + 1)?]));
    if u16_at(2)? & 0x8000 != 0 {
        return None; // a response, not a query
    }
    let service = ["_dimsum", "_tcp", "local"];
    let instance = [records.instance.as_str(), "_dimsum", "_tcp", "local"];
    let host = [records.host.as_str(), "local"];
    let is = |name: &[String], want: &[&str]| name.len() == want.len() && name.iter().zip(want).all(|(a, b)| a.eq_ignore_ascii_case(b));

    let mut offset = 12;
    let mut asked = false;
    for _ in 0..u16_at(4)? {
        let (name, next) = read_name(packet, offset)?;
        let class = u16_at(next + 2)?;
        offset = next + 4;
        let unicast = class & 0x8000 != 0;
        asked |= unicast && (is(&name, &service) || is(&name, &instance) || is(&name, &host));
    }
    if !asked {
        return None;
    }

    let mut txt = Vec::new();
    for (k, v) in records.txt() {
        let entry = format!("{k}={v}");
        let entry = &entry.as_bytes()[..entry.len().min(255)];
        txt.push(entry.len() as u8);
        txt.extend_from_slice(entry);
    }
    let mut srv = Vec::new();
    srv.extend_from_slice(&[0, 0, 0, 0]);
    srv.extend_from_slice(&records.port.to_be_bytes());
    srv.extend(encode(&host));
    let answers = [
        record(&service, 12, false, &encode(&instance)),
        record(&instance, 33, true, &srv),
        record(&instance, 16, true, &txt),
        record(&host, 1, true, &ip.octets()),
    ];
    let mut out = vec![0, 0, 0x84, 0, 0, 0, 0, answers.len() as u8, 0, 0, 0, 0];
    for a in answers {
        out.extend(a);
    }
    Some(out)
}

fn encode(labels: &[&str]) -> Vec<u8> {
    let mut out = Vec::new();
    for l in labels {
        let b = &l.as_bytes()[..l.len().min(63)];
        out.push(b.len() as u8);
        out.extend_from_slice(b);
    }
    out.push(0);
    out
}

/// `flush` marks a record unique to this host (the cache-flush bit).
fn record(name: &[&str], kind: u16, flush: bool, data: &[u8]) -> Vec<u8> {
    let mut out = encode(name);
    out.extend_from_slice(&kind.to_be_bytes());
    out.extend_from_slice(&(if flush { 0x8001u16 } else { 1 }).to_be_bytes());
    out.extend_from_slice(&120u32.to_be_bytes());
    out.extend_from_slice(&(data.len() as u16).to_be_bytes());
    out.extend_from_slice(data);
    out
}

/// A possibly compressed name at `offset`, and where the data after it starts.
fn read_name(packet: &[u8], mut offset: usize) -> Option<(Vec<String>, usize)> {
    let mut labels = Vec::new();
    let mut end = None;
    for _ in 0..128 {
        let len = *packet.get(offset)? as usize;
        if len == 0 {
            return Some((labels, end.unwrap_or(offset + 1)));
        }
        if len & 0xC0 == 0xC0 {
            end.get_or_insert(offset + 2);
            offset = ((len & 0x3F) << 8) | *packet.get(offset + 1)? as usize;
            continue;
        }
        labels.push(String::from_utf8_lossy(packet.get(offset + 1..offset + 1 + len)?).into_owned());
        offset += 1 + len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use simple_dns::rdata::RData;
    use simple_dns::{CLASS, Name, Packet, Question, TYPE};

    fn records() -> Records {
        Records { instance: "Dimsum Home".into(), host: "nas".into(), port: 8097, url: None }
    }

    fn txt_of(reply: &[u8]) -> Vec<String> {
        let p = Packet::parse(reply).unwrap();
        let txt = p.answers.iter().find_map(|a| match &a.rdata {
            RData::TXT(t) => Some(t.clone()),
            _ => None,
        });
        let mut out: Vec<String> = txt.expect("a TXT record").attributes().into_iter().map(|(k, v)| format!("{k}={}", v.unwrap_or_default())).collect();
        out.sort();
        out
    }

    #[test]
    fn txt_carries_the_public_url_only_when_set() {
        let ip = Ipv4Addr::new(192, 168, 68, 60);
        let q = query(&[("_dimsum._tcp.local", TYPE::PTR, true)]);
        let version = format!("version={}", env!("CARGO_PKG_VERSION"));
        assert_eq!(txt_of(&reply(&q, &records(), ip).unwrap()), vec![version.clone()]);

        let moved = Records { url: Some("https://dimsum.wisp.tthh.ca".into()), ..records() };
        assert_eq!(txt_of(&reply(&q, &moved, ip).unwrap()), vec!["url=https://dimsum.wisp.tthh.ca".to_string(), version]);
        assert_eq!(moved.txt().last(), Some(&("url", "https://dimsum.wisp.tthh.ca")), "mdns-sd announces the same");
    }

    fn query(questions: &[(&str, TYPE, bool)]) -> Vec<u8> {
        let mut p = Packet::new_query(0);
        for (name, kind, unicast) in questions {
            p.questions.push(Question::new(Name::new_unchecked(name), (*kind).into(), CLASS::IN.into(), *unicast));
        }
        p.build_bytes_vec_compressed().unwrap()
    }

    #[test]
    fn answers_a_unicast_question_with_everything_needed_to_connect() {
        let ip = Ipv4Addr::new(192, 168, 68, 60);
        // As an iPhone asks: browse and resolve together, the second name compressed.
        let q = query(&[("_dimsum._tcp.local", TYPE::PTR, true), ("Dimsum Home._dimsum._tcp.local", TYPE::SRV, true)]);
        let reply = reply(&q, &records(), ip).expect("a reply");
        let p = Packet::parse(&reply).unwrap();
        assert!(p.has_flags(simple_dns::PacketFlag::RESPONSE | simple_dns::PacketFlag::AUTHORITATIVE_ANSWER));
        let mut seen = Vec::new();
        for a in &p.answers {
            match &a.rdata {
                RData::PTR(ptr) => seen.push(format!("PTR {}", ptr.0)),
                RData::SRV(srv) => seen.push(format!("SRV {}:{}", srv.target, srv.port)),
                RData::TXT(_) => seen.push("TXT".into()),
                RData::A(a) => seen.push(format!("A {}", Ipv4Addr::from(a.address))),
                other => panic!("unexpected {other:?}"),
            }
        }
        assert_eq!(seen, ["PTR Dimsum Home._dimsum._tcp.local", "SRV nas.local:8097", "TXT", "A 192.168.68.60"]);
    }

    #[test]
    fn leaves_multicast_questions_and_others_alone() {
        let ip = Ipv4Addr::new(10, 0, 0, 2);
        assert!(reply(&query(&[("_dimsum._tcp.local", TYPE::PTR, false)]), &records(), ip).is_none(), "mdns-sd answers those");
        assert!(reply(&query(&[("_airplay._tcp.local", TYPE::PTR, true)]), &records(), ip).is_none());
        assert!(reply(&query(&[("nas.local", TYPE::A, true)]), &records(), ip).is_some(), "the host name too");
        let mut response = query(&[("_dimsum._tcp.local", TYPE::PTR, true)]);
        response[2] |= 0x80;
        assert!(reply(&response, &records(), ip).is_none());
        assert!(reply(&[0, 0, 0], &records(), ip).is_none());
    }
}
