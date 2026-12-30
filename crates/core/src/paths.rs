//! Paths as they travel on the wire, and the checks that keep them valid on Windows.
//!
//! A wire path is relative, uses `/` as separator and is NFC-normalized, so that the
//! same file name typed on macOS (often NFD) and on Windows (usually NFC) compares equal.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// Windows' classic MAX_PATH. FXServer and many tools still choke past it.
pub const WINDOWS_MAX_PATH: usize = 260;

/// Characters Windows refuses in a file name (besides control characters and `/`).
pub const WINDOWS_FORBIDDEN: &[char] = &['<', '>', ':', '"', '\\', '|', '?', '*'];

const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "COM¹", "COM²", "COM³", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6",
    "LPT7", "LPT8", "LPT9", "LPT¹", "LPT²", "LPT³",
];

pub fn nfc(s: &str) -> String {
    s.nfc().collect()
}

/// Convert a relative filesystem path to its wire form. `None` if it is not valid UTF-8
/// or not a plain relative path.
pub fn to_wire(rel: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(s) => parts.push(nfc(s.to_str()?)),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Convert a wire path to a filesystem path under `root`. The caller must have
/// validated it with [`validate_wire_path`] first.
pub fn from_wire(root: &Path, wire: &str) -> PathBuf {
    let mut p = root.to_path_buf();
    for part in wire.split('/') {
        p.push(part);
    }
    p
}

/// Length of `s` in UTF-16 code units, which is how Windows counts path length.
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// Why a path would not survive the trip to Windows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NameIssue {
    /// A character Windows forbids in file names.
    ForbiddenChar { ch: char },
    /// A reserved device name such as `CON` or `NUL` (with or without extension).
    Reserved { name: String },
    /// A component ending with a dot or a space, which Windows silently strips.
    TrailingDotOrSpace { component: String },
    /// The full path on the server would exceed MAX_PATH.
    TooLong { len: usize, max: usize },
    /// Two paths differ only by case; Windows would merge them.
    CaseCollision { other: String },
    /// Two names normalize to the same NFC form (accents encoded differently).
    NormalizationCollision { other: String },
    /// The name is not valid UTF-8.
    NotUtf8,
    /// Symbolic links are not synchronized.
    Symlink,
}

impl std::fmt::Display for NameIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            NameIssue::ForbiddenChar { ch } => {
                write!(f, "character {ch:?} is not allowed in Windows file names")
            }
            NameIssue::Reserved { name } => write!(f, "{name:?} is a reserved name on Windows"),
            NameIssue::TrailingDotOrSpace { component } => {
                write!(
                    f,
                    "{component:?} ends with a dot or a space (stripped by Windows)"
                )
            }
            NameIssue::TooLong { len, max } => {
                write!(
                    f,
                    "path would be {len} characters long on the server (max {max})"
                )
            }
            NameIssue::CaseCollision { other } => {
                write!(
                    f,
                    "differs only by case from {other:?} (same file on Windows)"
                )
            }
            NameIssue::NormalizationCollision { other } => {
                write!(f, "same name as {other:?} once accents are normalized")
            }
            NameIssue::NotUtf8 => write!(f, "name is not valid UTF-8"),
            NameIssue::Symlink => write!(f, "symbolic link (not synchronized)"),
        }
    }
}

/// A path together with what is wrong with it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathProblem {
    pub path: String,
    pub issue: NameIssue,
}

impl PathProblem {
    /// Symlinks are skipped with a warning; everything else blocks a push.
    pub fn is_blocking(&self) -> bool {
        !matches!(self.issue, NameIssue::Symlink)
    }
}

/// Check one wire path component by component against Windows naming rules.
pub fn windows_name_issues(wire: &str) -> Vec<NameIssue> {
    let mut issues = Vec::new();
    for comp in wire.split('/') {
        if let Some(ch) = comp
            .chars()
            .find(|c| WINDOWS_FORBIDDEN.contains(c) || (*c as u32) < 32)
        {
            issues.push(NameIssue::ForbiddenChar { ch });
        }
        if comp.ends_with('.') || comp.ends_with(' ') {
            issues.push(NameIssue::TrailingDotOrSpace {
                component: comp.to_string(),
            });
        }
        let stem = comp.split('.').next().unwrap_or("").trim_end_matches(' ');
        if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
            issues.push(NameIssue::Reserved {
                name: comp.to_string(),
            });
        }
    }
    issues
}

/// Full length on the server of `root/wire`, in UTF-16 units.
pub fn server_path_len(root_len: usize, wire: &str) -> usize {
    root_len + 1 + utf16_len(wire)
}

/// Find paths that collide once case is folded (Windows is case-insensitive).
pub fn case_collisions<'a>(paths: impl IntoIterator<Item = &'a str>) -> Vec<PathProblem> {
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    let mut out = Vec::new();
    for p in paths {
        let key = p.to_lowercase();
        if let Some(other) = seen.get(&key) {
            out.push(PathProblem {
                path: p.to_string(),
                issue: NameIssue::CaseCollision {
                    other: other.to_string(),
                },
            });
        } else {
            seen.insert(key, p);
        }
    }
    out
}

/// Validate a wire path received from the network before touching the disk with it.
/// Rejects anything that could escape the destination directory or that Windows
/// cannot store.
pub fn validate_wire_path(wire: &str) -> Result<(), String> {
    if wire.is_empty() {
        return Err("empty path".into());
    }
    if wire.starts_with('/') || wire.contains('\\') || wire.contains('\0') {
        return Err(format!("invalid path {wire:?}"));
    }
    for comp in wire.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(format!("invalid path {wire:?}"));
        }
    }
    if let Some(issue) = windows_name_issues(wire).into_iter().next() {
        return Err(format!("{wire:?}: {issue}"));
    }
    if nfc(wire) != wire {
        return Err(format!("{wire:?} is not NFC-normalized"));
    }
    Ok(())
}

/// Is this a valid server id (`sandbox`, `rp-dev`)? Ids name folders on the PC
/// and travel on the wire, so they stay short and plain.
pub fn valid_server_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 40
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && !id.starts_with('-')
}

/// A server id made from a folder name: `Sandbox RP` → `sandbox-rp`.
pub fn server_id_from(name: &str) -> String {
    let mut id = String::new();
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            id.push(c.to_ascii_lowercase());
        } else if c == '_' {
            id.push('_');
        } else if !id.ends_with('-') {
            id.push('-');
        }
    }
    let id: String = id.trim_matches('-').chars().take(40).collect();
    let id = id.trim_end_matches('-').to_string();
    if id.is_empty() { "server".into() } else { id }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_paths_are_nfc_with_slashes() {
        let nfd = "e\u{301}te\u{301}/caf\u{e9}.lua";
        let wire = to_wire(Path::new(nfd)).unwrap();
        assert_eq!(wire, "\u{e9}t\u{e9}/caf\u{e9}.lua");
        assert_eq!(to_wire(Path::new("../x")), None);
        assert_eq!(to_wire(Path::new("./a/b")).unwrap(), "a/b");
    }

    #[test]
    fn windows_names() {
        assert!(windows_name_issues("client/main.lua").is_empty());
        assert!(windows_name_issues("[cat]/res/fxmanifest.lua").is_empty());
        assert!(matches!(
            windows_name_issues("a/what?.lua")[0],
            NameIssue::ForbiddenChar { ch: '?' }
        ));
        assert!(matches!(
            windows_name_issues("a/con.txt")[0],
            NameIssue::Reserved { .. }
        ));
        assert!(matches!(
            windows_name_issues("NUL")[0],
            NameIssue::Reserved { .. }
        ));
        assert!(windows_name_issues("console.lua").is_empty());
        assert!(matches!(
            windows_name_issues("dir./x")[0],
            NameIssue::TrailingDotOrSpace { .. }
        ));
        assert!(matches!(
            windows_name_issues("a:b")[0],
            NameIssue::ForbiddenChar { ch: ':' }
        ));
    }

    #[test]
    fn collisions_and_lengths() {
        let c = case_collisions(["a/Main.lua", "a/main.lua", "b.lua"]);
        assert_eq!(c.len(), 1);
        assert_eq!(server_path_len(10, "a.lua"), 10 + 1 + 5);
    }

    #[test]
    fn server_ids() {
        assert_eq!(server_id_from("Sandbox"), "sandbox");
        assert_eq!(server_id_from("Sandbox RP (dev)"), "sandbox-rp-dev");
        assert_eq!(server_id_from("éé"), "server");
        assert!(valid_server_id("sandbox-rp_2"));
        assert!(!valid_server_id("../x"));
        assert!(!valid_server_id("Sandbox"));
        assert!(!valid_server_id(""));
    }

    #[test]
    fn rejects_escapes() {
        assert!(validate_wire_path("../etc/passwd").is_err());
        assert!(validate_wire_path("a/../../b").is_err());
        assert!(validate_wire_path("/abs").is_err());
        assert!(validate_wire_path("a\\b").is_err());
        assert!(validate_wire_path("a//b").is_err());
        assert!(validate_wire_path("C:/x").is_err());
        assert!(validate_wire_path("ok/fine.lua").is_ok());
    }
}
