//! The Git module against the real `git`, with a local bare repository as the
//! remote.

use std::fs;
use std::path::Path;
use std::process::Command;

use paddock_client::git::{self, GitError};

fn sh(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("LC_ALL", "C")
        .output()
        .unwrap()
        .status
        .success();
    assert!(ok, "git {args:?}");
}

/// A repository with a local identity, whatever the global configuration says.
pub fn identity(dir: &Path) {
    sh(dir, &["config", "user.name", "Test"]);
    sh(dir, &["config", "user.email", "test@example.invalid"]);
    sh(dir, &["config", "commit.gpgsign", "false"]);
}

#[tokio::test]
async fn commit_push_pull_round_trip() {
    let tmp = tempfile::tempdir().unwrap();
    let mac = tmp.path().join("server");
    fs::create_dir_all(mac.join("resources/[local]/a")).unwrap();
    fs::write(
        mac.join("resources/[local]/a/fxmanifest.lua"),
        "fx_version 'cerulean'\n",
    )
    .unwrap();
    fs::create_dir_all(mac.join(".paddock")).unwrap();
    fs::write(mac.join(".paddock/state.json"), "{}").unwrap();

    let st = git::status(&mac).await;
    assert!(st.available && !st.repo);
    git::init(&mac).await.unwrap();
    identity(&mac);
    let gi = fs::read_to_string(mac.join(".gitignore")).unwrap();
    assert!(gi.contains(".paddock/"));

    let st = git::status(&mac).await;
    assert!(st.repo);
    assert_eq!(st.branch.as_deref(), Some("main"));
    assert!(st.head.is_none());
    // paddock's state never shows as a change.
    assert!(st.changes.iter().all(|c| !c.path.starts_with(".paddock/")));
    assert!(
        st.changes
            .iter()
            .any(|c| c.path == "resources/[local]/a/fxmanifest.lua" && c.kind == "untracked")
    );

    assert!(matches!(git::push(&mac).await, Err(GitError::Failed(_))));
    let c = git::commit(&mac, "First version").await.unwrap();
    assert_eq!(c.subject, "First version");
    assert!(matches!(
        git::commit(&mac, "again").await,
        Err(GitError::NothingToCommit)
    ));
    assert!(matches!(git::push(&mac).await, Err(GitError::NoRemote)));

    let head = git::head_ref(&mac).await.unwrap();
    assert_eq!(head.commit, c.sha);
    assert_eq!(head.branch.as_deref(), Some("main"));
    assert!(!head.dirty);
    fs::write(mac.join("resources/[local]/a/client.lua"), "print(1)\n").unwrap();
    assert!(git::head_ref(&mac).await.unwrap().dirty);
    // A change of paddock's state alone is not one.
    fs::remove_file(mac.join("resources/[local]/a/client.lua")).unwrap();
    fs::write(mac.join(".paddock/state.json"), "{\"x\":1}").unwrap();
    assert!(!git::head_ref(&mac).await.unwrap().dirty);

    // A bare repository stands for GitHub.
    let remote = tmp.path().join("remote.git");
    fs::create_dir_all(&remote).unwrap();
    sh(&remote, &["init", "--bare", "-q", "-b", "main"]);
    git::set_remote(&mac, remote.to_str().unwrap())
        .await
        .unwrap();
    git::push(&mac).await.unwrap();
    let st = git::status(&mac).await;
    assert_eq!(st.upstream.as_deref(), Some("origin/main"));
    assert_eq!((st.ahead, st.behind), (0, 0));
    assert!(st.web.is_none());

    // Someone else pushes; pull brings it.
    let other = tmp.path().join("other");
    sh(
        tmp.path(),
        &["clone", "-q", remote.to_str().unwrap(), "other"],
    );
    identity(&other);
    fs::write(other.join("README.md"), "hi\n").unwrap();
    sh(&other, &["add", "README.md"]);
    sh(&other, &["commit", "-q", "-m", "Readme"]);
    sh(&other, &["push", "-q"]);
    git::fetch(&mac).await.unwrap();
    assert_eq!(git::status(&mac).await.behind, 1);
    git::pull(&mac).await.unwrap();
    assert_eq!(fs::read_to_string(mac.join("README.md")).unwrap(), "hi\n");

    // Both sides commit: pull refuses to merge for the user.
    fs::write(other.join("README.md"), "theirs\n").unwrap();
    sh(&other, &["commit", "-q", "-am", "Theirs"]);
    sh(&other, &["push", "-q"]);
    fs::write(mac.join("notes.txt"), "mine\n").unwrap();
    git::commit(&mac, "Mine").await.unwrap();
    git::fetch(&mac).await.unwrap();
    let st = git::status(&mac).await;
    assert_eq!((st.ahead, st.behind), (1, 1));
    assert!(matches!(git::pull(&mac).await, Err(GitError::Diverged(_))));
    assert!(matches!(git::push(&mac).await, Err(GitError::Diverged(_))));

    let log = git::log(&mac, 10).await.unwrap();
    assert_eq!(log[0].subject, "Mine");
}

#[tokio::test]
async fn existing_gitignore_is_completed_not_replaced() {
    let tmp = tempfile::tempdir().unwrap();
    fs::write(tmp.path().join(".gitignore"), "node_modules/").unwrap();
    git::ensure_gitignore(tmp.path()).unwrap();
    git::ensure_gitignore(tmp.path()).unwrap();
    assert_eq!(
        fs::read_to_string(tmp.path().join(".gitignore")).unwrap(),
        "node_modules/\n.paddock/\n.DS_Store\n"
    );
}

#[tokio::test]
async fn diff_and_discard_one_file() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("server");
    fs::create_dir_all(dir.join("resources/[local]/a")).unwrap();
    let file = "resources/[local]/a/server.lua";
    fs::write(dir.join(file), "print(1)\n").unwrap();
    git::init(&dir).await.unwrap();
    identity(&dir);

    // Before the first commit, a new file shows whole.
    let d = git::diff(&dir, file).await.unwrap().unwrap();
    assert!(d.contains("+print(1)"), "{d}");
    git::commit(&dir, "First").await.unwrap();
    assert_eq!(git::diff(&dir, file).await.unwrap(), None);

    fs::write(dir.join(file), "print(2)\n").unwrap();
    let d = git::diff(&dir, file).await.unwrap().unwrap();
    assert!(d.contains("-print(1)") && d.contains("+print(2)"), "{d}");
    fs::write(dir.join("new.lua"), "x\n").unwrap();
    assert!(
        git::diff(&dir, "new.lua")
            .await
            .unwrap()
            .unwrap()
            .contains("+x")
    );
    assert!(git::diff(&dir, "../outside").await.is_err());

    git::discard(&dir, file).await.unwrap();
    assert_eq!(fs::read_to_string(dir.join(file)).unwrap(), "print(1)\n");
    git::discard(&dir, "new.lua").await.unwrap();
    assert!(!dir.join("new.lua").exists());
    assert_eq!(git::status(&dir).await.change_count, 0);
}
