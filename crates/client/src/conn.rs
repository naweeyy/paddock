//! Connection to an agent: TLS with a pinned certificate, then token authentication.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, bail};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use tokio_rustls::client::TlsStream;

use paddock_core::manifest::Hash;
use paddock_core::proto::{
    self, CfgVersion, Check, Hitch, PerfSample, RemoteError, Request, ResourceCommand,
    ResourceInfo, ResourceResult, Response, ServerInfo, StartupEntry,
};
use paddock_core::tls::{self, CertPolicy};
use paddock_core::{DEFAULT_PORT, PROTOCOL_VERSION, pair};

use crate::home::AgentEntry;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// A request/response channel to an agent.
pub struct Connection {
    stream: TlsStream<TcpStream>,
}

/// Add the default port when the address has none.
pub fn normalize_addr(addr: &str) -> String {
    let has_port = if let Some(rest) = addr.strip_prefix('[') {
        rest.contains("]:")
    } else {
        addr.matches(':').count() == 1
    };
    if has_port {
        addr.to_string()
    } else if addr.contains(':') && !addr.starts_with('[') {
        format!("[{addr}]:{DEFAULT_PORT}")
    } else {
        format!("{addr}:{DEFAULT_PORT}")
    }
}

impl Connection {
    async fn connect(addr: &str, policy: CertPolicy) -> anyhow::Result<Self> {
        let addr = normalize_addr(addr);
        let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(&addr))
            .await
            .with_context(|| format!("timed out connecting to {addr}"))?
            .with_context(|| {
                format!("cannot connect to {addr} (is the agent running? firewall?)")
            })?;
        tcp.set_nodelay(true)?;
        let connector = TlsConnector::from(tls::client_config(policy)?);
        let stream = connector
            .connect(tls::server_name(), tcp)
            .await
            .with_context(|| format!("TLS handshake with {addr} failed"))?;
        Ok(Self { stream })
    }

    /// Send a request and wait for its response. An error response becomes a
    /// [`RemoteError`].
    pub async fn request(
        &mut self,
        req: &Request,
        data: &[u8],
    ) -> anyhow::Result<(Response, Vec<u8>)> {
        proto::write_frame(&mut self.stream, req, data).await?;
        let (resp, data) = proto::read_frame::<_, Response>(&mut self.stream)
            .await?
            .context("the agent closed the connection")?;
        if let Response::Error {
            code,
            message,
            paths,
        } = resp
        {
            return Err(RemoteError {
                code,
                message,
                paths,
            }
            .into());
        }
        Ok((resp, data))
    }
}

/// Stream the console of a server on a dedicated connection.
pub async fn console(
    entry: &AgentEntry,
    client: &str,
    server: &str,
    backlog: usize,
    follow: bool,
    mut on_lines: impl FnMut(Vec<paddock_core::proto::ConsoleLine>) -> bool,
) -> anyhow::Result<()> {
    let mut s = open(entry, client).await?;
    proto::write_frame(
        &mut s.conn.stream,
        &Request::Console {
            server: server.to_string(),
            backlog,
            follow,
        },
        &[],
    )
    .await?;
    loop {
        let Some((resp, _)) = proto::read_frame::<_, Response>(&mut s.conn.stream).await? else {
            if follow {
                bail!("the agent closed the console connection");
            }
            return Ok(());
        };
        match resp {
            Response::Console { lines } => {
                if !on_lines(lines) || !follow {
                    return Ok(());
                }
            }
            Response::Error {
                code,
                message,
                paths,
            } => {
                return Err(RemoteError {
                    code,
                    message,
                    paths,
                }
                .into());
            }
            other => bail!("unexpected response on the console stream: {other:?}"),
        }
    }
}

/// An authenticated connection.
pub struct Session {
    pub conn: Connection,
}

impl Session {
    /// The FiveM servers configured on the PC.
    pub async fn servers(&mut self) -> anyhow::Result<Vec<ServerInfo>> {
        match self.conn.request(&Request::Servers, &[]).await?.0 {
            Response::Servers { servers } => Ok(servers),
            other => bail!("unexpected response to servers: {other:?}"),
        }
    }

    /// Start, stop or restart a server; returns its state afterwards.
    pub async fn server_action(
        &mut self,
        action: ServerAction,
        server: &str,
    ) -> anyhow::Result<ServerInfo> {
        let server = server.to_string();
        let req = match action {
            ServerAction::Start => Request::ServerStart { server },
            ServerAction::Stop => Request::ServerStop { server },
            ServerAction::Restart => Request::ServerRestart { server },
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::Server { server } => Ok(server),
            other => bail!("unexpected response to {req:?}: {other:?}"),
        }
    }
}

impl Session {
    /// A server's resources; `None` when its bridge does not report them.
    pub async fn resource_list(
        &mut self,
        server: &str,
    ) -> anyhow::Result<Option<Vec<ResourceInfo>>> {
        let req = Request::ResourceList {
            server: server.to_string(),
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::ResourceList {
                reported,
                resources,
            } => Ok(reported.then_some(resources)),
            other => bail!("unexpected response to resource list: {other:?}"),
        }
    }

    /// A server's server.cfg, its hash and the versions kept on the PC.
    pub async fn cfg_read(
        &mut self,
        server: &str,
    ) -> anyhow::Result<(String, Hash, Vec<CfgVersion>)> {
        let req = Request::CfgRead {
            server: server.to_string(),
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::Cfg {
                text,
                hash,
                history,
            } => Ok((text, hash, history)),
            other => bail!("unexpected response to cfg read: {other:?}"),
        }
    }

    /// Replace server.cfg if it is still the version with hash `expected`.
    pub async fn cfg_save(
        &mut self,
        server: &str,
        text: &str,
        expected: Hash,
    ) -> anyhow::Result<(String, Hash, Vec<CfgVersion>)> {
        let req = Request::CfgSave {
            server: server.to_string(),
            text: text.to_string(),
            expected,
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::Cfg {
                text,
                hash,
                history,
            } => Ok((text, hash, history)),
            other => bail!("unexpected response to cfg save: {other:?}"),
        }
    }

    pub async fn cfg_version(&mut self, server: &str, id: &str) -> anyhow::Result<String> {
        let req = Request::CfgVersionRead {
            server: server.to_string(),
            id: id.to_string(),
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::CfgText { text } => Ok(text),
            other => bail!("unexpected response to cfg version: {other:?}"),
        }
    }

    /// The last minutes of a server's activity: samples, hitches, the PC's
    /// processors and memory.
    pub async fn perf(
        &mut self,
        server: &str,
    ) -> anyhow::Result<(Vec<PerfSample>, Vec<Hitch>, u32, u64)> {
        let req = Request::Perf {
            server: server.to_string(),
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::Perf {
                samples,
                hitches,
                cpus,
                memory,
            } => Ok((samples, hitches, cpus, memory)),
            other => bail!("unexpected response to perf: {other:?}"),
        }
    }

    /// Check what a server needs to work with Paddock.
    pub async fn diagnose(&mut self, server: &str) -> anyhow::Result<Vec<Check>> {
        let req = Request::Diagnose {
            server: server.to_string(),
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::Diagnosis { checks } => Ok(checks),
            other => bail!("unexpected response to diagnose: {other:?}"),
        }
    }

    /// What server.cfg starts with the server.
    pub async fn startup(&mut self, server: &str) -> anyhow::Result<Vec<StartupEntry>> {
        let req = Request::Startup {
            server: server.to_string(),
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::Startup { entries } => Ok(entries),
            other => bail!("unexpected response to startup: {other:?}"),
        }
    }

    /// Start a resource with the server or not; returns what server.cfg starts now.
    pub async fn set_startup(
        &mut self,
        server: &str,
        resource: &str,
        on: bool,
    ) -> anyhow::Result<Vec<StartupEntry>> {
        let req = Request::SetStartup {
            server: server.to_string(),
            resource: resource.to_string(),
            on,
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::Startup { entries } => Ok(entries),
            other => bail!("unexpected response to set startup: {other:?}"),
        }
    }

    /// Run resource commands one after the other.
    pub async fn resource_commands(
        &mut self,
        server: &str,
        commands: Vec<ResourceCommand>,
    ) -> anyhow::Result<Vec<ResourceResult>> {
        let req = Request::Resources {
            server: server.to_string(),
            commands,
            settle_ms: 0,
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::Resources { results, .. } => Ok(results),
            other => bail!("unexpected response to resource commands: {other:?}"),
        }
    }

    /// Run one line in a server's console.
    pub async fn console_command(&mut self, server: &str, line: &str) -> anyhow::Result<()> {
        let req = Request::Command {
            server: server.to_string(),
            line: line.to_string(),
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::CommandSent => Ok(()),
            other => bail!("unexpected response to console command: {other:?}"),
        }
    }

    /// Run one resource command (start, stop, restart, ensure) on a server.
    pub async fn resource_command(
        &mut self,
        server: &str,
        command: ResourceCommand,
    ) -> anyhow::Result<ResourceResult> {
        let req = Request::Resources {
            server: server.to_string(),
            commands: vec![command],
            settle_ms: 0,
        };
        match self.conn.request(&req, &[]).await?.0 {
            Response::Resources { mut results, .. } if results.len() == 1 => Ok(results.remove(0)),
            other => bail!("unexpected response to resource command: {other:?}"),
        }
    }
}

/// What to do with a server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerAction {
    Start,
    Stop,
    Restart,
}

/// Start, stop or restart a server of the paired PC.
pub async fn server_action(
    entry: &AgentEntry,
    client: &str,
    action: ServerAction,
    server: &str,
) -> anyhow::Result<ServerInfo> {
    open(entry, client)
        .await?
        .server_action(action, server)
        .await
}

/// The FiveM servers of the paired PC.
pub async fn servers(entry: &AgentEntry, client: &str) -> anyhow::Result<Vec<ServerInfo>> {
    open(entry, client).await?.servers().await
}

/// Connect to a paired agent and authenticate.
pub async fn open(entry: &AgentEntry, client: &str) -> anyhow::Result<Session> {
    let mut conn =
        Connection::connect(&entry.addr, CertPolicy::Pinned(entry.fingerprint.clone())).await?;
    let (resp, _) = conn
        .request(
            &Request::Hello {
                protocol: PROTOCOL_VERSION,
                client: client.into(),
                token: entry.token.clone(),
            },
            &[],
        )
        .await?;
    match resp {
        Response::HelloOk { .. } => Ok(Session { conn }),
        other => bail!("unexpected response to hello: {other:?}"),
    }
}

/// Pair with the agent at `addr` using the PIN it displays.
pub async fn pair(addr: &str, pin: &str, client: &str) -> anyhow::Result<AgentEntry> {
    let pin: String = pin.chars().filter(|c| !c.is_whitespace()).collect();
    if pin.len() != 6 || !pin.chars().all(|c| c.is_ascii_digit()) {
        bail!("the PIN has 6 digits");
    }
    let seen = Arc::new(Mutex::new(None));
    let mut conn = Connection::connect(addr, CertPolicy::Record(seen.clone())).await?;
    let fingerprint = seen
        .lock()
        .unwrap()
        .clone()
        .context("no certificate received")?;

    let (state, msg) = pair::client_start(&pin);
    let (resp, _) = conn
        .request(
            &Request::PairStart {
                client: client.into(),
                spake: hex::encode(msg),
            },
            &[],
        )
        .await?;
    let Response::PairStarted { spake } = resp else {
        bail!("unexpected response during pairing");
    };
    let key = pair::finish(
        state,
        &hex::decode(spake).context("invalid pairing message")?,
    )?;
    let mac = pair::client_mac(&key, &fingerprint, client);
    let (resp, _) = conn
        .request(
            &Request::PairFinish {
                mac: hex::encode(mac),
            },
            &[],
        )
        .await?;
    let Response::Paired { mac, token } = resp else {
        bail!("unexpected response during pairing");
    };
    let expected = pair::agent_mac(&key, &fingerprint, &token);
    if !pair::ct_eq(&expected, &hex::decode(mac).unwrap_or_default()) {
        bail!("the agent could not prove it knows the PIN: possible interception, pairing aborted");
    }
    Ok(AgentEntry {
        addr: normalize_addr(addr),
        fingerprint,
        token,
        paired_at: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    })
}

/// Tell the PC to forget this Mac. The PC then shows a PIN for a new pairing.
pub async fn unpair(entry: &AgentEntry, client: &str) -> anyhow::Result<()> {
    let mut s = open(entry, client).await?;
    match s.conn.request(&Request::Unpair, &[]).await?.0 {
        Response::Unpaired => Ok(()),
        other => bail!("unexpected response to unpair: {other:?}"),
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_addr;

    #[test]
    fn default_port() {
        assert_eq!(normalize_addr("192.168.1.20"), "192.168.1.20:7420");
        assert_eq!(normalize_addr("192.168.1.20:9000"), "192.168.1.20:9000");
        assert_eq!(normalize_addr("pc.local"), "pc.local:7420");
        assert_eq!(normalize_addr("fe80::1"), "[fe80::1]:7420");
        assert_eq!(normalize_addr("[fe80::1]:9000"), "[fe80::1]:9000");
    }
}
