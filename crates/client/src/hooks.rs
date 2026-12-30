//! Commands run before a push (builds).

use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::mpsc;

use anyhow::{Context, bail};

/// Run each command through the system shell in `dir`, with the terminal attached.
/// `on_start` is told about each command before it runs.
pub fn run(commands: &[String], dir: &Path, mut on_start: impl FnMut(&str)) -> anyhow::Result<()> {
    for cmd in commands {
        if cmd.trim().is_empty() {
            continue;
        }
        on_start(cmd);
        let status = shell(cmd)
            .current_dir(dir)
            .status()
            .with_context(|| format!("cannot run `{cmd}`"))?;
        check(cmd, status)?;
    }
    Ok(())
}

/// What [`run_captured`] reports.
pub enum HookEvent<'a> {
    Start(&'a str),
    /// One line of the command's output (stdout and stderr together).
    Output(&'a str),
}

/// Like [`run`], with the output collected line by line instead of going to a
/// terminal (for the app).
pub fn run_captured(
    commands: &[String],
    dir: &Path,
    mut on_event: impl FnMut(HookEvent<'_>),
) -> anyhow::Result<()> {
    for cmd in commands {
        if cmd.trim().is_empty() {
            continue;
        }
        on_event(HookEvent::Start(cmd));
        let mut child = shell(cmd)
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("cannot run `{cmd}`"))?;
        let (tx, rx) = mpsc::channel::<String>();
        let readers: Vec<_> = [
            child
                .stdout
                .take()
                .map(|o| Box::new(o) as Box<dyn Read + Send>),
            child
                .stderr
                .take()
                .map(|e| Box::new(e) as Box<dyn Read + Send>),
        ]
        .into_iter()
        .flatten()
        .map(|r| {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(r).lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            })
        })
        .collect();
        drop(tx);
        for line in rx {
            on_event(HookEvent::Output(&line));
        }
        for r in readers {
            let _ = r.join();
        }
        let status = child
            .wait()
            .with_context(|| format!("cannot run `{cmd}`"))?;
        check(cmd, status)?;
    }
    Ok(())
}

fn check(cmd: &str, status: ExitStatus) -> anyhow::Result<()> {
    if status.success() {
        return Ok(());
    }
    match status.code() {
        Some(code) => bail!("`{cmd}` failed (exit code {code}); nothing was pushed"),
        None => bail!("`{cmd}` was interrupted; nothing was pushed"),
    }
}

#[cfg(windows)]
fn shell(cmd: &str) -> Command {
    let mut c = Command::new("cmd");
    c.args(["/C", cmd]);
    c
}

#[cfg(not(windows))]
fn shell(cmd: &str) -> Command {
    let mut c = Command::new("sh");
    c.args(["-c", cmd]);
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_output_and_failure() {
        let dir = std::env::temp_dir();
        let mut lines = Vec::new();
        run_captured(&["echo one && echo two 1>&2".into()], &dir, |e| {
            if let HookEvent::Output(l) = e {
                lines.push(l.to_string());
            }
        })
        .unwrap();
        lines.sort();
        assert_eq!(lines, ["one", "two"]);
        let err = run_captured(&["exit 3".into()], &dir, |_| {}).unwrap_err();
        assert!(err.to_string().contains("exit code 3"), "{err}");
    }
}
