// Typed access to the Rust side (see app/src-tauri/src/commands.rs and dto.rs).
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type ChangeKind = "added" | "modified" | "deleted";
export interface Change {
  path: string;
  kind: ChangeKind;
}

export interface VersionInfo {
  id: string;
  created: number;
  kind: string;
  client: string;
  files: number;
  bytes: number;
  digest: string;
  from?: string | null;
  /** The Git commit this content came from. */
  git?: GitRef | null;
}

export interface GitRef {
  commit: string;
  branch?: string | null;
  subject: string;
  /** Deployed with changes not committed yet. */
  dirty: boolean;
}

export interface CommitInfo {
  sha: string;
  short: string;
  subject: string;
  author: string;
  time: number;
}

export interface GitChange {
  path: string;
  kind: "added" | "modified" | "deleted" | "renamed" | "untracked" | "conflict";
}

export interface GitStatus {
  available: boolean;
  repo: boolean;
  root?: string | null;
  branch?: string | null;
  head?: CommitInfo | null;
  upstream?: string | null;
  ahead: number;
  behind: number;
  changes: GitChange[];
  changeCount: number;
  remote?: string | null;
  web?: string | null;
  gh: boolean;
}

/** A server fetched into a new folder of this Mac. */
export interface Cloned {
  project: ProjectInfo;
  files: number;
  bytes: number;
  commit?: string | null;
  gitError?: UiError | null;
}

export interface CloneProgress {
  server: string;
  label: string;
  done: number;
  total: number;
}

export interface UiError {
  code: string;
  message: string;
  paths: string[];
}

/** A FiveM server configured on the PC. */
export interface ServerInfo {
  id: string;
  name: string;
  data_dir: string;
  data_len: number;
  bridge: boolean;
  /** server.cfg starts paddock-bridge. */
  bridge_in_cfg: boolean;
  problem?: string | null;
  run: RunState;
  /** Started by paddock (otherwise by hand, or by txAdmin before paddock). */
  managed: boolean;
  /** When paddock started it (Unix seconds). */
  since?: number | null;
  txadmin_port?: number | null;
  game_ports: number[];
  /** FXServer.exe is configured and exists on the PC. */
  can_start: boolean;
}

export type RunState = "stopped" | "starting" | "running" | "stopping";
export type ServerAction = "start" | "stop" | "restart";

/** The app's own update (release builds only). */
export type UpdateStatus =
  | { state: "off" }
  | { state: "idle" }
  | { state: "checking" }
  | { state: "installing"; version: string }
  | { state: "ready"; version: string }
  | { state: "failed"; error: string };

/** When a folder deploys by itself. */
export type DeployMode = "commit" | "save" | "manual";

export interface ProjectInfo {
  path: string;
  name: string;
  /** Id of the project's server on the PC. */
  server: string | null;
  /** The automatic deploy task runs. */
  watching: boolean;
  mode: DeployMode;
  error: string | null;
}

export interface Problem {
  path: string;
  message: string;
  blocking: boolean;
}

export interface Status {
  server: ServerInfo;
  source: string;
  live: VersionInfo | null;
  localChanges: Change[];
  remoteChanges: Change[];
  pushConflicts: Change[];
  pullConflicts: Change[];
  problems: Problem[];
  bridgeOnline: boolean;
  inSync: boolean;
  hasBase: boolean;
  hooks: string[];
  watching: boolean;
  resources: string[];
}

export interface History {
  live: VersionInfo | null;
  versions: VersionInfo[];
}

export interface Diff {
  path: string;
  kind: ChangeKind;
  text: string | null;
  note: string | null;
}

export interface Pulled {
  ops: Change[];
  keptLocal: Change[];
  bytes: number;
}

export interface AgentInfo {
  addr: string;
  fingerprint: string;
  pairedAt: number;
  connected: boolean;
  /** The PC no longer knows this Mac (it was unpaired on the PC). */
  revoked: boolean;
}

export interface FoundAgent {
  addr: string;
  /** The PC's computer name. */
  name: string;
  /** Start of the certificate fingerprint (informational). */
  fingerprint: string | null;
}

/** The paired PC as the app's watcher last saw it. */
export interface PcState {
  connected: boolean;
  revoked: boolean;
  servers: ServerInfo[];
}

export interface ResourceResult {
  verb: string;
  resource: string;
  ok: boolean;
  state: string;
  message?: string;
}

export interface ConsoleLine {
  ts_ms: number;
  channel: string;
  message: string;
}

/** A resource of a running server, as its paddock-bridge reports it. */
export interface ResourceInfo {
  name: string;
  /** started, stopped, starting, stopping, uninitialized… */
  state: string;
  /** Folder in the server's data folder, e.g. `resources/[qb]/qb-core`. */
  path: string;
  version?: string;
  description?: string;
  author?: string;
  /** As the manifest declares them; `/server:5181`-style requirements included. */
  dependencies?: string[];
}

/** A line of server.cfg (or a file it runs with `exec`) that starts or stops resources. */
export interface StartupEntry {
  /** A resource, or a category such as `[qb]`. */
  target: string;
  verb: "ensure" | "start" | "stop" | string;
  file: string;
  line: number;
  /** In Paddock's block, so Paddock can take it out. */
  managed: boolean;
}

export interface PerfSample {
  ts_ms: number;
  tick_avg_ms?: number;
  tick_max_ms?: number;
  cpu?: number;
  memory?: number;
}

export interface Hitch {
  ts_ms: number;
  thread: string;
  ms: number;
}

export interface PerfData {
  samples: PerfSample[];
  hitches: Hitch[];
  cpus: number;
  memory: number;
}

export type RestartMode = "ensure" | "restart" | "none";

/** What the app lets the user change in .paddock.toml. */
export interface ProjectSettings {
  source: string;
  exclude: string[];
  before_push: string[];
  restart: RestartMode;
  resources: string[];
}

export type CheckStatus = "ok" | "warn" | "fail";

export interface Check {
  id: string;
  status: CheckStatus;
  detail?: string;
}

/** server.cfg as read on the PC: its text, a hash to save against, and the kept versions. */
export interface CfgDoc {
  text: string;
  hash: string;
  history: { id: string; saved_ms: number; size: number }[];
}

export type ResourceVerb = "start" | "stop" | "restart" | "ensure";

export type DeployEvent =
  | { type: "start"; action: string }
  | { type: "hook"; command: string }
  | { type: "hookOutput"; line: string }
  | { type: "progress"; label: string; done: number; total: number }
  | { type: "changes"; ops: Change[] }
  | { type: "pushed"; version: VersionInfo; bytes: number; seconds: number }
  | { type: "rolledBack"; version: VersionInfo; to: string }
  | { type: "upToDate" }
  | { type: "restarted"; results: ResourceResult[] }
  | { type: "warning"; message: string }
  | { type: "failed"; error: UiError }
  | { type: "finished"; ok: boolean };

/** Errors from commands arrive as UiError objects; anything else is wrapped. */
export function asUiError(e: unknown): UiError {
  if (e && typeof e === "object" && "code" in e && "message" in e) return e as UiError;
  return { code: "error", message: String(e), paths: [] };
}

/** The error in plain French; known codes get a message that says what to do. */
export function frError(e: UiError): string {
  switch (e.code) {
    case "unreachable":
      return "paddock-agent ne répond pas (agent arrêté, ou réseau Windows en Public ?).";
    case "push_conflict":
      return "Le PC a changé depuis le dernier déploiement : récupérer ou écraser.";
    case "pull_conflict":
      return "Fichiers modifiés des deux côtés.";
    case "bad_names":
      return "Noms de fichiers refusés par Windows.";
    case "pairing_failed":
      return "PIN incorrect.";
    case "already_paired":
      return "PC déjà appairé à un autre Mac : « paddock-agent unpair » sur le PC, puis le nouveau PIN.";
    case "locked":
      return "Fichiers verrouillés par FXServer sur le PC. Réessayer.";
    case "unreadable": {
      const p = e.paths[0] ?? "";
      const top = p.split("/")[0];
      return `${p} est verrouillé sur le PC. S'il est écrit par le serveur, ajouter /${top}/ à .paddockignore.`;
    }
    case "remote_changed":
      return "Le PC a changé pendant le transfert. Réessayer.";
    case "bridge_offline":
      return "paddock-bridge non connecté.";
    case "already_running":
      return "Déjà en marche.";
    case "port_in_use":
      return `Port pris : ${e.message}`;
    case "cannot_start":
      return e.message;
    case "git_missing":
      return "git introuvable (xcode-select --install).";
    case "git_identity":
      return "user.name / user.email non définis (git config --global).";
    case "git_nothing":
      return "Rien à commit.";
    case "git_no_remote":
      return "Aucun remote.";
    case "git_diverged":
      return "Branches divergentes : git pull --rebase.";
    case "git_auth":
      return `Accès refusé par le remote : ${e.message}`;
    case "gh_missing":
      return "gh introuvable (brew install gh).";
    case "gh_login":
      return "gh non connecté (gh auth login).";
    case "unknown_server":
      return "Serveur inconnu du PC.";
    case "folder_not_empty":
      return e.message;
    case "not_a_project":
      return "Pas de .paddock.toml.";
    default:
      return e.message;
  }
}

export const api = {
  projects: () => invoke<ProjectInfo[]>("projects_list"),
  addProject: (path: string) => invoke<ProjectInfo>("project_add", { path }),
  initProject: (path: string, server: string) => invoke<ProjectInfo>("project_init", { path, server }),
  removeProject: (path: string) => invoke<void>("project_remove", { path }),
  status: (path: string) => invoke<Status>("project_status", { path }),
  push: (path: string, force = false) => invoke<void>("project_push", { path, force }),
  pull: (path: string, force = false) => invoke<Pulled>("project_pull", { path, force }),
  restart: (path: string) => invoke<void>("project_restart", { path }),
  rollback: (path: string, version: string) => invoke<void>("project_rollback", { path, version }),
  diff: (path: string, file: string) => invoke<Diff | null>("project_diff", { path, file }),
  history: (path: string) => invoke<History>("project_history", { path }),
  updateStatus: () => invoke<UpdateStatus>("update_status"),
  updateCheck: () => invoke<UpdateStatus>("update_check"),
  updateRestart: () => invoke<void>("update_restart"),
  setDeployMode: (path: string, mode: DeployMode) => invoke<void>("set_deploy_mode", { path, mode }),
  consoleLines: (server: string) => invoke<ConsoleLine[]>("console_lines", { server }),
  consoleClear: (server: string) => invoke<void>("console_clear", { server }),
  /** `null` when the bridge does not report resources (server stopped, or bridge older than the server's start). */
  resources: (server: string) => invoke<ResourceInfo[] | null>("resource_list", { server }),
  resourceAction: (server: string, resource: string, verb: ResourceVerb) =>
    invoke<ResourceResult>("resource_action", { server, resource, verb }),
  serverAction: (server: string, action: ServerAction) => invoke<void>("server_action", { server, action }),
  resourceBatch: (server: string, resources: string[], verb: ResourceVerb) =>
    invoke<ResourceResult[]>("resource_batch", { server, resources, verb }),
  startup: (server: string) => invoke<StartupEntry[]>("resource_startup", { server }),
  setStartup: (server: string, resource: string, on: boolean) =>
    invoke<StartupEntry[]>("resource_set_startup", { server, resource, on }),
  revealResource: (project: string, resource: string) => invoke<void>("reveal_resource", { project, resource }),
  projectSettings: (path: string) => invoke<ProjectSettings>("project_settings", { path }),
  projectSaveSettings: (path: string, settings: ProjectSettings) => invoke<ProjectSettings>("project_save_settings", { path, settings }),
  perf: (server: string) => invoke<PerfData>("perf_read", { server }),
  diagnose: (server: string) => invoke<{ checks: Check[]; elapsed_ms: number }>("diagnose", { server }),
  cfgRead: (server: string) => invoke<CfgDoc>("cfg_read", { server }),
  cfgSave: (server: string, text: string, expected: string) => invoke<CfgDoc>("cfg_save", { server, text, expected }),
  cfgVersion: (server: string, id: string) => invoke<string>("cfg_version", { server, id }),
  consoleCommand: (server: string, line: string) => invoke<void>("console_command", { server, line }),
  /** Open `file` of `resource` at `line`, in the project's folder on this Mac. */
  openScript: (project: string, resource: string, file: string, line: number) =>
    invoke<void>("open_script", { project, resource, file, line }),
  /** The PC this Mac is paired with (one at most). */
  pc: () => invoke<AgentInfo | null>("pc_get"),
  /** Whether the PC answers, and its servers. */
  pcState: () => invoke<PcState>("pc_state"),
  discover: () => invoke<FoundAgent[]>("agents_discover"),
  pair: (addr: string, pin: string) => invoke<void>("pc_pair", { addr, pin }),
  /** Resolves to whether the PC could be told to forget this Mac. */
  unpair: () => invoke<boolean>("pc_unpair"),
  reveal: (path: string) => invoke<void>("reveal", { path }),
  openUrl: (url: string) => invoke<void>("open_url", { url }),
  /** The paired PC's txAdmin panel, in the browser. */
  openTxadmin: (port: number) => invoke<void>("open_txadmin", { port }),
  cloneParent: () => invoke<string>("clone_parent"),
  serverClone: (server: string, parent: string, git: boolean) => invoke<Cloned>("server_clone", { server, parent, git }),
  git: {
    status: (path: string) => invoke<GitStatus>("git_status", { path }),
    log: (path: string) => invoke<CommitInfo[]>("git_log", { path }),
    init: (path: string) => invoke<void>("git_init", { path }),
    commit: (path: string, message: string) => invoke<CommitInfo>("git_commit", { path, message }),
    push: (path: string) => invoke<void>("git_push", { path }),
    pull: (path: string) => invoke<void>("git_pull", { path }),
    fetch: (path: string) => invoke<void>("git_fetch", { path }),
    diff: (path: string, file: string) => invoke<string | null>("git_diff", { path, file }),
    discard: (path: string, file: string) => invoke<void>("git_discard", { path, file }),
    setRemote: (path: string, url: string) => invoke<void>("git_set_remote", { path, url }),
    createGithub: (path: string, name: string, priv: boolean) =>
      invoke<string>("git_create_github", { path, name, private: priv }),
  },
};

export const events = {
  deploy: (cb: (path: string, e: DeployEvent) => void): Promise<UnlistenFn> =>
    listen<{ path: string; event: DeployEvent }>("deploy", (m) => cb(m.payload.path, m.payload.event)),
  console: (cb: (server: string, lines: ConsoleLine[]) => void): Promise<UnlistenFn> =>
    listen<{ server: string; lines: ConsoleLine[] }>("console", (m) => cb(m.payload.server, m.payload.lines)),
  consoleState: (cb: (server: string, connected: boolean) => void): Promise<UnlistenFn> =>
    listen<{ server: string; connected: boolean }>("console-state", (m) =>
      cb(m.payload.server, m.payload.connected),
    ),
  pcState: (cb: (s: PcState) => void): Promise<UnlistenFn> =>
    listen<PcState>("pc-state", (m) => cb(m.payload)),
  projectChanged: (cb: (path: string) => void): Promise<UnlistenFn> =>
    listen<string>("project-changed", (m) => cb(m.payload)),
  update: (cb: (s: UpdateStatus) => void): Promise<UnlistenFn> => listen<UpdateStatus>("update", (m) => cb(m.payload)),
  projectsChanged: (cb: () => void): Promise<UnlistenFn> => listen("projects-changed", () => cb()),
  cloneProgress: (cb: (p: CloneProgress) => void): Promise<UnlistenFn> =>
    listen<CloneProgress>("clone-progress", (m) => cb(m.payload)),
};
