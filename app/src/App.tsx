import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";
import {
  api,
  asUiError,
  frError,
  events,
  type AgentInfo,
  type ConsoleLine,
  type DeployEvent,
  type ProjectInfo,
  type ServerInfo,
  type Status,
  type UiError,
} from "./api";
import { Sidebar } from "./Sidebar";
import { ProjectView } from "./ProjectView";
import { PairDialog } from "./PairDialog";
import { AddProjectDialog } from "./AddProjectDialog";
import { ServerSetup } from "./ServerSetup";
import { CommandPalette } from "./CommandPalette";
import { entries as buildEntries } from "./entries";
import { Button, Icon, cx } from "./ui";

/** One push, rollback or restart, as reported by `deploy` events. */
export interface Run {
  id: number;
  action: string;
  started: number;
  /** Each event with the time it arrived, to sit among the console lines. */
  events: (DeployEvent & { at: number })[];
  ok: boolean | null;
}

/** The last comparison of a project with the PC. */
export interface Compared {
  status: Status | null;
  error: UiError | null;
}

const MAX_RUNS = 30;
const MAX_LINES = 2000;
/** The open project is compared often, the others now and then (for the sidebar). */
const POLL_MS = 5000;
const POLL_OTHERS_EVERY = 4;

export default function App() {
  const [projects, setProjects] = useState<ProjectInfo[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const [pc, setPc] = useState<AgentInfo | null>(null);
  const [servers, setServers] = useState<ServerInfo[]>([]);
  const [compared, setCompared] = useState<Record<string, Compared>>({});
  const [runs, setRuns] = useState<Record<string, Run[]>>({});
  const [consoles, setConsoles] = useState<Record<string, ConsoleLine[]>>({});
  const [dialog, setDialog] = useState<"pair" | "add" | null>(null);
  /** Server preselected in the add dialog. */
  const [addFor, setAddFor] = useState<string | null>(null);
  /** The open project's folder, to find it again when its row changes key. */
  const selectedPath = useRef<string | null>(null);
  const runId = useRef(0);
  const loadedConsoles = useRef(new Set<string>());
  const comparing = useRef(new Set<string>());
  const projectsRef = useRef<ProjectInfo[]>([]);
  projectsRef.current = projects;

  const refreshProjects = useCallback(async () => {
    setProjects(await api.projects());
  }, []);

  const refreshPc = useCallback(async () => {
    try {
      const [info, state] = await Promise.all([api.pc(), api.pcState()]);
      setPc(info && { ...info, connected: state.connected, revoked: state.revoked });
      setServers(state.servers);
    } catch {
      setPc(null);
    }
  }, []);

  const compare = useCallback(async (path: string) => {
    if (comparing.current.has(path)) return;
    comparing.current.add(path);
    try {
      const status = await api.status(path);
      setCompared((c) => ({ ...c, [path]: { status, error: null } }));
    } catch (e) {
      // What was known about the PC is no longer true: show nothing rather than stale facts.
      setCompared((c) => ({ ...c, [path]: { status: null, error: asUiError(e) } }));
    } finally {
      comparing.current.delete(path);
    }
  }, []);

  useEffect(() => {
    refreshProjects();
    refreshPc();
    const subs = [
      events.projectsChanged(() => {
        refreshProjects();
        refreshPc();
      }),
      events.projectChanged((path) => {
        refreshProjects();
        compare(path);
      }),
      events.pcState((st) => {
        setPc((p) => (p ? { ...p, connected: st.connected, revoked: st.revoked } : p));
        setServers(st.servers);
      }),
      events.console((server, lines) =>
        setConsoles((c) => {
          const next = [...(c[server] ?? []), ...lines];
          return { ...c, [server]: next.length > MAX_LINES ? next.slice(-MAX_LINES) : next };
        }),
      ),
      events.deploy((path, e) =>
        setRuns((all) => {
          const list = all[path] ?? [];
          if (e.type === "start") {
            const run: Run = { id: ++runId.current, action: e.action, started: Date.now(), events: [], ok: null };
            return { ...all, [path]: [run, ...list].slice(0, MAX_RUNS) };
          }
          if (list.length === 0) return all;
          const [cur, ...rest] = list;
          const updated: Run = {
            ...cur,
            events:
              e.type === "progress"
                ? [...cur.events.filter((x) => x.type !== "progress"), { ...e, at: Date.now() }]
                : [...cur.events, { ...e, at: Date.now() }],
            ok: e.type === "finished" ? e.ok : cur.ok,
          };
          return { ...all, [path]: [updated, ...rest] };
        }),
      ),
    ];
    return () => subs.forEach((p) => p.then((un) => un()));
  }, [refreshProjects, refreshPc, compare]);

  // Compare every project once, then keep the open one fresh (more slowly while
  // the window is behind the editor) and the others now and then.
  const projectKeys = projects.map((p) => p.path).join("\n");
  useEffect(() => {
    projectsRef.current.forEach((p) => compare(p.path));
    let ticks = 0;
    const timer = setInterval(() => {
      ticks++;
      const visible = document.visibilityState === "visible";
      const sel = selectedPath.current;
      if (sel && (visible || ticks % POLL_OTHERS_EVERY === 0)) compare(sel);
      if (ticks % POLL_OTHERS_EVERY === 0) projectsRef.current.forEach((p) => p.path !== sel && compare(p.path));
    }, POLL_MS);
    const onFocus = () => selectedPath.current && compare(selectedPath.current);
    window.addEventListener("focus", onFocus);
    return () => {
      clearInterval(timer);
      window.removeEventListener("focus", onFocus);
    };
  }, [projectKeys, compare]);

  // The PC came back, was paired or unpaired: compare everything again.
  const pcKey = pc ? `${pc.addr}|${pc.connected}|${pc.revoked}` : "";
  useEffect(() => {
    projectsRef.current.forEach((p) => compare(p.path));
  }, [pcKey, compare]);

  // Rows by server; the selection follows its folder if the row changes (the
  // PC's server list arrives after the projects).
  const list = buildEntries(servers, projects);
  const entry =
    list.find((e) => e.key === selected) ??
    list.find((e) => e.project && e.project.path === selectedPath.current) ??
    list[0] ??
    null;
  const project = entry?.project ?? null;
  const server = entry?.server ?? (project ? (servers.find((s) => s.id === project.server) ?? null) : null);
  selectedPath.current = project?.path ?? null;
  const select = (key: string) => setSelected(key);

  const projectPath = project?.path ?? null;
  useEffect(() => {
    if (projectPath) compare(projectPath);
  }, [projectPath, compare]);

  const serverId = pc ? (server?.id ?? project?.server ?? null) : null;

  // Fetch what the console feed already collected before this window listened.
  useEffect(() => {
    if (!serverId || loadedConsoles.current.has(serverId)) return;
    loadedConsoles.current.add(serverId);
    api.consoleLines(serverId).then((backlog) =>
      setConsoles((c) => {
        const live = c[serverId] ?? [];
        const firstLive = live[0]?.ts_ms ?? Infinity;
        return { ...c, [serverId]: [...backlog.filter((l) => l.ts_ms < firstLive), ...live] };
      }),
    );
  }, [serverId]);

  return (
    <div className="flex h-full">
      <CommandPalette entries={list} current={entry} onSelect={select} />
      <Sidebar
        entries={list}
        compared={compared}
        pc={pc}
        selected={entry?.key ?? null}
        runs={runs}
        onSelect={select}
        onAddProject={() => {
          setAddFor(null);
          setDialog("add");
        }}
        onPair={() => setDialog("pair")}
        onUnpaired={refreshPc}
      />
      <main className="flex min-w-0 flex-1 flex-col bg-bg">
        {project ? (
          <ProjectView
            key={project.path}
            project={project}
            compared={compared[project.path] ?? { status: null, error: null }}
            pc={pc}
            runs={runs[project.path] ?? []}
            server={server}
            console={serverId ? (consoles[serverId] ?? []) : []}
            onRefresh={() => compare(project.path)}
            onClearConsole={() => {
              if (!serverId) return;
              api.consoleClear(serverId);
              setConsoles((c) => ({ ...c, [serverId]: [] }));
            }}
            onRemoved={refreshProjects}
          />
        ) : server ? (
          <ServerSetup
            key={server.id}
            server={server}
            pc={pc}
            console={consoles[server.id] ?? []}
            onClearConsole={() => {
              api.consoleClear(server.id);
              setConsoles((c) => ({ ...c, [server.id]: [] }));
            }}
            onUseFolder={() => {
              setAddFor(server.id);
              setDialog("add");
            }}
          />
        ) : (
          <Welcome pc={pc} onPair={() => setDialog("pair")} />
        )}
      </main>
      {dialog === "pair" && (
        <PairDialog
          onClose={() => setDialog(null)}
          onPaired={() => {
            setDialog(null);
            refreshPc();
          }}
        />
      )}
      {dialog === "add" && (
        <AddProjectDialog
          pc={pc}
          servers={servers}
          preset={addFor}
          onClose={() => setDialog(null)}
          onAdded={(p) => {
            setDialog(null);
            selectedPath.current = p.path;
            setSelected(null);
            refreshProjects();
          }}
        />
      )}
    </div>
  );
}

/** Nothing to show yet: pair the PC, or say why it has no servers. */
function Welcome({ pc, onPair }: { pc: AgentInfo | null; onPair: () => void }) {
  const paired = pc !== null && !pc.revoked;
  return (
    <div className="flex h-full flex-col">
      <div className="h-12 shrink-0" data-tauri-drag-region />
      <div className="flex flex-1 items-center justify-center px-10 pb-12">
        <div className="w-full max-w-[400px]">
          <h1 className="text-xl font-medium">Paddock</h1>
          <ol className="mt-5 border-t border-line">
            <Step n={1} done={paired} title="Appairer le PC">
              {!paired && (
                <>
                  <p>Le PIN est dans le menu de l'icône Paddock sur le PC, dans la zone de notification.</p>
                  <Button variant="primary" className="mt-3" onClick={onPair}>
                    Appairer
                  </Button>
                </>
              )}
            </Step>
            <Step n={2} done={false} title="Serveurs">
              {!paired ? null : pc?.connected ? (
                <p>
                  Aucun serveur déclaré : « Ajouter un dossier de serveurs… » dans le menu de l'icône Paddock sur le PC.
                </p>
              ) : (
                <p>{frError({ code: "unreachable", message: "", paths: [] })}</p>
              )}
            </Step>
          </ol>
        </div>
      </div>
    </div>
  );
}

function Step({ n, done, title, children }: { n: number; done: boolean; title: string; children?: ReactNode }) {
  return (
    <li className="flex gap-3 border-b border-line py-4">
      <span
        className={cx(
          "flex size-5 shrink-0 items-center justify-center rounded-full text-xs",
          done ? "bg-ok/15 text-ok" : "bg-white/[0.08] text-ink-2",
        )}
      >
        {done ? <Icon name="check" size={12} /> : n}
      </span>
      <div className="flex min-w-0 flex-col items-start text-sm text-ink-2">
        <span className={cx("mb-0.5 text-base", done ? "text-ink-2" : "text-ink")}>{title}</span>
        {children}
      </div>
    </li>
  );
}
