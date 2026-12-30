//! Three-way comparison between the last synchronized state (base), the Mac (local)
//! and the PC (remote).
//!
//! - `push` makes the remote identical to local. It is refused when the remote was
//!   changed since the last sync in a way the push would overwrite.
//! - `pull` brings remote changes to local. Local edits to files the remote did not
//!   touch are kept; a file changed differently on both sides is a conflict.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::manifest::{Entry, Manifest};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
}

impl ChangeKind {
    pub fn symbol(self) -> char {
        match self {
            ChangeKind::Added => 'A',
            ChangeKind::Modified => 'M',
            ChangeKind::Deleted => 'D',
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub path: String,
    pub kind: ChangeKind,
}

fn same(a: Option<&Entry>, b: Option<&Entry>) -> bool {
    a.map(|e| e.hash) == b.map(|e| e.hash)
}

fn all_paths<'a>(ms: &[&'a Manifest]) -> BTreeSet<&'a str> {
    ms.iter()
        .flat_map(|m| m.files.keys().map(String::as_str))
        .collect()
}

/// What changed to go from `from` to `to`.
pub fn changes(from: &Manifest, to: &Manifest) -> Vec<Change> {
    all_paths(&[from, to])
        .into_iter()
        .filter_map(|p| {
            let kind = match (from.get(p), to.get(p)) {
                (None, Some(_)) => ChangeKind::Added,
                (Some(_), None) => ChangeKind::Deleted,
                (Some(a), Some(b)) if a.hash != b.hash => ChangeKind::Modified,
                _ => return None,
            };
            Some(Change {
                path: p.to_string(),
                kind,
            })
        })
        .collect()
}

/// What a push would do.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PushPlan {
    /// Operations on the remote (remote → local).
    pub ops: Vec<Change>,
    /// Remote changes since the last sync that the push would overwrite.
    pub conflicts: Vec<Change>,
}

impl PushPlan {
    pub fn is_noop(&self) -> bool {
        self.ops.is_empty()
    }
}

/// Plan a push of `local` onto `remote`, given the last synchronized `base`.
pub fn plan_push(base: &Manifest, local: &Manifest, remote: &Manifest) -> PushPlan {
    let ops = changes(remote, local);
    let conflicts = changes(base, remote)
        .into_iter()
        .filter(|c| !same(remote.get(&c.path), local.get(&c.path)))
        .collect();
    PushPlan { ops, conflicts }
}

/// What a pull would do.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PullPlan {
    /// Operations on local (local → remote), conflicts excluded.
    pub ops: Vec<Change>,
    /// Files changed differently on both sides since the last sync.
    pub conflicts: Vec<Change>,
    /// Local changes the pull leaves alone (the remote did not touch these files).
    pub kept_local: Vec<Change>,
}

impl PullPlan {
    /// Operations to run: with `force`, conflicts are resolved in favor of the remote.
    pub fn ops_to_apply(&self, force: bool) -> Vec<Change> {
        let mut ops = self.ops.clone();
        if force {
            ops.extend(self.conflicts.iter().cloned());
            ops.sort_by(|a, b| a.path.cmp(&b.path));
        }
        ops
    }
}

/// Plan a pull of `remote` into `local`, given the last synchronized `base`.
/// After a successful pull the new base is `remote`: every path either matches the
/// remote, or is a local edit of a file the remote left at its base content.
pub fn plan_pull(base: &Manifest, local: &Manifest, remote: &Manifest) -> PullPlan {
    let mut plan = PullPlan::default();
    for p in all_paths(&[base, local, remote]) {
        let (b, l, r) = (base.get(p), local.get(p), remote.get(p));
        if same(l, r) {
            continue;
        }
        let kind = match (l, r) {
            (None, Some(_)) => ChangeKind::Added,
            (Some(_), None) => ChangeKind::Deleted,
            _ => ChangeKind::Modified,
        };
        let change = Change {
            path: p.to_string(),
            kind,
        };
        if same(r, b) {
            plan.kept_local.push(Change {
                path: p.to_string(),
                kind: changes_kind(b, l),
            });
        } else if same(l, b) {
            plan.ops.push(change);
        } else {
            plan.conflicts.push(change);
        }
    }
    plan
}

fn changes_kind(from: Option<&Entry>, to: Option<&Entry>) -> ChangeKind {
    match (from, to) {
        (None, _) => ChangeKind::Added,
        (_, None) => ChangeKind::Deleted,
        _ => ChangeKind::Modified,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Hash;

    fn m(files: &[(&str, &str)]) -> Manifest {
        let mut out = Manifest::default();
        for (p, c) in files {
            out.files.insert(
                p.to_string(),
                Entry {
                    hash: Hash::of(c.as_bytes()),
                    size: c.len() as u64,
                },
            );
        }
        out
    }

    fn paths(cs: &[Change]) -> Vec<&str> {
        cs.iter().map(|c| c.path.as_str()).collect()
    }

    #[test]
    fn push_clean() {
        let base = m(&[("a", "1"), ("b", "1")]);
        let local = m(&[("a", "2"), ("c", "1")]);
        let plan = plan_push(&base, &local, &base);
        assert!(plan.conflicts.is_empty());
        assert_eq!(paths(&plan.ops), vec!["a", "b", "c"]);
        assert_eq!(plan.ops[1].kind, ChangeKind::Deleted);
    }

    #[test]
    fn push_detects_remote_edits() {
        let base = m(&[("a", "1"), ("b", "1")]);
        let local = m(&[("a", "2"), ("b", "1")]);
        let remote = m(&[("a", "1"), ("b", "9"), ("x", "1")]);
        let plan = plan_push(&base, &local, &remote);
        assert_eq!(paths(&plan.conflicts), vec!["b", "x"]);
    }

    #[test]
    fn push_ignores_remote_edits_equal_to_local() {
        // First push to a directory that already holds the same files: no conflict.
        let local = m(&[("a", "1")]);
        let plan = plan_push(&Manifest::default(), &local, &local);
        assert!(plan.conflicts.is_empty());
        assert!(plan.is_noop());
    }

    #[test]
    fn pull_merges_and_detects_conflicts() {
        let base = m(&[("a", "1"), ("b", "1"), ("c", "1"), ("d", "1")]);
        let local = m(&[("a", "2"), ("b", "1"), ("c", "3"), ("d", "1"), ("n", "1")]);
        let remote = m(&[("a", "1"), ("b", "5"), ("c", "4"), ("r", "1")]);
        let plan = plan_pull(&base, &local, &remote);
        // b and d changed only remotely, r is new remotely.
        assert_eq!(paths(&plan.ops), vec!["b", "d", "r"]);
        assert_eq!(plan.ops[1].kind, ChangeKind::Deleted);
        // c changed on both sides.
        assert_eq!(paths(&plan.conflicts), vec!["c"]);
        // a and n are local-only edits.
        assert_eq!(paths(&plan.kept_local), vec!["a", "n"]);
    }
}
