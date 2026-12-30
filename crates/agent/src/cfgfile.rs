//! server.cfg as the app's editor reads and saves it, with the versions it replaced.

use std::path::{Path, PathBuf};

use paddock_core::manifest::Hash;
use paddock_core::proto::{CfgVersion, ErrorCode};

use crate::store::AgentError;

const KEEP: usize = 30;
const MAX_SIZE: usize = 1024 * 1024;

fn io(e: impl std::fmt::Display) -> AgentError {
    AgentError::new(ErrorCode::Io, e.to_string())
}

/// The text of the server's server.cfg and its hash.
pub fn read(data: &Path) -> Result<(String, Hash), AgentError> {
    let path = data.join("server.cfg");
    let bytes =
        std::fs::read(&path).map_err(|e| io(format!("cannot read {}: {e}", path.display())))?;
    let hash = Hash::of(&bytes);
    let text = String::from_utf8(bytes)
        .map_err(|_| AgentError::new(ErrorCode::BadRequest, "server.cfg is not UTF-8 text"))?;
    Ok((text, hash))
}

/// Where the previous versions of one server's server.cfg are kept.
pub fn history_dir(data_dir: &Path, server: &str) -> PathBuf {
    data_dir.join("cfg-history").join(server)
}

/// The kept versions, newest first.
pub fn history(dir: &Path) -> Vec<CfgVersion> {
    let mut out: Vec<CfgVersion> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let ms: u64 = name.strip_suffix(".cfg")?.parse().ok()?;
            Some(CfgVersion {
                id: ms.to_string(),
                saved_ms: ms,
                size: e.metadata().ok()?.len(),
            })
        })
        .collect();
    out.sort_by_key(|v| std::cmp::Reverse(v.saved_ms));
    out
}

pub fn version(dir: &Path, id: &str) -> Result<String, AgentError> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_digit()) {
        return Err(AgentError::new(ErrorCode::BadRequest, "invalid version id"));
    }
    std::fs::read_to_string(dir.join(format!("{id}.cfg"))).map_err(|_| {
        AgentError::new(
            ErrorCode::NotFound,
            format!("no version {id} of server.cfg"),
        )
    })
}

/// Replace server.cfg with `text`, if it is still the version whose hash is
/// `expected`. The replaced version goes to server.cfg.bak and to the history.
pub fn save(data: &Path, dir: &Path, text: &str, expected: Hash) -> Result<Hash, AgentError> {
    if text.len() > MAX_SIZE {
        return Err(AgentError::new(
            ErrorCode::BadRequest,
            "server.cfg is limited to 1 MiB",
        ));
    }
    let path = data.join("server.cfg");
    let current =
        std::fs::read(&path).map_err(|e| io(format!("cannot read {}: {e}", path.display())))?;
    if Hash::of(&current) != expected {
        return Err(AgentError::new(
            ErrorCode::RemoteChanged,
            "server.cfg changed on the PC since it was opened: open it again",
        ));
    }
    if current == text.as_bytes() {
        return Ok(expected);
    }
    std::fs::create_dir_all(dir).map_err(io)?;
    let now = crate::bridge::now_ms();
    let latest = history(dir)
        .first()
        .and_then(|v| std::fs::read(dir.join(format!("{}.cfg", v.id))).ok());
    if latest.as_deref() != Some(&current[..]) {
        std::fs::write(dir.join(format!("{now}.cfg")), &current).map_err(io)?;
    }
    for old in history(dir).iter().skip(KEEP) {
        let _ = std::fs::remove_file(dir.join(format!("{}.cfg", old.id)));
    }
    std::fs::write(data.join("server.cfg.bak"), &current).map_err(io)?;
    paddock_core::fsutil::write_atomic(&path, text.as_bytes()).map_err(io)?;
    Ok(Hash::of(text.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_checks_the_version_and_keeps_the_old_one() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("data");
        let dir = tmp.path().join("hist");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("server.cfg"), "ensure a\r\n").unwrap();

        let (text, hash) = read(&data).unwrap();
        assert_eq!(text, "ensure a\r\n");
        let stale = Hash::of(b"other");
        assert_eq!(
            save(&data, &dir, "x", stale).unwrap_err().code,
            ErrorCode::RemoteChanged
        );

        let h2 = save(&data, &dir, "ensure a\r\nensure b\r\n", hash).unwrap();
        assert_eq!(
            read(&data).unwrap(),
            ("ensure a\r\nensure b\r\n".to_string(), h2)
        );
        assert_eq!(
            std::fs::read_to_string(data.join("server.cfg.bak")).unwrap(),
            "ensure a\r\n"
        );
        let h = history(&dir);
        assert_eq!(h.len(), 1);
        assert_eq!(version(&dir, &h[0].id).unwrap(), "ensure a\r\n");
        assert_eq!(
            save(&data, &dir, "ensure a\r\nensure b\r\n", h2).unwrap(),
            h2
        );
        assert_eq!(history(&dir).len(), 1);
        assert!(version(&dir, "../x").is_err());
        assert_eq!(version(&dir, "1").unwrap_err().code, ErrorCode::NotFound);
    }
}
