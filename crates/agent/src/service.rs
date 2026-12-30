//! Starting the agent as `paddock-agent serve` and the notification-area icon do:
//! bind, report each server's state in the log, advertise on the network.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;

use tracing::{info, warn};

use paddock_core::tls;

use crate::config::{AgentConfig, Clients};
use crate::mdns::{self, Advertisement};
use crate::server::{Agent, AgentHandle, AgentOptions};

/// A bound agent and its network advertisement.
pub struct Service {
    agent: Agent,
    addr: SocketAddr,
    _ad: Option<Advertisement>,
}

impl Service {
    pub fn handle(&self) -> AgentHandle {
        self.agent.handle()
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Accept connections until an error.
    pub async fn run(self) -> anyhow::Result<()> {
        let _ad = self._ad;
        self.agent.run().await
    }
}

/// Load the configuration in `config_dir` and bind the agent.
pub async fn bind(config_dir: &Path) -> anyhow::Result<Service> {
    let cfg = AgentConfig::load(config_dir)?;
    let mdns_enabled = cfg.mdns;
    let agent = Agent::bind(AgentOptions {
        config: cfg,
        config_dir: config_dir.to_path_buf(),
        fixed_pin: std::env::var("PADDOCK_AGENT_TEST_PIN").ok(),
        on_pin: {
            let config_dir = config_dir.to_path_buf();
            Arc::new(move |pin| {
                let pin = format!("{} {}", &pin[..3], &pin[3..]);
                let paired = Clients::load(&config_dir)
                    .map(|c| c.clients)
                    .unwrap_or_default();
                match paired.first() {
                    None => info!("pairing PIN: {pin}  (paddock pair on the Mac, or Pair in the app)"),
                    Some(c) => info!(
                        "ready: paired with the Mac {} (to pair another Mac: `paddock-agent unpair`)",
                        c.name
                    ),
                }
            })
        },
    })
    .await?;
    let addr = agent.local_addr()?;
    info!("paddock agent listening on {addr}");
    for s in agent.servers() {
        match &s.problem {
            None if !s.bridge_in_cfg => warn!(
                "server {}: {} (server.cfg does not start paddock-bridge: restarts and console need it, see `paddock-agent install-bridge`)",
                s.id, s.data_dir
            ),
            None => info!("server {}: {}", s.id, s.data_dir),
            Some(p) => warn!("server {}: {p}", s.id),
        }
    }
    info!(
        "certificate {}",
        tls::display_fingerprint(agent.fingerprint())
    );
    let ad = if mdns_enabled {
        match mdns::advertise(&computer_name(), addr.port(), agent.fingerprint()) {
            Ok(ad) => Some(ad),
            Err(e) => {
                warn!("mDNS advertisement failed ({e:#}); clients must use the IP address");
                None
            }
        }
    } else {
        None
    };
    Ok(Service {
        agent,
        addr,
        _ad: ad,
    })
}

/// This computer's name, as the network shows it.
pub fn computer_name() -> String {
    hostname::get()
        .ok()
        .and_then(|h| h.into_string().ok())
        .map(|h| h.trim_end_matches(".local").to_string())
        .unwrap_or_else(|| "paddock-agent".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn binds_from_the_configuration_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let config_dir = tmp.path().join("config");
        let mut cfg = AgentConfig::new(&config_dir, tmp.path().join("servers"), 0).unwrap();
        cfg.listen = "127.0.0.1:0".parse().unwrap();
        cfg.bridge_listen = "127.0.0.1:0".parse().unwrap();
        cfg.data_dir = tmp.path().join("data");
        cfg.mdns = false;
        cfg.save(&config_dir).unwrap();

        let svc = bind(&config_dir).await.unwrap();
        assert!(svc.local_addr().ip().is_loopback());
        let handle = svc.handle();
        tokio::spawn(svc.run());
        // run() picks the first PIN.
        for _ in 0..50 {
            if handle.pin().is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let pin = handle.pin().expect("a PIN while no Mac is paired");
        assert_eq!(pin.len(), 6);
        assert!(handle.paired().is_none());
        assert!(handle.servers().await.is_empty());
        assert!(handle.start_server("nope").await.is_err());
    }

    #[tokio::test]
    async fn a_missing_configuration_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(bind(tmp.path()).await.is_err());
    }
}
