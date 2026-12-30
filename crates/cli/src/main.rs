mod deploy;
mod ui;
mod watch;

use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};

use paddock_client::conn;
use paddock_client::discover;
use paddock_client::home::{self, Home};
use paddock_client::ops::{DiffBody, SyncError};
use paddock_client::{Project, SyncSession};
use paddock_core::plan::Change;
use paddock_core::proto::RemoteError;
use paddock_core::tls;

use ui::{Bar, bold, cyan, dim, green, human_bytes, red, yellow};

#[derive(Parser)]
#[command(
    name = "paddock",
    version,
    about = "Deploy FiveM resources from this Mac to the FXServer PC, Git-style"
)]
struct Cli {
    /// Run as if started in this directory.
    #[arg(short = 'C', global = true, value_name = "DIR")]
    dir: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Pair this Mac with the PC's agent, using the PIN it displays (one PC per Mac).
    Pair {
        /// Agent address (IP or host, optional :port). Found via mDNS when omitted.
        addr: Option<String>,
        /// PIN shown by the agent (asked interactively when omitted).
        #[arg(long)]
        pin: Option<String>,
        /// Replace the PC this Mac is paired with.
        #[arg(long)]
        replace: bool,
    },
    /// List the agents found on the local network.
    Discover {
        #[arg(long, default_value_t = 3)]
        seconds: u64,
    },
    /// Show the PC this Mac is paired with.
    #[command(alias = "agents")]
    Pc,
    /// The FiveM servers of the PC.
    #[command(subcommand)]
    Server(ServerCmd),
    /// Unpair: the PC forgets this Mac and this Mac forgets the PC.
    #[command(alias = "forget")]
    Unpair,
    /// Create .paddock.toml for the current folder: it becomes a server's folder.
    Init {
        /// Server id on the PC (`paddock server list`); optional if the PC has one.
        server: Option<String>,
        /// Folder to send, relative to the project (default: the project itself).
        #[arg(long)]
        source: Option<PathBuf>,
    },
    /// Show what differs between the Mac, the PC and the last sync.
    Status,
    /// Show line-by-line what a push would change.
    Diff {
        /// Limit to these files or folders.
        paths: Vec<String>,
    },
    /// Send the Mac's state to the PC.
    Push {
        /// Overwrite changes made on the PC since the last sync.
        #[arg(long)]
        force: bool,
        /// Show what would happen without changing anything.
        #[arg(short = 'n', long)]
        dry_run: bool,
        /// Skip the [hooks] before_push commands.
        #[arg(long)]
        no_build: bool,
        /// Do not restart resources after the push.
        #[arg(long)]
        no_restart: bool,
    },
    /// Push on every save, restart the resources and show the server console.
    Watch {
        #[arg(long)]
        no_build: bool,
        #[arg(long)]
        no_restart: bool,
        /// Do not stream the server console.
        #[arg(long)]
        no_console: bool,
    },
    /// Show the server console.
    Logs {
        /// Keep streaming new lines.
        #[arg(short, long)]
        follow: bool,
        /// Number of recent lines to show first.
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: usize,
        /// Only lines from (or mentioning) these resources.
        #[arg(short, long = "resource")]
        resources: Vec<String>,
    },
    /// Restart resources on the server (default: those of this project).
    Restart {
        resources: Vec<String>,
        /// Stop them instead.
        #[arg(long)]
        stop: bool,
    },
    /// Bring changes made on the PC to the Mac.
    Pull {
        /// Overwrite local edits to files that also changed on the PC.
        #[arg(long)]
        force: bool,
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// List the versions deployed on the PC.
    History,
    /// Make a previous version live again on the PC.
    Rollback {
        version: String,
        /// Even if the PC was modified since the last sync.
        #[arg(long)]
        force: bool,
        /// Do not restart resources afterwards.
        #[arg(long)]
        no_restart: bool,
    },
}

#[derive(Subcommand)]
enum ServerCmd {
    /// List the servers configured on the PC, and whether they run.
    List,
    /// Start a server on the PC (default: this project's).
    Start { server: Option<String> },
    /// Stop a server, players dropped first (default: this project's).
    Stop { server: Option<String> },
    /// Stop then start a server (default: this project's).
    Restart { server: Option<String> },
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    if let Err(e) = run(cli).await {
        report_error(&e);
        std::process::exit(1);
    }
}

pub(crate) fn print_changes(changes: &[Change], indent: &str) {
    for c in changes {
        let sym = c.kind.symbol();
        let line = format!("{indent}{sym} {}", c.path);
        let line = match sym {
            'A' => green(&line),
            'D' => red(&line),
            _ => yellow(&line),
        };
        println!("{line}");
    }
}

pub(crate) fn report_error(e: &anyhow::Error) {
    if let Some(se) = e.downcast_ref::<SyncError>() {
        eprintln!("{} {se}", red("error:"));
        match se {
            SyncError::PushConflict(cs) => {
                eprintln!("Changed on the PC since the last sync:");
                print_changes_err(cs);
                eprintln!(
                    "\nRun `paddock diff` to see them, `paddock pull` to bring them here,\n\
                     or `paddock push --force` to overwrite them (the PC version stays in `paddock history`)."
                );
            }
            SyncError::PullConflict(cs) => {
                eprintln!("Changed on both sides:");
                print_changes_err(cs);
                eprintln!("\nRun `paddock pull --force` to take the PC's version of these files.");
            }
            SyncError::BadNames(ps) => {
                for p in ps {
                    eprintln!("  {}  {}", p.path, dim(&p.issue.to_string()));
                }
                eprintln!("\nRename these files, or exclude them in .paddockignore.");
            }
        }
        return;
    }
    if let Some(re) = e.downcast_ref::<RemoteError>() {
        eprintln!("{} {}", red("agent error:"), re.message);
        for p in &re.paths {
            eprintln!("  {p}");
        }
        return;
    }
    eprintln!("{} {e:#}", red("error:"));
}

fn print_changes_err(cs: &[Change]) {
    for c in cs {
        eprintln!("  {} {}", c.kind.symbol(), c.path);
    }
}

fn prompt(question: &str) -> anyhow::Result<String> {
    print!("{question}");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

fn local_time(unix: u64) -> String {
    chrono::DateTime::from_timestamp(unix as i64, 0)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}

fn run_state(s: &paddock_core::proto::ServerInfo) -> String {
    use paddock_core::proto::RunState;
    let by = if s.managed { "" } else { " (started by hand)" };
    match s.run {
        RunState::Stopped => dim("stopped"),
        RunState::Starting => yellow("starting"),
        RunState::Running => green(&format!("running{by}")),
        RunState::Stopping => yellow("stopping"),
    }
}

async fn open_session(dir: &std::path::Path) -> anyhow::Result<SyncSession> {
    let project = Project::find(dir)?;
    let home = Home::open()?;
    SyncSession::open(project, &home).await
}

async fn run(cli: Cli) -> anyhow::Result<()> {
    let dir = match cli.dir {
        Some(d) => d,
        None => std::env::current_dir()?,
    };
    match cli.cmd {
        Cmd::Pair { addr, pin, replace } => {
            let home = Home::open()?;
            if let Some(entry) = home.paired()? {
                if !replace {
                    bail!(
                        "this Mac is already paired with the PC at {}. Run `paddock unpair` first, or `paddock pair --replace`",
                        entry.addr
                    );
                }
                // Free the old PC first, so that it accepts a pairing again (and
                // shows the PIN to type below).
                if conn::unpair(&entry, &home::client_name()).await.is_ok() {
                    println!("The previous PC forgot this Mac.");
                }
                home.clear_paired()?;
            }
            let addr = match addr {
                Some(a) => a,
                None => {
                    println!("Looking for agents on the local network…");
                    let found =
                        tokio::task::spawn_blocking(|| discover::discover(Duration::from_secs(3)))
                            .await??;
                    let usable: Vec<_> = found.into_iter().filter(|f| f.addr().is_some()).collect();
                    match usable.len() {
                        0 => bail!(
                            "no agent found. Is `paddock-agent serve` running and the PC network set to Private?\n\
                             You can give its address: paddock pair 192.168.1.20"
                        ),
                        1 => {
                            let f = &usable[0];
                            println!("Found a PC at {}", bold(&f.addr().unwrap()));
                            f.addr().unwrap()
                        }
                        _ => {
                            for (i, f) in usable.iter().enumerate() {
                                println!("  {}. PC at {}", i + 1, f.addr().unwrap());
                            }
                            let n: usize =
                                prompt("Which one? ")?.parse().context("not a number")?;
                            usable
                                .get(n.wrapping_sub(1))
                                .context("no such agent")?
                                .addr()
                                .unwrap()
                        }
                    }
                }
            };
            let pin = match pin {
                Some(p) => p,
                None => prompt("PIN shown by the agent: ")?,
            };
            let entry = conn::pair(&addr, &pin, &home::client_name()).await?;
            home.set_paired(entry.clone())?;
            println!("{} paired with the PC at {}", green("✓"), bold(&entry.addr));
            println!(
                "  certificate {}",
                dim(&tls::display_fingerprint(&entry.fingerprint))
            );
            println!(
                "Next: `paddock server list`, then in the server's folder on this Mac, `paddock init <server>`"
            );
        }
        Cmd::Discover { seconds } => {
            let found = tokio::task::spawn_blocking(move || {
                discover::discover(Duration::from_secs(seconds))
            })
            .await??;
            if found.is_empty() {
                println!("No agent found.");
            }
            for f in found {
                println!(
                    "PC  {}  {}",
                    bold(&f.addr().unwrap_or_else(|| "?".into())),
                    dim(&f.fingerprint_prefix.unwrap_or_default())
                );
            }
        }
        Cmd::Pc => match Home::open()?.paired()? {
            None => println!("Not paired with a PC. Run `paddock pair`."),
            Some(a) => println!(
                "PC  {}  {}  paired {}",
                bold(&a.addr),
                dim(&tls::display_fingerprint(&a.fingerprint)),
                local_time(a.paired_at)
            ),
        },
        Cmd::Server(ServerCmd::List) => {
            let entry = Home::open()?.pc()?;
            let servers = conn::servers(&entry, &home::client_name()).await?;
            if servers.is_empty() {
                println!(
                    "No server on the PC. On the PC: \"Ajouter un dossier de serveurs\" in the Paddock icon menu."
                );
            }
            for s in servers {
                let bridge = if s.bridge {
                    green("bridge connected")
                } else if s.bridge_in_cfg {
                    dim("bridge offline")
                } else {
                    yellow("server.cfg does not start paddock-bridge")
                };
                println!("{}  {}  {}  {}", bold(&s.id), s.name, run_state(&s), bridge);
                println!("  {}", dim(&s.data_dir));
                if let Some(p) = s.problem {
                    println!("  {} {p}", red("✗"));
                }
            }
        }
        Cmd::Server(cmd) => {
            let (action, server) = match cmd {
                ServerCmd::List => unreachable!(),
                ServerCmd::Start { server } => (conn::ServerAction::Start, server),
                ServerCmd::Stop { server } => (conn::ServerAction::Stop, server),
                ServerCmd::Restart { server } => (conn::ServerAction::Restart, server),
            };
            let server = match server {
                Some(s) => s,
                None => Project::find(&dir)
                    .map_err(|_| {
                        anyhow::anyhow!(
                            "name the server (`paddock server list`), or run this in a project folder"
                        )
                    })?
                    .config
                    .remote
                    .server,
            };
            let entry = Home::open()?.pc()?;
            let doing = match action {
                conn::ServerAction::Start => "Starting",
                conn::ServerAction::Stop => "Stopping",
                conn::ServerAction::Restart => "Restarting",
            };
            println!("{doing} {server}…");
            let s = conn::server_action(&entry, &home::client_name(), action, &server).await?;
            println!("{} {}  {}", green("✓"), s.name, run_state(&s));
            if action != conn::ServerAction::Stop
                && let Some(p) = s.txadmin_port
            {
                println!("  txAdmin on port {p}; `paddock logs -f` for the console");
            }
        }
        Cmd::Unpair => {
            let home = Home::open()?;
            let Some(entry) = home.paired()? else {
                println!("Not paired with a PC.");
                return Ok(());
            };
            match conn::unpair(&entry, &home::client_name()).await {
                Ok(()) => println!(
                    "{} The PC forgot this Mac; it now shows a PIN for a new pairing.",
                    green("✓")
                ),
                Err(e) => println!(
                    "{} The PC could not be told ({e:#}). Run `paddock-agent unpair` on the PC.",
                    yellow("!")
                ),
            }
            home.clear_paired()?;
            println!("{} This Mac forgot the PC.", green("✓"));
        }
        Cmd::Init { server, source } => {
            let entry = Home::open()?.pc()?;
            let servers = conn::servers(&entry, &home::client_name()).await?;
            let ids: Vec<&str> = servers.iter().map(|s| s.id.as_str()).collect();
            let server = match server {
                Some(s) if ids.contains(&s.as_str()) => s,
                Some(s) => bail!("the PC has no server {s:?} (servers: {})", ids.join(", ")),
                None if ids.len() == 1 => ids[0].to_string(),
                None if ids.is_empty() => {
                    bail!(
                        "the PC has no server yet; on the PC: \"Ajouter un dossier de serveurs\" in the Paddock icon menu"
                    )
                }
                None => bail!("which server? paddock init <{}>", ids.join("|")),
            };
            let p = Project::init(&dir, &server, source.as_deref())?;
            println!(
                "{} created {} → server {}",
                green("✓"),
                paddock_client::project::CONFIG_FILE,
                bold(&p.config.remote.server),
            );
            println!(
                "This folder mirrors the server's data folder (server.cfg and cache/ stay on the PC).\n\
                 Run `paddock pull` to get the server's files, or `paddock status` to compare."
            );
        }
        Cmd::Status => {
            let mut s = open_session(&dir).await?;
            let a = s.analyze().await?;
            println!(
                "{} {} {}",
                dim("server"),
                bold(&s.server.name),
                dim(&format!("→ {}", s.server.data_dir))
            );
            if let Some(v) = &a.live {
                println!(
                    "{} {} ({}, {})",
                    dim("live "),
                    v.id,
                    v.kind,
                    local_time(v.created)
                );
                if let Some(g) = &v.git {
                    let short: String = g.commit.chars().take(8).collect();
                    let dirty = if g.dirty {
                        " + uncommitted changes"
                    } else {
                        ""
                    };
                    println!("{} {short} {}{dirty}", dim("from "), g.subject);
                }
            }
            if !a.has_base {
                println!("{}", yellow("Never synced from this project."));
            }
            let blocking = a.blocking_problems();
            if !a.problems.is_empty() {
                println!("\n{}", bold("Name problems:"));
                for p in &a.problems {
                    let label = if p.is_blocking() {
                        red("  ✗ ")
                    } else {
                        yellow("  ! ")
                    };
                    println!("{label}{}  {}", p.path, dim(&p.issue.to_string()));
                }
            }
            if a.has_base {
                if !a.local_changes.is_empty() {
                    println!("\n{}", bold("Changes on this Mac (to push):"));
                    print_changes(&a.local_changes, "  ");
                }
                if !a.remote_changes.is_empty() {
                    println!("\n{}", bold("Changes on the PC since the last sync:"));
                    print_changes(&a.remote_changes, "  ");
                }
            } else if !a.push.ops.is_empty() {
                println!("\n{}", bold("A push would:"));
                print_changes(&a.push.ops, "  ");
            }
            if !a.push.conflicts.is_empty() {
                println!(
                    "\n{} a push would overwrite {} file(s) changed on the PC (pull first, or push --force).",
                    yellow("!"),
                    a.push.conflicts.len()
                );
            }
            if a.in_sync() {
                println!("\n{} Mac and PC are identical.", green("✓"));
            } else if !blocking.is_empty() {
                println!("\n{} fix the names above before pushing.", red("✗"));
            }
        }
        Cmd::Diff { paths } => {
            let mut s = open_session(&dir).await?;
            let diffs = s.diff(&paths).await?;
            if diffs.is_empty() {
                println!("No differences.");
            }
            for d in diffs {
                match d.body {
                    DiffBody::Text(t) => {
                        for line in t.lines() {
                            let colored = if line.starts_with("+++") || line.starts_with("---") {
                                bold(line)
                            } else if line.starts_with('+') {
                                green(line)
                            } else if line.starts_with('-') {
                                red(line)
                            } else if line.starts_with("@@") {
                                cyan(line)
                            } else {
                                line.to_string()
                            };
                            println!("{colored}");
                        }
                    }
                    DiffBody::Binary => println!(
                        "{} {} (binary)",
                        bold(&format!("{}", d.kind.symbol())),
                        d.path
                    ),
                    DiffBody::TooLarge => {
                        println!(
                            "{} {} (too large to show)",
                            bold(&format!("{}", d.kind.symbol())),
                            d.path
                        )
                    }
                }
            }
        }
        Cmd::Push {
            force,
            dry_run,
            no_build,
            no_restart,
        } => {
            let mut s = open_session(&dir).await?;
            if !no_build && !dry_run {
                deploy::run_hooks(&s).await?;
            }
            let opts = deploy::Options {
                force,
                dry_run,
                restart: !no_restart,
                settle_ms: 1500,
                show_console: true,
            };
            deploy::push_and_restart(&mut s, &opts).await?;
        }
        Cmd::Watch {
            no_build,
            no_restart,
            no_console,
        } => {
            let s = open_session(&dir).await?;
            watch::run(s, !no_build, !no_console, !no_restart).await?;
        }
        Cmd::Logs {
            follow,
            lines,
            resources,
        } => {
            let s = open_session(&dir).await?;
            s.console(lines, follow, |batch| {
                for l in &batch {
                    if resources.is_empty()
                        || resources.iter().any(|r| {
                            l.channel.contains(r.as_str()) || l.message.contains(r.as_str())
                        })
                    {
                        println!("{}", ui::console_line(l));
                    }
                }
                true
            })
            .await?;
        }
        Cmd::Restart { resources, stop } => {
            use paddock_core::proto::{ResourceCommand, ResourceVerb};
            let mut s = open_session(&dir).await?;
            let names = if !resources.is_empty() {
                resources
            } else if !s.project.config.fivem.resources.is_empty() {
                s.project.config.fivem.resources.clone()
            } else {
                let a = s.analyze().await?;
                paddock_core::fivem::resource_dirs(&a.remote)
                    .iter()
                    .map(|d| paddock_core::fivem::resource_name(d))
                    .collect()
            };
            if names.is_empty() {
                bail!(
                    "no resource found in this project (no fxmanifest.lua on the PC); name them: paddock restart <resource>"
                );
            }
            let verb = if stop {
                ResourceVerb::Stop
            } else {
                ResourceVerb::Ensure
            };
            let mut cmds = Vec::new();
            if !stop {
                cmds.push(ResourceCommand {
                    verb: ResourceVerb::Refresh,
                    resource: String::new(),
                });
            }
            cmds.extend(
                names
                    .into_iter()
                    .map(|resource| ResourceCommand { verb, resource }),
            );
            if !deploy::run_and_report(&mut s, cmds, 1500, true).await {
                std::process::exit(1);
            }
        }
        Cmd::Pull { force, dry_run } => {
            let mut s = open_session(&dir).await?;
            let mut bar = Bar::default();
            let out = s.pull(force, dry_run, &mut bar).await?;
            if out.ops.is_empty() {
                println!("{} Nothing to pull.", green("✓"));
            } else {
                print_changes(&out.ops, "  ");
                if out.dry_run {
                    println!("{}", dim("(dry run: nothing was changed)"));
                } else {
                    println!(
                        "{} pulled {} file(s), {}",
                        green("✓"),
                        out.ops.len(),
                        human_bytes(out.downloaded_bytes)
                    );
                }
            }
            if !out.kept_local.is_empty() {
                println!("{}", dim("Local changes kept (still to push):"));
                print_changes(&out.kept_local, "  ");
            }
        }
        Cmd::History => {
            let mut s = open_session(&dir).await?;
            let (live, versions) = s.history().await?;
            if live.is_none() && versions.is_empty() {
                println!("Nothing deployed yet.");
            }
            let all: Vec<_> = live.iter().chain(&versions).collect();
            let what = |v: &paddock_core::proto::VersionInfo| match (v.kind.as_str(), &v.from) {
                ("push", _) => format!("push from {}", v.client),
                ("rollback", Some(f)) => format!("rollback to {f}"),
                ("server-edit", _) => "edited on the PC".to_string(),
                ("initial", _) => "found on the PC".to_string(),
                (k, _) => k.to_string(),
            };
            let width = all
                .iter()
                .map(|v| what(v).chars().count())
                .max()
                .unwrap_or(0);
            println!(
                "{}",
                dim(&format!(
                    "  {:<20}  {:<19}  {:<width$}  {:>5}  {:>9}",
                    "version", "date", "what", "files", "size"
                ))
            );
            let line = |v: &paddock_core::proto::VersionInfo, tag: &str| {
                println!(
                    "{tag} {}  {}  {:<width$}  {:>5}  {:>9}",
                    bold(&v.id),
                    local_time(v.created),
                    what(v),
                    v.files,
                    human_bytes(v.bytes),
                );
                if let Some(g) = &v.git {
                    let short: String = g.commit.chars().take(8).collect();
                    let dirty = if g.dirty {
                        yellow(" + uncommitted changes")
                    } else {
                        String::new()
                    };
                    println!("    {} {}{dirty}", dim(&short), g.subject);
                }
            };
            if let Some(v) = &live {
                line(v, &green("*"));
            }
            for v in &versions {
                line(v, " ");
            }
        }
        Cmd::Rollback {
            version,
            force,
            no_restart,
        } => {
            let mut s = open_session(&dir).await?;
            let (v, affected) = s.rollback(&version, force).await?;
            println!(
                "{} {} is live again on {} (as {}). Your local edits now show up in `paddock status`.",
                green("✓"),
                bold(&version),
                s.server.name,
                v.id
            );
            let cmds = s.restart_commands(&affected);
            if !no_restart && !cmds.is_empty() {
                deploy::run_and_report(&mut s, cmds, 1500, true).await;
            }
        }
    }
    Ok(())
}
