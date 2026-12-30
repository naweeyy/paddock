//! Advertise the agent on the local network so clients find it without an IP.

use mdns_sd::{ServiceDaemon, ServiceInfo};

use paddock_core::MDNS_SERVICE;

/// Keeps the advertisement alive while held.
pub struct Advertisement {
    daemon: ServiceDaemon,
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.daemon.shutdown();
    }
}

/// Host name the agent publishes A records for.
///
/// It must not be the machine's own name: the OS responder (mDNSResponder on macOS,
/// the Windows mDNS stack) already owns `<hostname>.local`, and a second claim makes
/// the OS treat it as a conflict and rename the computer (`name-2.local`).
pub fn mdns_host_name(agent_name: &str) -> String {
    let mut label: String = agent_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while label.contains("--") {
        label = label.replace("--", "-");
    }
    let label = label.trim_matches('-');
    let label = if label.is_empty() { "agent" } else { label };
    // DNS labels are limited to 63 bytes; keep room for the "paddock-" prefix.
    let label: String = label.chars().take(55).collect();
    format!("paddock-{}.local.", label.trim_end_matches('-'))
}

/// Advertise `name` on `port`. The TXT record carries the start of the certificate
/// fingerprint so the user can tell agents apart; it is not trusted for security.
pub fn advertise(name: &str, port: u16, fingerprint: &str) -> anyhow::Result<Advertisement> {
    let daemon = ServiceDaemon::new()?;
    let host = mdns_host_name(name);
    let props = [
        ("proto", paddock_core::PROTOCOL_VERSION.to_string()),
        ("fp", fingerprint[..16].to_string()),
    ];
    let info =
        ServiceInfo::new(MDNS_SERVICE, name, &host, "", port, &props[..])?.enable_addr_auto();
    daemon.register(info)?;
    Ok(Advertisement { daemon })
}

#[cfg(test)]
mod tests {
    use super::mdns_host_name;

    #[test]
    fn host_name_is_agent_specific() {
        assert_eq!(mdns_host_name("Studio-Mac"), "paddock-studio-mac.local.");
        assert_eq!(
            mdns_host_name("Gaming PC (FXServer)"),
            "paddock-gaming-pc-fxserver.local."
        );
        assert_eq!(mdns_host_name("éé"), "paddock-agent.local.");
        assert!(mdns_host_name(&"x".repeat(200)).len() <= 63 + ".local.".len());
    }
}
