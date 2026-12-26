//! Announces the server on the local network (Bonjour), so apps find it without an address.
//! Needs the host's network: inside a bridged container the announcement never leaves it.

use anyhow::Result;
use mdns_sd::{IfKind, IfPredicate, ServiceDaemon, ServiceInfo};

pub const SERVICE: &str = "_dimsum._tcp.local.";

/// Keep the returned daemon alive for as long as the server should be found.
pub fn announce(name: &str, port: u16) -> Result<ServiceDaemon> {
    let daemon = ServiceDaemon::new()?;
    // Container bridges and VPN tunnels hand out addresses a phone on Wi-Fi can't reach.
    daemon.disable_interface(IfKind::IPv6)?;
    daemon.disable_interface(IfKind::Predicate(IfPredicate::new(|i| {
        ["docker", "veth", "br-", "virbr", "tailscale", "tun", "wg"].iter().any(|p| i.name.starts_with(p))
    })))?;
    let host = format!("{}.local.", hostname());
    let info = ServiceInfo::new(SERVICE, name, &host, (), port, &[("version", env!("CARGO_PKG_VERSION"))][..])?.enable_addr_auto();
    daemon.register(info)?;
    Ok(daemon)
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
