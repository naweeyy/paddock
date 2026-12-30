//! End-to-end tests: a real agent on 127.0.0.1 and two folders standing for the Mac
//! project and a server data folder on the PC.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use paddock_agent::config::ServerConfig;
use paddock_agent::{Agent, AgentConfig, AgentOptions};
use paddock_client::conn;
use paddock_client::home::{AgentEntry, Home};
use paddock_client::ops::DiffBody;
use paddock_client::{NoProgress, Project, SyncError, SyncSession};
use paddock_core::proto::{RemoteError, Request};
use paddock_core::{CHUNK_SIZE, Hash};

const PIN: &str = "123456";
const SERVER: &str = "sandbox";

struct Env {
    _tmp: tempfile::TempDir,
    home: Home,
    addr: String,
    mac: PathBuf,
    pc: PathBuf,
}

impl Env {
    async fn new() -> Self {
        Self::with_fxserver(None).await
    }

    async fn with_fxserver(fxserver: Option<PathBuf>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let pc = tmp.path().join("pc/Sandbox/txData/Qbox.base");
        fs::create_dir_all(&pc).unwrap();
        fs::write(pc.join("server.cfg"), "sv_licenseKey secret\n").unwrap();
        let config_dir = tmp.path().join("agent-config");
        let mut config = AgentConfig::new(&config_dir, tmp.path().join("pc"), 0).unwrap();
        config.servers.push(ServerConfig {
            id: SERVER.into(),
            name: "Sandbox".into(),
            data: pc.clone(),
            fxserver,
            txdata: None,
            profile: "default".into(),
            txadmin_port: None,
        });
        config.listen = "127.0.0.1:0".parse().unwrap();
        config.data_dir = tmp.path().join("agent-data");
        config.mdns = false;
        config.keep_versions = 3;
        // Tests run in parallel: never share the default bridge port.
        config.bridge_listen = "127.0.0.1:0".parse().unwrap();
        let agent = Agent::bind(AgentOptions {
            config,
            config_dir,
            fixed_pin: Some(PIN.into()),
            on_pin: Arc::new(|_| {}),
        })
        .await
        .unwrap();
        let addr = agent.local_addr().unwrap().to_string();
        tokio::spawn(agent.run());

        let home = Home::at(tmp.path().join("home"));
        let entry = conn::pair(&addr, PIN, "test-mac").await.unwrap();
        home.set_paired(entry).unwrap();

        let mac = tmp.path().join("mac/sandbox");
        fs::create_dir_all(&mac).unwrap();
        Project::init(&mac, SERVER, None).unwrap();
        Env {
            _tmp: tmp,
            home,
            addr,
            mac,
            pc,
        }
    }

    async fn session(&self) -> SyncSession {
        SyncSession::open(Project::find(&self.mac).unwrap(), &self.home)
            .await
            .unwrap()
    }

    fn write_mac(&self, rel: &str, content: &str) {
        write(&self.mac, rel, content);
    }

    fn write_pc(&self, rel: &str, content: &str) {
        write(&self.pc, rel, content);
    }
}

fn write(root: &Path, rel: &str, content: &str) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, content).unwrap();
}

fn read(root: &Path, rel: &str) -> Option<String> {
    fs::read_to_string(root.join(rel)).ok()
}

fn sample(env: &Env) {
    env.write_mac("fxmanifest.lua", "fx_version 'cerulean'\ngame 'gta5'\n");
    env.write_mac("client/main.lua", "print('client')\n");
    env.write_mac("server/main.lua", "print('server')\n");
}

#[tokio::test]
async fn first_push_then_in_sync() {
    let env = Env::new().await;
    sample(&env);
    env.write_mac(".DS_Store", "junk");
    let mut s = env.session().await;

    let out = s.push(false, false, &mut NoProgress).await.unwrap();
    assert_eq!(out.ops.len(), 3);
    assert_eq!(out.uploaded_files, 3);
    assert_eq!(
        read(&env.pc, "client/main.lua").unwrap(),
        "print('client')\n"
    );
    assert!(read(&env.pc, ".DS_Store").is_none());
    assert!(read(&env.pc, ".paddock.toml").is_none());
    assert!(read(&env.pc, ".paddockignore").is_none());

    let a = s.analyze().await.unwrap();
    assert!(a.in_sync());
    assert!(a.local_changes.is_empty() && a.remote_changes.is_empty());
    let (live, _) = s.history().await.unwrap();
    assert_eq!(live.unwrap().kind, "push");
}

#[tokio::test]
async fn incremental_push_sends_only_changes() {
    let env = Env::new().await;
    sample(&env);
    let mut s = env.session().await;
    s.push(false, false, &mut NoProgress).await.unwrap();

    env.write_mac("client/main.lua", "print('client v2')\n");
    fs::remove_file(env.mac.join("server/main.lua")).unwrap();
    env.write_mac("shared/config.lua", "Config = {}\n");
    // Same content as an existing file: the agent copies it, nothing is uploaded.
    env.write_mac("client/copy.lua", "print('server')\n");

    let out = s.push(false, false, &mut NoProgress).await.unwrap();
    assert_eq!(out.ops.len(), 4);
    assert_eq!(out.uploaded_files, 2);
    assert_eq!(
        read(&env.pc, "client/main.lua").unwrap(),
        "print('client v2')\n"
    );
    assert_eq!(
        read(&env.pc, "client/copy.lua").unwrap(),
        "print('server')\n"
    );
    assert!(read(&env.pc, "server/main.lua").is_none());
    assert!(s.analyze().await.unwrap().in_sync());
}

#[tokio::test]
async fn push_refused_when_pc_changed_unless_forced() {
    let env = Env::new().await;
    sample(&env);
    let mut s = env.session().await;
    s.push(false, false, &mut NoProgress).await.unwrap();

    env.write_pc("server/main.lua", "print('edited on the PC')\n");
    env.write_mac("client/main.lua", "print('client v2')\n");

    let err = s.push(false, false, &mut NoProgress).await.unwrap_err();
    match err.downcast_ref::<SyncError>() {
        Some(SyncError::PushConflict(cs)) => {
            assert_eq!(cs.len(), 1);
            assert_eq!(cs[0].path, "server/main.lua");
        }
        other => panic!("expected a push conflict, got {other:?} / {err:#}"),
    }
    // Nothing was changed on the PC.
    assert_eq!(
        read(&env.pc, "client/main.lua").unwrap(),
        "print('client')\n"
    );

    s.push(true, false, &mut NoProgress).await.unwrap();
    assert_eq!(
        read(&env.pc, "server/main.lua").unwrap(),
        "print('server')\n"
    );
    // The PC edit was archived, not lost.
    let (_, versions) = s.history().await.unwrap();
    assert_eq!(versions[0].kind, "server-edit");
}

#[tokio::test]
async fn first_push_onto_existing_different_folder_is_refused() {
    let env = Env::new().await;
    sample(&env);
    env.write_pc("old.lua", "legacy");
    let mut s = env.session().await;
    let err = s.push(false, false, &mut NoProgress).await.unwrap_err();
    assert!(matches!(
        err.downcast_ref::<SyncError>(),
        Some(SyncError::PushConflict(_))
    ));
    s.push(true, false, &mut NoProgress).await.unwrap();
    assert!(read(&env.pc, "old.lua").is_none());
    let (_, versions) = s.history().await.unwrap();
    assert_eq!(versions[0].kind, "initial");
}

#[tokio::test]
async fn pull_merges_remote_changes_and_keeps_local_ones() {
    let env = Env::new().await;
    sample(&env);
    let mut s = env.session().await;
    s.push(false, false, &mut NoProgress).await.unwrap();

    env.write_pc("server/main.lua", "print('from the PC')\n");
    env.write_pc("server/new.lua", "-- new on the PC\n");
    fs::remove_file(env.pc.join("fxmanifest.lua")).unwrap();
    env.write_mac("client/main.lua", "print('local edit')\n");

    let out = s.pull(false, false, &mut NoProgress).await.unwrap();
    assert_eq!(out.ops.len(), 3);
    assert_eq!(out.kept_local.len(), 1);
    assert_eq!(
        read(&env.mac, "server/main.lua").unwrap(),
        "print('from the PC')\n"
    );
    assert_eq!(
        read(&env.mac, "server/new.lua").unwrap(),
        "-- new on the PC\n"
    );
    assert!(read(&env.mac, "fxmanifest.lua").is_none());
    assert_eq!(
        read(&env.mac, "client/main.lua").unwrap(),
        "print('local edit')\n"
    );

    // The local edit is still pending and now pushes without --force.
    let a = s.analyze().await.unwrap();
    assert_eq!(a.local_changes.len(), 1);
    assert!(a.push.conflicts.is_empty());
    s.push(false, false, &mut NoProgress).await.unwrap();
    assert_eq!(
        read(&env.pc, "client/main.lua").unwrap(),
        "print('local edit')\n"
    );
}

#[tokio::test]
async fn pull_conflict_needs_force() {
    let env = Env::new().await;
    sample(&env);
    let mut s = env.session().await;
    s.push(false, false, &mut NoProgress).await.unwrap();

    env.write_pc("client/main.lua", "print('pc')\n");
    env.write_mac("client/main.lua", "print('mac')\n");
    let err = s.pull(false, false, &mut NoProgress).await.unwrap_err();
    assert!(matches!(
        err.downcast_ref::<SyncError>(),
        Some(SyncError::PullConflict(_))
    ));
    assert_eq!(read(&env.mac, "client/main.lua").unwrap(), "print('mac')\n");

    s.pull(true, false, &mut NoProgress).await.unwrap();
    assert_eq!(read(&env.mac, "client/main.lua").unwrap(), "print('pc')\n");
    assert!(s.analyze().await.unwrap().in_sync());
}

#[tokio::test]
async fn exclusions_apply_on_both_sides() {
    let env = Env::new().await;
    sample(&env);
    fs::write(env.mac.join(".paddockignore"), "*.log\ncache/\n").unwrap();
    env.write_mac("debug.log", "noise");
    env.write_mac("web/node_modules/x/index.js", "module");
    let mut s = env.session().await;
    s.push(false, false, &mut NoProgress).await.unwrap();
    assert!(read(&env.pc, "debug.log").is_none());
    assert!(read(&env.pc, "web/node_modules/x/index.js").is_some());

    // Files the server keeps for itself (excluded) survive later pushes.
    env.write_pc("cache/data.bin", "server state");
    env.write_mac("client/main.lua", "print('v2')\n");
    let a = s.analyze().await.unwrap();
    assert!(a.remote_changes.is_empty());
    s.push(false, false, &mut NoProgress).await.unwrap();
    assert_eq!(read(&env.pc, "cache/data.bin").unwrap(), "server state");
}

#[tokio::test]
async fn windows_incompatible_names_block_the_push() {
    let env = Env::new().await;
    sample(&env);
    env.write_mac("client/what?.lua", "x");
    env.write_mac("client/con.lua", "x");
    let mut s = env.session().await;
    let a = s.analyze().await.unwrap();
    assert_eq!(a.blocking_problems().len(), 2);
    let err = s.push(false, false, &mut NoProgress).await.unwrap_err();
    assert!(
        matches!(err.downcast_ref::<SyncError>(), Some(SyncError::BadNames(p)) if p.len() == 2)
    );
    assert!(read(&env.pc, "fxmanifest.lua").is_none());
}

#[tokio::test]
async fn too_long_paths_block_the_push() {
    let env = Env::new().await;
    sample(&env);
    let deep = format!("{}/x.lua", vec!["d".repeat(50); 5].join("/"));
    env.write_mac(&deep, "x");
    let mut s = env.session().await;
    let err = s.push(false, false, &mut NoProgress).await.unwrap_err();
    assert!(matches!(
        err.downcast_ref::<SyncError>(),
        Some(SyncError::BadNames(_))
    ));
}

#[tokio::test]
async fn accented_names_are_stored_as_nfc() {
    let env = Env::new().await;
    sample(&env);
    // macOS tools often produce decomposed (NFD) names.
    let nfd = "client/cafe\u{301}.lua";
    env.write_mac(nfd, "-- accents\n");
    let mut s = env.session().await;
    s.push(false, false, &mut NoProgress).await.unwrap();
    let names: Vec<String> = fs::read_dir(env.pc.join("client"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    assert!(names.contains(&"caf\u{e9}.lua".to_string()), "{names:?}");
    assert!(s.analyze().await.unwrap().in_sync());
}

#[tokio::test]
async fn interrupted_upload_resumes() {
    let env = Env::new().await;
    sample(&env);
    let big: String = (0..(CHUNK_SIZE * 3 / 10))
        .map(|i| format!("{:09}\n", i % 1_000_000_000))
        .collect();
    env.write_mac("stream/big.txt", &big);
    let size = big.len() as u64;
    let hash = Hash::of(big.as_bytes());

    // Send only the first chunk, as if the connection had dropped.
    let mut s = env.session().await;
    s.session
        .conn
        .request(
            &Request::PutChunk {
                hash,
                offset: 0,
                size,
            },
            &big.as_bytes()[..CHUNK_SIZE],
        )
        .await
        .unwrap();
    drop(s);

    let mut s = env.session().await;
    let out = s.push(false, false, &mut NoProgress).await.unwrap();
    let small: u64 = ["fxmanifest.lua", "client/main.lua", "server/main.lua"]
        .iter()
        .map(|p| fs::metadata(env.mac.join(p)).unwrap().len())
        .sum();
    assert_eq!(out.uploaded_bytes, size - CHUNK_SIZE as u64 + small);
    assert_eq!(read(&env.pc, "stream/big.txt").unwrap(), big);
}

#[tokio::test]
async fn diff_shows_line_changes() {
    let env = Env::new().await;
    sample(&env);
    let mut s = env.session().await;
    s.push(false, false, &mut NoProgress).await.unwrap();
    env.write_mac("client/main.lua", "print('client')\nprint('added')\n");
    let diffs = s.diff(&[]).await.unwrap();
    assert_eq!(diffs.len(), 1);
    match &diffs[0].body {
        DiffBody::Text(t) => {
            assert!(t.contains("+print('added')"), "{t}");
            assert!(t.contains("--- pc/client/main.lua"), "{t}");
        }
        other => panic!("{other:?}"),
    }
    assert!(s.diff(&["server".into()]).await.unwrap().is_empty());
}

#[tokio::test]
async fn rollback_restores_a_previous_version() {
    let env = Env::new().await;
    sample(&env);
    let mut s = env.session().await;
    let v1 = s
        .push(false, false, &mut NoProgress)
        .await
        .unwrap()
        .version
        .unwrap();
    env.write_mac("client/main.lua", "print('v2')\n");
    s.push(false, false, &mut NoProgress).await.unwrap();
    assert_eq!(read(&env.pc, "client/main.lua").unwrap(), "print('v2')\n");

    let (rb, _) = s.rollback(&v1.id, false).await.unwrap();
    assert_eq!(rb.from.as_deref(), Some(v1.id.as_str()));
    assert_eq!(
        read(&env.pc, "client/main.lua").unwrap(),
        "print('client')\n"
    );
    // The Mac still has v2, now shown as a pending local change.
    let a = s.analyze().await.unwrap();
    assert_eq!(a.local_changes.len(), 1);
    assert!(a.remote_changes.is_empty());

    // History is bounded by keep_versions (3 in these tests).
    for i in 0..5 {
        env.write_mac("client/main.lua", &format!("print({i})\n"));
        s.push(false, false, &mut NoProgress).await.unwrap();
    }
    let (_, versions) = s.history().await.unwrap();
    assert_eq!(versions.len(), 3);
}

#[tokio::test]
async fn wrong_pin_is_rejected() {
    let env = Env::new().await;
    let entry = env.home.paired().unwrap().unwrap();
    conn::unpair(&entry, "test-mac").await.unwrap();
    let err = conn::pair(&env.addr, "000000", "intruder")
        .await
        .unwrap_err();
    let re = err.downcast_ref::<RemoteError>().expect("remote error");
    assert_eq!(re.code, paddock_core::proto::ErrorCode::PairingFailed);
}

#[tokio::test]
async fn pinned_certificate_and_token_are_enforced() {
    let env = Env::new().await;
    let good = env.home.pc().unwrap();

    let wrong_cert = AgentEntry {
        fingerprint: "0".repeat(64),
        ..good.clone()
    };
    let err = conn::open(&wrong_cert, "test-mac")
        .await
        .err()
        .expect("must fail");
    assert!(format!("{err:#}").contains("certificate"), "{err:#}");

    let wrong_token = AgentEntry {
        token: "f".repeat(64),
        ..good
    };
    let err = conn::open(&wrong_token, "test-mac")
        .await
        .err()
        .expect("must fail");
    let re = err.downcast_ref::<RemoteError>().expect("remote error");
    assert_eq!(re.code, paddock_core::proto::ErrorCode::Unauthorized);
}

#[tokio::test]
async fn agent_rejects_paths_escaping_the_root() {
    let env = Env::new().await;
    let mut s = env.session().await;
    for server in ["../outside", "/abs", "other"] {
        let err = s
            .session
            .conn
            .request(
                &Request::Scan {
                    server: server.into(),
                    ignore: vec![],
                },
                &[],
            )
            .await
            .unwrap_err();
        let re = err.downcast_ref::<RemoteError>().expect("remote error");
        assert_eq!(
            re.code,
            paddock_core::proto::ErrorCode::UnknownServer,
            "{server}"
        );
    }
    let err = s
        .session
        .conn
        .request(
            &Request::ReadFile {
                server: SERVER.into(),
                path: "../../agent-config/clients.json".into(),
                offset: 0,
                len: 100,
            },
            &[],
        )
        .await
        .unwrap_err();
    assert!(err.downcast_ref::<RemoteError>().is_some());
}

#[tokio::test]
async fn a_pc_accepts_one_mac_until_it_is_unpaired() {
    let env = Env::new().await;
    // A second Mac (or a second pairing) is refused while one is paired.
    let err = conn::pair(&env.addr, PIN, "other-mac").await.unwrap_err();
    let re = err.downcast_ref::<RemoteError>().expect("remote error");
    assert_eq!(re.code, paddock_core::proto::ErrorCode::AlreadyPaired);

    // The paired Mac unpairs: its token stops working and pairing is open again.
    let entry = env.home.paired().unwrap().unwrap();
    let console = tokio::spawn({
        let entry = entry.clone();
        async move { conn::console(&entry, "test-mac", SERVER, 0, true, |_| true).await }
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    conn::unpair(&entry, "test-mac").await.unwrap();
    // The live console of the unpaired Mac is cut at once.
    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), console)
        .await
        .expect("the console must close");
    let err = conn::open(&entry, "test-mac")
        .await
        .err()
        .expect("must fail");
    let re = err.downcast_ref::<RemoteError>().expect("remote error");
    assert_eq!(re.code, paddock_core::proto::ErrorCode::Unauthorized);

    let entry = conn::pair(&env.addr, PIN, "other-mac").await.unwrap();
    conn::open(&entry, "other-mac").await.unwrap();
}

#[tokio::test]
async fn gitignore_keeps_server_written_files_on_the_pc() {
    let env = Env::new().await;
    sample(&env);
    fs::write(env.mac.join(".gitignore"), "*.db\nweb/dist/\n").unwrap();
    // A built UI that Git ignores can still be sent.
    fs::write(env.mac.join(".paddockignore"), "!web/dist/\n").unwrap();
    env.write_mac("xo.db", "mac copy");
    env.write_mac("web/dist/index.html", "<html>");
    env.write_pc("xo.db", "written by the running server");
    let mut s = env.session().await;
    let a = s.analyze().await.unwrap();
    assert!(a.remote_changes.is_empty(), "{:?}", a.remote_changes);
    s.push(false, false, &mut NoProgress).await.unwrap();
    assert_eq!(
        read(&env.pc, "xo.db").unwrap(),
        "written by the running server"
    );
    assert_eq!(read(&env.pc, "web/dist/index.html").unwrap(), "<html>");
    assert!(s.analyze().await.unwrap().in_sync());
}

#[tokio::test]
async fn server_files_stay_on_the_pc() {
    let env = Env::new().await;
    sample(&env);
    env.write_mac("server.cfg", "mac config");
    env.write_pc("cache/files/a.bin", "cache");
    env.write_pc("db/default/LOCK", "kvp");
    let mut s = env.session().await;
    assert_eq!(s.server.name, "Sandbox");
    s.push(false, false, &mut NoProgress).await.unwrap();
    assert_eq!(
        read(&env.pc, "server.cfg").unwrap(),
        "sv_licenseKey secret\n"
    );
    assert_eq!(read(&env.pc, "cache/files/a.bin").unwrap(), "cache");
    assert_eq!(read(&env.pc, "db/default/LOCK").unwrap(), "kvp");
    assert!(s.analyze().await.unwrap().in_sync());
    // A pull into an empty folder brings the server, not its config.
    let fresh = env.mac.with_file_name("fresh");
    fs::create_dir_all(&fresh).unwrap();
    Project::init(&fresh, SERVER, None).unwrap();
    let mut f = SyncSession::open(Project::find(&fresh).unwrap(), &env.home)
        .await
        .unwrap();
    f.pull(false, false, &mut NoProgress).await.unwrap();
    assert_eq!(
        read(&fresh, "client/main.lua").unwrap(),
        "print('client')\n"
    );
    assert!(read(&fresh, "server.cfg").is_none());
    assert!(f.analyze().await.unwrap().in_sync());
}

#[tokio::test]
async fn unknown_server_and_missing_pairing_are_explained() {
    let env = Env::new().await;
    let other = env.mac.with_file_name("other");
    fs::create_dir_all(&other).unwrap();
    Project::init(&other, "nope", None).unwrap();
    let err = SyncSession::open(Project::find(&other).unwrap(), &env.home)
        .await
        .err()
        .expect("must fail");
    assert!(format!("{err:#}").contains("sandbox"), "{err:#}");

    env.home.clear_paired().unwrap();
    let err = SyncSession::open(Project::find(&env.mac).unwrap(), &env.home)
        .await
        .err()
        .expect("must fail");
    assert!(format!("{err:#}").contains("not paired"), "{err:#}");
}

/// A stand-in for FXServer.exe: prints like FXServer, then runs until killed.
#[cfg(unix)]
fn fake_fxserver(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let exe = dir.join("server/FXServer.exe");
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(
        &exe,
        "#!/bin/sh\ntrap 'exit 0' TERM\necho \"[    txAdmin] \x1b[32mstarting\x1b[0m port=$TXHOST_TXA_PORT\"\nwhile :; do sleep 1; done\n",
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    exe
}

#[cfg(unix)]
async fn wait_for<F: Fn(&paddock_core::proto::ServerInfo) -> bool>(
    env: &Env,
    id: &str,
    what: F,
) -> paddock_core::proto::ServerInfo {
    let entry = env.home.pc().unwrap();
    for _ in 0..80 {
        let all = conn::servers(&entry, "test-mac").await.unwrap();
        let s = all.into_iter().find(|s| s.id == id).unwrap();
        if what(&s) {
            return s;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    panic!("server {id} never reached the expected state");
}

#[cfg(unix)]
#[tokio::test]
async fn servers_start_and_stop_with_their_console() {
    use conn::ServerAction;
    use paddock_core::proto::{ErrorCode, RunState};

    let tmp = tempfile::tempdir().unwrap();
    let exe = fake_fxserver(&tmp.path().join("Sandbox"));
    // A failed assertion must not leave the fake server running.
    struct Cleanup(PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::process::Command::new("pkill")
                .args(["-KILL", "-f", &self.0.display().to_string()])
                .status();
        }
    }
    let _cleanup = Cleanup(exe.clone());
    let env = Env::with_fxserver(Some(exe.clone())).await;
    let entry = env.home.pc().unwrap();

    let s = wait_for(&env, SERVER, |_| true).await;
    assert_eq!(s.run, RunState::Stopped);
    assert!(s.can_start);
    assert_eq!(s.game_ports, vec![30120]);

    let s = conn::server_action(&entry, "test-mac", ServerAction::Start, SERVER)
        .await
        .unwrap();
    assert!(s.managed);
    assert_ne!(s.run, RunState::Stopped);
    // No bridge in server.cfg: running as soon as the process is.
    assert_eq!(s.run, RunState::Running);
    assert_eq!(s.txadmin_port, Some(40120));

    // A second start is refused.
    let err = conn::server_action(&entry, "test-mac", ServerAction::Start, SERVER)
        .await
        .unwrap_err();
    assert_eq!(
        err.downcast_ref::<RemoteError>().unwrap().code,
        ErrorCode::AlreadyRunning
    );

    // FXServer's output reaches the console, colors as FiveM codes.
    let mut lines = Vec::new();
    for _ in 0..40 {
        let mut got = Vec::new();
        conn::console(&entry, "test-mac", SERVER, 50, false, |l| {
            got.extend(l);
            true
        })
        .await
        .unwrap();
        if got.iter().any(|l| l.channel == "txAdmin") {
            lines = got;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let l = lines
        .iter()
        .find(|l| l.channel == "txAdmin")
        .expect("FXServer output in the console");
    assert_eq!(l.message, "^2starting^0 port=");

    let s = conn::server_action(&entry, "test-mac", ServerAction::Stop, SERVER)
        .await
        .unwrap();
    assert_eq!(s.run, RunState::Stopped);
    assert!(!s.managed);
    wait_for(&env, SERVER, |s| s.run == RunState::Stopped && !s.managed).await;
}

#[tokio::test]
async fn each_deploy_remembers_its_commit() {
    use paddock_client::git;
    let env = Env::new().await;
    sample(&env);
    git::init(&env.mac).await.unwrap();
    for args in [
        ["config", "user.name", "Test"],
        ["config", "user.email", "test@example.invalid"],
        ["config", "commit.gpgsign", "false"],
    ] {
        assert!(
            std::process::Command::new("git")
                .current_dir(&env.mac)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    let first = git::commit(&env.mac, "First").await.unwrap();

    let mut s = env.session().await;
    let v1 = s
        .push(false, false, &mut NoProgress)
        .await
        .unwrap()
        .version
        .unwrap();
    let g = v1.git.unwrap();
    assert_eq!(g.commit, first.sha);
    assert_eq!(g.subject, "First");
    assert_eq!(g.branch.as_deref(), Some("main"));
    // paddock's own state, written by the push, does not count as a change.
    assert!(!g.dirty);
    assert!(!git::head_ref(&env.mac).await.unwrap().dirty);

    // Uncommitted edits are deployed and flagged as such.
    env.write_mac("client/main.lua", "print('wip')\n");
    let v2 = s
        .push(false, false, &mut NoProgress)
        .await
        .unwrap()
        .version
        .unwrap();
    assert!(v2.git.as_ref().unwrap().dirty);

    // A rollback carries the commit of the version it restores.
    let mut s = env.session().await;
    let (v3, _) = s.rollback(&v1.id, false).await.unwrap();
    assert_eq!(v3.git.unwrap().commit, first.sha);
    let (live, _) = s.history().await.unwrap();
    assert_eq!(live.unwrap().id, v3.id);
}

#[tokio::test]
async fn a_server_is_cloned_into_a_new_folder() {
    use paddock_client::{clone, git};
    let env = Env::new().await;
    env.write_pc(
        "resources/[local]/garage/fxmanifest.lua",
        "fx_version 'cerulean'\n",
    );
    env.write_pc("resources/[local]/garage/server.lua", "print('garage')\n");
    env.write_pc("cache/files/blob.bin", "cache");

    let parent = env.mac.parent().unwrap().join("fivem");
    let dir = clone::prepare(&parent, SERVER).unwrap();
    let out = clone::fetch(&dir, &env.home, &mut NoProgress)
        .await
        .unwrap();
    assert_eq!(out.ops.len(), 2);
    assert_eq!(
        read(&dir, "resources/[local]/garage/server.lua").as_deref(),
        Some("print('garage')\n")
    );
    // What stays on the PC is not brought over.
    assert!(read(&dir, "server.cfg").is_none());
    assert!(!dir.join("cache").exists());
    // The folder is now a project of that server, in sync with it.
    let s = SyncSession::open(Project::find(&dir).unwrap(), &env.home)
        .await
        .unwrap();
    assert_eq!(s.project.config.remote.server, SERVER);

    // The same steps as clone::make_repo, with a local identity for the test.
    git::init(&dir).await.unwrap();
    for args in [
        ["config", "user.name", "Test"],
        ["config", "user.email", "test@example.invalid"],
        ["config", "commit.gpgsign", "false"],
    ] {
        assert!(
            std::process::Command::new("git")
                .current_dir(&dir)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    }
    git::commit(&dir, "Import").await.unwrap();
    let st = git::status(&dir).await;
    assert!(
        st.changes.is_empty(),
        "paddock's own files are ignored by Git"
    );

    // A second clone into the same, non-empty place is refused.
    let err = clone::prepare(&parent, SERVER).unwrap_err();
    assert!(err.downcast_ref::<clone::FolderNotEmpty>().is_some());
    assert!(clone::prepare(&parent, "../escape").is_err());
}
