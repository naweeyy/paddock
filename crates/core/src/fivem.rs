//! FiveM specifics: which resources a set of changes touches.

use std::collections::BTreeSet;

use crate::manifest::Manifest;
use crate::plan::Change;
use crate::proto::valid_resource_name;

/// Files that make a folder a FiveM resource.
pub const MANIFEST_FILES: &[&str] = &["fxmanifest.lua", "__resource.lua"];

/// Folders (wire paths, `""` for the root) that contain a resource manifest.
pub fn resource_dirs(m: &Manifest) -> BTreeSet<String> {
    m.files
        .keys()
        .filter_map(|p| {
            let (dir, file) = match p.rsplit_once('/') {
                Some((d, f)) => (d, f),
                None => ("", p.as_str()),
            };
            MANIFEST_FILES.contains(&file).then(|| dir.to_string())
        })
        .collect()
}

/// The innermost resource folder containing `path`.
fn owner<'a>(path: &str, dirs: &'a BTreeSet<String>) -> Option<&'a str> {
    dirs.iter()
        .filter(|d| d.is_empty() || path.starts_with(&format!("{d}/")))
        .max_by_key(|d| d.len())
        .map(String::as_str)
}

/// Resource name of a resource folder: its last path component.
pub fn resource_name(dir: &str) -> String {
    dir.rsplit('/').next().unwrap_or(dir).to_string()
}

/// Resources touched by a push.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Affected {
    /// Resources whose files changed and that still exist: to (re)start.
    pub changed: Vec<String>,
    /// Resources whose manifest is gone: to stop.
    pub removed: Vec<String>,
}

impl Affected {
    pub fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.removed.is_empty()
    }
}

/// Which resources `changes` touch, going from `old` (the server before the push)
/// to `new` (the server after).
pub fn affected_resources(changes: &[Change], old: &Manifest, new: &Manifest) -> Affected {
    let new_dirs = resource_dirs(new);
    let old_dirs = resource_dirs(old);
    let mut changed = BTreeSet::new();
    let mut removed = BTreeSet::new();
    for c in changes {
        if let Some(d) = owner(&c.path, &new_dirs) {
            changed.insert(resource_name(d));
        } else if let Some(d) = owner(&c.path, &old_dirs) {
            removed.insert(resource_name(d));
        }
    }
    let keep = |s: &String| valid_resource_name(s);
    Affected {
        changed: changed.into_iter().filter(keep).collect(),
        removed: removed
            .into_iter()
            .filter(|r| !changed_contains(r, &new_dirs))
            .filter(keep)
            .collect(),
    }
}

fn changed_contains(name: &str, new_dirs: &BTreeSet<String>) -> bool {
    new_dirs.iter().any(|d| resource_name(d) == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::{Entry, Hash};
    use crate::plan::changes;

    fn m(paths: &[&str]) -> Manifest {
        let mut out = Manifest::default();
        for p in paths {
            out.files.insert(
                p.to_string(),
                Entry {
                    hash: Hash::of(p.as_bytes()),
                    size: 1,
                },
            );
        }
        out
    }

    #[test]
    fn files_outside_resources_restart_nothing() {
        let old = m(&["resources/myres/fxmanifest.lua", "README.md"]);
        let mut new = old.clone();
        new.files.get_mut("README.md").unwrap().hash = Hash::of(b"v2");
        let a = affected_resources(&changes(&old, &new), &old, &new);
        assert!(a.is_empty());
    }

    #[test]
    fn category_project_restarts_only_touched_resources() {
        let old = m(&[
            "a/fxmanifest.lua",
            "a/client.lua",
            "b/fxmanifest.lua",
            "b/server.lua",
            "[sub]/c/fxmanifest.lua",
            "gone/fxmanifest.lua",
            "gone/x.lua",
            "README.md",
        ]);
        let mut new = old.clone();
        new.files.get_mut("a/client.lua").unwrap().hash = Hash::of(b"v2");
        new.files.insert(
            "[sub]/c/new.lua".into(),
            Entry {
                hash: Hash::of(b"n"),
                size: 1,
            },
        );
        new.files.remove("gone/fxmanifest.lua");
        new.files.remove("gone/x.lua");
        new.files.get_mut("README.md").unwrap().hash = Hash::of(b"v2");
        let a = affected_resources(&changes(&old, &new), &old, &new);
        assert_eq!(a.changed, vec!["a", "c"]);
        assert_eq!(a.removed, vec!["gone"]);
    }
}
