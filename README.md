# Paddock

Deploy FiveM servers from a Mac to the Windows PC running them, with Git-like
commands. A project is a whole server data folder (`server.cfg` stays on the PC,
everything else is mirrored); history, branches and commits stay in your real Git
repository, one per server.

```
Mac: ~/fivem/my-server  ──TLS (LAN)──▶  PC: paddock-agent  ──▶  C:\FiveM-Servers\MyServer\…\server-data
```

## Layout

| Crate            | Role                                                                        |
| ---------------- | --------------------------------------------------------------------------- |
| `crates/core`    | Scanning (blake3), exclusions, Windows name checks, push/pull planning, wire protocol, TLS pinning, PIN pairing |
| `crates/client`  | Client library: paired agents, project config, push/pull/status/diff/history/rollback, watch, build hooks (shared by the CLI and the app) |
| `crates/agent`   | `paddock-agent`: servers configuration and detection, TLS server, in-place updates with version history, bridges, mDNS |
| `crates/cli`     | `paddock`: the command line                                                  |
| `crates/tray`    | `paddock-tray`: the agent without a console, with an icon in the Windows notification area |
| `app/`           | Paddock for macOS: Tauri 2 (Rust in `app/src-tauri`) with a React/TypeScript/Tailwind window in `app/src` (French interface, dark) |

## Install

On the PC, in PowerShell (no administrator rights):

```
irm https://github.com/naweeyy/paddock/releases/latest/download/install-windows.ps1 | iex
```

It installs `paddock-agent.exe` and `paddock-tray.exe` in
`%LOCALAPPDATA%\Programs\Paddock`, asks for the folders holding your FiveM
servers (a folder per server, or a folder of servers; several folders are fine),
installs `paddock-bridge` in each server and adds its block at the end of each
`server.cfg` (see [FiveM integration](#fivem-integration)), then starts the
icon in the notification area and at every logon. Restart each server once so
that it loads the bridge. Running it again updates the programs and keeps the
configuration.

If fxsync, Paddock's predecessor, is installed, the script stops and removes it
first: its programs, its start at logon, its `fxsync-bridge` resource and the
`ensure fxsync-bridge` and `add_ace resource.fxsync-bridge …` lines of its
servers' `server.cfg` (the previous file is kept as `server.cfg.fxsync.bak`).
Its settings and history stay in `%APPDATA%\fxsync-agent` and
`%LOCALAPPDATA%\fxsync-agent`.

On the Mac, in a terminal:

```
curl -fsSL https://github.com/naweeyy/paddock/releases/latest/download/install-mac.sh | sh
```

It puts `Paddock.app` in `/Applications` (or `~/Applications`), replacing an
older copy, and opens it. Pair it with the PIN shown in the PC's icon menu.

To uninstall:

```
irm https://github.com/naweeyy/paddock/releases/latest/download/uninstall-windows.ps1 | iex
curl -fsSL https://github.com/naweeyy/paddock/releases/latest/download/install-mac.sh | sh -s uninstall
```

On the PC, "Désinstaller Paddock…" in the icon menu does the same. Both remove
the bridge and its `server.cfg` block and leave the servers running.

The CLI (`paddock-macos` in each release) works without the app:

```
paddock pair                 # finds the PC on the LAN (or: paddock pair 192.168.1.20)
paddock server list          # the PC's servers
mkdir ~/fivem/my-server && cd ~/fivem/my-server
paddock init my-server       # this folder now mirrors that server
paddock pull                 # get the server's files
paddock push                 # send your changes back, restart the touched resources
```

## Commands

| Command                    | What it does                                                         |
| -------------------------- | -------------------------------------------------------------------- |
| `paddock status`            | Changes on the Mac, changes on the PC since the last sync, name problems |
| `paddock diff [paths…]`     | Line diff of what a push would change (PC → Mac)                      |
| `paddock push [--force] [-n]` | Build, make the PC identical to the Mac, restart touched resources (`--no-build`, `--no-restart`) |
| `paddock watch`             | Push on every save, with the server console streamed alongside       |
| `paddock logs [-f] [-n N] [-r res]` | Server console (recent lines, then follow)                  |
| `paddock restart [res…] [--stop]` | Restart resources by hand                                      |
| `paddock pull [--force] [-n]` | Bring the PC's changes to the Mac                                  |
| `paddock history`           | Versions deployed on the PC                                           |
| `paddock rollback <id>`     | Make a previous version live again and restart its resources (`--no-restart`) |
| `paddock server list`       | The PC's servers, whether they run and whether their bridge is connected |
| `paddock server start/stop/restart [id]` | Start or stop a server on the PC (default: this project's) |
| `paddock pair [--replace] / pc / unpair / discover` | Pair with the PC, show it, unpair |

## How syncing works

Each side lists its files with a blake3 hash of their content. The client compares
both lists with the one saved after the last sync (`.paddock/state.json`):

- **push** is refused when the PC changed since the last sync in a way the push
  would overwrite. `--force` overrides; the PC's content is archived in the history
  first, so nothing is lost.
- **pull** applies the PC's changes and keeps your local edits to files the PC did
  not touch. A file changed on both sides is a conflict; `--force` takes the PC's
  version.
- Only content the agent does not already have is uploaded, in 1 MiB chunks; an
  interrupted upload resumes where it stopped.
- The agent changes only the files that differ, in place, so the server can keep
  running: new content is written to a staging folder inside the data folder, then
  renamed over each old file (retrying while FXServer holds one open). What a push
  replaces or deletes is kept first, so every version of the history
  (`keep_versions`, 10 by default) can be restored, and a push that fails half-way
  puts the old files back.

## The macOS app

The app is organized around the PC's servers. The sidebar lists them, each with
whether it runs and how its folder on this Mac compares with the PC:

- a server with no folder on this Mac yet can be fetched: Paddock creates
  `~/fivem/<id>` (or another place), copies the server's files into it and, if
  asked, makes it a Git repository with a first commit; an existing folder can
  be linked instead. Its console and Start/Stop work before that;
- a server with a folder opens a view laid out like VS Code's Source Control:
  on the left the branch (pull, push, remote), the commit box, the changed
  files (click for `git diff HEAD`, discard on hover), the PC's state (files
  not deployed yet, files changed on the PC with Bring to Mac / Overwrite PC)
  and the deploys kept on the PC (roll back on hover); on the right the diff of
  the selected file, above the live console. Deploys (build, files sent,
  restarts) appear in the console at the time they ran, on the `paddock`
  channel; FiveM's `^n` colors and per-channel colors follow txAdmin's live
  console, and a click on a channel shows only its lines. Beside the console,
  the server's resources by folder (`[qb]`, `[standalone]`…) with their state:
  select one to see only its lines and to start, stop or restart it (the
  bridge reports them; after an update of Paddock, once the server has
  restarted). The header has the server's state and a link to its txAdmin
  panel on the PC;
- folders whose server the PC does not list (offline, or removed there) stay at
  the bottom of the list;
- each folder has a deploy mode: **on commit** (default: every time HEAD moves,
  from the app, a terminal or an editor, the working tree is deployed; at
  launch it deploys if the PC does not run HEAD yet), **on save**, or
  **manual** (⌘⇧↩ or the menu). Closing the window keeps Paddock in the menu
  bar, which lists the servers: deploy, restart resources, deploy mode, start
  or stop (after a confirmation), with a notification when done.

It uses the same pairing (`~/Library/Application Support/paddock`) and
`.paddock.toml` files as the CLI.

`npx tauri dev` runs it with hot reload. Opened from the Finder, the app takes
PATH from your login shell so build commands such as `npm run build` work. The
first time it looks for PCs, macOS asks to allow local network access.

## FiveM integration

The agent cannot talk to FXServer directly (txAdmin has no public API), so it
installs a small server-side resource, `paddock-bridge`, in each server under
`resources/[paddock]/` (at setup and at every start). It polls the
agent on `127.0.0.1:7421` with its server's own token from its `config.json`, runs
the resource commands the agent queues (`refresh`, `ensure`, `restart`,
`start`, `stop`) and the lines typed in the app's Console tab, forwards
the console (`RegisterConsoleListener`) and reports the resources with their
state, once a second when something changed. It works the same with or without
txAdmin. FXServer gives resources no CPU or memory figures that a resource can
read (`resmon` is in the game client only), so Paddock shows none.

`server.cfg` must start the bridge and let it run commands. The agent adds
this block at the end of each `server.cfg`, after copying the file to
`server.cfg.bak`, and changes nothing else in it:

```
# paddock: added automatically, do not edit
ensure paddock-bridge
add_ace resource.paddock-bridge command allow
# /paddock
```

The block is written once and kept up to date between its two marker lines
(at setup and at every start of the agent); lines already added by hand are
recognized and left alone. Uninstalling removes the block and only the block.
It takes effect when the server restarts.

`.paddock.toml`:

```toml
[hooks]
before_push = ["npm run build"]   # run in the project folder; a failure stops the push

[fivem]
restart = "ensure"                # "ensure", "restart" or "none"
resources = []                    # empty: resources whose files changed
```

A resource is a folder containing `fxmanifest.lua` (or `__resource.lua`); its name
is the folder name. After a push only the resources whose files changed are
restarted (new ones are started after a `refresh`), and a resource whose folder was
deleted is stopped.

`watch` pushes when the content of the watched files changes (blake3, not just
file events). With a build step it watches the whole project except the build
output folder (`sync.source`).

## Git

Each server folder on the Mac is meant to be its own Git repository (one GitHub
repository per server). Paddock runs the `git` installed on the Mac, never
interactively (a missing credential fails instead of waiting for a password):

- the app's Source Control column creates the
  repository (branch `main`, a `.gitignore` for `.paddock/`), lists the changed
  files, commits them, publishes and gets commits (`git pull --ff-only`: a
  divergence is left to you), and links the repository to GitHub, either by
  creating it with the GitHub CLI (`gh`, private by default) or with the address
  of an existing one;
- every push to the PC records the commit the folder was at, and whether it had
  uncommitted changes. `paddock history`, `paddock status` and the app show which
  commit each version came from; a rollback keeps the commit of the version it
  restores.

`server.cfg`, `cache/` and `db/` stay on the PC, so they are not in the
repository either; `.gitignore`, `.gitattributes` and `.github/` at the top of
the folder are not sent to the PC.

## Starting and stopping servers

The agent starts a server the way you would by hand: it runs its `FXServer.exe`,
which starts txAdmin, which starts the game server. It runs without a window and
does not depend on the agent: if the agent restarts, it finds the server again.
Its output becomes the console in Paddock (until the bridge would send the same
lines). A server started by hand is recognized by the path of its `FXServer.exe`.

Stopping drops the players first through the bridge (so that frameworks save
them, with `stop_message` from `agent.toml`), then ends every process of that
`FXServer.exe`, whoever started it.

Several servers can run at once. The agent refuses to start one whose game port
(`endpoint_add_tcp`/`endpoint_add_udp` in its `server.cfg`, 30120 by default) is
used by a running server. txAdmin's web port is `txadmin_port` in `agent.toml`;
when it is not set, the first server gets txAdmin's default (40120) and the next
ones 40121, 40122… (passed as `TXHOST_TXA_PORT`, like `TXHOST_DATA_PATH` for a
txData folder that is not next to the FXServer folder).

## Exclusions

The `.gitignore` at the top of the synced folder applies first (only that one,
not those of subfolders), so what a running server writes and Git ignores
(databases such as `xo.db`, logs) stays on the PC and is never overwritten or
reported. Then `.paddockignore` at the project root, in the same syntax (a
`!pattern` line there sends a file the `.gitignore` excludes, such as a built
web UI), then `sync.exclude` in `.paddock.toml`. Always excluded: `.git/`, `.paddock/`, `.paddock.toml`,
`.paddockignore`, `.DS_Store`, `._*`, `Thumbs.db`, `desktop.ini`, and the PC's own
files: `/server.cfg`, `/cache/`, `/db/` (FXServer's key-value store),
`/resources/[paddock]/`. The same rules apply on
the PC: excluded files there are left untouched by a push and never pulled.

## Names checked before sending

`status` reports, and `push` refuses, names Windows cannot store: `<>:"\|?*`,
control characters, reserved names (`CON`, `NUL`, `COM1`…, with or without an
extension), trailing dots or spaces, paths longer than 260 characters once on the
server, names that differ only by case. Accented names are normalized to NFC.

## Security

- The agent listens on the LAN only; never expose its port to the internet.
- Pairing: the agent shows a 6-digit PIN. Both sides run SPAKE2 with it, then
  confirm the key with MACs covering the agent's certificate fingerprint as each
  side sees it. An eavesdropper learns nothing it can brute-force offline, and a
  man in the middle is detected. The PIN changes after each pairing and after 3
  wrong attempts; failed attempts are slowed down.
- After pairing, the client pins the agent's self-signed certificate and
  authenticates with a token (the agent stores only its hash).
- One Mac per PC, one PC per Mac. While a Mac is paired the agent refuses other
  pairings and shows no PIN. To unpair, use Unlink in the app or `paddock unpair`
  on the Mac (both sides forget each other), or `paddock-agent unpair` on the PC
  (a running agent notices within 2 seconds). Either way the agent closes the
  unpaired Mac's open connections and shows a new PIN.
- The agent only writes inside the data folders of the servers in its
  configuration, and rejects any path that would leave them.

## Windows notes

- Set the PC's network profile to **Private** and allow `paddock-agent` through the
  firewall (TCP 7420, and UDP 5353 for discovery).
- Uploads and history live in `data_dir` (default `%LOCALAPPDATA%\paddock-agent`).
- macOS 15+: allow Paddock to access the local network when macOS asks.

## On the PC without a console

`paddock-tray.exe` runs the same agent as `paddock-agent serve`, without a window,
with an icon in the notification area. Its menu shows the port, the pairing PIN
or the paired Mac, each server with Start and Stop, "Ajouter un dossier de
serveurs…" (the same folder picker as the installer), the log
(`%LOCALAPPDATA%\paddock-agent\agent.log`), the configuration folder and
"Désinstaller Paddock…". Quitting it leaves the servers running; the next start
finds them again.

"Lancer Paddock à l'ouverture de session" in that menu, or `paddock-agent autostart on`, adds
`paddock-tray.exe` to `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
(no administrator rights). It starts when you log on, not at boot: for a PC that
reboots on its own, set Windows to log on automatically. Only the agent starts;
the servers are started from the Mac or the menu. `paddock-agent autostart off`
removes it, `autostart status` shows it.

Only one agent can listen on the port: stop `paddock-agent serve` before starting
`paddock-tray`, or the icon reports the port as already in use.

## Releases and updates

Work happens on `main`; only `v*` tags publish a release.
`scripts/release.sh X.Y.Z` (on a clean `main`) sets the version (one for the
whole workspace), commits it, tags `vX.Y.Z` and pushes `main` and the tag. The release workflow then
builds the Mac app (universal) and the Windows agent, signs them with the update
key and publishes a GitHub release with:

- `paddock-macos.app.tar.gz` + `latest.json` (what `install-mac.sh` installs
  and the app updates from), and `paddock-macos.dmg`;
- `paddock-agent.exe`, `paddock-tray.exe` + `agent-windows.json` (what the
  installer installs and the agent updates from);
- `install-mac.sh`, `install-windows.ps1`, `uninstall-windows.ps1`;
- `paddock-macos`, the CLI.

Release builds check for updates shortly after start and every 6 hours:

- the app installs a new version in the background and offers to restart
  (sidebar, menu bar);
- paddock-tray installs it and restarts itself; the FiveM servers keep running
  and are picked up again. `paddock-agent update` does the same by hand.

Every file is checked against the public key in `crates/core/src/lib.rs`
(`UPDATE_PUBLIC_KEY`, also in `tauri.conf.json`) before it is installed; the
signature must name the version the manifest announces (no downgrade to an
older signed release), and the agent also requires each file to be signed under
its own name. Local builds do not update. The repository needs one secret,
`TAURI_SIGNING_PRIVATE_KEY` (the private key file's content; the key has no
password). Losing the private key means installed copies can no longer be
updated.

## Development

```
cargo test --workspace        # unit tests + end-to-end tests (agent and client on 127.0.0.1)
scripts/fake-pc.sh            # a stand-in PC on this Mac: an agent on 127.0.0.1:47420 with
                              # two fake servers, to try the CLI and the app without Windows
scripts/build-mac.sh          # release build of Paddock.app and the CLI (--test: an app with
                              # its own identifier, to run next to the installed one)
```

`scripts/build-windows.ps1` builds and installs the agent and its icon on the PC.
`.github/workflows/ci.yml` runs the tests on macOS and builds the agent and the
icon on Windows.

Environment overrides: `PADDOCK_HOME` (client config), `PADDOCK_AGENT_HOME` (agent
config).

## License

MIT, see [LICENSE](LICENSE).
