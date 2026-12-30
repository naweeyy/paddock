import { useEffect, useMemo, useRef, useState } from "react";
import { api, asUiError, frError, type ResourceInfo, type ResourceVerb, type ServerInfo } from "./api";
import { Empty, Icon, IconButton, Spinner, cx } from "./ui";

const BRIDGE = "paddock-bridge";
const POLL_MS = 2500;

interface Props {
  server: ServerInfo | null;
  connected: boolean;
  /** The resource whose lines the console shows, if any. */
  selected: string | null;
  onSelect: (name: string | null) => void;
}

/** The server's resources, live, each with start, stop and restart. */
export function ResourcesPane({ server, connected, selected, onSelect }: Props) {
  const [list, setList] = useState<ResourceInfo[] | null | undefined>(undefined);
  const [query, setQuery] = useState("");
  const [busy, setBusy] = useState<Record<string, ResourceVerb>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [folded, setFolded] = useState<Set<string>>(new Set());
  const serverId = server?.id ?? null;
  const running = server?.run === "running";
  const tick = useRef(0);

  const load = () => {
    if (!serverId) return;
    const mine = ++tick.current;
    api.resources(serverId).then(
      (l) => mine === tick.current && setList(l),
      () => mine === tick.current && setList(null),
    );
  };

  useEffect(() => {
    setList(undefined);
    setErrors({});
    if (!serverId || !running || !connected) return;
    load();
    const t = setInterval(() => document.visibilityState === "visible" && load(), POLL_MS);
    return () => clearInterval(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [serverId, running, connected]);

  const act = async (name: string, verb: ResourceVerb) => {
    if (!serverId) return;
    setBusy((b) => ({ ...b, [name]: verb }));
    setErrors(({ [name]: _, ...rest }) => rest);
    try {
      const r = await api.resourceAction(serverId, name, verb);
      // The bridge reports its list once a second: show the outcome at once.
      tick.current++;
      setList((l) => l?.map((x) => (x.name === name ? { ...x, state: r.state } : x)));
      if (!r.ok) setErrors((e) => ({ ...e, [name]: frResourceMessage(r.message, r.state) }));
    } catch (err) {
      setErrors((e) => ({ ...e, [name]: frError(asUiError(err)) }));
    } finally {
      setBusy(({ [name]: _, ...rest }) => rest);
      setTimeout(load, 1500);
    }
  };

  const groups = useMemo(() => {
    const q = query.trim().toLowerCase();
    const map = new Map<string, ResourceInfo[]>();
    for (const r of list ?? []) {
      if (q && !r.name.toLowerCase().includes(q) && !r.path.toLowerCase().includes(q)) continue;
      const g = category(r.path);
      map.set(g, [...(map.get(g) ?? []), r]);
    }
    return [...map.entries()].sort(([a], [b]) => a.localeCompare(b));
  }, [list, query]);

  const started = list?.filter((r) => r.state === "started").length ?? 0;
  const empty = !server
    ? "Aucun serveur"
    : !connected
      ? "PC hors ligne"
      : !running
        ? "Serveur arrêté"
        : list === undefined
          ? null
          : list === null
            ? server.bridge
              ? "paddock-bridge à jour au prochain redémarrage du serveur"
              : "paddock-bridge non connecté"
            : null;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <div className="flex h-8 shrink-0 items-center gap-2 border-b border-line px-3">
        <span className="text-xs text-ink-2">Ressources</span>
        {list && (
          <span className="text-xs text-ink-3 tabular-nums" title={`${started} démarrées sur ${list.length}`}>
            {started}/{list.length}
          </span>
        )}
        <span className="flex-1" />
        {list && list.length > 0 && (
          <input
            type="search"
            placeholder="Filtrer"
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            aria-label="Filtrer les ressources"
            className="h-6 w-28 rounded-md bg-white/[0.06] px-2 text-xs text-ink placeholder:text-ink-3 focus:bg-white/[0.09] focus:outline-none"
          />
        )}
      </div>
      <div className="min-h-0 flex-1 overflow-y-auto py-1">
        {empty ? (
          <Empty>{empty}</Empty>
        ) : list === undefined ? (
          <div className="flex justify-center pt-6">
            <Spinner className="size-3 text-ink-3" />
          </div>
        ) : groups.length === 0 ? (
          <Empty>{query ? "Aucune ressource ne correspond" : "Aucune ressource"}</Empty>
        ) : (
          groups.map(([group, items]) => {
            const isFolded = folded.has(group) && !query;
            return (
              <div key={group}>
                <button
                  className="flex h-6 w-full items-center gap-1 px-2 text-left text-xs text-ink-3 hover:text-ink-2"
                  onClick={() =>
                    setFolded((f) => {
                      const n = new Set(f);
                      if (n.has(group)) n.delete(group);
                      else n.add(group);
                      return n;
                    })
                  }
                  aria-expanded={!isFolded}
                >
                  <Icon name={isFolded ? "chevronRight" : "chevron"} size={12} />
                  <span className="truncate">{group}</span>
                  <span className="ml-auto tabular-nums">{items.length}</span>
                </button>
                {!isFolded &&
                  items.map((r) => (
                    <Row
                      key={r.name}
                      r={r}
                      selected={selected === r.name}
                      busy={busy[r.name]}
                      error={errors[r.name]}
                      onSelect={() => onSelect(selected === r.name ? null : r.name)}
                      onAct={(verb) => act(r.name, verb)}
                    />
                  ))}
              </div>
            );
          })
        )}
      </div>
    </div>
  );
}

function Row({
  r,
  selected,
  busy,
  error,
  onSelect,
  onAct,
}: {
  r: ResourceInfo;
  selected: boolean;
  busy: ResourceVerb | undefined;
  error: string | undefined;
  onSelect: () => void;
  onAct: (verb: ResourceVerb) => void;
}) {
  const started = r.state === "started";
  const moving = busy !== undefined || r.state === "starting" || r.state === "stopping";
  const locked = r.name === BRIDGE;
  const label = STATE_LABEL[r.state] ?? r.state;
  return (
    <div
      className={cx("group cursor-default pr-1 pl-6", selected ? "bg-selected" : "hover:bg-hover")}
      onClick={onSelect}
      title={[r.path, r.version && `v${r.version}`, r.description].filter(Boolean).join("\n")}
    >
      <div className="flex h-6.5 items-center gap-2 text-sm">
        <span className={cx("min-w-0 flex-1 truncate font-mono text-xs", error ? "text-bad" : started ? "text-ink" : "text-ink-3")}>{r.name}</span>
        {moving ? (
          <Spinner className="mr-1.5 size-2.5 text-ink-3" />
        ) : (
          <>
            {!started && <span className={cx("text-xs text-ink-3 group-hover:hidden", selected && !locked && "hidden")}>{label}</span>}
            {!locked && (
              <span className={cx("items-center group-hover:flex", selected ? "flex" : "hidden")} onClick={(e) => e.stopPropagation()}>
                {started ? (
                  <>
                    <IconButton className="size-5.5" label={`Redémarrer ${r.name}`} onClick={() => onAct("restart")}>
                      <Icon name="restart" size={12} />
                    </IconButton>
                    <IconButton className="size-5.5" label={`Arrêter ${r.name}`} onClick={() => onAct("stop")}>
                      <Icon name="stop" size={11} />
                    </IconButton>
                  </>
                ) : (
                  <IconButton className="size-5.5" label={`Démarrer ${r.name}`} onClick={() => onAct("start")}>
                    <Icon name="play" size={12} />
                  </IconButton>
                )}
              </span>
            )}
          </>
        )}
      </div>
      {error && (
        <p className="selectable -mt-0.5 pb-1 text-xs break-words text-bad" title={error}>
          {error}
        </p>
      )}
    </div>
  );
}

/** The bridge's messages (English, shared with the CLI), in the app's language. */
export function frResourceMessage(message: string | undefined, state: string): string {
  if (!message || /^resource is \w+ \(see the console\)$/.test(message)) {
    return `${STATE_LABEL[state] ?? state} après la commande : voir la console`;
  }
  if (message.startsWith("resource not found")) return "Introuvable pour FXServer (nom du dossier, fxmanifest.lua ?)";
  if (message.startsWith("the bridge did not answer")) return "paddock-bridge n'a pas répondu à temps";
  return message;
}

export const STATE_LABEL: Record<string, string> = {
  started: "démarrée",
  stopped: "arrêtée",
  uninitialized: "arrêtée",
  starting: "démarre…",
  stopping: "s'arrête…",
  missing: "introuvable",
  unknown: "inconnue",
};

/** `resources/[qb]/[jobs]/qb-police` → `[qb]/[jobs]`; directly under resources/ → `resources`. */
export function category(path: string): string {
  const parts = path.split("/").filter(Boolean);
  const from = parts.findIndex((p) => p.toLowerCase() === "resources");
  const middle = parts.slice(from + 1, -1);
  return middle.length ? middle.join("/") : "resources";
}
