import { Suspense, lazy, useCallback, useEffect, useRef, useState } from "react";
import { api, type AgentInfo, type ConsoleLine, type GitStatus, type ProjectInfo, type ServerInfo } from "./api";
import type { Compared, Run } from "./App";
import { homePath } from "./format";
import { ConsolePane } from "./ConsolePane";
import { FX_CHANNEL } from "./deployLines";
import { DiffPane } from "./DiffPane";
import { ResourcesPage } from "./ResourcesPage";
import { ServerPower, usePower } from "./ServerPower";
import { PALETTE_EVENT, type PaletteRequest } from "./CommandPalette";
import { PerfPage } from "./PerfPage";
import { SettingsPage } from "./SettingsPage";
import { SourceControl, type Selection } from "./SourceControl";
import { runText } from "./state";
import { Button, Icon, IconButton, MenuButton, RUN_TONE, TONE_TEXT, ask, cx, type Tone } from "./ui";

interface Props {
  project: ProjectInfo;
  compared: Compared;
  pc: AgentInfo | null;
  /** The project's server, as the PC last listed it. */
  server: ServerInfo | null;
  runs: Run[];
  console: ConsoleLine[];
  onRefresh: () => void;
  onClearConsole: () => void;
  onRemoved: () => void;
}

const CfgEditor = lazy(() => import("./CfgEditor").then((m) => ({ default: m.CfgEditor })));

const SPLIT_KEY = "paddock.split";
const TAB_KEY = "paddock.tab";

type Tab = "code" | "console" | "resources" | "cfg" | "perf" | "settings";
const TABS: { id: Tab; label: string; later?: boolean }[] = [
  { id: "code", label: "Code" },
  { id: "console", label: "Console" },
  { id: "resources", label: "Ressources" },
  { id: "cfg", label: "server.cfg" },
  { id: "perf", label: "Performances" },
  { id: "settings", label: "Réglages" },
];

function savedTab(): Tab {
  const t = localStorage.getItem(TAB_KEY);
  return TABS.some((x) => x.id === t && !x.later) ? (t as Tab) : "code";
}

export function ProjectView({ project, compared, pc, server, runs, console, onRefresh, onClearConsole, onRemoved }: Props) {
  const { status, error } = compared;
  const path = project.path;
  const { git, refresh: refreshGit } = useGit(path);
  const [selection, setSelection] = useState<Selection | null>(null);
  const [focus, setFocus] = useState<string | null>(null);
  const [notice, setNotice] = useState<{ tone: Tone; text: string } | null>(null);
  const [tab, setTabState] = useState<Tab>(savedTab);
  const [cfgOpened, setCfgOpened] = useState(tab === "cfg");
  const [diagnoseRequest, setDiagnoseRequest] = useState(0);
  const setTab = (t: Tab) => {
    setTabState(t);
    if (t === "cfg") setCfgOpened(true);
    localStorage.setItem(TAB_KEY, t);
  };
  useEffect(() => {
    const onRequest = (e: Event) => {
      const r = (e as CustomEvent<PaletteRequest>).detail;
      setTab(r.tab);
      if (r.diagnose) setDiagnoseRequest(1);
    };
    window.addEventListener(PALETTE_EVENT, onRequest);
    return () => window.removeEventListener(PALETTE_EVENT, onRequest);
  });
  const { powering, power } = usePower(server, setNotice);
  const running = runs[0]?.ok === null;

  // A new folder: nothing selected from the previous one.
  useEffect(() => {
    setSelection(null);
    setFocus(null);
  }, [path]);
  // Drop the selection once the file has no change left.
  useEffect(() => {
    if (!selection) return;
    const still =
      selection.source === "git"
        ? !git || git.changes.some((c) => c.path === selection.path)
        : !status || [...status.localChanges, ...status.remoteChanges].some((c) => c.path === selection.path);
    if (!still) setSelection(null);
  }, [git, status, selection]);
  useEffect(() => {
    if (notice?.tone !== "ok") return;
    const t = setTimeout(() => setNotice(null), 5000);
    return () => clearTimeout(t);
  }, [notice]);

  // ⌘⇧↩ deploys the working tree as it is.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey && e.shiftKey && e.key === "Enter" && !running && status && !error) {
        e.preventDefault();
        api.push(path, false);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  });

  const restartBlocked = running
    ? "Action en cours"
    : !status
      ? "PC injoignable"
      : !status.live
        ? "Rien de déployé"
        : server?.run === "stopped"
          ? "Serveur arrêté"
          : !status.bridgeOnline
            ? "paddock-bridge non connecté"
            : null;

  const diffVersion = JSON.stringify([git?.changes, status?.localChanges, status?.remoteChanges, status?.live?.id]);
  const bridgeMissing = server?.run === "running" && status !== null && !status.bridgeOnline;
  const commandBlocked = !pc?.connected
    ? "PC hors ligne"
    : !server || server.run !== "running"
      ? "Serveur arrêté"
      : status && !status.bridgeOnline
        ? "paddock-bridge non connecté : redémarrez le serveur une fois"
        : null;
  const consoleProps = {
    lines: console,
    runs,
    server,
    connected: pc?.connected ?? false,
    onClear: onClearConsole,
    focus,
    onFocus: setFocus,
    project: path,
  };

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex h-12 shrink-0 items-center gap-2 border-b border-line pr-3 pl-4" data-tauri-drag-region>
        <div className="flex min-w-0 flex-1 items-baseline gap-2.5" data-tauri-drag-region>
          <h1 className="shrink-0 text-lg font-medium">{server?.name ?? project.name}</h1>
          <button className="min-w-0 truncate font-mono text-xs text-ink-3 hover:text-ink-2" onClick={() => api.reveal(path)} title="Afficher dans le Finder">
            {homePath(path)}
          </button>
        </div>
        {notice && (
          <span className={cx("max-w-[40%] truncate text-xs", TONE_TEXT[notice.tone])} title={notice.text}>
            {notice.text}
          </span>
        )}
        {server && (
          <span className={cx("flex shrink-0 items-center gap-1 text-xs", TONE_TEXT[RUN_TONE[server.run] ?? "off"])} title={server.data_dir}>
            {runText(server.run)}
            {bridgeMissing && (
              <span title="paddock-bridge non connecté : pas de redémarrage de ressources ni de liste">
                <Icon name="alert" size={12} className="text-warn" />
              </span>
            )}
          </span>
        )}
        {server?.txadmin_port && (
          <Button variant="ghost" className="h-6 gap-1 px-2 text-xs text-ink-3" disabled={!pc?.connected} onClick={() => api.openTxadmin(server.txadmin_port!)} title={`txAdmin sur le PC, port ${server.txadmin_port}`}>
            txAdmin
            <Icon name="external" size={11} />
          </Button>
        )}
        <IconButton label={restartBlocked ? `Redémarrer les ressources (${restartBlocked})` : "Redémarrer les ressources"} disabled={restartBlocked !== null} onClick={() => api.restart(path)}>
          <Icon name="restart" size={14} />
        </IconButton>
        <ServerPower server={server} connected={pc?.connected ?? false} busy={powering} onPower={power} />
        <MenuButton
          label="Plus"
          items={[
            { label: "Déployer maintenant", disabled: running || !status || !!error, onSelect: () => api.push(path, false) },
            { label: "Afficher dans le Finder", onSelect: () => api.reveal(path) },
            {
              label: "Redémarrer le serveur",
              disabled: !server || server.run === "stopped" || !server.can_start || powering !== null,
              onSelect: () => power("restart"),
            },
            {
              label: "Retirer de Paddock…",
              danger: true,
              separator: true,
              onSelect: async () => {
                if (!(await ask("Retirer ce dossier de Paddock ? Rien n'est supprimé.", "Retirer"))) return;
                await api.removeProject(path);
                onRemoved();
              },
            },
          ]}
        />
      </header>

      <nav role="tablist" aria-label="Vues du serveur" className="flex h-9 shrink-0 items-stretch gap-1 border-b border-line px-3">
        {TABS.map((t) => (
          <button
            key={t.id}
            role="tab"
            aria-selected={tab === t.id}
            disabled={t.later}
            title={t.later ? "Dans une prochaine version" : undefined}
            onClick={() => setTab(t.id)}
            className={cx(
              "relative px-2.5 text-sm transition-colors disabled:cursor-default disabled:text-ink-3/60",
              tab === t.id ? "text-ink after:absolute after:inset-x-2 after:-bottom-px after:h-px after:bg-ink" : "text-ink-2 enabled:hover:text-ink",
            )}
          >
            {t.label}
          </button>
        ))}
      </nav>

      {tab === "console" && (
        <div className="min-h-0 flex-1">
          <ConsolePane {...consoleProps} command={{ blocked: commandBlocked }} />
        </div>
      )}
      {tab === "resources" && (
        <div className="min-h-0 flex-1">
          <ResourcesPage
            server={server}
            connected={pc?.connected ?? false}
            project={path}
            onConsole={(name) => {
              setFocus(name);
              setTab("console");
            }}
          />
        </div>
      )}
      {tab === "settings" && (
        <div className="min-h-0 flex-1">
          <SettingsPage project={project} server={server} connected={pc?.connected ?? false} diagnoseRequest={diagnoseRequest > 0} onDiagnoseStarted={() => setDiagnoseRequest(0)} />
        </div>
      )}
      {tab === "perf" && (
        <div className="min-h-0 flex-1">
          <PerfPage key={server?.id ?? "none"} server={server} connected={pc?.connected ?? false} />
        </div>
      )}
      {cfgOpened && (
        <div className={cx("min-h-0 flex-1", tab !== "cfg" && "hidden")}>
          <Suspense fallback={null}>
            <CfgEditor key={server?.id ?? "none"} server={server} connected={pc?.connected ?? false} visible={tab === "cfg"} />
          </Suspense>
        </div>
      )}
      <div className={cx("flex min-h-0 flex-1", tab !== "code" && "hidden")}>
        <SourceControl
          project={project}
          status={status}
          error={error}
          git={git}
          refreshGit={refreshGit}
          runs={runs}
          selected={selection}
          onSelect={setSelection}
          onFilesChanged={() => {
            refreshGit();
            onRefresh();
          }}
          onShowOutput={() => setFocus(FX_CHANNEL)}
        />
        <Split
          top={<DiffPane path={path} selection={selection} version={diffVersion} onClose={() => setSelection(null)} />}
          bottom={
            tab === "code" && <ConsolePane {...consoleProps} />
          }
        />
      </div>
    </div>
  );
}

/** The Git state, read again every few seconds while the window is visible. */
function useGit(path: string) {
  const [git, setGit] = useState<GitStatus | null>(null);
  const last = useRef("");
  const refresh = useCallback(() => {
    api.git.status(path).then(
      (g) => {
        const key = JSON.stringify(g);
        if (key !== last.current) {
          last.current = key;
          setGit(g);
        }
      },
      () => {},
    );
  }, [path]);
  useEffect(() => {
    last.current = "";
    setGit(null);
    refresh();
    const t = setInterval(() => document.visibilityState === "visible" && refresh(), 3000);
    const onFocus = () => refresh();
    window.addEventListener("focus", onFocus);
    return () => {
      clearInterval(t);
      window.removeEventListener("focus", onFocus);
    };
  }, [refresh]);
  // The remote's state, now and then.
  const hasRemote = !!git?.remote;
  useEffect(() => {
    if (!hasRemote) return;
    const fetch = () => api.git.fetch(path).then(refresh, () => {});
    const first = setTimeout(fetch, 1000);
    const t = setInterval(() => document.visibilityState === "visible" && fetch(), 120_000);
    return () => {
      clearTimeout(first);
      clearInterval(t);
    };
  }, [path, hasRemote, refresh]);
  return { git, refresh };
}

/** Two panes on top of each other; the line between them can be dragged. */
function Split({ top, bottom }: { top: React.ReactNode; bottom: React.ReactNode }) {
  const box = useRef<HTMLDivElement>(null);
  const [ratio, setRatio] = useState(() => {
    const saved = Number(localStorage.getItem(SPLIT_KEY));
    return saved > 0.15 && saved < 0.85 ? saved : 0.55;
  });
  const ratioRef = useRef(ratio);
  ratioRef.current = ratio;

  const onPointerDown = useCallback((e: React.PointerEvent) => {
    const el = box.current;
    if (!el) return;
    e.preventDefault();
    const rect = el.getBoundingClientRect();
    const min = 90 / rect.height;
    let next = ratioRef.current;
    const move = (ev: PointerEvent) => {
      next = Math.min(1 - min, Math.max(min, (ev.clientY - rect.top) / rect.height));
      setRatio(next);
    };
    const up = () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      document.body.style.cursor = "";
      localStorage.setItem(SPLIT_KEY, String(next));
    };
    document.body.style.cursor = "row-resize";
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }, []);

  return (
    <div ref={box} className="flex min-w-0 flex-1 flex-col">
      <div className="min-h-0 overflow-hidden" style={{ height: `${ratio * 100}%` }}>
        {top}
      </div>
      <div role="separator" aria-orientation="horizontal" aria-label="Redimensionner" onPointerDown={onPointerDown} className="group relative h-px shrink-0 cursor-row-resize bg-line-strong">
        <div className="absolute inset-x-0 -top-1 -bottom-1 group-hover:bg-white/10" />
      </div>
      <div className="min-h-0 flex-1 overflow-hidden">{bottom}</div>
    </div>
  );
}
