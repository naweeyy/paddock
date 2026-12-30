//! The Git-like operations: status, diff, push, pull, history, rollback.

use std::collections::{BTreeMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use anyhow::{Context, bail};

use paddock_core::fivem::{self, Affected};
use paddock_core::manifest::{self, HashCache, Scan};
use paddock_core::paths::{self, NameIssue, PathProblem, WINDOWS_MAX_PATH};
use paddock_core::plan::{self, Change, ChangeKind, PullPlan, PushPlan};
use paddock_core::proto::{
    ConsoleLine, Request, ResourceCommand, ResourceResult, ResourceVerb, Response, ServerInfo,
    VersionInfo,
};
use paddock_core::{CHUNK_SIZE, Filter, Hash, Manifest};

use crate::conn::{self, Session};
use crate::home::{self, AgentEntry, Home};
use crate::project::{Project, RestartMode, SyncRecord};

/// Errors the CLI and the app present specially.
#[derive(Debug, thiserror::Error)]
pub enum SyncError {
    #[error("push refused: the PC was modified since the last sync")]
    PushConflict(Vec<Change>),
    #[error("pull refused: some files were changed on both sides")]
    PullConflict(Vec<Change>),
    #[error("some file names cannot be stored on the Windows server")]
    BadNames(Vec<PathProblem>),
}

/// Hooks to report transfer progress.
pub trait Progress {
    fn start(&mut self, _label: &str, _total_bytes: u64) {}
    fn advance(&mut self, _bytes: u64) {}
    fn finish(&mut self) {}
}

pub struct NoProgress;
impl Progress for NoProgress {}

/// Everything known about both sides.
#[derive(Debug)]
pub struct Analysis {
    pub local: Scan,
    pub remote: Manifest,
    pub remote_digest: Hash,
    pub live: Option<VersionInfo>,
    pub base: Manifest,
    /// False before the first push or pull of this project.
    pub has_base: bool,
    pub local_changes: Vec<Change>,
    pub remote_changes: Vec<Change>,
    pub push: PushPlan,
    pub pull: PullPlan,
    /// Name problems found on this side (blocking ones prevent a push).
    pub problems: Vec<PathProblem>,
    /// Whether the server's paddock-bridge is connected.
    pub bridge_online: bool,
}

impl Analysis {
    pub fn blocking_problems(&self) -> Vec<PathProblem> {
        self.problems
            .iter()
            .filter(|p| p.is_blocking())
            .cloned()
            .collect()
    }

    pub fn in_sync(&self) -> bool {
        self.push.ops.is_empty()
    }
}

#[derive(Debug)]
pub struct PushOutcome {
    pub ops: Vec<Change>,
    pub uploaded_files: usize,
    pub uploaded_bytes: u64,
    /// `None` for a dry run or when there was nothing to push.
    pub version: Option<VersionInfo>,
    /// FiveM resources the push touched.
    pub affected: Affected,
}

#[derive(Debug)]
pub struct PullOutcome {
    pub ops: Vec<Change>,
    pub kept_local: Vec<Change>,
    pub downloaded_bytes: u64,
    pub dry_run: bool,
}

#[derive(Debug)]
pub enum DiffBody {
    Text(String),
    Binary,
    TooLarge,
}

#[derive(Debug)]
pub struct FileDiff {
    pub path: String,
    pub kind: ChangeKind,
    pub body: DiffBody,
}

/// Biggest file `diff` shows inline.
const DIFF_MAX: u64 = 2 * 1024 * 1024;

/// A project connected to its agent.
pub struct SyncSession {
    pub project: Project,
    pub filter: Filter,
    pub session: Session,
    /// The project's server, as the PC described it when the session opened.
    pub server: ServerInfo,
    entry: AgentEntry,
    client: String,
    bridge_online: bool,
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn local_problems(scan: &Scan, root_len: usize) -> Vec<PathProblem> {
    let mut out = scan.problems.clone();
    for p in scan.manifest.files.keys() {
        for issue in paths::windows_name_issues(p) {
            out.push(PathProblem {
                path: p.clone(),
                issue,
            });
        }
        let len = paths::server_path_len(root_len, p);
        if len > WINDOWS_MAX_PATH {
            out.push(PathProblem {
                path: p.clone(),
                issue: NameIssue::TooLong {
                    len,
                    max: WINDOWS_MAX_PATH,
                },
            });
        }
    }
    out.extend(paths::case_collisions(
        scan.manifest.files.keys().map(String::as_str),
    ));
    out
}

impl SyncSession {
    /// Connect to the PC and find the project's server.
    pub async fn open(project: Project, home: &Home) -> anyhow::Result<Self> {
        let entry = home.pc()?;
        let client = home::client_name();
        let mut session = conn::open(&entry, &client).await?;
        let server = find_server(&mut session, &project.config.remote.server).await?;
        let filter = project.filter()?;
        Ok(Self {
            project,
            filter,
            session,
            server,
            entry,
            client,
            bridge_online: false,
        })
    }

    /// Open a fresh connection (after the agent restarted, for instance) and reload
    /// the exclusions.
    pub async fn reconnect(&mut self) -> anyhow::Result<()> {
        self.session = conn::open(&self.entry, &self.client).await?;
        self.server = find_server(&mut self.session, &self.project.config.remote.server).await?;
        self.filter = self.project.filter()?;
        Ok(())
    }

    /// What [`conn::console`] needs, to stream the console from another task:
    /// the PC, this Mac's name and the server id.
    pub fn console_target(&self) -> (AgentEntry, String, String) {
        (
            self.entry.clone(),
            self.client.clone(),
            self.server.id.clone(),
        )
    }

    /// Stream the server console on a separate connection. `on_lines` gets each
    /// batch (the backlog first); return `false` from it to stop.
    pub async fn console(
        &self,
        backlog: usize,
        follow: bool,
        on_lines: impl FnMut(Vec<ConsoleLine>) -> bool,
    ) -> anyhow::Result<()> {
        conn::console(
            &self.entry,
            &self.client,
            &self.server.id,
            backlog,
            follow,
            on_lines,
        )
        .await
    }

    /// Commands to run on the server after a push, from `.paddock.toml [fivem]`.
    pub fn restart_commands(&self, affected: &Affected) -> Vec<ResourceCommand> {
        let cfg = &self.project.config.fivem;
        let verb = match cfg.restart {
            RestartMode::None => return Vec::new(),
            RestartMode::Ensure => ResourceVerb::Ensure,
            RestartMode::Restart => ResourceVerb::Restart,
        };
        let (names, removed) = if cfg.resources.is_empty() {
            (affected.changed.clone(), affected.removed.clone())
        } else {
            (cfg.resources.clone(), Vec::new())
        };
        let mut cmds = Vec::new();
        if !names.is_empty() {
            // Lets FXServer see new resources and manifest changes.
            cmds.push(ResourceCommand {
                verb: ResourceVerb::Refresh,
                resource: String::new(),
            });
        }
        cmds.extend(removed.into_iter().map(|resource| ResourceCommand {
            verb: ResourceVerb::Stop,
            resource,
        }));
        cmds.extend(
            names
                .into_iter()
                .map(|resource| ResourceCommand { verb, resource }),
        );
        cmds
    }

    /// Run resource commands through the bridge. Returns the results (without the
    /// `refresh`) and the console lines printed meanwhile and `settle_ms` after.
    pub async fn run_resources(
        &mut self,
        commands: Vec<ResourceCommand>,
        settle_ms: u64,
    ) -> anyhow::Result<(Vec<ResourceResult>, Vec<ConsoleLine>)> {
        if commands.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let req = Request::Resources {
            server: self.server_id(),
            commands,
            settle_ms,
        };
        match self.session.conn.request(&req, &[]).await?.0 {
            Response::Resources { results, console } => Ok((
                results
                    .into_iter()
                    .filter(|r| r.verb != ResourceVerb::Refresh)
                    .collect(),
                console,
            )),
            other => bail!("unexpected response: {other:?}"),
        }
    }

    fn server_id(&self) -> String {
        self.server.id.clone()
    }

    async fn scan_local(&self) -> anyhow::Result<Scan> {
        let src = self.project.source_dir();
        let filter = self.filter.clone();
        let cache_path = self.project.cache_path()?;
        tokio::task::spawn_blocking(move || {
            let mut cache = HashCache::load(&cache_path);
            let scan = manifest::scan_dir(&src, &filter, &mut cache)?;
            cache.save(&cache_path)?;
            Ok::<_, anyhow::Error>(scan)
        })
        .await?
    }

    async fn scan_remote(&mut self) -> anyhow::Result<(Manifest, Hash, Option<VersionInfo>)> {
        let req = Request::Scan {
            server: self.server_id(),
            ignore: self.filter.user_patterns().to_vec(),
        };
        match self.session.conn.request(&req, &[]).await?.0 {
            Response::Manifest {
                manifest,
                digest,
                live,
                bridge,
            } => {
                self.bridge_online = bridge;
                Ok((manifest, digest, live))
            }
            other => bail!("unexpected response to scan: {other:?}"),
        }
    }

    /// Compare local, remote and the last sync.
    pub async fn analyze(&mut self) -> anyhow::Result<Analysis> {
        let local = self.scan_local().await?;
        let (remote, remote_digest, live) = self.scan_remote().await?;
        let record = self.project.sync_record()?;
        let has_base = record.is_some();
        let base = record.map(|r| r.base).unwrap_or_default();
        let problems = local_problems(&local, self.server.data_len);
        Ok(Analysis {
            local_changes: plan::changes(&base, &local.manifest),
            remote_changes: plan::changes(&base, &remote),
            push: plan::plan_push(&base, &local.manifest, &remote),
            pull: plan::plan_pull(&base, &local.manifest, &remote),
            local,
            remote,
            remote_digest,
            live,
            base,
            has_base,
            problems,
            bridge_online: self.bridge_online,
        })
    }

    /// Make the PC identical to the Mac.
    pub async fn push(
        &mut self,
        force: bool,
        dry_run: bool,
        progress: &mut (dyn Progress + Send),
    ) -> anyhow::Result<PushOutcome> {
        let a = self.analyze().await?;
        let bad = a.blocking_problems();
        if !bad.is_empty() {
            return Err(SyncError::BadNames(bad).into());
        }
        if !a.push.conflicts.is_empty() && !force {
            return Err(SyncError::PushConflict(a.push.conflicts.clone()).into());
        }
        let ops = a.push.ops.clone();
        if dry_run || ops.is_empty() {
            if !dry_run && !a.has_base {
                // Already identical: remember it as the common state.
                self.record(a.remote.clone(), a.live.as_ref().map(|v| v.id.clone()))?;
            }
            let affected = fivem::affected_resources(&ops, &a.remote, &a.local.manifest);
            return Ok(PushOutcome {
                ops,
                uploaded_files: 0,
                uploaded_bytes: 0,
                version: None,
                affected,
            });
        }

        // Content the agent cannot find in the live tree must be uploaded.
        let remote_hashes: HashSet<Hash> = a.remote.files.values().map(|e| e.hash).collect();
        let mut needed: BTreeMap<Hash, (String, u64)> = BTreeMap::new();
        for c in &ops {
            if c.kind == ChangeKind::Deleted {
                continue;
            }
            let e = a.local.manifest.files[&c.path];
            if e.size > 0 && !remote_hashes.contains(&e.hash) {
                needed.entry(e.hash).or_insert((c.path.clone(), e.size));
            }
        }
        let have = match self
            .session
            .conn
            .request(
                &Request::HaveBlobs {
                    hashes: needed.keys().copied().collect(),
                },
                &[],
            )
            .await?
            .0
        {
            Response::Blobs { have } => have,
            other => bail!("unexpected response: {other:?}"),
        };
        let total: u64 = needed
            .iter()
            .map(|(h, (_, size))| size - have.get(h).copied().unwrap_or(0).min(*size))
            .sum();
        progress.start("upload", total);
        let src = self.project.source_dir();
        let mut uploaded_bytes = 0;
        let mut uploaded_files = 0;
        for (hash, (path, size)) in &needed {
            let start = have.get(hash).copied().unwrap_or(0);
            if start >= *size {
                continue;
            }
            let disk = a.local.disk_path(&src, path);
            uploaded_bytes += self
                .upload(&disk, path, *hash, *size, start, progress)
                .await?;
            uploaded_files += 1;
        }
        progress.finish();

        let req = Request::Commit {
            server: self.server_id(),
            ignore: self.filter.user_patterns().to_vec(),
            expected: a.remote_digest,
            manifest: a.local.manifest.clone(),
            force,
            git: crate::git::head_ref(&self.project.root).await,
        };
        let version = match self.session.conn.request(&req, &[]).await?.0 {
            Response::Committed { version, .. } => version,
            other => bail!("unexpected response to commit: {other:?}"),
        };
        self.record(a.local.manifest.clone(), Some(version.id.clone()))?;
        let affected = fivem::affected_resources(&ops, &a.remote, &a.local.manifest);
        Ok(PushOutcome {
            ops,
            uploaded_files,
            uploaded_bytes,
            version: Some(version),
            affected,
        })
    }

    async fn upload(
        &mut self,
        disk: &Path,
        wire: &str,
        hash: Hash,
        size: u64,
        start: u64,
        progress: &mut (dyn Progress + Send),
    ) -> anyhow::Result<u64> {
        let mut f =
            std::fs::File::open(disk).with_context(|| format!("cannot open {}", disk.display()))?;
        let mut offset = start;
        let mut sent = 0;
        let mut buf = vec![0u8; CHUNK_SIZE];
        loop {
            f.seek(SeekFrom::Start(offset))?;
            let want = ((size - offset) as usize).min(CHUNK_SIZE);
            let n = read_full(&mut f, &mut buf[..want])?;
            if n < want {
                bail!("{wire} changed while being pushed; run push again");
            }
            let (resp, _) = self
                .session
                .conn
                .request(&Request::PutChunk { hash, offset, size }, &buf[..n])
                .await?;
            let Response::ChunkOk { received, complete } = resp else {
                bail!("unexpected response to upload");
            };
            if received > offset {
                progress.advance(received - offset);
                sent += received - offset;
            }
            if complete {
                return Ok(sent);
            }
            if received >= size {
                bail!("upload of {wire} did not complete");
            }
            offset = received;
        }
    }

    fn record(&self, base: Manifest, version: Option<String>) -> anyhow::Result<()> {
        self.project.save_sync_record(SyncRecord {
            base,
            synced_at: now_unix(),
            version,
        })
    }

    async fn download(
        &mut self,
        wire: &str,
        size: u64,
        hash: Hash,
        tmp: &Path,
        progress: &mut (dyn Progress + Send),
    ) -> anyhow::Result<PathBuf> {
        use std::io::Write;
        let part = tmp.join(format!("{}.part", hash.to_hex()));
        let mut offset = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if offset > size {
            std::fs::remove_file(&part)?;
            offset = 0;
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&part)?;
        while offset < size {
            let req = Request::ReadFile {
                server: self.server_id(),
                path: wire.to_string(),
                offset,
                len: CHUNK_SIZE as u64,
            };
            let (resp, data) = self.session.conn.request(&req, &[]).await?;
            let Response::FileData {
                size: remote_size, ..
            } = resp
            else {
                bail!("unexpected response to read");
            };
            if remote_size != size || data.is_empty() {
                bail!("{wire} changed on the PC during the pull; run pull again");
            }
            f.write_all(&data)?;
            offset += data.len() as u64;
            progress.advance(data.len() as u64);
        }
        f.sync_all()?;
        drop(f);
        if manifest::hash_file(&part)? != hash {
            std::fs::remove_file(&part)?;
            bail!("{wire} changed on the PC during the pull; run pull again");
        }
        Ok(part)
    }

    /// Bring the PC's changes to the Mac.
    pub async fn pull(
        &mut self,
        force: bool,
        dry_run: bool,
        progress: &mut (dyn Progress + Send),
    ) -> anyhow::Result<PullOutcome> {
        let a = self.analyze().await?;
        if !a.pull.conflicts.is_empty() && !force {
            return Err(SyncError::PullConflict(a.pull.conflicts.clone()).into());
        }
        let ops = a.pull.ops_to_apply(force);
        if dry_run {
            return Ok(PullOutcome {
                ops,
                kept_local: a.pull.kept_local.clone(),
                downloaded_bytes: 0,
                dry_run: true,
            });
        }
        let src = self.project.source_dir();
        let tmp = self.project.tmp_dir()?;
        let total: u64 = ops
            .iter()
            .filter(|c| c.kind != ChangeKind::Deleted)
            .map(|c| a.remote.files[&c.path].size)
            .sum();
        progress.start("download", total);
        for c in &ops {
            let target = a.local.disk_path(&src, &c.path);
            match c.kind {
                ChangeKind::Deleted => {
                    match std::fs::remove_file(&target) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                            return Err(e)
                                .with_context(|| format!("cannot delete {}", target.display()));
                        }
                        _ => {}
                    }
                    remove_empty_parents(&target, &src);
                }
                ChangeKind::Added | ChangeKind::Modified => {
                    let e = a.remote.files[&c.path];
                    if let Some(parent) = target.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    if e.size == 0 {
                        std::fs::write(&target, b"")?;
                        continue;
                    }
                    let part = self
                        .download(&c.path, e.size, e.hash, &tmp, progress)
                        .await?;
                    std::fs::rename(&part, &target)
                        .with_context(|| format!("cannot write {}", target.display()))?;
                }
            }
        }
        progress.finish();
        self.record(a.remote.clone(), a.live.as_ref().map(|v| v.id.clone()))?;
        Ok(PullOutcome {
            ops,
            kept_local: a.pull.kept_local.clone(),
            downloaded_bytes: total,
            dry_run: false,
        })
    }

    async fn read_remote(&mut self, wire: &str, size: u64) -> anyhow::Result<Vec<u8>> {
        let mut out = Vec::with_capacity(size as usize);
        while (out.len() as u64) < size {
            let req = Request::ReadFile {
                server: self.server_id(),
                path: wire.to_string(),
                offset: out.len() as u64,
                len: CHUNK_SIZE as u64,
            };
            let (_, data) = self.session.conn.request(&req, &[]).await?;
            if data.is_empty() {
                break;
            }
            out.extend_from_slice(&data);
        }
        Ok(out)
    }

    /// What a push would change, file by file (PC → Mac direction).
    pub async fn diff(&mut self, filters: &[String]) -> anyhow::Result<Vec<FileDiff>> {
        let a = self.analyze().await?;
        let src = self.project.source_dir();
        let mut out = Vec::new();
        for c in &a.push.ops {
            if !filters.is_empty()
                && !filters.iter().any(|f| {
                    let f = f.trim_end_matches('/');
                    c.path == f || c.path.starts_with(&format!("{f}/"))
                })
            {
                continue;
            }
            let remote_size = a.remote.get(&c.path).map(|e| e.size).unwrap_or(0);
            let local_size = a.local.manifest.get(&c.path).map(|e| e.size).unwrap_or(0);
            if remote_size > DIFF_MAX || local_size > DIFF_MAX {
                out.push(FileDiff {
                    path: c.path.clone(),
                    kind: c.kind,
                    body: DiffBody::TooLarge,
                });
                continue;
            }
            let old = if a.remote.get(&c.path).is_some() {
                self.read_remote(&c.path, remote_size).await?
            } else {
                Vec::new()
            };
            let new = if a.local.manifest.get(&c.path).is_some() {
                std::fs::read(a.local.disk_path(&src, &c.path))?
            } else {
                Vec::new()
            };
            let body = match (text(&old), text(&new)) {
                (Some(o), Some(n)) => {
                    let d = similar::TextDiff::from_lines(o, n);
                    let from = if old.is_empty() && c.kind == ChangeKind::Added {
                        "/dev/null".to_string()
                    } else {
                        format!("pc/{}", c.path)
                    };
                    let to = if c.kind == ChangeKind::Deleted {
                        "/dev/null".to_string()
                    } else {
                        format!("mac/{}", c.path)
                    };
                    DiffBody::Text(
                        d.unified_diff()
                            .context_radius(3)
                            .header(&from, &to)
                            .to_string(),
                    )
                }
                _ => DiffBody::Binary,
            };
            out.push(FileDiff {
                path: c.path.clone(),
                kind: c.kind,
                body,
            });
        }
        Ok(out)
    }

    /// Deployed versions of the server (live first).
    pub async fn history(&mut self) -> anyhow::Result<(Option<VersionInfo>, Vec<VersionInfo>)> {
        match self
            .session
            .conn
            .request(
                &Request::History {
                    server: self.server_id(),
                },
                &[],
            )
            .await?
            .0
        {
            Response::History { live, versions } => Ok((live, versions)),
            other => bail!("unexpected response: {other:?}"),
        }
    }

    /// Make a previous version live again. The rolled-back content becomes the
    /// new common state, so the next `status` shows the Mac's edits as pending. Returns it with the resources whose
    /// files changed, to restart.
    pub async fn rollback(
        &mut self,
        version: &str,
        force: bool,
    ) -> anyhow::Result<(VersionInfo, Affected)> {
        let (before, digest, _) = self.scan_remote().await?;
        let req = Request::Rollback {
            server: self.server_id(),
            version: version.to_string(),
            ignore: self.filter.user_patterns().to_vec(),
            expected: digest,
            force,
        };
        let info = match self.session.conn.request(&req, &[]).await?.0 {
            Response::Committed { version, .. } => version,
            other => bail!("unexpected response: {other:?}"),
        };
        let (remote, _, _) = self.scan_remote().await?;
        let ops = plan::changes(&before, &remote);
        let affected = fivem::affected_resources(&ops, &before, &remote);
        self.record(remote, Some(info.id.clone()))?;
        Ok((info, affected))
    }
}

async fn find_server(session: &mut Session, id: &str) -> anyhow::Result<ServerInfo> {
    let servers = session.servers().await?;
    let known: Vec<_> = servers.iter().map(|s| s.id.as_str()).collect();
    servers.iter().find(|s| s.id == id).cloned().with_context(|| {
        if known.is_empty() {
            format!("the PC has no server {id:?}: no server is configured on it (`paddock-agent detect`)")
        } else {
            format!(
                "the PC has no server {id:?} (servers: {}); fix remote.server in .paddock.toml",
                known.join(", ")
            )
        }
    })
}

fn read_full(f: &mut std::fs::File, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match f.read(&mut buf[n..])? {
            0 => break,
            k => n += k,
        }
    }
    Ok(n)
}

fn text(b: &[u8]) -> Option<&str> {
    if b.iter().take(8192).any(|&c| c == 0) {
        return None;
    }
    std::str::from_utf8(b).ok()
}

fn remove_empty_parents(file: &Path, stop: &Path) {
    let mut dir = file.parent();
    while let Some(d) = dir {
        if d == stop || !d.starts_with(stop) {
            break;
        }
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}
