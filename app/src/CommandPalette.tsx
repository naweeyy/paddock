import { useEffect, useMemo, useRef, useState } from "react";
import { api, asUiError, frError, type ResourceInfo, type ServerAction } from "./api";
import type { Entry } from "./entries";
import { Icon, ask, cx, tell } from "./ui";

export type PaletteTab = "code" | "console" | "resources" | "cfg" | "perf" | "settings";

/** Asks the open server view to show a tab, or to run the diagnosis. */
export const PALETTE_EVENT = "paddock:palette";
export type PaletteRequest = { tab: PaletteTab; diagnose?: boolean };

interface Props {
  entries: Entry[];
  current: Entry | null;
  onSelect: (key: string) => void;
}

interface Command {
  id: string;
  label: string;
  group: string;
  icon: string;
  hint?: string;
  keepOpen?: boolean;
  run: () => unknown;
}

const TAB_LABEL: Record<PaletteTab, string> = {
  code: "Code",
  console: "Console",
  resources: "Ressources",
  cfg: "server.cfg",
  perf: "Performances",
  settings: "Réglages",
};

const fold = (s: string) =>
  s
    .normalize("NFD")
    .replace(/[\u0300-\u036f]/g, "")
    .toLowerCase();

/** Every word of the query starts a word of the label, or appears in it. */
function score(label: string, query: string): number {
  const l = fold(label);
  let total = 0;
  for (const w of fold(query).split(/\s+/).filter(Boolean)) {
    const at = l.indexOf(w);
    if (at < 0) return -1;
    total += at === 0 || /[\s:/_-]/.test(l[at - 1]) ? 2 : 1;
  }
  return total;
}

function show(request: PaletteRequest) {
  window.dispatchEvent(new CustomEvent<PaletteRequest>(PALETTE_EVENT, { detail: request }));
}

export function CommandPalette({ entries, current, onSelect }: Props) {
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [active, setActive] = useState(0);
  const [resources, setResources] = useState<ResourceInfo[]>([]);
  const input = useRef<HTMLInputElement>(null);
  const list = useRef<HTMLUListElement>(null);
  const server = current?.server ?? null;
  const project = current?.project ?? null;

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "k") {
        e.preventDefault();
        setOpen((o) => !o);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  useEffect(() => {
    if (!open) return;
    setQuery("");
    setActive(0);
    setResources([]);
    if (server?.bridge) api.resources(server.id).then((r) => setResources(r ?? []), () => {});
  }, [open, server?.id, server?.bridge]);

  const commands = useMemo<Command[]>(() => {
    const out: Command[] = [];
    const line = query.trim().startsWith(">") ? query.trim().slice(1).trim() : "";
    if (server && line) {
      out.push({
        id: "exec",
        group: "Console",
        icon: "play",
        label: `Exécuter : ${line}`,
        run: async () => {
          if (project) show({ tab: "console" });
          await api.consoleCommand(server.id, line);
        },
      });
      return out;
    }
    if (project) {
      for (const tab of Object.keys(TAB_LABEL) as PaletteTab[]) {
        out.push({ id: `tab:${tab}`, group: "Aller à", icon: "chevron", label: TAB_LABEL[tab], run: () => show({ tab }) });
      }
      out.push({ id: "deploy", group: "Actions", icon: "upload", label: "Déployer maintenant", run: () => api.push(project.path, false) });
      out.push({ id: "diagnose", group: "Actions", icon: "search", label: "Lancer le diagnostic", run: () => show({ tab: "settings", diagnose: true }) });
    }
    if (server) {
      const power = async (action: ServerAction, verb: string) => {
        if (action !== "start" && !(await ask(`${verb} ${server.name} ? Les joueurs seront déconnectés.`, verb))) return;
        await api.serverAction(server.id, action);
      };
      if (server.can_start && server.run === "stopped") {
        out.push({ id: "start", group: "Serveur", icon: "power", label: "Démarrer le serveur", run: () => power("start", "Démarrer") });
      }
      if (server.can_start && server.run !== "stopped") {
        out.push({ id: "restart", group: "Serveur", icon: "restart", label: "Redémarrer le serveur", run: () => power("restart", "Redémarrer") });
        out.push({ id: "stop", group: "Serveur", icon: "stop", label: "Arrêter le serveur", run: () => power("stop", "Arrêter") });
      }
      if (server.txadmin_port && server.run !== "stopped") {
        const port = server.txadmin_port;
        out.push({ id: "txadmin", group: "Serveur", icon: "external", label: "Ouvrir txAdmin", run: () => api.openTxadmin(port) });
      }
      if (server.bridge) {
        out.push({
          id: "console",
          group: "Console",
          icon: "play",
          label: "Exécuter une commande…",
          hint: "taper > puis la commande",
          keepOpen: true,
          run: () => {
            setQuery("> ");
            input.current?.focus();
          },
        });
      }
      for (const r of resources) {
        if (r.name === "paddock-bridge") continue;
        const verb = r.state === "started" ? "restart" : "ensure";
        out.push({
          id: `res:${r.name}`,
          group: "Ressources",
          icon: "restart",
          label: `${r.state === "started" ? "Redémarrer" : "Démarrer"} ${r.name}`,
          run: async () => {
            if (project) show({ tab: "console" });
            await api.resourceBatch(server.id, [r.name], verb);
          },
        });
      }
    }
    for (const e of entries) {
      if (e.key === current?.key) continue;
      out.push({ id: `go:${e.key}`, group: "Serveurs", icon: "desktop", label: e.name, run: () => onSelect(e.key) });
    }
    return out;
  }, [query, server, project, resources, entries, current?.key, onSelect]);

  const shown = useMemo(() => {
    const q = query.trim();
    if (!q || q.startsWith(">")) return commands;
    return commands
      .map((c) => ({ c, s: score(`${c.group} ${c.label}`, q) }))
      .filter((x) => x.s >= 0)
      .sort((a, b) => b.s - a.s)
      .map((x) => x.c);
  }, [commands, query]);

  useEffect(() => setActive(0), [query]);
  useEffect(() => {
    list.current?.querySelector(`[data-index="${active}"]`)?.scrollIntoView({ block: "nearest" });
  }, [active]);

  if (!open) return null;

  const pick = (c: Command | undefined) => {
    if (!c) return;
    if (!c.keepOpen) setOpen(false);
    Promise.resolve()
      .then(c.run)
      .catch((e) => tell(frError(asUiError(e))));
  };

  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      e.preventDefault();
      setOpen(false);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      setActive((a) => Math.min(a + 1, shown.length - 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setActive((a) => Math.max(a - 1, 0));
    } else if (e.key === "Enter") {
      e.preventDefault();
      pick(shown[active]);
    }
  };

  let lastGroup = "";
  return (
    <div className="fixed inset-0 z-50 flex justify-center bg-black/40 pt-[12vh]" onMouseDown={(e) => e.target === e.currentTarget && setOpen(false)}>
      <div role="dialog" aria-modal="true" aria-label="Commandes" className="flex h-fit max-h-[60vh] w-[560px] animate-sheet flex-col overflow-hidden rounded-panel border border-line-strong bg-raised shadow-[0_24px_64px_rgb(0_0_0/0.6)]">
        <div className="flex items-center gap-2 border-b border-line px-3">
          <Icon name="search" size={14} className="text-ink-3" />
          <input
            ref={input}
            autoFocus
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={onKey}
            placeholder={server ? `Commande pour ${server.name}, ou > pour la console` : "Commande"}
            className="h-11 flex-1 bg-transparent text-sm text-ink placeholder:text-ink-3 focus:outline-none"
            spellCheck={false}
            role="combobox"
            aria-expanded="true"
            aria-controls="palette-list"
            aria-activedescendant={shown[active] ? `palette-${active}` : undefined}
          />
          <kbd className="rounded border border-line-strong px-1.5 text-[10px] text-ink-3">esc</kbd>
        </div>
        <ul ref={list} id="palette-list" role="listbox" className="overflow-y-auto py-1">
          {shown.length === 0 && <li className="px-3 py-3 text-sm text-ink-3">Aucune commande</li>}
          {shown.map((c, i) => {
            const header = c.group !== lastGroup ? c.group : null;
            lastGroup = c.group;
            return (
              <li key={c.id}>
                {header && <div className="px-3 pt-2 pb-1 text-xs text-ink-3">{header}</div>}
                <div
                  id={`palette-${i}`}
                  data-index={i}
                  role="option"
                  aria-selected={i === active}
                  onMouseMove={() => setActive(i)}
                  onClick={() => pick(c)}
                  className={cx("mx-1 flex h-8 items-center gap-2.5 rounded-md px-2 text-sm", i === active ? "bg-selected text-ink" : "text-ink-2")}
                >
                  <Icon name={c.icon} size={13} className="shrink-0 text-ink-3" />
                  <span className="min-w-0 flex-1 truncate">{c.label}</span>
                  {c.hint && <span className="shrink-0 text-xs text-ink-3">{c.hint}</span>}
                </div>
              </li>
            );
          })}
        </ul>
      </div>
    </div>
  );
}
