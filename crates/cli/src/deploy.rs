//! Push followed by the FiveM actions: shared by `push` and `watch`.

use std::time::Instant;

use paddock_client::SyncSession;
use paddock_client::ops::PushOutcome;
use paddock_core::proto::{ErrorCode, RemoteError};

use crate::print_changes;
use crate::ui::{Bar, bold, console_line, dim, green, human_bytes, red, yellow};

pub struct Options {
    pub force: bool,
    pub dry_run: bool,
    pub restart: bool,
    /// How long to keep collecting console lines after the restart.
    pub settle_ms: u64,
    /// Print the console lines returned with the restart (off when a console
    /// stream already prints them).
    pub show_console: bool,
}

/// Run the `before_push` hooks.
pub async fn run_hooks(s: &SyncSession) -> anyhow::Result<()> {
    let cmds = s.project.config.hooks.before_push.clone();
    if cmds.is_empty() {
        return Ok(());
    }
    let dir = s.project.root.clone();
    tokio::task::spawn_blocking(move || {
        paddock_client::hooks::run(&cmds, &dir, |c| println!("{} {}", bold("▶"), c))
    })
    .await?
}

/// Push, then restart the touched resources.
pub async fn push_and_restart(s: &mut SyncSession, opts: &Options) -> anyhow::Result<PushOutcome> {
    let started = Instant::now();
    let mut bar = Bar::default();
    let out = s.push(opts.force, opts.dry_run, &mut bar).await?;
    if out.ops.is_empty() {
        println!("{} Already up to date.", green("✓"));
        return Ok(out);
    }
    print_changes(&out.ops, "  ");
    if opts.dry_run {
        println!("{}", dim("(dry run: nothing was sent)"));
        let cmds = s.restart_commands(&out.affected);
        for c in cmds.iter().filter(|c| !c.resource.is_empty()) {
            println!(
                "{}",
                dim(&format!("would run: {} {}", c.verb.as_str(), c.resource))
            );
        }
        return Ok(out);
    }
    let v = out.version.as_ref().expect("version after a real push");
    println!(
        "{} deployed {} to {} — {} file(s) changed, {} uploaded in {:.1}s",
        green("✓"),
        bold(&v.id),
        s.server.name,
        out.ops.len(),
        human_bytes(out.uploaded_bytes),
        started.elapsed().as_secs_f64()
    );
    if opts.restart {
        restart(s, &out, opts).await;
    }
    Ok(out)
}

async fn restart(s: &mut SyncSession, out: &PushOutcome, opts: &Options) {
    let cmds = s.restart_commands(&out.affected);
    if cmds.is_empty() {
        return;
    }
    run_and_report(s, cmds, opts.settle_ms, opts.show_console).await;
}

/// Run resource commands and print what happened. Never fails: the push (if any)
/// already succeeded, so problems are reported as warnings.
pub async fn run_and_report(
    s: &mut SyncSession,
    cmds: Vec<paddock_core::proto::ResourceCommand>,
    settle_ms: u64,
    show_console: bool,
) -> bool {
    match s.run_resources(cmds, settle_ms).await {
        Ok((results, console)) => {
            if show_console {
                for l in &console {
                    println!("  {}", console_line(l));
                }
            }
            let all_ok = results.iter().all(|r| r.ok);
            for r in results {
                let line = format!("{} {} → {}", r.verb.as_str(), r.resource, r.state);
                if r.ok {
                    println!("{} {line}", green("↻"));
                } else {
                    let why = r.message.map(|m| format!(" — {m}")).unwrap_or_default();
                    println!("{} {line}{why}", red("✗"));
                }
            }
            all_ok
        }
        Err(e) => {
            match e.downcast_ref::<RemoteError>() {
                Some(re) if re.code == ErrorCode::BridgeOffline => {
                    println!("{} not restarted: {}", yellow("!"), re.message);
                }
                _ => println!("{} restart failed: {e:#}", yellow("!")),
            }
            false
        }
    }
}
