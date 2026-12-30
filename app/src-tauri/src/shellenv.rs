//! Take PATH from the user's login shell (macOS apps don't inherit it).

use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

const MARK: &str = "__PADDOCK_PATH__";

pub fn import_login_path() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".into());
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let out = Command::new(shell)
            .args(["-ilc", &format!("printf '{MARK}%s{MARK}' \"$PATH\"")])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output();
        let _ = tx.send(out);
    });
    // A broken shell profile must not keep the app from starting.
    let Ok(Ok(out)) = rx.recv_timeout(Duration::from_secs(3)) else {
        return;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut parts = text.split(MARK);
    if let (Some(_), Some(path)) = (parts.next(), parts.next())
        && !path.trim().is_empty()
    {
        // SAFETY: called at startup, before any other thread reads the environment.
        unsafe { std::env::set_var("PATH", path) };
    }
}
