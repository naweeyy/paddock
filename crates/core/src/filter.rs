//! `.gitignore`-style exclusions, applied identically on both sides.

use ignore::gitignore::{Gitignore, GitignoreBuilder};

/// Patterns that are always excluded, whatever the project says.
pub const BUILTIN_EXCLUDES: &[&str] = &[
    ".git/",
    ".paddock/",
    ".paddock.toml",
    ".paddockignore",
    ".DS_Store",
    "._*",
    ".Spotlight-V100/",
    ".Trashes/",
    ".fseventsd/",
    "Thumbs.db",
    "desktop.ini",
    // A project is a whole FXServer data folder: these belong to the PC.
    "/server.cfg",
    "/server.cfg.bak",
    "/cache/",
    // FXServer's resource key-value store (LevelDB), open while the server runs.
    "/db/",
    // The repository's own files at the top of a server folder.
    "/.gitignore",
    "/.gitattributes",
    "/.github/",
    // The paddock-bridge resource, installed by the agent (`[[]` matches a `[`).
    "/resources/[[]paddock]/",
    // Files being written by the agent during a push.
    "/.paddock-staging-*/",
];

pub const IGNORE_FILE: &str = ".paddockignore";

/// A compiled set of exclusion patterns.
#[derive(Debug, Clone)]
pub struct Filter {
    matcher: Gitignore,
    user_patterns: Vec<String>,
}

impl Filter {
    /// Build a filter from user patterns (one gitignore line each); built-in
    /// exclusions are always added first, so a user `!pattern` cannot re-include them
    /// unless it targets them explicitly.
    pub fn new(user_patterns: &[String]) -> anyhow::Result<Self> {
        let mut b = GitignoreBuilder::new("");
        for p in BUILTIN_EXCLUDES {
            b.add_line(None, p)?;
        }
        for p in user_patterns {
            let line = p.trim_end();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            b.add_line(None, line)
                .map_err(|e| anyhow::anyhow!("invalid exclude pattern {line:?}: {e}"))?;
        }
        Ok(Self {
            matcher: b.build()?,
            user_patterns: user_patterns.to_vec(),
        })
    }

    pub fn parse_ignore_file(content: &str) -> Vec<String> {
        content
            .lines()
            .map(|l| l.trim_end().to_string())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .collect()
    }

    /// The user patterns, to send to the agent so it applies the same rules.
    pub fn user_patterns(&self) -> &[String] {
        &self.user_patterns
    }

    /// Is this wire path (or one of its parent directories) excluded?
    pub fn is_ignored(&self, wire: &str, is_dir: bool) -> bool {
        self.matcher
            .matched_path_or_any_parents(wire, is_dir)
            .is_ignore()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_and_user_patterns() {
        let f = Filter::new(&["*.psd".into(), "node_modules/".into(), "!keep.psd".into()]).unwrap();
        assert!(f.is_ignored(".DS_Store", false));
        assert!(f.is_ignored("sub/.DS_Store", false));
        assert!(f.is_ignored("sub/._main.lua", false));
        assert!(f.is_ignored(".git", true));
        assert!(f.is_ignored(".git/HEAD", false));
        assert!(f.is_ignored("art/logo.psd", false));
        assert!(!f.is_ignored("art/keep.psd", false));
        assert!(f.is_ignored("web/node_modules/x/index.js", false));
        assert!(!f.is_ignored("client/main.lua", false));
    }

    #[test]
    fn server_files_stay_on_the_pc() {
        let f = Filter::new(&[]).unwrap();
        assert!(f.is_ignored("server.cfg", false));
        assert!(!f.is_ignored("resources/x/server.cfg", false));
        assert!(f.is_ignored("cache/files/a.rpf", false));
        assert!(f.is_ignored("db/default/LOCK", false));
        assert!(f.is_ignored(".gitignore", false));
        assert!(!f.is_ignored("resources/x/.gitignore", false));
        assert!(!f.is_ignored("resources/x/db/schema.sql", false));
        assert!(f.is_ignored("resources/[paddock]/paddock-bridge/server.lua", false));
        assert!(!f.is_ignored("resources/[qbx]/qbx_core/fxmanifest.lua", false));
        assert!(!f.is_ignored("resources/f/x.lua", false));
        assert!(f.is_ignored(".paddock-staging-1a2b/0", false));
    }

    #[test]
    fn anchored_patterns() {
        let f = Filter::new(&["/build".into()]).unwrap();
        assert!(f.is_ignored("build/out.js", false));
        assert!(!f.is_ignored("web/build/out.js", false));
    }
}
