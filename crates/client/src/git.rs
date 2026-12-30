//! The project's Git repository, through the `git` installed on this Mac.
//!
//! paddock does not reimplement Git: it runs the user's `git` (and `gh` to create
//! a GitHub repository), never interactively, so a missing credential fails
//! instead of waiting for a password nobody can type.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use tokio::process::Command;

pub use paddock_core::proto::GitRef;

/// Network commands (push, pull, fetch, repository creation) give up after this.
const NETWORK_TIMEOUT: Duration = Duration::from_secs(120);
const LOCAL_TIMEOUT: Duration = Duration::from_secs(30);
/// Changed files listed at most (a first commit of a whole server has thousands).
const MAX_CHANGES: usize = 300;

/// What went wrong, so that callers can say what to do.
#[derive(Debug, Clone, thiserror::Error)]
pub enum GitError {
    #[error("git is not installed (xcode-select --install)")]
    NotInstalled,
    #[error("this folder is not a Git repository")]
    NotARepo,
    #[error("nothing to commit")]
    NothingToCommit,
    #[error(
        "Git does not know who you are: git config --global user.name \"…\" and user.email \"…\""
    )]
    NoIdentity,
    #[error("no remote repository: link one (origin) first")]
    NoRemote,
    #[error("the branch and its remote have both changed: {0}")]
    Diverged(String),
    #[error("the remote repository refused the credentials: {0}")]
    Auth(String),
    #[error("the GitHub CLI (gh) is not installed: brew install gh")]
    GhMissing,
    #[error("the GitHub CLI is not logged in: gh auth login")]
    GhNotLoggedIn,
    #[error("{0}")]
    Failed(String),
}

impl GitError {
    /// Short code for the app.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NotInstalled => "git_missing",
            Self::NotARepo => "git_not_repo",
            Self::NothingToCommit => "git_nothing",
            Self::NoIdentity => "git_identity",
            Self::NoRemote => "git_no_remote",
            Self::Diverged(_) => "git_diverged",
            Self::Auth(_) => "git_auth",
            Self::GhMissing => "gh_missing",
            Self::GhNotLoggedIn => "gh_login",
            Self::Failed(_) => "git_failed",
        }
    }
}

type GResult<T> = Result<T, GitError>;

/// A commit, as listed.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct CommitInfo {
    pub sha: String,
    pub short: String,
    pub subject: String,
    pub author: String,
    /// Unix seconds.
    pub time: u64,
}

/// A file Git sees as changed, relative to the project folder.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct GitChange {
    pub path: String,
    /// added, modified, deleted, renamed, untracked or conflict.
    pub kind: &'static str,
}

/// The repository's state, as the project folder sees it.
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    /// `git` can be run.
    pub available: bool,
    /// The project folder is in a Git repository.
    pub repo: bool,
    /// The repository's top folder (may contain more than the project).
    pub root: Option<PathBuf>,
    /// `None`: detached HEAD.
    pub branch: Option<String>,
    /// `None`: no commit yet.
    pub head: Option<CommitInfo>,
    /// Remote branch it follows, such as origin/main.
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
    /// Changed files (at most a few hundred; see `change_count`).
    pub changes: Vec<GitChange>,
    pub change_count: usize,
    /// origin, without credentials.
    pub remote: Option<String>,
    /// origin's web page (https), when it can be derived.
    pub web: Option<String>,
    /// `gh` is installed (to create a GitHub repository).
    pub gh: bool,
}

struct Out {
    ok: bool,
    stdout: String,
    stderr: String,
}

fn base(program: &str, dir: &Path) -> Command {
    let mut c = Command::new(program);
    c.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        // Never wait for a password or a passphrase nobody can type.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        // Messages in English, so that failures can be recognized.
        .env("LC_ALL", "C")
        .env("LANG", "C")
        // Reading the status must not take locks a terminal `git` would trip on.
        .env("GIT_OPTIONAL_LOCKS", "0");
    if std::env::var_os("GIT_SSH_COMMAND").is_none() {
        c.env("GIT_SSH_COMMAND", "ssh -o BatchMode=yes");
    }
    c
}

async fn run_in(program: &str, dir: &Path, args: &[&str], timeout: Duration) -> GResult<Out> {
    let child = base(program, dir).args(args).spawn().map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            if program == "gh" {
                GitError::GhMissing
            } else {
                GitError::NotInstalled
            }
        } else {
            GitError::Failed(format!("cannot run {program}: {e}"))
        }
    })?;
    let out = tokio::time::timeout(timeout, child.wait_with_output())
        .await
        .map_err(|_| GitError::Failed(format!("{program} {} took too long", args.join(" "))))?
        .map_err(|e| GitError::Failed(e.to_string()))?;
    Ok(Out {
        ok: out.status.success(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_string(),
    })
}

async fn git(dir: &Path, args: &[&str]) -> GResult<Out> {
    run_in("git", dir, args, LOCAL_TIMEOUT).await
}

/// Run git; a failure becomes an error carrying what git said.
async fn git_ok(dir: &Path, args: &[&str], timeout: Duration) -> GResult<String> {
    let out = run_in("git", dir, args, timeout).await?;
    if out.ok {
        Ok(out.stdout)
    } else {
        Err(classify(&out.stderr))
    }
}

/// Recognize the failures the user can do something about.
fn classify(stderr: &str) -> GitError {
    let s = stderr.to_lowercase();
    let first = stderr
        .lines()
        .find(|l| !l.trim().is_empty() && !l.starts_with("hint:"))
        .unwrap_or(stderr)
        .trim()
        .to_string();
    if s.contains("not a git repository") {
        GitError::NotARepo
    } else if s.contains("please tell me who you are") || s.contains("unable to auto-detect email")
    {
        GitError::NoIdentity
    } else if s.contains("authentication failed")
        || s.contains("permission denied")
        || s.contains("could not read username")
        || s.contains("terminal prompts disabled")
        || s.contains("host key verification failed")
        || s.contains("repository not found")
    {
        GitError::Auth(first)
    } else if s.contains("not possible to fast-forward")
        || s.contains("non-fast-forward")
        || s.contains("[rejected]")
        || s.contains("diverging branches")
        || s.contains("have diverged")
    {
        GitError::Diverged(first)
    } else if s.contains("no configured push destination")
        || s.contains("does not appear to be a git repository")
        || s.contains("no such remote")
    {
        GitError::NoRemote
    } else {
        GitError::Failed(if first.is_empty() {
            "git failed".into()
        } else {
            first
        })
    }
}

/// Remove `user:password@` from a URL before showing it.
fn without_credentials(url: &str) -> String {
    match url.split_once("://") {
        Some((scheme, rest)) => match rest.split_once('@') {
            Some((auth, host)) if !auth.contains('/') => format!("{scheme}://{host}"),
            _ => url.to_string(),
        },
        None => url.to_string(),
    }
}

/// The web page of a remote: `git@github.com:me/repo.git` → `https://github.com/me/repo`.
pub fn web_url(remote: &str) -> Option<String> {
    let clean = without_credentials(remote.trim());
    let (host, path) = if let Some(rest) = clean.strip_prefix("https://") {
        rest.split_once('/')?
    } else if let Some(rest) = clean.strip_prefix("ssh://") {
        let rest = rest.split_once('@').map_or(rest, |(_, r)| r);
        let (host, path) = rest.split_once('/')?;
        (host.split(':').next()?, path)
    } else if let Some((user_host, path)) = clean.split_once(':') {
        if user_host.contains('/') {
            return None;
        }
        (
            user_host.split_once('@').map_or(user_host, |(_, h)| h),
            path,
        )
    } else {
        return None;
    };
    let path = path.trim_end_matches('/').trim_end_matches(".git");
    if host.is_empty() || path.is_empty() {
        return None;
    }
    Some(format!("https://{host}/{path}"))
}

/// The project folder's path inside the repository (`""` at its top).
async fn prefix(dir: &Path) -> GResult<String> {
    Ok(git_ok(dir, &["rev-parse", "--show-prefix"], LOCAL_TIMEOUT)
        .await?
        .trim()
        .to_string())
}

fn parse_log(out: &str) -> Vec<CommitInfo> {
    out.split('\x1e')
        .filter_map(|rec| {
            let mut f = rec.trim_matches('\n').split('\x1f');
            let sha = f.next()?.to_string();
            if sha.is_empty() {
                return None;
            }
            Some(CommitInfo {
                sha,
                short: f.next()?.to_string(),
                subject: f.next()?.to_string(),
                author: f.next()?.to_string(),
                time: f.next()?.trim().parse().unwrap_or(0),
            })
        })
        .collect()
}

const LOG_FORMAT: &str = "--format=%H%x1f%h%x1f%s%x1f%an%x1f%ct%x1e";

/// Pathspec for the project folder without paddock's own state.
const PROJECT: [&str; 3] = ["--", ".", ":(exclude).paddock"];

pub async fn status(dir: &Path) -> GitStatus {
    // Looked for once: the window asks for the status every few seconds.
    static GH: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
    let gh = *GH
        .get_or_init(|| async {
            run_in("gh", Path::new("/"), &["--version"], LOCAL_TIMEOUT)
                .await
                .is_ok_and(|o| o.ok)
        })
        .await;
    let mut st = GitStatus {
        gh,
        ..Default::default()
    };
    let Ok(top) = git(dir, &["rev-parse", "--show-toplevel"]).await else {
        return st;
    };
    st.available = true;
    if !top.ok {
        return st;
    }
    st.repo = true;
    st.root = Some(PathBuf::from(top.stdout.trim()));
    let prefix = prefix(dir).await.unwrap_or_default();

    let mut args = vec![
        "status",
        "--porcelain=v2",
        "--branch",
        "-z",
        "--untracked-files=all",
    ];
    args.extend(PROJECT);
    if let Ok(out) = git(dir, &args).await
        && out.ok
    {
        parse_status(&out.stdout, &prefix, &mut st);
    }
    if let Ok(out) = git(dir, &["log", "-1", LOG_FORMAT]).await
        && out.ok
    {
        st.head = parse_log(&out.stdout).into_iter().next();
    }
    if let Ok(out) = git(dir, &["remote", "get-url", "origin"]).await
        && out.ok
    {
        let url = out.stdout.trim();
        st.remote = Some(without_credentials(url));
        st.web = web_url(url);
    }
    st
}

fn parse_status(out: &str, prefix: &str, st: &mut GitStatus) {
    let mut fields = out.split('\0');
    while let Some(rec) = fields.next() {
        if let Some(h) = rec.strip_prefix("# ") {
            let (key, value) = h.split_once(' ').unwrap_or((h, ""));
            match key {
                "branch.head" if value != "(detached)" => st.branch = Some(value.into()),
                "branch.upstream" => st.upstream = Some(value.into()),
                "branch.ab" => {
                    for part in value.split_whitespace() {
                        if let Some(n) = part.strip_prefix('+') {
                            st.ahead = n.parse().unwrap_or(0);
                        } else if let Some(n) = part.strip_prefix('-') {
                            st.behind = n.parse().unwrap_or(0);
                        }
                    }
                }
                _ => {}
            }
            continue;
        }
        let (kind, path) = match rec.chars().next() {
            Some('1') => {
                let parts: Vec<&str> = rec.splitn(9, ' ').collect();
                (
                    kind_of(parts.get(1).copied().unwrap_or("")),
                    parts.get(8).copied(),
                )
            }
            Some('2') => {
                let parts: Vec<&str> = rec.splitn(10, ' ').collect();
                fields.next(); // the original path
                ("renamed", parts.get(9).copied())
            }
            Some('u') => ("conflict", rec.splitn(11, ' ').nth(10)),
            Some('?') => ("untracked", rec.get(2..)),
            _ => continue,
        };
        let Some(path) = path else { continue };
        st.change_count += 1;
        if st.changes.len() < MAX_CHANGES {
            st.changes.push(GitChange {
                path: path.strip_prefix(prefix).unwrap_or(path).to_string(),
                kind,
            });
        }
    }
}

fn kind_of(xy: &str) -> &'static str {
    let mut c = xy.chars();
    let (x, y) = (c.next().unwrap_or('.'), c.next().unwrap_or('.'));
    if x == 'D' || y == 'D' {
        "deleted"
    } else if x == 'A' {
        "added"
    } else {
        "modified"
    }
}

/// Where the folder is in Git, for a deploy to remember. `None` outside a
/// repository or before the first commit.
pub async fn head_ref(dir: &Path) -> Option<GitRef> {
    let log = git(dir, &["log", "-1", LOG_FORMAT]).await.ok()?;
    if !log.ok {
        return None;
    }
    let head = parse_log(&log.stdout).into_iter().next()?;
    let branch = git(dir, &["symbolic-ref", "--short", "-q", "HEAD"])
        .await
        .ok()
        .filter(|o| o.ok)
        .map(|o| o.stdout.trim().to_string())
        .filter(|b| !b.is_empty());
    let mut args = vec!["status", "--porcelain", "--untracked-files=normal"];
    args.extend(PROJECT);
    let dirty = git(dir, &args)
        .await
        .map(|o| o.ok && !o.stdout.trim().is_empty())
        .unwrap_or(false);
    Some(GitRef {
        commit: head.sha,
        branch,
        subject: head.subject,
        dirty,
    })
}

/// The commit HEAD points to, if any.
pub async fn head_sha(dir: &Path) -> Option<String> {
    git(dir, &["rev-parse", "-q", "--verify", "HEAD"])
        .await
        .ok()
        .filter(|o| o.ok)
        .map(|o| o.stdout.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// The repository's `.git` folder (watched to notice commits).
pub async fn git_dir(dir: &Path) -> Option<PathBuf> {
    git(dir, &["rev-parse", "--absolute-git-dir"])
        .await
        .ok()
        .filter(|o| o.ok)
        .map(|o| PathBuf::from(o.stdout.trim()))
}

/// Diffs bigger than this are not shown.
const MAX_DIFF: usize = 512 * 1024;

/// What changed in `file` (relative to the project folder) since the last
/// commit, as a unified diff; a new file shows whole. `None`: no change.
pub async fn diff(dir: &Path, file: &str) -> GResult<Option<String>> {
    if file.is_empty() || file.starts_with('/') || file.split('/').any(|p| p == "..") {
        return Err(GitError::Failed(format!("invalid path {file:?}")));
    }
    let tracked = git(dir, &["ls-files", "--error-unmatch", "--", file])
        .await?
        .ok;
    let has_head = head_sha(dir).await.is_some();
    let out = if tracked && has_head {
        git(
            dir,
            &["diff", "--no-color", "--no-ext-diff", "HEAD", "--", file],
        )
        .await?
    } else if tracked {
        git(
            dir,
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--cached",
                "--",
                file,
            ],
        )
        .await?
    } else {
        // Exits with 1 when the files differ, which they do.
        git(
            dir,
            &[
                "diff",
                "--no-color",
                "--no-ext-diff",
                "--no-index",
                "--",
                "/dev/null",
                file,
            ],
        )
        .await?
    };
    if out.stdout.trim().is_empty() {
        return if out.ok || !tracked {
            Ok(None)
        } else {
            Err(classify(&out.stderr))
        };
    }
    if out.stdout.len() > MAX_DIFF {
        return Err(GitError::Failed("the diff is too big to show".into()));
    }
    Ok(Some(out.stdout))
}

/// Throw away the changes made to `file` since the last commit; a new file is
/// deleted.
pub async fn discard(dir: &Path, file: &str) -> GResult<()> {
    if file.is_empty() || file.starts_with('/') || file.split('/').any(|p| p == "..") {
        return Err(GitError::Failed(format!("invalid path {file:?}")));
    }
    let tracked = git(dir, &["ls-files", "--error-unmatch", "--", file])
        .await?
        .ok;
    if tracked && head_sha(dir).await.is_some() {
        git_ok(
            dir,
            &[
                "restore",
                "--source=HEAD",
                "--staged",
                "--worktree",
                "--",
                file,
            ],
            LOCAL_TIMEOUT,
        )
        .await?;
    } else {
        let p = dir.join(file);
        if tracked {
            git_ok(dir, &["rm", "--cached", "-q", "--", file], LOCAL_TIMEOUT).await?;
        }
        if p.is_dir() {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_file(&p)
        }
        .map_err(|e| GitError::Failed(format!("cannot delete {file}: {e}")))?;
    }
    Ok(())
}

/// Lines `.gitignore` must have in a server folder.
const IGNORED: &[&str] = &[".paddock/", ".DS_Store"];

/// Add paddock's own lines to `.gitignore` if they are missing.
pub fn ensure_gitignore(dir: &Path) -> std::io::Result<()> {
    let path = dir.join(".gitignore");
    let current = std::fs::read_to_string(&path).unwrap_or_default();
    let have: Vec<&str> = current.lines().map(str::trim).collect();
    let missing: Vec<&str> = IGNORED
        .iter()
        .copied()
        .filter(|l| !have.contains(l))
        .collect();
    if missing.is_empty() {
        return Ok(());
    }
    let mut out = current.clone();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    if current.is_empty() {
        out.push_str("# paddock's sync state, local to this Mac\n");
    }
    for l in missing {
        out.push_str(l);
        out.push('\n');
    }
    std::fs::write(path, out)
}

/// Make the project folder a repository (branch main), with its `.gitignore`.
pub async fn init(dir: &Path) -> GResult<()> {
    let st = status(dir).await;
    if !st.available {
        return Err(GitError::NotInstalled);
    }
    if !st.repo {
        git_ok(dir, &["init", "-b", "main"], LOCAL_TIMEOUT).await?;
    }
    ensure_gitignore(dir).map_err(|e| GitError::Failed(e.to_string()))
}

/// Commit every change of the project folder.
pub async fn commit(dir: &Path, message: &str) -> GResult<CommitInfo> {
    let message = message.trim();
    if message.is_empty() {
        return Err(GitError::Failed("the commit message is empty".into()));
    }
    // Only for a repository made for the project: elsewhere, the user's
    // .gitignore is theirs.
    if prefix(dir).await?.is_empty() {
        let _ = ensure_gitignore(dir);
    }
    // Naming an ignored path, even to exclude it, makes `git add` fail.
    let ignored = git(dir, &["check-ignore", "-q", ".paddock/"]).await?.ok;
    let mut add = vec!["add", "-A"];
    if ignored {
        add.extend(["--", "."]);
    } else {
        add.extend(PROJECT);
    }
    git_ok(dir, &add, LOCAL_TIMEOUT).await?;
    let staged = git(dir, &["diff", "--cached", "--quiet"]).await?;
    if staged.ok {
        return Err(GitError::NothingToCommit);
    }
    git_ok(dir, &["commit", "-q", "-m", message], LOCAL_TIMEOUT).await?;
    let out = git_ok(dir, &["log", "-1", LOG_FORMAT], LOCAL_TIMEOUT).await?;
    parse_log(&out)
        .into_iter()
        .next()
        .ok_or_else(|| GitError::Failed("commit not found".into()))
}

/// Send the branch to its remote (setting it up the first time).
pub async fn push(dir: &Path) -> GResult<()> {
    let st = status(dir).await;
    if !st.repo {
        return Err(GitError::NotARepo);
    }
    if st.head.is_none() {
        return Err(GitError::Failed("nothing to push: commit first".into()));
    }
    if st.upstream.is_some() {
        git_ok(dir, &["push", "-q"], NETWORK_TIMEOUT).await?;
    } else if st.remote.is_some() {
        git_ok(
            dir,
            &["push", "-q", "-u", "origin", "HEAD"],
            NETWORK_TIMEOUT,
        )
        .await?;
    } else {
        return Err(GitError::NoRemote);
    }
    Ok(())
}

/// Bring the remote's commits (fast-forward only: a divergence is left to the user).
pub async fn pull(dir: &Path) -> GResult<()> {
    let st = status(dir).await;
    if !st.repo {
        return Err(GitError::NotARepo);
    }
    if st.upstream.is_none() {
        return Err(if st.remote.is_some() {
            GitError::Failed(
                "this branch does not follow a remote branch yet: push it first".into(),
            )
        } else {
            GitError::NoRemote
        });
    }
    git_ok(dir, &["pull", "-q", "--ff-only"], NETWORK_TIMEOUT).await?;
    Ok(())
}

/// Update what is known of the remote (for ahead/behind).
pub async fn fetch(dir: &Path) -> GResult<()> {
    git_ok(dir, &["fetch", "-q", "--prune", "origin"], NETWORK_TIMEOUT).await?;
    Ok(())
}

/// Link the repository to a remote (origin).
pub async fn set_remote(dir: &Path, url: &str) -> GResult<()> {
    let url = url.trim();
    if url.is_empty() || url.starts_with('-') || url.contains(char::is_whitespace) {
        return Err(GitError::Failed("invalid repository address".into()));
    }
    let has = git(dir, &["remote", "get-url", "origin"]).await?.ok;
    let args: &[&str] = if has {
        &["remote", "set-url", "origin", url]
    } else {
        &["remote", "add", "origin", url]
    };
    git_ok(dir, args, LOCAL_TIMEOUT).await?;
    Ok(())
}

/// Create a GitHub repository with `gh`, link it as origin and push to it.
pub async fn create_github(dir: &Path, name: &str, private: bool) -> GResult<String> {
    let name = name.trim();
    if name.is_empty()
        || name.starts_with('-')
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
    {
        return Err(GitError::Failed(
            "repository name: letters, digits, - _ . only".into(),
        ));
    }
    let auth = run_in("gh", dir, &["auth", "status"], LOCAL_TIMEOUT).await?;
    if !auth.ok {
        return Err(GitError::GhNotLoggedIn);
    }
    let st = status(dir).await;
    if st.remote.is_some() {
        return Err(GitError::Failed(
            "this repository already has a remote (origin)".into(),
        ));
    }
    let visibility = if private { "--private" } else { "--public" };
    let out = run_in(
        "gh",
        dir,
        &[
            "repo", "create", name, visibility, "--source", ".", "--remote", "origin",
        ],
        NETWORK_TIMEOUT,
    )
    .await?;
    if !out.ok {
        return Err(GitError::Failed(
            out.stderr
                .lines()
                .last()
                .unwrap_or("gh repo create failed")
                .to_string(),
        ));
    }
    if st.head.is_some() {
        push(dir).await?;
    }
    Ok(status(dir).await.web.unwrap_or_default())
}

pub async fn log(dir: &Path, n: usize) -> GResult<Vec<CommitInfo>> {
    let count = format!("-{n}");
    let out = git(dir, &["log", &count, LOG_FORMAT]).await?;
    if !out.ok {
        // A repository with no commit yet has no log.
        return if out.stderr.contains("does not have any commits") {
            Ok(Vec::new())
        } else {
            Err(classify(&out.stderr))
        };
    }
    Ok(parse_log(&out.stdout))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_urls() {
        for (remote, web) in [
            (
                "git@github.com:me/sandbox.git",
                Some("https://github.com/me/sandbox"),
            ),
            (
                "https://github.com/me/sandbox.git",
                Some("https://github.com/me/sandbox"),
            ),
            (
                "https://me:ghp_secret@github.com/me/sandbox",
                Some("https://github.com/me/sandbox"),
            ),
            (
                "ssh://git@github.com:22/me/sandbox.git",
                Some("https://github.com/me/sandbox"),
            ),
            ("/Users/me/repos/sandbox.git", None),
        ] {
            assert_eq!(web_url(remote).as_deref(), web, "{remote}");
        }
        assert_eq!(
            without_credentials("https://me:tok@github.com/me/sandbox"),
            "https://github.com/me/sandbox"
        );
    }

    #[test]
    fn failures_are_recognized() {
        assert!(matches!(
            classify("*** Please tell me who you are.\n\nRun"),
            GitError::NoIdentity
        ));
        assert!(matches!(
            classify("fatal: Not possible to fast-forward, aborting."),
            GitError::Diverged(_)
        ));
        assert!(matches!(
            classify(
                "git@github.com: Permission denied (publickey).\nfatal: Could not read from remote repository."
            ),
            GitError::Auth(_)
        ));
    }
}
