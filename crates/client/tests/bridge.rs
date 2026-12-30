//! FiveM integration tests with a fake paddock-bridge: a task that speaks the same
//! HTTP protocol as `crates/agent/bridge/server.lua`.

use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use paddock_agent::config::ServerConfig;
use paddock_agent::{Agent, AgentConfig, AgentOptions};
use paddock_client::home::Home;
use paddock_client::project::Project;
use paddock_client::{NoProgress, SyncSession, conn};
use paddock_core::proto::{ErrorCode, RemoteError, ResourceCommand, ResourceVerb};

const PIN: &str = "123456";

struct Env {
    _tmp: tempfile::TempDir,
    home: Home,
    mac: PathBuf,
    /// Where the test's files go in the server folder, e.g. `resources/[local]/myres`.
    prefix: String,
    bridge_addr: String,
    bridge_token: String,
    /// Token of a second server on the same PC.
    other_token: String,
}

fn server(id: &str, data: PathBuf) -> ServerConfig {
    fs::create_dir_all(data.join("resources")).unwrap();
    fs::write(data.join("server.cfg"), "ensure paddock-bridge\n").unwrap();
    ServerConfig {
        id: id.into(),
        name: id.into(),
        data,
        fxserver: None,
        txdata: None,
        profile: "default".into(),
        txadmin_port: None,
    }
}

async fn env(prefix: &str) -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let config_dir = tmp.path().join("agent-config");
    let mut config = AgentConfig::new(&config_dir, tmp.path().join("pc"), 0).unwrap();
    config
        .servers
        .push(server("dev", tmp.path().join("pc/Dev/data")));
    config
        .servers
        .push(server("rp", tmp.path().join("pc/RP/data")));
    config.listen = "127.0.0.1:0".parse().unwrap();
    config.data_dir = tmp.path().join("agent-data");
    config.bridge_listen = "127.0.0.1:0".parse().unwrap();
    config.mdns = false;
    let agent = Agent::bind(AgentOptions {
        config,
        config_dir,
        fixed_pin: Some(PIN.into()),
        on_pin: Arc::new(|_| {}),
    })
    .await
    .unwrap();
    let addr = agent.local_addr().unwrap().to_string();
    let bridge_addr = agent.bridge_addr().unwrap().to_string();
    let bridge_token = agent.bridge_token("dev").unwrap().to_string();
    let other_token = agent.bridge_token("rp").unwrap().to_string();
    tokio::spawn(agent.run());

    let home = Home::at(tmp.path().join("home"));
    home.set_paired(conn::pair(&addr, PIN, "test-mac").await.unwrap())
        .unwrap();

    let mac = tmp.path().join("mac/dev");
    fs::create_dir_all(&mac).unwrap();
    Project::init(&mac, "dev", None).unwrap();
    Env {
        _tmp: tmp,
        home,
        mac,
        prefix: prefix.into(),
        bridge_addr,
        bridge_token,
        other_token,
    }
}

impl Env {
    async fn session(&self) -> SyncSession {
        SyncSession::open(Project::find(&self.mac).unwrap(), &self.home)
            .await
            .unwrap()
    }

    fn write(&self, rel: &str, content: &str) {
        let p = self.mac.join(&self.prefix).join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, content).unwrap();
    }
}

/// Minimal HTTP POST, enough for the agent's bridge endpoint.
async fn post(addr: &str, token: &str, body: &Value) -> (u16, Value) {
    let body = body.to_string();
    let mut s = TcpStream::connect(addr).await.unwrap();
    let req = format!(
        "POST /bridge/sync HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    s.write_all(req.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let text = String::from_utf8_lossy(&out);
    let status: u16 = text.split_whitespace().nth(1).unwrap().parse().unwrap();
    let body = text.split("\r\n\r\n").nth(1).unwrap_or("");
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

/// A fake FXServer with the bridge resource: `known` resources exist (stopped at
/// first); anything else is "missing".
struct FakeServer {
    states: Mutex<HashMap<String, String>>,
    pending_lines: Mutex<Vec<Value>>,
    executed: Mutex<Vec<String>>,
}

impl FakeServer {
    fn spawn(env: &Env, known: &[&str]) -> Arc<Self> {
        let server = Arc::new(Self {
            states: Mutex::new(
                known
                    .iter()
                    .map(|k| (k.to_string(), "stopped".to_string()))
                    .collect(),
            ),
            pending_lines: Mutex::new(Vec::new()),
            executed: Mutex::new(Vec::new()),
        });
        let s = server.clone();
        let addr = env.bridge_addr.clone();
        let token = env.bridge_token.clone();
        tokio::spawn(async move {
            let mut results: Vec<Value> = Vec::new();
            loop {
                let lines: Vec<Value> = std::mem::take(&mut *s.pending_lines.lock().unwrap());
                // Like FiveM's encoder, send `{}` for empty tables.
                let enc = |v: Vec<Value>| {
                    if v.is_empty() {
                        json!({})
                    } else {
                        Value::Array(v)
                    }
                };
                let body =
                    json!({ "lines": enc(lines), "results": enc(std::mem::take(&mut results)) });
                let (status, reply) = post(&addr, &token, &body).await;
                assert_eq!(status, 200);
                for cmd in reply["commands"].as_array().cloned().unwrap_or_default() {
                    results.push(s.run(&cmd));
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        });
        server
    }

    fn console(&self, channel: &str, msg: &str) {
        self.pending_lines
            .lock()
            .unwrap()
            .push(json!({ "c": channel, "m": msg }));
    }

    fn run(&self, cmd: &Value) -> Value {
        let id = cmd["id"].clone();
        let verb = cmd["verb"].as_str().unwrap();
        let name = cmd["resource"].as_str().unwrap_or("").to_string();
        if verb == "refresh" {
            return json!({ "id": id, "ok": true, "state": "refreshed" });
        }
        if verb == "exec" {
            let line = cmd["message"].as_str().unwrap_or("").to_string();
            self.console("cmd", &format!("ran {line}\n"));
            self.executed.lock().unwrap().push(line);
            return json!({ "id": id, "ok": true, "state": "sent" });
        }
        let mut states = self.states.lock().unwrap();
        let Some(state) = states.get_mut(&name) else {
            return json!({ "id": id, "ok": false, "state": "missing", "message": "resource not found" });
        };
        *state = if verb == "stop" { "stopped" } else { "started" }.into();
        let st = state.clone();
        drop(states);
        if verb != "stop" {
            self.console("citizen-server-impl", &format!("Started resource {name}\n"));
            self.console(&format!("script:{name}"), &format!("^2{name} ready^0\n"));
        }
        json!({ "id": id, "ok": true, "state": st })
    }
}

async fn wait_online(s: &mut SyncSession) {
    // The bridge counts as online after its first poll.
    for _ in 0..50 {
        let r = s
            .run_resources(
                vec![ResourceCommand {
                    verb: ResourceVerb::Refresh,
                    resource: String::new(),
                }],
                0,
            )
            .await;
        if r.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("bridge never came online");
}

#[tokio::test]
async fn push_restarts_the_resource_and_returns_its_console() {
    let env = env("resources/[local]/myres").await;
    env.write("fxmanifest.lua", "fx_version 'cerulean'\n");
    env.write("client/main.lua", "print('hi')\n");
    let server = FakeServer::spawn(&env, &["myres"]);
    let mut s = env.session().await;
    wait_online(&mut s).await;

    let out = s.push(false, false, &mut NoProgress).await.unwrap();
    assert_eq!(out.affected.changed, vec!["myres"]);
    let cmds = s.restart_commands(&out.affected);
    assert_eq!(cmds[0].verb, ResourceVerb::Refresh);
    assert_eq!(cmds[1].verb, ResourceVerb::Ensure);
    let (results, console) = s.run_resources(cmds, 300).await.unwrap();
    assert_eq!(results.len(), 1);
    assert!(results[0].ok);
    assert_eq!(results[0].state, "started");
    assert!(
        console
            .iter()
            .any(|l| l.message == "Started resource myres"),
        "{console:?}"
    );
    assert!(console.iter().any(|l| l.channel == "script:myres"));
    assert_eq!(server.states.lock().unwrap()["myres"], "started");
}

#[tokio::test]
async fn category_project_restarts_only_changed_resources_and_reports_missing() {
    let env = env("resources/[mine]").await;
    env.write("a/fxmanifest.lua", "fx_version 'cerulean'\n");
    env.write("b/fxmanifest.lua", "fx_version 'cerulean'\n");
    let _server = FakeServer::spawn(&env, &["a"]);
    let mut s = env.session().await;
    wait_online(&mut s).await;
    if let Err(e) = s.push(false, false, &mut NoProgress).await {
        panic!(
            "{e:#} {:?}",
            e.downcast_ref::<RemoteError>().map(|r| &r.paths)
        );
    }

    env.write("b/server.lua", "print('b')\n");
    let out = s.push(false, false, &mut NoProgress).await.unwrap();
    assert_eq!(out.affected.changed, vec!["b"]);
    let (results, _) = s
        .run_resources(s.restart_commands(&out.affected), 0)
        .await
        .unwrap();
    // The fake server does not know "b": the failure is reported, not hidden.
    assert!(!results[0].ok);
    assert_eq!(results[0].state, "missing");
}

#[tokio::test]
async fn restart_mode_and_resource_list_come_from_the_config() {
    let env = env("resources/[local]/myres").await;
    let cfg = env.mac.join(".paddock.toml");
    let text = fs::read_to_string(&cfg)
        .unwrap()
        .replace("restart = \"ensure\"", "restart = \"restart\"")
        .replace("resources = []", "resources = [\"other\", \"myres\"]");
    fs::write(&cfg, text).unwrap();
    env.write("fxmanifest.lua", "x");
    let mut s = env.session().await;
    let out = s.push(false, false, &mut NoProgress).await.unwrap();
    let cmds = s.restart_commands(&out.affected);
    let names: Vec<_> = cmds.iter().map(|c| (c.verb, c.resource.as_str())).collect();
    assert_eq!(
        names,
        vec![
            (ResourceVerb::Refresh, ""),
            (ResourceVerb::Restart, "other"),
            (ResourceVerb::Restart, "myres")
        ]
    );

    let text = fs::read_to_string(&cfg)
        .unwrap()
        .replace("restart = \"restart\"", "restart = \"none\"");
    fs::write(&cfg, text).unwrap();
    let s = env.session().await;
    assert!(s.restart_commands(&out.affected).is_empty());
}

#[tokio::test]
async fn offline_bridge_is_reported() {
    let env = env("resources/[local]/myres").await;
    let mut s = env.session().await;
    let err = s
        .run_resources(
            vec![ResourceCommand {
                verb: ResourceVerb::Ensure,
                resource: "myres".into(),
            }],
            0,
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.downcast_ref::<RemoteError>().unwrap().code,
        ErrorCode::BridgeOffline
    );
}

#[tokio::test]
async fn invalid_resource_names_are_rejected() {
    let env = env("resources/[local]/myres").await;
    let _server = FakeServer::spawn(&env, &[]);
    let mut s = env.session().await;
    wait_online(&mut s).await;
    let err = s
        .run_resources(
            vec![ResourceCommand {
                verb: ResourceVerb::Ensure,
                resource: "x; quit".into(),
            }],
            0,
        )
        .await
        .unwrap_err();
    assert_eq!(
        err.downcast_ref::<RemoteError>().unwrap().code,
        ErrorCode::BadRequest
    );
}

#[tokio::test]
async fn resource_list_comes_from_the_bridge() {
    let env = env("resources/[local]/myres").await;
    let entry = env.home.paired().unwrap().unwrap();
    let mut c = conn::open(&entry, "test-mac").await.unwrap();
    // Offline, or a bridge that does not report: nothing to show.
    assert_eq!(c.resource_list("dev").await.unwrap(), None);
    post(&env.bridge_addr, &env.bridge_token, &json!({})).await;
    assert_eq!(c.resource_list("dev").await.unwrap(), None);

    let list = json!([
        { "n": "zeta", "s": "stopped", "p": "resources\\[local]\\zeta" },
        { "n": "Alpha", "s": "started", "p": "resources/[qb]/Alpha", "v": "1.2.0", "d": "" },
        { "s": "started" },
    ]);
    post(
        &env.bridge_addr,
        &env.bridge_token,
        &json!({ "resources": list }),
    )
    .await;
    let got = c.resource_list("dev").await.unwrap().unwrap();
    let names: Vec<_> = got
        .iter()
        .map(|r| (r.name.as_str(), r.state.as_str(), r.path.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("Alpha", "started", "resources/[qb]/Alpha"),
            ("zeta", "stopped", "resources/[local]/zeta")
        ]
    );
    assert_eq!(got[0].version.as_deref(), Some("1.2.0"));
    assert_eq!(got[0].description, None);
    // An empty table comes as `{}` from FiveM's JSON encoder.
    post(
        &env.bridge_addr,
        &env.bridge_token,
        &json!({ "resources": {} }),
    )
    .await;
    assert_eq!(c.resource_list("dev").await.unwrap(), Some(vec![]));
    // The other server's bridge has reported nothing.
    assert_eq!(c.resource_list("rp").await.unwrap(), None);
}

#[tokio::test]
async fn bridge_endpoint_requires_the_token() {
    let env = env("resources/[local]/myres").await;
    let (status, _) = post(&env.bridge_addr, "wrong", &json!({})).await;
    assert_eq!(status, 401);
    let (status, reply) = post(&env.bridge_addr, &env.bridge_token, &json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(reply["commands"], json!([]));
}

#[tokio::test]
async fn console_backlog_and_follow() {
    let env = env("resources/[local]/myres").await;
    let server = FakeServer::spawn(&env, &[]);
    server.console("citizen-server-impl", "line one\nline two\n");
    let mut s = env.session().await;
    wait_online(&mut s).await;

    let mut got = Vec::new();
    s.console(10, false, |lines| {
        got.extend(lines);
        true
    })
    .await
    .unwrap();
    let texts: Vec<_> = got.iter().map(|l| l.message.as_str()).collect();
    assert_eq!(texts, vec!["line one", "line two"]);

    // Follow: lines printed after subscribing arrive on the stream.
    let (entry, client, id) = s.console_target();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        let _ = conn::console(&entry, &client, &id, 0, true, move |lines| {
            for l in lines {
                let _ = tx.send(l);
            }
            true
        })
        .await;
    });
    tokio::time::sleep(Duration::from_millis(200)).await;
    server.console("script:myres", "^1error^0 in main.lua\n");
    let line = tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("line within 5 s")
        .unwrap();
    assert_eq!(line.channel, "script:myres");
    assert_eq!(line.message, "^1error^0 in main.lua");
}

#[tokio::test]
async fn failing_build_hook_stops_the_push() {
    let dir = tempfile::tempdir().unwrap();
    let mut seen = Vec::new();
    paddock_client::hooks::run(&["true".into()], dir.path(), |c| seen.push(c.to_string())).unwrap();
    let err = paddock_client::hooks::run(
        &[
            "echo building".into(),
            "exit 3".into(),
            "touch never".into(),
        ],
        dir.path(),
        |_| {},
    )
    .unwrap_err();
    assert!(format!("{err}").contains("exit code 3"), "{err}");
    assert!(!dir.path().join("never").exists());
    assert_eq!(seen, vec!["true"]);
}

#[tokio::test]
async fn rollback_reports_the_resources_to_restart() {
    let env = env("resources/[local]/myres").await;
    env.write("fxmanifest.lua", "fx_version 'cerulean'\n");
    env.write("main.lua", "print('v1')\n");
    let _server = FakeServer::spawn(&env, &["myres"]);
    let mut s = env.session().await;
    wait_online(&mut s).await;

    s.push(false, false, &mut NoProgress).await.unwrap();
    env.write("main.lua", "print('v2')\n");
    s.push(false, false, &mut NoProgress).await.unwrap();
    let (_, versions) = s.history().await.unwrap();

    let (_, affected) = s.rollback(&versions[0].id, false).await.unwrap();
    assert_eq!(affected.changed, vec!["myres"]);
    let cmds = s.restart_commands(&affected);
    let (results, _) = s.run_resources(cmds, 0).await.unwrap();
    assert!(results[0].ok, "{results:?}");
}

#[tokio::test]
async fn each_server_has_its_own_bridge_and_console() {
    let env = env("resources/[local]/myres").await;
    let dev = FakeServer::spawn(&env, &["myres"]);
    dev.console("script:myres", "from dev\n");
    // The second server polls with its own token.
    let (status, _) = post(
        &env.bridge_addr,
        &env.other_token,
        &json!({ "lines": [{ "c": "script:x", "m": "from rp" }] }),
    )
    .await;
    assert_eq!(status, 200);
    let mut s = env.session().await;
    wait_online(&mut s).await;
    let mut got = Vec::new();
    s.console(10, false, |lines| {
        got.extend(lines);
        true
    })
    .await
    .unwrap();
    let texts: Vec<_> = got.iter().map(|l| l.message.as_str()).collect();
    assert_eq!(texts, vec!["from dev"]);

    let (entry, client, _) = s.console_target();
    let mut rp = Vec::new();
    conn::console(&entry, &client, "rp", 10, false, |lines| {
        rp.extend(lines);
        true
    })
    .await
    .unwrap();
    assert_eq!(rp.len(), 1);
    assert_eq!(rp[0].message, "from rp");

    let servers = conn::servers(&entry, &client).await.unwrap();
    let ids: Vec<_> = servers.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(ids, vec!["dev", "rp"]);
    assert!(
        servers
            .iter()
            .all(|s| s.bridge_in_cfg && s.problem.is_none())
    );
    // The agent installed the bridge resource in each server, outside the sync.
    let installed = s.server.data_dir.clone() + "/resources/[paddock]/paddock-bridge/config.json";
    assert!(std::path::Path::new(&installed).is_file());
    assert!(s.analyze().await.unwrap().remote.files.is_empty());
}

#[tokio::test]
async fn console_commands_run_through_the_bridge() {
    let env = env("resources/[local]/myres").await;
    let entry = env.home.paired().unwrap().unwrap();
    let mut c = conn::open(&entry, "test-mac").await.unwrap();
    let offline = c.console_command("dev", "status").await.unwrap_err();
    assert!(
        format!("{offline:#}").contains("not connected"),
        "{offline:#}"
    );

    let server = FakeServer::spawn(&env, &[]);
    let mut s = env.session().await;
    wait_online(&mut s).await;
    c.console_command("dev", "  say hello  ").await.unwrap();
    assert_eq!(*server.executed.lock().unwrap(), vec!["say hello"]);
    for bad in ["", "   ", "a\nb"] {
        assert!(c.console_command("dev", bad).await.is_err(), "{bad:?}");
    }
    assert!(c.console_command("dev", &"x".repeat(1025)).await.is_err());
    tokio::time::sleep(Duration::from_millis(200)).await;

    let mut got = Vec::new();
    s.console(10, false, |lines| {
        got.extend(lines);
        true
    })
    .await
    .unwrap();
    let texts: Vec<_> = got
        .iter()
        .map(|l| (l.channel.as_str(), l.message.as_str()))
        .collect();
    assert_eq!(
        texts,
        vec![("cmd", "> say hello"), ("cmd", "ran say hello")]
    );
}
