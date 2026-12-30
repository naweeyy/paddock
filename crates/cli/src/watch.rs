//! `paddock watch`: push (and restart) on every save.

use std::time::Duration;

use paddock_client::SyncSession;
use paddock_client::watch::ChangeWatcher;

use crate::deploy::{self, Options};
use crate::ui::{bold, console_line, dim, yellow};

pub async fn run(
    mut s: SyncSession,
    build: bool,
    console: bool,
    restart: bool,
) -> anyhow::Result<()> {
    let hooks = build && !s.project.config.hooks.before_push.is_empty();
    let mut watcher = ChangeWatcher::new(&s.project, &s.filter, hooks)?;
    let root = watcher.root().to_path_buf();

    if console {
        let (entry, client, server) = s.console_target();
        tokio::spawn(async move {
            loop {
                let r = paddock_client::conn::console(&entry, &client, &server, 0, true, |lines| {
                    for l in &lines {
                        println!("{}", console_line(l));
                    }
                    true
                })
                .await;
                if let Err(e) = r {
                    println!(
                        "{}",
                        dim(&format!("console disconnected ({e:#}); retrying in 3s"))
                    );
                }
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
        });
    }

    println!(
        "{} {} → {} ({})  {}",
        bold("watching"),
        root.display(),
        s.server.name,
        s.server.data_dir,
        dim("(Ctrl-C to stop)")
    );
    let opts = Options {
        force: false,
        dry_run: false,
        restart,
        settle_ms: if console { 0 } else { 1500 },
        show_console: !console,
    };

    let mut first = true;
    loop {
        if !first {
            let changed = tokio::select! {
                c = watcher.changed() => c?,
                _ = tokio::signal::ctrl_c() => return Ok(()),
            };
            if !changed {
                return Ok(());
            }
        }
        first = false;

        let cycle = async {
            if hooks && let Err(e) = deploy::run_hooks(&s).await {
                crate::report_error(&e);
                return;
            }
            if let Err(e) = deploy::push_and_restart(&mut s, &opts).await {
                crate::report_error(&e);
                // The agent may have restarted: reconnect for the next round.
                if let Err(e) = s.reconnect().await {
                    println!("{} cannot reach the agent: {e:#}", yellow("!"));
                }
            }
        };
        tokio::select! {
            _ = cycle => {}
            _ = tokio::signal::ctrl_c() => return Ok(()),
        }
        watcher.mark_seen()?;
        println!("{}", dim("watching…"));
    }
}
