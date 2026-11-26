//! Find phones on the LAN with mDNS (`_phonecam._tcp.local.`).
//!
//! A phone advertises TXT `v=1`, `id=<phone_id, 32 hex>`, `name=<model>`.
//! [`browse`] reports every resolved instance with `v=1`; choosing the paired
//! one (TXT `id` == stored `phone_id`) is the caller's job.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::mpsc;
use std::thread;

use anyhow::Context;
use mdns_sd::{ServiceDaemon, ServiceEvent};

pub const SERVICE_TYPE: &str = "_phonecam._tcp.local.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhoneEndpoint {
    pub phone_id: String,
    pub name: String,
    pub addr: SocketAddr,
}

/// `(phone_id, name)` from a TXT record; `None` unless `v=1` and `id` is 32
/// hex digits. A missing `name` falls back to the id.
pub fn parse_txt(props: &HashMap<String, String>) -> Option<(String, String)> {
    if props.get("v").map(String::as_str) != Some("1") {
        return None;
    }
    let id = props.get("id")?;
    if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let id = id.to_ascii_lowercase();
    let name = match props.get("name") {
        Some(n) if !n.is_empty() => n.clone(),
        _ => id.clone(),
    };
    Some((id, name))
}

/// Build an endpoint from a resolved record, preferring an IPv4 address.
pub(crate) fn endpoint(
    props: &HashMap<String, String>,
    addrs: impl IntoIterator<Item = IpAddr>,
    port: u16,
) -> Option<PhoneEndpoint> {
    let (phone_id, name) = parse_txt(props)?;
    let addrs: Vec<IpAddr> = addrs.into_iter().collect();
    let ip = addrs
        .iter()
        .find(|a| a.is_ipv4())
        .or_else(|| addrs.first())
        .copied()?;
    Some(PhoneEndpoint {
        phone_id,
        name,
        addr: SocketAddr::new(ip, port),
    })
}

/// Browse for phones; each resolved `v=1` instance is sent on `tx` (again on
/// every re-resolve, e.g. after a DHCP address change). The background thread
/// ends when `tx`'s receiver is dropped or the returned daemon is shut down;
/// keep the daemon alive for as long as browsing should continue.
pub fn browse(tx: mpsc::Sender<PhoneEndpoint>) -> anyhow::Result<ServiceDaemon> {
    let daemon = ServiceDaemon::new().context("starting the mDNS daemon")?;
    let events = daemon
        .browse(SERVICE_TYPE)
        .context("starting the mDNS browse")?;
    thread::Builder::new()
        .name("mdns-browse".into())
        .spawn(move || {
            while let Ok(ev) = events.recv() {
                let ServiceEvent::ServiceResolved(info) = ev else {
                    continue;
                };
                let props = info.txt_properties.clone().into_property_map_str();
                let addrs = info.addresses.iter().map(|a| a.to_ip_addr());
                let Some(ep) = endpoint(&props, addrs, info.port) else {
                    log::debug!(
                        "mdns: ignoring {} (not a v=1 phonecam record)",
                        info.fullname
                    );
                    continue;
                };
                if tx.send(ep).is_err() {
                    return;
                }
            }
        })
        .context("spawning the mDNS browse thread")?;
    Ok(daemon)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

    const ID: &str = "0123456789abcdef0123456789abcdef";

    fn props(kv: &[(&str, &str)]) -> HashMap<String, String> {
        kv.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn parse_txt_requires_v1() {
        let ok = props(&[("v", "1"), ("id", ID), ("name", "Redmi Note 11")]);
        assert_eq!(
            parse_txt(&ok),
            Some((ID.to_string(), "Redmi Note 11".to_string()))
        );
        assert_eq!(parse_txt(&props(&[("id", ID), ("name", "x")])), None);
        assert_eq!(
            parse_txt(&props(&[("v", "2"), ("id", ID), ("name", "x")])),
            None
        );
        assert_eq!(parse_txt(&props(&[("v", "1"), ("name", "x")])), None);
    }

    #[test]
    fn parse_txt_requires_a_32_hex_id() {
        assert_eq!(
            parse_txt(&props(&[("v", "1"), ("id", "abc"), ("name", "x")])),
            None
        );
        let not_hex = "z123456789abcdef0123456789abcdef";
        assert_eq!(
            parse_txt(&props(&[("v", "1"), ("id", not_hex), ("name", "x")])),
            None
        );
    }

    #[test]
    fn parse_txt_missing_name_falls_back_to_id() {
        assert_eq!(
            parse_txt(&props(&[("v", "1"), ("id", ID)])),
            Some((ID.to_string(), ID.to_string()))
        );
    }

    #[test]
    fn endpoint_prefers_ipv4() {
        let p = props(&[("v", "1"), ("id", ID), ("name", "Phone")]);
        let v6 = IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 1));
        let v4 = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 83));
        let ep = endpoint(&p, [v6, v4], 5005).unwrap();
        assert_eq!(ep.addr, SocketAddr::new(v4, 5005));
        assert_eq!(ep.phone_id, ID);
        assert_eq!(ep.name, "Phone");
        // IPv6 only still works.
        assert_eq!(
            endpoint(&p, [v6], 6000).unwrap().addr,
            SocketAddr::new(v6, 6000)
        );
        assert!(endpoint(&p, [], 5005).is_none());
        assert!(endpoint(&props(&[("id", ID)]), [v4], 5005).is_none());
    }

    /// Needs a real network with multicast: registers a service and browses it.
    #[test]
    #[ignore]
    fn browse_finds_a_registered_phone() {
        use mdns_sd::{ServiceDaemon, ServiceInfo};
        use std::sync::mpsc;
        use std::time::Duration;
        let responder = ServiceDaemon::new().unwrap();
        let info = ServiceInfo::new(
            SERVICE_TYPE,
            "phonecam-test",
            "phonecam-test.local.",
            "",
            5005,
            &[("v", "1"), ("id", ID), ("name", "TestPhone")][..],
        )
        .unwrap()
        .enable_addr_auto();
        responder.register(info).unwrap();
        let (tx, rx) = mpsc::channel();
        let _d = browse(tx).unwrap();
        let ep = rx.recv_timeout(Duration::from_secs(10)).expect("resolved");
        assert_eq!(ep.phone_id, ID);
        assert_eq!(ep.name, "TestPhone");
        assert_eq!(ep.addr.port(), 5005);
        let _ = responder.shutdown();
    }
}
