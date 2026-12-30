//! Start the notification-area icon (and so the agent) when the user logs on to
//! Windows: a value under `HKCU\...\Run`, which needs no administrator rights.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, bail};

const RUN_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = "paddock";
/// The notification-area program, next to `paddock-agent.exe`.
pub const TRAY_EXE: &str = if cfg!(windows) {
    "paddock-tray.exe"
} else {
    "paddock-tray"
};

/// `paddock-tray(.exe)` in the folder of the running program.
pub fn tray_exe() -> anyhow::Result<PathBuf> {
    let me = std::env::current_exe().context("cannot find the running program")?;
    let dir = me.parent().context("the running program has no folder")?;
    Ok(dir.join(TRAY_EXE))
}

/// The command started at logon, if any.
pub fn current() -> anyhow::Result<Option<String>> {
    if !cfg!(windows) {
        return Ok(None);
    }
    let out = reg(&["query", RUN_KEY, "/v", VALUE])?;
    if !out.status.success() {
        return Ok(None);
    }
    Ok(parse_query(&String::from_utf8_lossy(&out.stdout)))
}

/// The command in `reg query` output:
/// `    paddock    REG_SZ    "C:\...\paddock-tray.exe"`.
fn parse_query(text: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let (name, value) = l.trim().split_once("REG_SZ")?;
        (name.trim().eq_ignore_ascii_case(VALUE)).then(|| value.trim().to_string())
    })
}

/// Start `exe` at each logon.
pub fn enable(exe: &Path) -> anyhow::Result<()> {
    if !cfg!(windows) {
        bail!("starting at logon is only for Windows");
    }
    if !exe.is_file() {
        bail!("{} does not exist", exe.display());
    }
    let cmd = format!("\"{}\"", exe.display());
    let out = reg(&[
        "add", RUN_KEY, "/v", VALUE, "/t", "REG_SZ", "/d", &cmd, "/f",
    ])?;
    if !out.status.success() {
        bail!(
            "cannot write {RUN_KEY}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// Stop starting at logon.
pub fn disable() -> anyhow::Result<()> {
    if !cfg!(windows) || current()?.is_none() {
        return Ok(());
    }
    let out = reg(&["delete", RUN_KEY, "/v", VALUE, "/f"])?;
    if !out.status.success() {
        bail!(
            "cannot remove {VALUE} from {RUN_KEY}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

fn reg(args: &[&str]) -> anyhow::Result<std::process::Output> {
    let mut cmd = Command::new("reg");
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.output().context("cannot run reg.exe")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_command_from_reg_query() {
        let out = "\r\nHKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run\r\n    paddock    REG_SZ    \"C:\\Tools\\paddock\\paddock-tray.exe\"\r\n\r\n";
        assert_eq!(
            parse_query(out).as_deref(),
            Some(r#""C:\Tools\paddock\paddock-tray.exe""#)
        );
        assert_eq!(parse_query("    Other    REG_SZ    x\r\n"), None);
        assert_eq!(parse_query(""), None);
    }
}
