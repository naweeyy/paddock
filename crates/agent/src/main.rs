use std::path::{Path, PathBuf};

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use tracing::info;

use paddock_agent::config::{self, AgentConfig, Clients};
use paddock_agent::{autostart, bridge, service, update};
use paddock_core::tls;

#[derive(Parser)]
#[command(
    name = "paddock-agent",
    version,
    about = "paddock agent: receives pushes next to FXServer"
)]
struct Cli {
    /// Configuration directory (default: %APPDATA%\paddock-agent, or $PADDOCK_AGENT_HOME).
    #[arg(long, global = true)]
    config_dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum AutostartAction {
    On,
    Off,
    Status,
}

#[derive(Subcommand)]
enum Cmd {
    /// Create the agent configuration, with the servers found in the servers folder.
    Init {
        /// Folder with one sub-folder per FiveM server.
        #[arg(long, default_value = config::DEFAULT_SERVERS_DIR)]
        servers_dir: PathBuf,
        #[arg(long, default_value_t = paddock_core::DEFAULT_PORT)]
        port: u16,
        /// Uploads and version history (default: %LOCALAPPDATA%\paddock-agent).
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Overwrite an existing configuration (the pairing is kept).
        #[arg(long)]
        force: bool,
    },
    /// Add the servers of the servers folder that are not configured yet.
    Detect,
    /// List the configured servers and their folders.
    Servers,
    /// Add a server by hand.
    Add {
        /// Short id the Mac uses, e.g. sandbox.
        id: String,
        /// Server data folder (server.cfg and resources).
        #[arg(long)]
        data: PathBuf,
        /// Display name (default: the id).
        #[arg(long)]
        name: Option<String>,
        /// FXServer.exe of this server.
        #[arg(long)]
        fxserver: Option<PathBuf>,
        /// txAdmin data folder (txData).
        #[arg(long)]
        txdata: Option<PathBuf>,
        /// txAdmin profile.
        #[arg(long, default_value = "default")]
        profile: String,
        /// txAdmin web port.
        #[arg(long)]
        txadmin_port: Option<u16>,
    },
    /// Remove a server from the configuration (its files stay).
    Remove { id: String },
    /// Run the agent in this window (the notification-area icon, paddock-tray, runs it too).
    Serve,
    /// Start paddock-tray (the agent with its notification-area icon) when you log on.
    Autostart {
        #[arg(value_enum)]
        action: AutostartAction,
    },
    /// Install the latest release from GitHub next to this executable (the
    /// notification-area icon does it on its own every few hours).
    Update,
    /// Show the configuration, certificate fingerprint and paired Mac.
    Info,
    /// Forget the paired Mac; a running agent then shows a PIN for a new pairing.
    Unpair,
    /// Install the paddock-bridge resource in every server and add its block at the
    /// end of each server.cfg (both done at each start too).
    InstallBridge,
    /// Set up this PC: create the configuration if needed, add the servers found
    /// in each folder, install the bridge and start the icon at logon.
    Setup {
        /// Folders holding FiveM servers (a server folder, or one sub-folder per server).
        #[arg(required = true)]
        folders: Vec<PathBuf>,
    },
    /// Undo what setup did: the bridge, its server.cfg block and the start at logon.
    /// The programs and the configuration are left to the uninstall script.
    Uninstall,
}

fn print_server(s: &config::ServerConfig) {
    let show = |p: &Option<PathBuf>| {
        p.as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "-".into())
    };
    println!("  {}  ({})", s.id, s.name);
    println!("    data:     {}", s.data.display());
    println!("    fxserver: {}", show(&s.fxserver));
    println!("    txdata:   {}  (profile {})", show(&s.txdata), s.profile);
    if let Some(p) = s.txadmin_port {
        println!("    txadmin port: {p}");
    }
}

/// Log timestamps in local time, like the rest of what paddock shows.
struct LocalTime;

impl tracing_subscriber::fmt::time::FormatTime for LocalTime {
    fn format_time(&self, w: &mut tracing_subscriber::fmt::format::Writer<'_>) -> std::fmt::Result {
        write!(w, "{}", chrono::Local::now().format("%Y-%m-%d %H:%M:%S"))
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .with_target(false)
        .with_timer(LocalTime)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let config_dir = match cli.config_dir {
        Some(d) => d,
        None => config::default_config_dir()?,
    };

    match cli.cmd {
        Cmd::Init {
            servers_dir,
            port,
            data_dir,
            force,
        } => {
            if config_dir.join(config::CONFIG_FILE).exists() && !force {
                bail!(
                    "{} already exists (use --force to overwrite)",
                    config_dir.join(config::CONFIG_FILE).display()
                );
            }
            let mut cfg = AgentConfig::new(&config_dir, servers_dir, port)?;
            if let Some(d) = data_dir {
                cfg.data_dir = std::path::absolute(d)?;
            }
            cfg.add_detected(config::detect(&cfg.servers_dir));
            std::fs::create_dir_all(&config_dir)?;
            cfg.save(&config_dir)?;
            let id = tls::load_or_create_identity(&config_dir)?;
            println!(
                "Configuration written to {}",
                config_dir.join(config::CONFIG_FILE).display()
            );
            println!("  servers dir: {}", cfg.servers_dir.display());
            println!("  data dir:    {}", cfg.data_dir.display());
            println!("  listen:      {}", cfg.listen);
            println!(
                "  certificate: {}",
                tls::display_fingerprint(&id.fingerprint())
            );
            if cfg.servers.is_empty() {
                println!(
                    "No server found in {}. Add one: paddock-agent add <id> --data <server data folder>",
                    cfg.servers_dir.display()
                );
            } else {
                println!("Servers found (edit agent.toml to change a path):");
                for s in &cfg.servers {
                    print_server(s);
                }
            }
            println!("Start it with: paddock-agent serve");
        }
        Cmd::Detect => {
            let mut cfg = AgentConfig::load(&config_dir)?;
            let added = cfg.add_detected(config::detect(&cfg.servers_dir));
            if added.is_empty() {
                println!("No new server in {}.", cfg.servers_dir.display());
            } else {
                cfg.save(&config_dir)?;
                println!("Added (restart the agent to use them):");
                for s in &added {
                    print_server(s);
                }
            }
        }
        Cmd::Servers => {
            let cfg = AgentConfig::load(&config_dir)?;
            if cfg.servers.is_empty() {
                println!(
                    "No server configured. Run `paddock-agent detect` or `paddock-agent add`."
                );
            }
            for s in &cfg.servers {
                print_server(s);
            }
        }
        Cmd::Add {
            id,
            data,
            name,
            fxserver,
            txdata,
            profile,
            txadmin_port,
        } => {
            let mut cfg = AgentConfig::load(&config_dir)?;
            if cfg.server(&id).is_some() {
                bail!("a server is already called {id:?}");
            }
            if !data.join("server.cfg").is_file() {
                bail!("{} has no server.cfg", data.display());
            }
            let s = config::ServerConfig {
                name: name.unwrap_or_else(|| id.clone()),
                id,
                data: std::path::absolute(data)?,
                fxserver: fxserver.map(std::path::absolute).transpose()?,
                txdata: txdata.map(std::path::absolute).transpose()?,
                profile,
                txadmin_port,
            };
            cfg.servers.push(s.clone());
            cfg.save(&config_dir)?;
            println!("Added (restart the agent to use it):");
            print_server(&s);
        }
        Cmd::Remove { id } => {
            let mut cfg = AgentConfig::load(&config_dir)?;
            let before = cfg.servers.len();
            cfg.servers.retain(|s| s.id != id);
            if cfg.servers.len() == before {
                bail!("no server {id:?}");
            }
            cfg.save(&config_dir)?;
            println!("{id} removed from the configuration; its files are untouched.");
        }
        Cmd::Serve => {
            let svc = service::bind(&config_dir).await?;
            tokio::select! {
                r = svc.run() => r?,
                _ = tokio::signal::ctrl_c() => info!("stopping"),
            }
        }
        Cmd::Autostart { action } => match action {
            AutostartAction::On => {
                let exe = autostart::tray_exe()?;
                autostart::enable(&exe)?;
                println!("{} will start when you log on to Windows.", exe.display());
            }
            AutostartAction::Off => {
                autostart::disable()?;
                println!("paddock will not start at logon any more.");
            }
            AutostartAction::Status => match autostart::current()? {
                Some(cmd) => println!("started at logon: {cmd}"),
                None => println!("not started at logon"),
            },
        },
        Cmd::Update => {
            let Some(repo) = update::REPO else {
                anyhow::bail!("local build: updates come from the release builds only");
            };
            match update::update_now(repo)? {
                Some(v) => println!(
                    "updated {} -> {v}: restart paddock-tray (or this agent) to use it",
                    update::VERSION
                ),
                None => println!("up to date ({})", update::VERSION),
            }
        }
        Cmd::Info => {
            let cfg = AgentConfig::load(&config_dir)?;
            let id = tls::load_or_create_identity(&config_dir)?;
            println!("config dir:  {}", config_dir.display());
            println!("listen:      {}", cfg.listen);
            println!("servers dir: {}", cfg.servers_dir.display());
            println!("data dir:    {}", cfg.data_dir.display());
            println!("keep:        {} versions", cfg.keep_versions);
            println!("bridge:      {}", cfg.bridge_listen);
            println!(
                "certificate: {}",
                tls::display_fingerprint(&id.fingerprint())
            );
            match Clients::load(&config_dir)?.paired() {
                None => println!("paired:      no Mac"),
                Some(n) => println!("paired:      {n}"),
            }
            println!("servers:");
            for s in &cfg.servers {
                print_server(s);
            }
        }
        Cmd::InstallBridge => {
            let cfg = AgentConfig::load(&config_dir)?;
            install_bridges(&config_dir, &cfg)?;
        }
        Cmd::Setup { folders } => {
            let mut cfg = if config_dir.join(config::CONFIG_FILE).exists() {
                AgentConfig::load(&config_dir)?
            } else {
                AgentConfig::new(&config_dir, folders[0].clone(), paddock_core::DEFAULT_PORT)?
            };
            for folder in &folders {
                let added = cfg.add_detected(config::detect(folder));
                if added.is_empty() {
                    println!("No new server in {}.", folder.display());
                }
                for s in &added {
                    print_server(s);
                }
            }
            std::fs::create_dir_all(&config_dir)?;
            cfg.save(&config_dir)?;
            tls::load_or_create_identity(&config_dir)?;
            install_bridges(&config_dir, &cfg)?;
            if cfg!(windows) {
                autostart::enable(&autostart::tray_exe()?)?;
            }
        }
        Cmd::Uninstall => {
            if let Ok(cfg) = AgentConfig::load(&config_dir) {
                for s in &cfg.servers {
                    match bridge::remove_cfg_block(&s.data) {
                        Ok(true) => println!("{}: block removed from server.cfg", s.id),
                        Ok(false) => {}
                        Err(e) => println!("{}: {e:#}", s.id),
                    }
                    let dir = bridge::bridge_dir(&s.data);
                    if dir.is_dir() {
                        std::fs::remove_dir_all(&dir)?;
                        if let Some(parent) = dir.parent() {
                            let _ = std::fs::remove_dir(parent);
                        }
                    }
                }
            }
            if cfg!(windows) {
                autostart::disable()?;
            }
        }
        Cmd::Unpair => {
            let mut clients = Clients::load(&config_dir)?;
            let Some(name) = clients.paired().map(str::to_string) else {
                println!("No Mac is paired.");
                return Ok(());
            };
            clients.clients.clear();
            clients.save(&config_dir).context("cannot save clients")?;
            println!(
                "The Mac {name} was unpaired. A running `paddock-agent serve` shows a new PIN within a few seconds."
            );
        }
    }
    Ok(())
}

fn install_bridges(config_dir: &Path, cfg: &AgentConfig) -> anyhow::Result<()> {
    let ids: Vec<String> = cfg.servers.iter().map(|s| s.id.clone()).collect();
    let tokens = bridge::load_or_create_tokens(config_dir, &ids)?;
    for s in &cfg.servers {
        bridge::install(&s.data, cfg.bridge_listen, &tokens[&s.id])?;
        let cfg_state = match bridge::write_cfg_block(&s.data) {
            Ok(true) => "block added to server.cfg (copy in server.cfg.bak)".to_string(),
            Ok(false) => "server.cfg already starts it".to_string(),
            Err(e) => format!("server.cfg not changed: {e:#}"),
        };
        println!("{}: bridge installed, {cfg_state}", s.id);
    }
    if !cfg.servers.is_empty() {
        println!("Restart each server once to load the bridge.");
    }
    Ok(())
}
