//! What the agent keeps on disk, and how it updates a server's data folder.
//!
//! ```text
//! data_dir/
//!   blobs/<hash>                        uploaded content, addressed by blake3
//!   blobs/<hash>.part                   upload in progress (resumable)
//!   servers/<id>/state.json             live version + history
//!   servers/<id>/manifests/<version>.json   content of each version
//!   servers/<id>/objects/<hash>         content a push replaced or deleted
//!   servers/<id>/cache.json             hash cache for scans
//! ```
//!
//! A push only touches the files that differ, in place, so FXServer can keep
//! running: new content is first written to a staging folder inside the data
//! folder (same drive), then each file is renamed over the old one. Whatever a
//! push replaces or deletes is kept in `objects/` first, so every version of the
//! history can be restored, and a failure half-way puts the old files back.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use paddock_core::fsutil::{self, retry_locked};
use paddock_core::manifest::{self, HashCache, Scan};
use paddock_core::paths::{self, WINDOWS_MAX_PATH};
use paddock_core::plan::{self, ChangeKind};
use paddock_core::proto::{ErrorCode, VersionInfo};
use paddock_core::{CHUNK_SIZE, Filter, Hash, Manifest};

/// How long to keep retrying while FXServer holds a file open.
const LOCK_RETRY: Duration = Duration::from_secs(5);

/// Prefix of the staging folders created in a data folder during a push.
pub const STAGING_PREFIX: &str = ".paddock-staging-";

/// An error to report to the client.
#[derive(Debug)]
pub struct AgentError {
    pub code: ErrorCode,
    pub message: String,
    pub paths: Vec<String>,
}

impl AgentError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            paths: Vec::new(),
        }
    }

    pub fn with_paths(mut self, paths: Vec<String>) -> Self {
        self.paths = paths;
        self
    }
}

impl From<anyhow::Error> for AgentError {
    fn from(e: anyhow::Error) -> Self {
        AgentError::new(ErrorCode::Internal, format!("{e:#}"))
    }
}

impl From<io::Error> for AgentError {
    fn from(e: io::Error) -> Self {
        AgentError::new(ErrorCode::Io, e.to_string())
    }
}

pub type AResult<T> = Result<T, AgentError>;

fn invalid(msg: impl Into<String>) -> AgentError {
    AgentError::new(ErrorCode::InvalidPath, msg)
}

/// A failed file operation on `wire`, as the client should see it.
fn file_error(e: io::Error, wire: &str) -> AgentError {
    if fsutil::is_lock_error(&e) {
        return AgentError::new(
            ErrorCode::Locked,
            format!(
                "{wire} is in use by another program (FXServer?) and could not be replaced: {e}. \
                 Stop that resource, or the server, and push again. Nothing was changed."
            ),
        )
        .with_paths(vec![wire.to_string()]);
    }
    AgentError::new(ErrorCode::Io, format!("{wire}: {e}. Nothing was changed."))
        .with_paths(vec![wire.to_string()])
}

/// A file the scan could not read: when a running program keeps it open, say
/// which and how to leave it out.
fn scan_error(e: anyhow::Error, root: &Path) -> AgentError {
    let locked = e.chain().any(|c| {
        c.downcast_ref::<io::Error>()
            .is_some_and(fsutil::is_lock_error)
    });
    if !locked {
        return e.into();
    }
    let outer = e.to_string();
    let full = outer.strip_prefix("cannot read ").unwrap_or(&outer);
    let rel = Path::new(full)
        .strip_prefix(root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| full.to_string());
    let top = rel.split('/').next().unwrap_or(&rel).to_string();
    AgentError::new(
        ErrorCode::Unreadable,
        format!(
            "{rel} is kept open by a running program (FXServer?) and cannot be read. If the \
             server writes it while it runs, it belongs to the PC: add `/{top}/` to \
             .paddockignore and try again."
        ),
    )
    .with_paths(vec![rel])
}

/// History of one server.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerState {
    pub live: Option<VersionInfo>,
    /// Newest first.
    pub versions: Vec<VersionInfo>,
}

/// The server a request is about: its id and data folder.
#[derive(Debug, Clone)]
pub struct Target {
    pub id: String,
    pub root: PathBuf,
    /// Length of `root` in UTF-16 units, for the MAX_PATH check.
    pub root_len: usize,
}

impl Target {
    pub fn new(id: &str, root: &Path) -> Self {
        let root = std::path::absolute(root).unwrap_or_else(|_| root.to_path_buf());
        let root_len = paths::utf16_len(&root.to_string_lossy());
        Self {
            id: id.to_string(),
            root,
            root_len,
        }
    }
}

pub struct Store {
    data: PathBuf,
    keep: usize,
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Version ids read like the dates shown next to them, so they use local time.
fn new_version_id() -> String {
    format!(
        "{}-{}",
        chrono::Local::now().format("%Y%m%d-%H%M%S"),
        hex::encode(rand::random::<[u8; 2]>())
    )
}

fn valid_version_id(v: &str) -> bool {
    !v.is_empty() && v.len() <= 64 && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// A staging folder inside a data folder, removed on drop.
struct Staging {
    path: PathBuf,
}

impl Staging {
    fn new(root: &Path) -> io::Result<Self> {
        let path = root.join(format!(
            "{STAGING_PREFIX}{}",
            hex::encode(rand::random::<[u8; 4]>())
        ));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// What the switch step did, to undo it after a failure.
enum Done {
    Removed { path: PathBuf, old: Hash },
    Written { path: PathBuf, old: Option<Hash> },
}

/// Remove the staging folders an interrupted push left in a data folder.
pub fn clean_staging(root: &Path) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for e in entries.flatten() {
        if e.file_name().to_string_lossy().starts_with(STAGING_PREFIX) {
            let _ = fs::remove_dir_all(e.path());
        }
    }
}

fn copy_file(src: &Path, dst: &Path) -> io::Result<()> {
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    retry_locked(LOCK_RETRY, || fs::copy(src, dst)).map(|_| ())
}

fn remove_empty_parents(file: &Path, stop: &Path) {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d == stop || !d.starts_with(stop) {
            break;
        }
        if fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

impl Store {
    pub fn open(data_dir: &Path, keep: usize) -> anyhow::Result<Self> {
        let data = std::path::absolute(data_dir)?;
        fs::create_dir_all(data.join("blobs"))?;
        fs::create_dir_all(data.join("servers"))?;
        Ok(Self {
            data,
            keep: keep.max(1),
        })
    }

    fn server_dir(&self, id: &str) -> PathBuf {
        self.data.join("servers").join(id)
    }

    fn blob_path(&self, h: &Hash) -> PathBuf {
        self.data.join("blobs").join(h.to_hex())
    }

    fn part_path(&self, h: &Hash) -> PathBuf {
        self.data.join("blobs").join(format!("{}.part", h.to_hex()))
    }

    fn object_path(&self, id: &str, h: &Hash) -> PathBuf {
        self.server_dir(id).join("objects").join(h.to_hex())
    }

    fn manifest_path(&self, id: &str, version: &str) -> PathBuf {
        self.server_dir(id)
            .join("manifests")
            .join(format!("{version}.json"))
    }

    pub fn load_state(&self, id: &str) -> ServerState {
        fs::read(self.server_dir(id).join("state.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn save_state(&self, id: &str, st: &ServerState) -> AResult<()> {
        let data = serde_json::to_vec_pretty(st).map_err(anyhow::Error::from)?;
        fsutil::write_atomic(&self.server_dir(id).join("state.json"), &data)?;
        Ok(())
    }

    fn save_manifest(&self, id: &str, version: &str, m: &Manifest) -> AResult<()> {
        let data = serde_json::to_vec(m).map_err(anyhow::Error::from)?;
        fsutil::write_atomic(&self.manifest_path(id, version), &data)?;
        Ok(())
    }

    fn load_manifest(&self, id: &str, version: &str) -> AResult<Manifest> {
        let b = fs::read(self.manifest_path(id, version)).map_err(|_| {
            AgentError::new(
                ErrorCode::NotFound,
                format!("the content of version {version} is no longer on the PC"),
            )
        })?;
        Ok(serde_json::from_slice(&b).map_err(anyhow::Error::from)?)
    }

    pub fn scan(&self, t: &Target, filter: &Filter) -> AResult<Scan> {
        let cache_path = self.server_dir(&t.id).join("cache.json");
        let mut cache = HashCache::load(&cache_path);
        let scan =
            manifest::scan_dir(&t.root, filter, &mut cache).map_err(|e| scan_error(e, &t.root))?;
        cache.save(&cache_path)?;
        Ok(scan)
    }

    /// Bytes already stored per blob (complete or partial).
    pub fn have_blobs(&self, hashes: &[Hash]) -> BTreeMap<Hash, u64> {
        let mut out = BTreeMap::new();
        for h in hashes {
            if let Ok(md) = fs::metadata(self.blob_path(h)) {
                out.insert(*h, md.len());
            } else if let Ok(md) = fs::metadata(self.part_path(h)) {
                out.insert(*h, md.len());
            }
        }
        out
    }

    /// Append a chunk to a blob upload. Returns (bytes received, complete).
    /// A chunk at the wrong offset is not written; the reply tells the client where
    /// to resume.
    pub fn put_chunk(
        &self,
        hash: &Hash,
        offset: u64,
        size: u64,
        data: &[u8],
    ) -> AResult<(u64, bool)> {
        let final_path = self.blob_path(hash);
        if final_path.exists() {
            return Ok((size, true));
        }
        let part = self.part_path(hash);
        let current = fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if offset != current {
            return Ok((current, false));
        }
        let new_len = current + data.len() as u64;
        if new_len > size {
            let _ = fs::remove_file(&part);
            return Err(AgentError::new(
                ErrorCode::BadRequest,
                "chunk past the end of the blob",
            ));
        }
        let mut f = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&part)?;
        f.write_all(data)?;
        f.sync_data()?;
        drop(f);
        if new_len < size {
            return Ok((new_len, false));
        }
        if manifest::hash_file(&part)? != *hash {
            let _ = fs::remove_file(&part);
            return Err(AgentError::new(
                ErrorCode::BadRequest,
                "uploaded content does not match its hash (file changed during upload?)",
            ));
        }
        fs::rename(&part, &final_path)?;
        Ok((size, true))
    }

    /// Read part of a file of a data folder.
    pub fn read_file(
        &self,
        t: &Target,
        path: &str,
        offset: u64,
        len: u64,
    ) -> AResult<(Vec<u8>, u64, bool)> {
        paths::validate_wire_path(path).map_err(invalid)?;
        let full = paths::from_wire(&t.root, path);
        let mut f = match fs::File::open(&full) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(AgentError::new(
                    ErrorCode::NotFound,
                    format!("{path} not found"),
                ));
            }
            Err(e) => return Err(e.into()),
        };
        let size = f.metadata()?.len();
        f.seek(SeekFrom::Start(offset))?;
        let want = len.min(CHUNK_SIZE as u64) as usize;
        let mut buf = Vec::with_capacity(want);
        f.take(want as u64).read_to_end(&mut buf)?;
        let eof = offset + buf.len() as u64 >= size;
        Ok((buf, size, eof))
    }

    fn check_names(&self, t: &Target, m: &Manifest) -> AResult<()> {
        let mut bad = Vec::new();
        let mut reasons = Vec::new();
        for p in m.files.keys() {
            if let Err(why) = paths::validate_wire_path(p) {
                bad.push(p.clone());
                reasons.push(why);
            } else if paths::server_path_len(t.root_len, p) > WINDOWS_MAX_PATH {
                bad.push(p.clone());
                reasons.push(format!("{p}: path too long for Windows"));
            }
        }
        for c in paths::case_collisions(m.files.keys().map(String::as_str)) {
            reasons.push(format!("{}: {}", c.path, c.issue));
            bad.push(c.path);
        }
        if bad.is_empty() {
            Ok(())
        } else {
            Err(invalid(reasons.join("; ")).with_paths(bad))
        }
    }

    /// Keep `src` (with content `h`) in the server's objects, if not there yet.
    fn keep_object(&self, id: &str, h: &Hash, src: &Path) -> io::Result<()> {
        let dst = self.object_path(id, h);
        if dst.exists() {
            return Ok(());
        }
        let part = dst.with_extension("part");
        copy_file(src, &part)?;
        fs::rename(&part, &dst)
    }

    /// Where to copy content `h` from: an upload, a kept object or the live folder.
    fn source_of(&self, id: &str, h: &Hash, live: &HashMap<Hash, PathBuf>) -> Option<PathBuf> {
        let blob = self.blob_path(h);
        if blob.exists() {
            return Some(blob);
        }
        let obj = self.object_path(id, h);
        if obj.exists() {
            return Some(obj);
        }
        live.get(h).cloned()
    }

    fn missing(&self, id: &str, target: &Manifest, live: &HashMap<Hash, PathBuf>) -> Vec<String> {
        target
            .files
            .iter()
            .filter(|(_, e)| e.size > 0 && self.source_of(id, &e.hash, live).is_none())
            .map(|(p, _)| p.clone())
            .collect()
    }

    /// Change the files of the data folder from `current` to `target`.
    fn apply(&self, t: &Target, current: &Scan, target: &Manifest) -> AResult<()> {
        let ops = plan::changes(&current.manifest, target);
        if ops.is_empty() {
            return Ok(());
        }
        let live: HashMap<Hash, PathBuf> = current
            .manifest
            .files
            .iter()
            .map(|(p, e)| (e.hash, current.disk_path(&t.root, p)))
            .collect();

        // 1. Keep what is about to be replaced or deleted.
        for c in ops.iter().filter(|c| c.kind != ChangeKind::Added) {
            let e = current.manifest.files[&c.path];
            let disk = current.disk_path(&t.root, &c.path);
            self.keep_object(&t.id, &e.hash, &disk)
                .map_err(|err| file_error(err, &c.path))?;
        }

        // 2. Write the new content next to its destination.
        let staging = Staging::new(&t.root)?;
        let mut staged = Vec::new();
        for (i, c) in ops
            .iter()
            .filter(|c| c.kind != ChangeKind::Deleted)
            .enumerate()
        {
            let e = target.files[&c.path];
            let tmp = staging.path.join(i.to_string());
            if e.size == 0 {
                fs::File::create(&tmp)?;
            } else {
                let src = self.source_of(&t.id, &e.hash, &live).ok_or_else(|| {
                    AgentError::new(ErrorCode::MissingBlob, "some files were not uploaded")
                        .with_paths(vec![c.path.clone()])
                })?;
                copy_file(&src, &tmp).map_err(|err| file_error(err, &c.path))?;
            }
            staged.push((c, tmp));
        }

        // 3. Switch, file by file; on failure, put back what was done.
        let mut done = Vec::new();
        let mut switch = || -> AResult<()> {
            for c in ops.iter().filter(|c| c.kind == ChangeKind::Deleted) {
                let path = current.disk_path(&t.root, &c.path);
                match retry_locked(LOCK_RETRY, || fs::remove_file(&path)) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(file_error(e, &c.path)),
                }
                done.push(Done::Removed {
                    path,
                    old: current.manifest.files[&c.path].hash,
                });
            }
            for (c, tmp) in &staged {
                let (path, old) = match c.kind {
                    ChangeKind::Modified => (
                        current.disk_path(&t.root, &c.path),
                        Some(current.manifest.files[&c.path].hash),
                    ),
                    _ => (paths::from_wire(&t.root, &c.path), None),
                };
                if let Some(parent) = path.parent() {
                    fs::create_dir_all(parent).map_err(|e| file_error(e, &c.path))?;
                }
                retry_locked(LOCK_RETRY, || fs::rename(tmp, &path))
                    .map_err(|e| file_error(e, &c.path))?;
                done.push(Done::Written { path, old });
            }
            Ok(())
        };
        if let Err(e) = switch() {
            for d in done.into_iter().rev() {
                match d {
                    Done::Removed { path, old }
                    | Done::Written {
                        path,
                        old: Some(old),
                    } => {
                        let _ = copy_file(&self.object_path(&t.id, &old), &path);
                    }
                    Done::Written { path, old: None } => {
                        let _ = fs::remove_file(&path);
                        remove_empty_parents(&path, &t.root);
                    }
                }
            }
            return Err(e);
        }

        // 4. Tidy the folders left empty.
        for c in ops.iter().filter(|c| c.kind == ChangeKind::Deleted) {
            remove_empty_parents(&current.disk_path(&t.root, &c.path), &t.root);
        }
        Ok(())
    }

    /// The version describing the folder as it is now: the live one, or (after
    /// edits on the PC, or before the first push) a new entry for that content.
    fn current_version(
        &self,
        t: &Target,
        state: &ServerState,
        current: &Scan,
    ) -> AResult<VersionInfo> {
        let digest = current.manifest.digest();
        if let Some(v) = &state.live
            && v.digest == digest
        {
            if !self.manifest_path(&t.id, &v.id).exists() {
                self.save_manifest(&t.id, &v.id, &current.manifest)?;
            }
            return Ok(v.clone());
        }
        let newest = current
            .manifest
            .files
            .keys()
            .filter_map(|p| fs::metadata(current.disk_path(&t.root, p)).ok())
            .filter_map(|m| m.modified().ok())
            .filter_map(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs())
            .max();
        let v = VersionInfo {
            id: new_version_id(),
            created: newest.unwrap_or_else(now_unix),
            kind: if state.live.is_none() {
                "initial"
            } else {
                "server-edit"
            }
            .into(),
            client: String::new(),
            files: current.manifest.len(),
            bytes: current.manifest.total_size(),
            digest,
            from: None,
            git: None,
        };
        self.save_manifest(&t.id, &v.id, &current.manifest)?;
        Ok(v)
    }

    /// Record `info` (content `target`) as live, after `previous`.
    fn record(
        &self,
        t: &Target,
        mut state: ServerState,
        previous: VersionInfo,
        info: VersionInfo,
        target: &Manifest,
    ) -> AResult<()> {
        self.save_manifest(&t.id, &info.id, target)?;
        if previous.files > 0 || previous.kind != "initial" {
            state.versions.insert(0, previous);
        } else {
            let _ = fs::remove_file(self.manifest_path(&t.id, &previous.id));
        }
        state.live = Some(info);
        while state.versions.len() > self.keep {
            if let Some(old) = state.versions.pop() {
                let _ = fs::remove_file(self.manifest_path(&t.id, &old.id));
            }
        }
        self.save_state(&t.id, &state)?;
        self.collect_objects(&t.id, &state);
        Ok(())
    }

    /// Delete the kept objects no version of the history needs any more.
    fn collect_objects(&self, id: &str, state: &ServerState) {
        let mut needed = HashSet::new();
        for v in state.live.iter().chain(&state.versions) {
            match self.load_manifest(id, &v.id) {
                Ok(m) => needed.extend(m.files.values().map(|e| e.hash.to_hex())),
                // Better keep everything than lose content we cannot account for.
                Err(_) => return,
            }
        }
        let Ok(entries) = fs::read_dir(self.server_dir(id).join("objects")) else {
            return;
        };
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !needed.contains(&name) {
                let _ = fs::remove_file(e.path());
            }
        }
    }

    /// Make `manifest` the content of the server's data folder.
    #[allow(clippy::too_many_arguments)]
    pub fn commit(
        &self,
        t: &Target,
        filter: &Filter,
        expected: Hash,
        manifest: &Manifest,
        force: bool,
        client: &str,
        git: Option<paddock_core::proto::GitRef>,
    ) -> AResult<(VersionInfo, Hash)> {
        self.check_names(t, manifest)?;
        let current = self.scan(t, filter)?;
        if !force && current.manifest.digest() != expected {
            return Err(AgentError::new(
                ErrorCode::RemoteChanged,
                "the server changed on the PC since your status; run the command again",
            ));
        }
        if let Some(p) = manifest.files.keys().find(|p| filter.is_ignored(p, false)) {
            return Err(invalid(format!("{p} is excluded and cannot be pushed"))
                .with_paths(vec![p.clone()]));
        }
        let live: HashMap<Hash, PathBuf> = current
            .manifest
            .files
            .iter()
            .map(|(p, e)| (e.hash, current.disk_path(&t.root, p)))
            .collect();
        let missing = self.missing(&t.id, manifest, &live);
        if !missing.is_empty() {
            return Err(
                AgentError::new(ErrorCode::MissingBlob, "some files were not uploaded")
                    .with_paths(missing),
            );
        }
        let state = self.load_state(&t.id);
        let previous = self.current_version(t, &state, &current)?;
        self.apply(t, &current, manifest)?;

        let digest = manifest.digest();
        let info = VersionInfo {
            id: new_version_id(),
            created: now_unix(),
            kind: "push".into(),
            client: client.into(),
            files: manifest.len(),
            bytes: manifest.total_size(),
            digest,
            from: None,
            git,
        };
        self.record(t, state, previous, info.clone(), manifest)?;
        for e in manifest.files.values() {
            let _ = fs::remove_file(self.blob_path(&e.hash));
        }
        Ok((info, digest))
    }

    /// Make a previous version live again (it stays in the history).
    pub fn rollback(
        &self,
        t: &Target,
        version: &str,
        filter: &Filter,
        expected: Hash,
        force: bool,
        client: &str,
    ) -> AResult<(VersionInfo, Hash)> {
        if !valid_version_id(version) {
            return Err(AgentError::new(ErrorCode::BadRequest, "invalid version id"));
        }
        let state = self.load_state(&t.id);
        if !state.versions.iter().any(|v| v.id == version) {
            return Err(AgentError::new(
                ErrorCode::NotFound,
                format!("version {version} not found in the history"),
            ));
        }
        let current = self.scan(t, filter)?;
        if !force && current.manifest.digest() != expected {
            return Err(AgentError::new(
                ErrorCode::RemoteChanged,
                "the server changed on the PC since your status; run the command again",
            ));
        }
        let mut target = self.load_manifest(&t.id, version)?;
        // Files excluded since then stay as they are.
        target.files.retain(|p, _| !filter.is_ignored(p, false));
        let live: HashMap<Hash, PathBuf> = current
            .manifest
            .files
            .iter()
            .map(|(p, e)| (e.hash, current.disk_path(&t.root, p)))
            .collect();
        let missing = self.missing(&t.id, &target, &live);
        if !missing.is_empty() {
            return Err(AgentError::new(
                ErrorCode::NotFound,
                format!("some files of version {version} are no longer on the PC"),
            )
            .with_paths(missing));
        }
        let previous = self.current_version(t, &state, &current)?;
        let restored_git = state
            .versions
            .iter()
            .find(|v| v.id == version)
            .and_then(|v| v.git.clone());
        self.apply(t, &current, &target)?;

        let digest = target.digest();
        let info = VersionInfo {
            id: new_version_id(),
            created: now_unix(),
            kind: "rollback".into(),
            client: client.into(),
            files: target.len(),
            bytes: target.total_size(),
            digest,
            from: Some(version.into()),
            git: restored_git,
        };
        self.record(t, state, previous, info.clone(), &target)?;
        Ok((info, digest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use paddock_core::Entry;

    fn write(root: &Path, rel: &str, content: &str) {
        let p = root.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }

    fn read(root: &Path, rel: &str) -> Option<String> {
        fs::read_to_string(root.join(rel)).ok()
    }

    /// Upload `files` and return the manifest describing them.
    fn upload(store: &Store, files: &[(&str, &str)]) -> Manifest {
        let mut m = Manifest::default();
        for (p, c) in files {
            let h = Hash::of(c.as_bytes());
            if !c.is_empty() {
                store
                    .put_chunk(&h, 0, c.len() as u64, c.as_bytes())
                    .unwrap();
            }
            m.files.insert(
                p.to_string(),
                Entry {
                    hash: h,
                    size: c.len() as u64,
                },
            );
        }
        m
    }

    fn setup() -> (tempfile::TempDir, Store, Target, Filter) {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("server-data");
        write(&root, "server.cfg", "sv_licenseKey secret");
        write(&root, "cache/files/x.bin", "cache");
        write(&root, "resources/[base]/a/fxmanifest.lua", "a1");
        write(&root, "resources/[base]/a/client.lua", "c1");
        write(&root, "resources/old/fxmanifest.lua", "o1");
        let store = Store::open(&tmp.path().join("data"), 3).unwrap();
        let t = Target::new("sandbox", &root);
        (tmp, store, t, Filter::new(&[]).unwrap())
    }

    #[test]
    fn push_changes_files_in_place_and_keeps_server_files() {
        let (_tmp, store, t, filter) = setup();
        let before = store.scan(&t, &filter).unwrap();
        assert_eq!(
            before.manifest.len(),
            3,
            "server.cfg and cache are not listed"
        );
        let m = upload(
            &store,
            &[
                ("resources/[base]/a/fxmanifest.lua", "a1"),
                ("resources/[base]/a/client.lua", "c2"),
                ("resources/new/fxmanifest.lua", "n1"),
                ("resources/new/empty.txt", ""),
            ],
        );
        let (v, digest) = store
            .commit(
                &t,
                &filter,
                before.manifest.digest(),
                &m,
                false,
                "mac",
                None,
            )
            .unwrap();
        assert_eq!(digest, m.digest());
        assert_eq!(
            read(&t.root, "resources/[base]/a/client.lua").unwrap(),
            "c2"
        );
        assert_eq!(read(&t.root, "resources/new/empty.txt").unwrap(), "");
        assert!(
            !t.root.join("resources/old").exists(),
            "empty folder removed"
        );
        assert_eq!(read(&t.root, "server.cfg").unwrap(), "sv_licenseKey secret");
        assert_eq!(read(&t.root, "cache/files/x.bin").unwrap(), "cache");
        assert!(
            !fs::read_dir(&t.root)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().starts_with(STAGING_PREFIX))
        );
        let st = store.load_state(&t.id);
        assert_eq!(st.live.unwrap().id, v.id);
        assert_eq!(st.versions.len(), 1);
        assert_eq!(st.versions[0].kind, "initial");
    }

    #[test]
    fn rollback_restores_replaced_and_deleted_files() {
        let (_tmp, store, t, filter) = setup();
        let before = store.scan(&t, &filter).unwrap();
        let m = upload(
            &store,
            &[
                ("resources/[base]/a/fxmanifest.lua", "a1"),
                ("resources/[base]/a/client.lua", "c2"),
            ],
        );
        store
            .commit(
                &t,
                &filter,
                before.manifest.digest(),
                &m,
                false,
                "mac",
                None,
            )
            .unwrap();
        let initial = store.load_state(&t.id).versions[0].id.clone();
        let now = store.scan(&t, &filter).unwrap();
        let (v, digest) = store
            .rollback(&t, &initial, &filter, now.manifest.digest(), false, "mac")
            .unwrap();
        assert_eq!(v.from.as_deref(), Some(initial.as_str()));
        assert_eq!(digest, before.manifest.digest());
        assert_eq!(
            read(&t.root, "resources/[base]/a/client.lua").unwrap(),
            "c1"
        );
        assert_eq!(read(&t.root, "resources/old/fxmanifest.lua").unwrap(), "o1");
        // And forward again, to the pushed version.
        let st = store.load_state(&t.id);
        let pushed = st.versions[0].id.clone();
        let now = store.scan(&t, &filter).unwrap();
        store
            .rollback(&t, &pushed, &filter, now.manifest.digest(), false, "mac")
            .unwrap();
        assert_eq!(
            read(&t.root, "resources/[base]/a/client.lua").unwrap(),
            "c2"
        );
        assert!(!t.root.join("resources/old").exists());
    }

    #[test]
    fn edits_on_the_pc_are_detected_and_kept_in_history() {
        let (_tmp, store, t, filter) = setup();
        let before = store.scan(&t, &filter).unwrap();
        let m = upload(&store, &[("resources/[base]/a/fxmanifest.lua", "a2")]);
        store
            .commit(
                &t,
                &filter,
                before.manifest.digest(),
                &m,
                false,
                "mac",
                None,
            )
            .unwrap();
        write(&t.root, "resources/[base]/a/fxmanifest.lua", "edited on pc");
        let e = store
            .commit(&t, &filter, m.digest(), &m, false, "mac", None)
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::RemoteChanged);
        let m2 = upload(&store, &[("resources/[base]/a/fxmanifest.lua", "a3")]);
        store
            .commit(&t, &filter, m.digest(), &m2, true, "mac", None)
            .unwrap();
        let st = store.load_state(&t.id);
        assert_eq!(st.versions[0].kind, "server-edit");
        // The PC edit can be brought back.
        let edit = st.versions[0].id.clone();
        let now = store.scan(&t, &filter).unwrap();
        store
            .rollback(&t, &edit, &filter, now.manifest.digest(), false, "mac")
            .unwrap();
        assert_eq!(
            read(&t.root, "resources/[base]/a/fxmanifest.lua").unwrap(),
            "edited on pc"
        );
    }

    #[test]
    fn excluded_paths_cannot_be_pushed() {
        let (_tmp, store, t, filter) = setup();
        let before = store.scan(&t, &filter).unwrap();
        let m = upload(&store, &[("server.cfg", "hacked")]);
        let e = store
            .commit(
                &t,
                &filter,
                before.manifest.digest(),
                &m,
                false,
                "mac",
                None,
            )
            .unwrap_err();
        assert_eq!(e.code, ErrorCode::InvalidPath);
        assert_eq!(read(&t.root, "server.cfg").unwrap(), "sv_licenseKey secret");
    }

    #[test]
    fn history_is_pruned_with_its_objects() {
        let (_tmp, store, t, filter) = setup();
        for i in 0..6 {
            let now = store.scan(&t, &filter).unwrap();
            let m = upload(
                &store,
                &[("resources/[base]/a/client.lua", &format!("v{i}"))],
            );
            store
                .commit(&t, &filter, now.manifest.digest(), &m, false, "mac", None)
                .unwrap();
        }
        let st = store.load_state(&t.id);
        assert_eq!(st.versions.len(), 3);
        let objects = fs::read_dir(store.server_dir(&t.id).join("objects"))
            .unwrap()
            .count();
        // Contents of the 3 kept versions (v2, v3, v4); the live v5 is on disk.
        assert!(objects <= 4, "{objects} objects kept");
        let manifests = fs::read_dir(store.server_dir(&t.id).join("manifests"))
            .unwrap()
            .count();
        assert_eq!(manifests, 4);
    }
}
