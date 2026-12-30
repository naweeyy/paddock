//! Directory scanning: every synchronized file with the blake3 hash of its content.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Context;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use walkdir::WalkDir;

use crate::filter::Filter;
use crate::paths::{self, NameIssue, PathProblem};

/// A blake3 content hash.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash(pub [u8; 32]);

impl Hash {
    pub fn of(data: &[u8]) -> Self {
        Hash(*blake3::hash(data).as_bytes())
    }

    pub fn to_hex(&self) -> String {
        hex::encode(self.0)
    }

    pub fn from_hex(s: &str) -> anyhow::Result<Self> {
        let mut out = [0u8; 32];
        hex::decode_to_slice(s, &mut out).with_context(|| format!("invalid hash {s:?}"))?;
        Ok(Hash(out))
    }

    /// First 10 hex digits, for display.
    pub fn short(&self) -> String {
        self.to_hex()[..10].to_string()
    }
}

impl From<blake3::Hash> for Hash {
    fn from(h: blake3::Hash) -> Self {
        Hash(*h.as_bytes())
    }
}

impl std::fmt::Debug for Hash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Hash({})", self.short())
    }
}

impl std::fmt::Display for Hash {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl Serialize for Hash {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for Hash {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Hash::from_hex(&s).map_err(serde::de::Error::custom)
    }
}

/// One synchronized file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub hash: Hash,
    pub size: u64,
}

/// The state of a directory: wire path → content.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub files: BTreeMap<String, Entry>,
}

impl Manifest {
    /// A hash of the whole manifest, used to detect that a side changed.
    pub fn digest(&self) -> Hash {
        let mut h = blake3::Hasher::new();
        for (path, e) in &self.files {
            h.update(path.as_bytes());
            h.update(&[0]);
            h.update(&e.hash.0);
            h.update(&e.size.to_le_bytes());
        }
        h.finalize().into()
    }

    pub fn total_size(&self) -> u64 {
        self.files.values().map(|e| e.size).sum()
    }

    pub fn get(&self, path: &str) -> Option<&Entry> {
        self.files.get(path)
    }

    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

pub fn hash_file(path: &Path) -> io::Result<Hash> {
    let mut f = fs::File::open(path)?;
    let mut h = blake3::Hasher::new();
    h.update_reader(&mut f)?;
    Ok(h.finalize().into())
}

/// Cache of hashes keyed by (size, mtime), so a rescan only rehashes changed files.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct HashCache {
    entries: HashMap<String, CacheEntry>,
    #[serde(skip)]
    touched: HashSet<String>,
    #[serde(skip)]
    dirty: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct CacheEntry {
    size: u64,
    mtime_ns: i64,
    hash: Hash,
}

/// Files modified less than this long ago are hashed but not cached: their mtime
/// might not change again if they are rewritten within the same clock tick.
const RACY_WINDOW_NS: i64 = 2_000_000_000;

impl HashCache {
    /// Load a cache file; a missing or unreadable cache simply starts empty.
    pub fn load(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    /// Save the cache, dropping entries for files that were not seen in the last scan.
    pub fn save(&mut self, path: &Path) -> anyhow::Result<()> {
        let before = self.entries.len();
        let touched = std::mem::take(&mut self.touched);
        self.entries.retain(|k, _| touched.contains(k));
        if !self.dirty && self.entries.len() == before {
            return Ok(());
        }
        let data = serde_json::to_vec(&self)?;
        crate::fsutil::write_atomic(path, &data)?;
        self.dirty = false;
        Ok(())
    }

    fn get_or_hash(
        &mut self,
        wire: &str,
        path: &Path,
        size: u64,
        mtime_ns: i64,
    ) -> io::Result<Hash> {
        self.touched.insert(wire.to_string());
        if let Some(e) = self.entries.get(wire)
            && e.size == size
            && e.mtime_ns == mtime_ns
        {
            return Ok(e.hash);
        }
        let hash = hash_file(path)?;
        if now_ns() - mtime_ns > RACY_WINDOW_NS {
            self.entries.insert(
                wire.to_string(),
                CacheEntry {
                    size,
                    mtime_ns,
                    hash,
                },
            );
            self.dirty = true;
        } else {
            self.entries.remove(wire);
        }
        Ok(hash)
    }
}

fn now_ns() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

fn mtime_ns(md: &fs::Metadata) -> i64 {
    md.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos() as i64)
        .unwrap_or(0)
}

/// Result of scanning a directory.
#[derive(Debug, Default)]
pub struct Scan {
    pub manifest: Manifest,
    /// Wire path → path relative to the root as it is on disk, for files whose on-disk
    /// name differs from the wire form (NFD accents on macOS).
    pub disk_names: BTreeMap<String, PathBuf>,
    /// Names that cannot be synchronized (blocking) and symlinks (skipped).
    pub problems: Vec<PathProblem>,
}

impl Scan {
    /// Path on disk of a wire path under `root`.
    pub fn disk_path(&self, root: &Path, wire: &str) -> PathBuf {
        match self.disk_names.get(wire) {
            Some(rel) => root.join(rel),
            None => paths::from_wire(root, wire),
        }
    }
}

/// Scan `root`, skipping excluded paths. A missing root is an empty directory.
pub fn scan_dir(root: &Path, filter: &Filter, cache: &mut HashCache) -> anyhow::Result<Scan> {
    let mut out = Scan::default();
    if !root.exists() {
        return Ok(out);
    }
    let mut walker = WalkDir::new(root)
        .follow_links(false)
        .sort_by_file_name()
        .min_depth(1)
        .into_iter();
    while let Some(entry) = walker.next() {
        let entry = entry.with_context(|| format!("cannot read {}", root.display()))?;
        let rel = entry
            .path()
            .strip_prefix(root)
            .expect("walkdir yields paths under root");
        let ft = entry.file_type();
        let Some(wire) = paths::to_wire(rel) else {
            out.problems.push(PathProblem {
                path: rel.to_string_lossy().into_owned(),
                issue: NameIssue::NotUtf8,
            });
            if ft.is_dir() {
                walker.skip_current_dir();
            }
            continue;
        };
        if filter.is_ignored(&wire, ft.is_dir()) {
            if ft.is_dir() {
                walker.skip_current_dir();
            }
            continue;
        }
        if ft.is_symlink() {
            out.problems.push(PathProblem {
                path: wire,
                issue: NameIssue::Symlink,
            });
            continue;
        }
        if !ft.is_file() {
            continue;
        }
        if out.manifest.files.contains_key(&wire) {
            out.problems.push(PathProblem {
                path: rel.to_string_lossy().into_owned(),
                issue: NameIssue::NormalizationCollision { other: wire },
            });
            continue;
        }
        let md = entry
            .metadata()
            .with_context(|| format!("cannot stat {}", entry.path().display()))?;
        let hash = cache
            .get_or_hash(&wire, entry.path(), md.len(), mtime_ns(&md))
            .with_context(|| format!("cannot read {}", entry.path().display()))?;
        let on_disk = rel
            .to_str()
            .map(|s| s.replace(std::path::MAIN_SEPARATOR, "/"));
        if on_disk.as_deref() != Some(wire.as_str()) {
            out.disk_names.insert(wire.clone(), rel.to_path_buf());
        }
        out.manifest.files.insert(
            wire,
            Entry {
                hash,
                size: md.len(),
            },
        );
    }
    Ok(out)
}

/// Files under `root` that the filter excludes (paths relative to `root`, as on disk).
/// The agent carries these over untouched when it replaces a destination, so
/// server-side files matching an exclusion are never deleted by a push.
pub fn ignored_files(root: &Path, filter: &Filter) -> anyhow::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if !root.exists() {
        return Ok(out);
    }
    let walker = WalkDir::new(root).follow_links(false).min_depth(1);
    let mut inside_ignored: Option<PathBuf> = None;
    for entry in walker {
        let entry = entry.with_context(|| format!("cannot read {}", root.display()))?;
        let rel = entry
            .path()
            .strip_prefix(root)
            .expect("under root")
            .to_path_buf();
        let ft = entry.file_type();
        if let Some(dir) = &inside_ignored {
            if rel.starts_with(dir) {
                if ft.is_file() {
                    out.push(rel);
                }
                continue;
            }
            inside_ignored = None;
        }
        let Some(wire) = paths::to_wire(&rel) else {
            continue;
        };
        if filter.is_ignored(&wire, ft.is_dir()) {
            if ft.is_dir() {
                inside_ignored = Some(rel);
            } else if ft.is_file() {
                out.push(rel);
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignored_files_are_listed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("cache/sub")).unwrap();
        fs::write(root.join("cache/sub/a.bin"), "x").unwrap();
        fs::write(root.join("main.lua"), "x").unwrap();
        fs::write(root.join("server.log"), "x").unwrap();
        let filter = Filter::new(&["cache/".into(), "*.log".into()]).unwrap();
        let mut got = ignored_files(root, &filter).unwrap();
        got.sort();
        assert_eq!(
            got,
            vec![
                PathBuf::from("cache/sub/a.bin"),
                PathBuf::from("server.log")
            ]
        );
    }

    #[test]
    fn scan_respects_filter_and_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("client")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("client/main.lua"), "print('hi')").unwrap();
        fs::write(root.join("fxmanifest.lua"), "fx_version 'cerulean'").unwrap();
        fs::write(root.join(".DS_Store"), "junk").unwrap();
        fs::write(root.join(".git/HEAD"), "ref").unwrap();
        fs::write(root.join("big.psd"), "art").unwrap();

        let filter = Filter::new(&["*.psd".into()]).unwrap();
        let mut cache = HashCache::default();
        let scan = scan_dir(root, &filter, &mut cache).unwrap();
        let names: Vec<_> = scan.manifest.files.keys().cloned().collect();
        assert_eq!(names, vec!["client/main.lua", "fxmanifest.lua"]);
        assert_eq!(
            scan.manifest.files["client/main.lua"].hash,
            Hash::of(b"print('hi')")
        );
        assert!(scan.problems.is_empty());
    }

    #[test]
    fn missing_root_is_empty() {
        let dir = tempfile::tempdir().unwrap();
        let scan = scan_dir(
            &dir.path().join("nope"),
            &Filter::new(&[]).unwrap(),
            &mut HashCache::default(),
        )
        .unwrap();
        assert!(scan.manifest.is_empty());
    }

    #[test]
    fn digest_changes_with_content() {
        let mut a = Manifest::default();
        a.files.insert(
            "x".into(),
            Entry {
                hash: Hash::of(b"1"),
                size: 1,
            },
        );
        let mut b = a.clone();
        assert_eq!(a.digest(), b.digest());
        b.files.insert(
            "x".into(),
            Entry {
                hash: Hash::of(b"2"),
                size: 1,
            },
        );
        assert_ne!(a.digest(), b.digest());
    }
}
