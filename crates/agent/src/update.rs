//! Self-update from the GitHub releases of the repository the agent was built
//! from (`PADDOCK_REPO`, set by the release workflow; local builds do not
//! update). The release's `agent-windows.json` lists the executables with their
//! signature; each is checked against [`paddock_core::UPDATE_PUBLIC_KEY`], and
//! must have been signed under its own name and for the announced version
//! (so an older release cannot be passed off as a newer one), before it
//! replaces the running one.
//!
//! The FiveM servers keep running across the restart: they write to their log
//! file, not to the agent, and the new agent picks them up from `run.json`.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, bail};
use base64::Engine;
use serde::Deserialize;

/// `owner/repo`, when built by the release workflow.
pub const REPO: Option<&str> = option_env!("PADDOCK_REPO");
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
/// What an update replaces, next to the running executable.
pub const FILES: [&str; 2] = ["paddock-agent.exe", "paddock-tray.exe"];
const MAX_FILE: u64 = 128 << 20;

#[derive(Debug, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub files: Vec<ManifestFile>,
}

#[derive(Debug, Deserialize)]
pub struct ManifestFile {
    pub name: String,
    pub url: String,
    pub signature: String,
}

/// Whether `candidate` (`x.y.z`, an optional `v`) is newer than `current`.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    match (parse(candidate), parse(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

fn parse(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut it = core.split('.').map(|n| n.parse::<u64>().ok());
    let v = (it.next()??, it.next()??, it.next()??);
    it.next().is_none().then_some(v)
}

/// Check `data` against a Tauri-style signature (base64 of a minisign
/// signature) made by `public_key` for a file called `name` of `version`.
pub fn verify(
    data: &[u8],
    signature: &str,
    name: &str,
    version: &str,
    public_key: &str,
) -> anyhow::Result<()> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let key = String::from_utf8(b64.decode(public_key.trim())?)?;
    let key = minisign_verify::PublicKey::decode(&key).context("bad public key")?;
    let sig = String::from_utf8(b64.decode(signature.trim()).context("bad signature")?)?;
    let sig = minisign_verify::Signature::decode(&sig).context("bad signature")?;
    key.verify(data, &sig, true)
        .context("signature does not match")?;
    // The trusted comment is covered by the signature: the file must have been
    // signed under this name and version, so neither another file of the
    // release nor an older release can stand in for it.
    let field = |key: &str| {
        sig.trusted_comment()
            .split('\t')
            .find_map(|f| f.strip_prefix(key))
            .map(str::to_owned)
    };
    let signed_as = field("file:");
    if signed_as.as_deref() != Some(name) {
        bail!(
            "{name}: signed as {}",
            signed_as.as_deref().unwrap_or("an unnamed file")
        );
    }
    let signed_for = field("version:");
    if signed_for.as_deref().map(|v| v.trim_start_matches('v'))
        != Some(version.trim_start_matches('v'))
    {
        bail!(
            "{name}: signed for version {}, announced {version}",
            signed_for.as_deref().unwrap_or("(none)")
        );
    }
    Ok(())
}

// ring, as for the link to the Mac (see paddock_core::tls): it builds on Windows
// without cmake/nasm. What is downloaded is checked by its signature anyway.
#[allow(deprecated)]
fn http() -> ureq::Agent {
    let provider = Arc::new(tokio_rustls::rustls::crypto::ring::default_provider());
    let tls = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .root_certs(ureq::tls::RootCerts::WebPki)
        .unversioned_rustls_crypto_provider(provider)
        .build();
    ureq::Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(Duration::from_secs(300)))
        .user_agent(format!("paddock-agent/{VERSION}"))
        .build()
        .into()
}

fn get(agent: &ureq::Agent, url: &str, limit: u64) -> anyhow::Result<Vec<u8>> {
    let mut res = agent
        .get(url)
        .call()
        .with_context(|| format!("GET {url}"))?;
    Ok(res.body_mut().with_config().limit(limit).read_to_vec()?)
}

/// The latest release's manifest, if it is newer than this agent (blocking).
pub fn check(repo: &str) -> anyhow::Result<Option<Manifest>> {
    let url = format!("https://github.com/{repo}/releases/latest/download/agent-windows.json");
    let m: Manifest =
        serde_json::from_slice(&get(&http(), &url, 1 << 20)?).context("agent-windows.json")?;
    Ok(is_newer(&m.version, VERSION).then_some(m))
}

/// Download every file of the update and check its signature (blocking).
pub fn download(m: &Manifest) -> anyhow::Result<Vec<(String, Vec<u8>)>> {
    let agent = http();
    FILES
        .iter()
        .map(|&name| {
            let f = m
                .files
                .iter()
                .find(|f| f.name == name)
                .with_context(|| format!("{name} missing from the release"))?;
            if !f.url.starts_with("https://") {
                bail!("{name}: not an https address");
            }
            let data = get(&agent, &f.url, MAX_FILE)?;
            verify(
                &data,
                &f.signature,
                name,
                &m.version,
                paddock_core::UPDATE_PUBLIC_KEY,
            )?;
            Ok((name.to_string(), data))
        })
        .collect()
}

/// Put the files in `dir`. A running executable cannot be overwritten on
/// Windows but can be renamed: each one is moved aside to `<name>.old`, removed
/// at the next start by [`cleanup`]. Undone if any file fails.
pub fn install(dir: &Path, files: &[(String, Vec<u8>)]) -> anyhow::Result<()> {
    for (name, data) in files {
        let new = dir.join(format!("{name}.new"));
        std::fs::write(&new, data).with_context(|| format!("writing {}", new.display()))?;
    }
    let mut done: Vec<(PathBuf, Option<PathBuf>)> = Vec::new();
    for (name, _) in files {
        let (dest, new) = (dir.join(name), dir.join(format!("{name}.new")));
        let result = (|| -> anyhow::Result<Option<PathBuf>> {
            let old = if dest.exists() {
                let old = aside(dir, name);
                std::fs::rename(&dest, &old)
                    .with_context(|| format!("moving {} aside", dest.display()))?;
                Some(old)
            } else {
                None
            };
            if let Err(e) = std::fs::rename(&new, &dest) {
                if let Some(old) = &old {
                    let _ = std::fs::rename(old, &dest);
                }
                return Err(e).with_context(|| format!("installing {}", dest.display()));
            }
            Ok(old)
        })();
        match result {
            Ok(old) => done.push((dest, old)),
            Err(e) => {
                for (dest, old) in done.into_iter().rev() {
                    if let Some(old) = old {
                        let _ = std::fs::remove_file(&dest);
                        let _ = std::fs::rename(old, &dest);
                    }
                }
                for (name, _) in files {
                    let _ = std::fs::remove_file(dir.join(format!("{name}.new")));
                }
                return Err(e);
            }
        }
    }
    Ok(())
}

/// A free `<name>.old` path (an earlier one may still be held by a process).
fn aside(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(format!("{name}.old"));
    if !first.exists() || std::fs::remove_file(&first).is_ok() {
        return first;
    }
    (1..)
        .map(|i| dir.join(format!("{name}.old{i}")))
        .find(|p| !p.exists() || std::fs::remove_file(p).is_ok())
        .unwrap_or(first)
}

/// Remove what an earlier update left (best effort: a file still in use stays).
pub fn cleanup(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let ours = FILES
            .iter()
            .any(|f| name.starts_with(&format!("{f}.old")) || name == format!("{f}.new"));
        if ours {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// Check, download and install next to the running executable. Returns the
/// version installed, `None` when already up to date (blocking).
pub fn update_now(repo: &str) -> anyhow::Result<Option<String>> {
    let Some(m) = check(repo)? else {
        return Ok(None);
    };
    let files = download(&m)?;
    let exe = std::env::current_exe()?;
    install(
        exe.parent().context("no folder for the executable")?,
        &files,
    )?;
    Ok(Some(m.version))
}

#[cfg(test)]
mod tests {
    use super::*;

    // A throwaway key pair, and "paddock test payload\n" signed as paddock-tray.exe
    // version 0.2.0 by `tauri signer sign --app-version` (as the release workflow does).
    const KEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEY2QzU3MzUxNDMyMUQzOEUKUldTTzB5RkRVWFBGOXJlV0RSd1BwdEFoL3pQU2sxUnpBc1B1bGNZLzEyVzIvL1ArRUFPTnlFWkcK";
    const SIG: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVTTzB5RkRVWFBGOWxRS1A1Nnh5cHZMeTVxR0QvZyt1WXFYQlRGM0NiT21sb3JValRQQ2VuMlp0dVk5KzI5UUtlbnFLRFAxOUtCdE9rVnRRcy8xbHFiYUt4bGNmN1dOcVFVPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk4NjQ1Nzk5CWZpbGU6cGFkZG9jay10cmF5LmV4ZQl2ZXJzaW9uOjAuMi4wCmwxNFBjeVB5VEFZcGxGMTBBb1FsQmh5anZyR2k1emVWaGRxZ2E4TlVFaGovam01MldIb3lsUjY2b2FOOTJCWXpjb1RvSnJKNThIR2pNS1ZXZ1M4dER3PT0K";
    const DATA: &[u8] = b"paddock test payload\n";

    #[test]
    fn versions_compare() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("v1.0.0", "0.9.9"));
        assert!(is_newer("0.10.0", "0.9.0"));
        assert!(!is_newer("0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("garbage", "0.1.0"));
        assert!(!is_newer("1.2", "0.1.0"));
    }

    #[test]
    fn signature_is_checked_with_its_file_name() {
        verify(DATA, SIG, "paddock-tray.exe", "0.2.0", KEY).unwrap();
        verify(DATA, SIG, "paddock-tray.exe", "v0.2.0", KEY).unwrap();
        assert!(verify(b"tampered\n", SIG, "paddock-tray.exe", "0.2.0", KEY).is_err());
        // A valid signature for another file of the release is refused.
        assert!(verify(DATA, SIG, "paddock-agent.exe", "0.2.0", KEY).is_err());
        // An older release announced as a newer one is refused.
        assert!(verify(DATA, SIG, "paddock-tray.exe", "0.3.0", KEY).is_err());
        // Signed by another key: the release key here.
        assert!(
            verify(
                DATA,
                SIG,
                "paddock-tray.exe",
                "0.2.0",
                paddock_core::UPDATE_PUBLIC_KEY
            )
            .is_err()
        );
    }

    #[test]
    fn install_moves_the_old_files_aside_and_cleanup_removes_them() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("paddock-agent.exe"), "old agent").unwrap();
        std::fs::write(d.join("paddock-tray.exe"), "old tray").unwrap();
        let files = vec![
            ("paddock-agent.exe".to_string(), b"new agent".to_vec()),
            ("paddock-tray.exe".to_string(), b"new tray".to_vec()),
        ];
        install(d, &files).unwrap();
        assert_eq!(
            std::fs::read(d.join("paddock-agent.exe")).unwrap(),
            b"new agent"
        );
        assert_eq!(
            std::fs::read(d.join("paddock-tray.exe")).unwrap(),
            b"new tray"
        );
        assert_eq!(
            std::fs::read(d.join("paddock-tray.exe.old")).unwrap(),
            b"old tray"
        );
        // A second update while the first old copy is kept.
        install(d, &files).unwrap();
        cleanup(d);
        let mut left: Vec<_> = std::fs::read_dir(d)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        left.sort();
        assert_eq!(left, ["paddock-agent.exe", "paddock-tray.exe"]);
    }
}
