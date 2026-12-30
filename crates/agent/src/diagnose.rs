//! What a server needs to work with Paddock, checked on the PC.

use std::net::SocketAddr;

use paddock_core::proto::{Check, CheckStatus, RunState};

use crate::bridge::{self, Bridge};
use crate::cfgfile;
use crate::config::ServerConfig;
use crate::runtime::{self, Observed};

const RECENT_MS: u64 = 10 * 60 * 1000;

fn check(id: &str, status: CheckStatus, detail: impl Into<Option<String>>) -> Check {
    Check {
        id: id.into(),
        status,
        detail: detail.into(),
    }
}

/// Blocking: reads files and tries the game ports of a stopped server.
pub fn run(s: &ServerConfig, bridge: &Bridge, seen: &Observed, listen: SocketAddr) -> Vec<Check> {
    use CheckStatus::{Fail, Ok, Warn};
    let mut out = Vec::new();
    let data_shown = s.data.display().to_string();
    if !s.data.is_dir() {
        out.push(check("data_dir", Fail, data_shown));
        return out;
    }
    out.push(check("data_dir", Ok, data_shown));

    let cfg = cfgfile::read(&s.data);
    match &cfg {
        Result::Ok(_) => out.push(check("server_cfg", Ok, None)),
        Err(e) => out.push(check("server_cfg", Fail, e.message.clone())),
    }

    match bridge::install_problem(&s.data, listen, bridge.token()) {
        None => out.push(check(
            "bridge_files",
            Ok,
            bridge::bridge_dir(&s.data).display().to_string(),
        )),
        Some(p) => out.push(check("bridge_files", Fail, p)),
    }

    if let Result::Ok((text, _)) = &cfg {
        let missing: Vec<String> = bridge::cfg_lines()
            .into_iter()
            .filter(|want| !text.lines().any(|l| l.trim() == want))
            .collect();
        if missing.is_empty() {
            out.push(check("cfg_bridge", Ok, None));
        } else {
            out.push(check("cfg_bridge", Fail, missing.join("\n")));
        }
    }

    match &s.fxserver {
        Some(exe) if exe.is_file() => out.push(check("fxserver", Ok, exe.display().to_string())),
        Some(exe) => out.push(check("fxserver", Fail, exe.display().to_string())),
        None => out.push(check("fxserver", Warn, None)),
    }
    if let Some(txdata) = &s.txdata {
        let profile = txdata.join(&s.profile);
        let status = if profile.is_dir() { Ok } else { Warn };
        out.push(check(
            "txadmin_profile",
            status,
            profile.display().to_string(),
        ));
    }

    let running = seen.run != RunState::Stopped;
    let online = bridge.online();
    out.push(check(
        "bridge_online",
        match (running, online) {
            (_, true) => Ok,
            (true, false) => Fail,
            (false, false) => Warn,
        },
        None,
    ));

    let ports = runtime::game_ports(&s.data);
    let shown = ports
        .iter()
        .map(u16::to_string)
        .collect::<Vec<_>>()
        .join(", ");
    if running {
        out.push(check("game_ports", Ok, shown));
    } else {
        let taken: Vec<String> = ports
            .iter()
            .filter(|p| std::net::TcpListener::bind(("0.0.0.0", **p)).is_err())
            .map(u16::to_string)
            .collect();
        if taken.is_empty() {
            out.push(check("game_ports", Ok, shown));
        } else {
            out.push(check("game_ports", Fail, taken.join(", ")));
        }
    }

    let since = bridge::now_ms().saturating_sub(RECENT_MS);
    let (_, hitches) = bridge.perf.snapshot();
    let recent: Vec<_> = hitches.iter().filter(|h| h.ts_ms >= since).collect();
    match recent.iter().map(|h| h.ms).max() {
        None => out.push(check("hitches", Ok, None)),
        Some(longest) => out.push(check(
            "hitches",
            Warn,
            format!("{} {longest}", recent.len()),
        )),
    }
    out
}
