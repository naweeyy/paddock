//! Find agents on the local network (mDNS).

use std::net::IpAddr;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};

use paddock_core::MDNS_SERVICE;

#[derive(Debug, Clone)]
pub struct Found {
    pub name: String,
    pub addrs: Vec<IpAddr>,
    pub port: u16,
    /// Start of the certificate fingerprint, as advertised (informational only).
    pub fingerprint_prefix: Option<String>,
}

impl Found {
    /// `ip:port`, preferring a LAN IPv4 address over loopback.
    pub fn addr(&self) -> Option<String> {
        let ip = self
            .addrs
            .iter()
            .find(|a| a.is_ipv4() && !a.is_loopback())
            .or_else(|| self.addrs.iter().find(|a| !a.is_loopback()))
            .or_else(|| self.addrs.first())?;
        Some(match ip {
            IpAddr::V4(v4) => format!("{v4}:{}", self.port),
            IpAddr::V6(v6) => format!("[{v6}]:{}", self.port),
        })
    }
}

/// Browse for agents during `timeout` (blocking).
pub fn discover(timeout: Duration) -> anyhow::Result<Vec<Found>> {
    let daemon = ServiceDaemon::new()?;
    let rx = daemon.browse(MDNS_SERVICE)?;
    let deadline = Instant::now() + timeout;
    let mut found: Vec<Found> = Vec::new();
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let Ok(event) = rx.recv_timeout(left) else {
            break;
        };
        if let ServiceEvent::ServiceResolved(svc) = event {
            let name = svc
                .get_fullname()
                .strip_suffix(&format!(".{MDNS_SERVICE}"))
                .unwrap_or(svc.get_fullname())
                .replace("\\.", ".")
                .replace("\\ ", " ");
            let mut addrs: Vec<IpAddr> =
                svc.get_addresses_v4().into_iter().map(IpAddr::V4).collect();
            addrs.sort();
            let entry = Found {
                name,
                addrs,
                port: svc.get_port(),
                fingerprint_prefix: svc.get_property_val_str("fp").map(str::to_string),
            };
            match found.iter_mut().find(|f| f.name == entry.name) {
                Some(f) => *f = entry,
                None => found.push(entry),
            }
        }
    }
    let _ = daemon.shutdown();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(found)
}
