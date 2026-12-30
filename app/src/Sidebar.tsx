import { useEffect, useState } from "react";
import { api, events, type AgentInfo, type UpdateStatus } from "./api";
import type { Compared, Run } from "./App";
import type { Entry } from "./entries";
import { KIND_ICON, projectState, runText } from "./state";
import { Button, Icon, IconButton, MenuButton, RUN_TONE, Spinner, StateIcon, TONE_TEXT, ask, cx, tell } from "./ui";

interface Props {
  entries: Entry[];
  compared: Record<string, Compared>;
  pc: AgentInfo | null;
  selected: string | null;
  runs: Record<string, Run[]>;
  onSelect: (key: string) => void;
  onAddProject: () => void;
  onPair: () => void;
  onUnpaired: () => void;
}

/** The PC's servers on top, each with its sync and run state; the paired PC at the bottom. */
export function Sidebar({ entries, compared, pc, selected, runs, onSelect, onAddProject, onPair, onUnpaired }: Props) {
  return (
    <aside className="flex w-52 shrink-0 flex-col border-r border-line bg-chrome">
      <div className="h-12 shrink-0" data-tauri-drag-region />

      <div className="flex h-6.5 items-center justify-between pr-2 pl-4">
        <h2 className="text-xs text-ink-3">Serveurs</h2>
        <IconButton label="Lier un dossier de ce Mac à un serveur" onClick={onAddProject} className="size-5.5">
          <Icon name="plus" size={13} />
        </IconButton>
      </div>

      <ul className="flex min-h-0 flex-1 flex-col gap-px overflow-y-auto px-2 pt-1">
        {entries.map((e) => (
          <Row key={e.key} entry={e} compared={e.project ? compared[e.project.path] : undefined} runs={e.project ? runs[e.project.path] : undefined} active={e.key === selected} connected={pc?.connected ?? false} onSelect={() => onSelect(e.key)} />
        ))}
        {entries.length === 0 && pc && <li className="px-2 py-1 text-sm text-ink-3">{pc.connected ? "Aucun serveur sur le PC" : "PC hors ligne"}</li>}
      </ul>

      <UpdateBar />
      <div className="border-t border-line p-2">
        {pc?.revoked ? (
          <div className="px-2 py-1.5">
            <div className="flex items-center gap-2 text-base">
              <StateIcon name="offline" tone="bad" size={15} />
              <span className="truncate">PC</span>
            </div>
            <p className="mt-1 text-xs text-ink-3">Ce Mac a été délié depuis le PC.</p>
            <Button
              className="mt-2 w-full"
              onClick={async () => {
                await api.unpair();
                onUnpaired();
                onPair();
              }}
            >
              Appairer à nouveau
            </Button>
          </div>
        ) : pc ? (
          <div className="flex items-center gap-2.5 rounded-md py-1 pr-0.5 pl-2" title={`${pc.addr}\nCertificat ${pc.fingerprint}`}>
            <Icon name={pc.connected ? "desktop" : "offline"} size={16} className={pc.connected ? "text-ink-2" : "text-ink-3"} />
            <div className="min-w-0 flex-1">
              <div className="truncate text-base">PC</div>
              <div className="truncate font-mono text-xs text-ink-3">{pc.connected ? pc.addr.replace(/:\d+$/, "") : "Hors ligne"}</div>
            </div>
            <MenuButton
              label="Options du PC"
              up
              items={[
                {
                  label: "Délier ce PC…",
                  danger: true,
                  onSelect: async () => {
                    const ok = await ask(
                      "Délier le PC ? Il oublie ce Mac et affiche un nouveau PIN.",
                      "Délier",
                    );
                    if (!ok) return;
                    const told = await api.unpair();
                    if (!told) {
                      await tell(
                        "PC injoignable : il connaît encore ce Mac. « paddock-agent unpair » sur le PC avant un nouvel appairage.",
                      );
                    }
                    onUnpaired();
                  },
                },
              ]}
            />
          </div>
        ) : (
          <Button className="w-full" onClick={onPair}>
            <Icon name="link" size={13} />
            Appairer un PC
          </Button>
        )}
      </div>
    </aside>
  );
}

function Row({
  entry,
  compared,
  runs,
  active,
  connected,
  onSelect,
}: {
  entry: Entry;
  compared: Compared | undefined;
  runs: Run[] | undefined;
  active: boolean;
  connected: boolean;
  onSelect: () => void;
}) {
  const { project, server } = entry;
  const running = runs?.[0]?.ok === null;
  const state = projectState(compared?.status, compared?.error);
  // Only what needs attention shows on the right: nothing when in sync.
  const sync =
    project?.error
      ? { icon: "alert", tone: "bad" as const, count: null }
      : project && ["local", "remote", "conflict", "blocked", "failed"].includes(state.kind)
        ? {
            icon: KIND_ICON[state.kind],
            tone: state.kind === "local" ? ("off" as const) : state.tone,
            count: state.kind === "local" ? (compared?.status?.localChanges.length ?? null) : null,
          }
        : null;
  const detail = !project
    ? "Pas de clone local"
    : !server
      ? connected
        ? "Inconnu du PC"
        : "PC hors ligne"
      : runText(server.run);
  const title = project ? (project.error ? ".paddock.toml illisible" : `${state.title}\n${project.path}`) : "Pas de clone local";
  return (
    <li>
      <button
        onClick={onSelect}
        title={title}
        className={cx(
          "flex w-full items-center gap-2.5 rounded-md px-2 py-1 text-left",
          active ? "bg-selected text-ink" : "text-ink-2 hover:bg-hover hover:text-ink",
        )}
      >
        <span className="min-w-0 flex-1">
          <span className="block truncate text-base">{entry.name}</span>
          <span className={cx("block truncate text-xs", server ? TONE_TEXT[RUN_TONE[server.run] ?? "off"] : "text-ink-3")}>{detail}</span>
        </span>
        {running ? (
          <Spinner className="size-2.5 text-ink-2" />
        ) : (
          sync && (
            <span className={cx("flex items-center gap-0.5 text-xs tabular-nums", TONE_TEXT[sync.tone])} title={project?.error ? ".paddock.toml illisible" : state.title}>
              {sync.count !== null && sync.count}
              <Icon name={sync.icon} size={12} />
            </span>
          )
        )}
        {project?.watching && (
          <span title={project.mode === "commit" ? "Déploiement au commit" : "Déploiement à la sauvegarde"}>
            <Icon name="bolt" size={12} className="text-ink-3" />
          </span>
        )}
      </button>
    </li>
  );
}

/** A new version of the app: installing, or installed and waiting for a restart. */
function UpdateBar() {
  const [status, setStatus] = useState<UpdateStatus>({ state: "off" });
  useEffect(() => {
    api.updateStatus().then(setStatus, () => {});
    const un = events.update(setStatus);
    return () => {
      un.then((f) => f());
    };
  }, []);
  if (status.state === "installing") {
    return (
      <div className="flex items-center gap-2 border-t border-line px-4 py-2 text-xs text-ink-3">
        <Spinner className="size-2.5" />
        Mise à jour {status.version}…
      </div>
    );
  }
  if (status.state !== "ready") return null;
  return (
    <div className="flex items-center gap-2 border-t border-line py-1.5 pr-2 pl-4 text-xs">
      <span className="min-w-0 flex-1 truncate text-ink-2">{status.version} installée</span>
      <Button className="h-6 px-2 text-xs" onClick={() => api.updateRestart()}>
        Redémarrer
      </Button>
    </div>
  );
}
