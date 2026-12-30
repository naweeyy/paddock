import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { api, asUiError, frError, type ResourceInfo, type ResourceVerb, type ServerInfo, type StartupEntry } from "./api";
import { STATE_LABEL, category, frResourceMessage } from "./ResourcesPane";
import { Button, Empty, Icon, Segmented, Spinner, Switch, cx } from "./ui";

const BRIDGE = "paddock-bridge";
const POLL_MS = 2500;

type Show = "all" | "started" | "stopped";

interface Props {
  server: ServerInfo | null;
  connected: boolean;
  /** The folder on this Mac. */
  project: string;
  /** Open the console on one resource's lines. */
  onConsole: (name: string) => void;
}

/** Does the server start this resource, and which line decides it. */
interface Startup {
  on: boolean;
  entry: StartupEntry | null;
}

function startupOf(r: ResourceInfo, entries: StartupEntry[]): Startup {
  const folders = r.path.split("/").map((p) => p.toLowerCase());
  let result: Startup = { on: false, entry: null };
  for (const e of entries) {
    const t = e.target.toLowerCase();
    const hits = t === r.name.toLowerCase() || (t.startsWith("[") && folders.includes(t));
    if (hits) result = { on: e.verb !== "stop", entry: e };
  }
  return result;
}

/** `/server:5181` and friends: what the resource needs from FXServer, not a resource. */
function requirement(dep: string): string | null {
  if (!dep.startsWith("/")) return null;
  const [kind, value] = dep.slice(1).split(":");
  if (kind === "server") return `build serveur ≥ ${value}`;
  if (kind === "onesync") return "OneSync";
  if (kind === "gameBuild") return `build du jeu ${value}`;
  return dep;
}

function where(e: StartupEntry): string {
  return `${e.file}, ligne ${e.line}`;
}

export function ResourcesPage({ server, connected, project, onConsole }: Props) {
  const [list, setList] = useState<ResourceInfo[] | null | undefined>(undefined);
  const [entries, setEntries] = useState<StartupEntry[] | null>(null);
  const [startupError, setStartupError] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [show, setShow] = useState<Show>("all");
  const [checked, setChecked] = useState<Set<string>>(new Set());
  const [focused, setFocused] = useState<string | null>(null);
  const [busy, setBusy] = useState<Set<string>>(new Set());
  const [errors, setErrors] = useState<Record<string, string>>({});
  const tick = useRef(0);
  const serverId = server?.id ?? null;
  const running = server?.run === "running";

  const load = useCallback(() => {
    if (!serverId) return;
    const mine = ++tick.current;
    api.resources(serverId).then(
      (l) => mine === tick.current && setList(l),
      () => mine === tick.current && setList(null),
    );
  }, [serverId]);

  const loadStartup = useCallback(() => {
    if (!serverId) return;
    api.startup(serverId).then(
      (e) => {
        setEntries(e);
        setStartupError(null);
      },
      (e) => setStartupError(frError(asUiError(e))),
    );
  }, [serverId]);

  useEffect(() => {
    setList(undefined);
    setErrors({});
    setChecked(new Set());
    if (!serverId || !running || !connected) return;
    load();
    const t = setInterval(() => document.visibilityState === "visible" && load(), POLL_MS);
    return () => clearInterval(t);
  }, [serverId, running, connected, load]);

  useEffect(() => {
    setEntries(null);
    if (serverId && connected) loadStartup();
  }, [serverId, connected, loadStartup]);

  const byName = useMemo(() => new Map((list ?? []).map((r) => [r.name.toLowerCase(), r])), [list]);
  const users = useMemo(() => {
    const map = new Map<string, string[]>();
    for (const r of list ?? []) {
      for (const d of r.dependencies ?? []) {
        if (d.startsWith("/")) continue;
        const k = d.toLowerCase();
        map.set(k, [...(map.get(k) ?? []), r.name]);
      }
    }
    return map;
  }, [list]);

  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    return (list ?? []).filter((r) => {
      if (show === "started" && r.state !== "started") return false;
      if (show === "stopped" && r.state === "started") return false;
      return !q || r.name.toLowerCase().includes(q) || r.path.toLowerCase().includes(q);
    });
  }, [list, query, show]);
  const groups = useMemo(() => {
    const map = new Map<string, ResourceInfo[]>();
    for (const r of shown) map.set(category(r.path), [...(map.get(category(r.path)) ?? []), r]);
    return [...map.entries()].sort(([a], [b]) => a.localeCompare(b));
  }, [shown]);

  const run = async (names: string[], verb: ResourceVerb) => {
    if (!serverId || names.length === 0) return;
    setBusy((b) => new Set([...b, ...names]));
    setErrors((e) => Object.fromEntries(Object.entries(e).filter(([k]) => !names.includes(k))));
    try {
      const results = await api.resourceBatch(serverId, names, verb);
      tick.current++;
      setList((l) => l?.map((x) => ({ ...x, state: results.find((r) => r.resource === x.name)?.state ?? x.state })));
      const failed = Object.fromEntries(results.filter((r) => !r.ok).map((r) => [r.resource, frResourceMessage(r.message, r.state)]));
      setErrors((e) => ({ ...e, ...failed }));
    } catch (err) {
      const message = frError(asUiError(err));
      setErrors((e) => ({ ...e, ...Object.fromEntries(names.map((n) => [n, message])) }));
    } finally {
      setBusy((b) => new Set([...b].filter((n) => !names.includes(n))));
      setTimeout(load, 1500);
    }
  };

  const setStartup = async (name: string, on: boolean) => {
    if (!serverId) return;
    setStartupError(null);
    try {
      setEntries(await api.setStartup(serverId, name, on));
    } catch (e) {
      setStartupError(frError(asUiError(e)));
    }
  };

  const toggle = (name: string) =>
    setChecked((c) => {
      const n = new Set(c);
      if (n.has(name)) n.delete(name);
      else n.add(name);
      return n;
    });
  const selectable = shown.filter((r) => r.name !== BRIDGE).map((r) => r.name);
  const allChecked = selectable.length > 0 && selectable.every((n) => checked.has(n));
  const picked = [...checked].filter((n) => byName.has(n.toLowerCase()));

  const empty = !server
    ? "Aucun serveur"
    : !connected
      ? "PC hors ligne"
      : !running
        ? "Serveur arrêté : les ressources s'affichent quand il tourne"
        : list === null
          ? server.bridge
            ? "paddock-bridge à jour au prochain redémarrage du serveur"
            : "paddock-bridge non connecté"
          : null;

  const focusedRes = focused ? (byName.get(focused.toLowerCase()) ?? null) : null;
  const started = list?.filter((r) => r.state === "started").length ?? 0;

  return (
    <div className="flex h-full min-h-0">
      <div className="flex min-w-0 flex-1 flex-col">
        <div className="flex h-10 shrink-0 items-center gap-2 border-b border-line px-3">
          {picked.length > 0 ? (
            <>
              <span className="text-xs text-ink-2 tabular-nums">
                {picked.length} {picked.length === 1 ? "sélectionnée" : "sélectionnées"}
              </span>
              <Button variant="secondary" className="h-6 px-2 text-xs" onClick={() => run(picked, "start")}>
                <Icon name="play" size={11} />
                Démarrer
              </Button>
              <Button variant="secondary" className="h-6 px-2 text-xs" onClick={() => run(picked, "restart")}>
                <Icon name="restart" size={11} />
                Redémarrer
              </Button>
              <Button variant="secondary" className="h-6 px-2 text-xs" onClick={() => run(picked, "stop")}>
                <Icon name="stop" size={10} />
                Arrêter
              </Button>
              <Button variant="ghost" className="h-6 px-2 text-xs" onClick={() => setChecked(new Set())}>
                Désélectionner
              </Button>
            </>
          ) : (
            <>
              <div className="w-56">
                <Segmented<Show>
                  value={show}
                  onChange={setShow}
                  items={[
                    { id: "all", label: "Toutes" },
                    { id: "started", label: "Démarrées" },
                    { id: "stopped", label: "Arrêtées" },
                  ]}
                />
              </div>
              {list && (
                <span className="text-xs text-ink-3 tabular-nums">
                  {started}/{list.length} démarrées
                </span>
              )}
            </>
          )}
          <span className="flex-1" />
          <div className="relative w-48">
            <Icon name="search" size={12} className="pointer-events-none absolute top-1/2 left-2 -translate-y-1/2 text-ink-3" />
            <input
              type="search"
              placeholder="Filtrer"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              aria-label="Filtrer les ressources"
              className="h-6 w-full rounded-md bg-white/[0.06] pr-2 pl-6.5 text-xs text-ink placeholder:text-ink-3 focus:bg-white/[0.09] focus:outline-none"
            />
          </div>
        </div>
        <div className="flex h-7 shrink-0 items-center gap-3 border-b border-line px-3 text-xs text-ink-3">
          <input
            type="checkbox"
            aria-label="Tout sélectionner"
            checked={allChecked}
            disabled={selectable.length === 0}
            onChange={() => setChecked(allChecked ? new Set() : new Set(selectable))}
            className="accent-ink"
          />
          <span className="flex-1">Ressource</span>
          <span className="w-24">État</span>
          <span className="w-24">Au démarrage</span>
          <span className="w-16 text-right">Version</span>
        </div>
        <div className="min-h-0 flex-1 overflow-y-auto">
          {empty ? (
            <Empty>{empty}</Empty>
          ) : list === undefined ? (
            <div className="flex justify-center pt-8">
              <Spinner className="size-3 text-ink-3" />
            </div>
          ) : groups.length === 0 ? (
            <Empty>{query || show !== "all" ? "Aucune ressource ne correspond" : "Aucune ressource"}</Empty>
          ) : (
            groups.map(([group, items]) => (
              <div key={group}>
                <div className="sticky top-0 z-10 flex h-6 items-center bg-bg px-3 text-xs text-ink-3">
                  <span className="truncate">{group}</span>
                  <span className="ml-auto tabular-nums">{items.length}</span>
                </div>
                {items.map((r) => {
                  const st = entries ? startupOf(r, entries) : null;
                  const moving = busy.has(r.name) || r.state === "starting" || r.state === "stopping";
                  return (
                    <div
                      key={r.name}
                      onClick={() => setFocused(r.name)}
                      className={cx("flex h-7 cursor-default items-center gap-3 px-3 text-sm", focused === r.name ? "bg-selected" : "hover:bg-hover")}
                    >
                      <input
                        type="checkbox"
                        aria-label={`Sélectionner ${r.name}`}
                        checked={checked.has(r.name)}
                        disabled={r.name === BRIDGE}
                        onClick={(e) => e.stopPropagation()}
                        onChange={() => toggle(r.name)}
                        className="accent-ink disabled:opacity-30"
                      />
                      <span className={cx("min-w-0 flex-1 truncate font-mono text-xs", errors[r.name] ? "text-bad" : r.state === "started" ? "text-ink" : "text-ink-3")} title={errors[r.name] ?? r.path}>
                        {r.name}
                      </span>
                      <span className={cx("flex w-24 items-center gap-1.5 text-xs", r.state === "started" ? "text-ok" : r.state === "missing" ? "text-bad" : "text-ink-3")}>
                        {moving && <Spinner className="size-2.5" />}
                        {STATE_LABEL[r.state] ?? r.state}
                      </span>
                      <span className="w-24 truncate text-xs text-ink-3" title={st?.entry ? where(st.entry) : undefined}>
                        {r.name === BRIDGE ? "Paddock" : st === null ? "" : st.on ? (st.entry?.target.startsWith("[") ? st.entry.target : "oui") : "non"}
                      </span>
                      <span className="w-16 truncate text-right font-mono text-xs text-ink-3">{r.version ?? ""}</span>
                    </div>
                  );
                })}
              </div>
            ))
          )}
        </div>
      </div>
      <aside className="w-80 shrink-0 overflow-y-auto border-l border-line">
        {focusedRes ? (
          <Detail
            r={focusedRes}
            byName={byName}
            usedBy={users.get(focusedRes.name.toLowerCase()) ?? []}
            startup={entries ? startupOf(focusedRes, entries) : null}
            startupError={startupError}
            busy={busy.has(focusedRes.name)}
            error={errors[focusedRes.name]}
            onRun={(verb) => run([focusedRes.name], verb)}
            onStartup={(on) => setStartup(focusedRes.name, on)}
            onFocus={setFocused}
            onConsole={() => onConsole(focusedRes.name)}
            onReveal={() => api.revealResource(project, focusedRes.name).catch((e) => setErrors((x) => ({ ...x, [focusedRes.name]: frError(asUiError(e)) })))}
          />
        ) : (
          <Empty>{list && list.length > 0 ? "Choisissez une ressource" : null}</Empty>
        )}
      </aside>
    </div>
  );
}

function Detail({
  r,
  byName,
  usedBy,
  startup,
  startupError,
  busy,
  error,
  onRun,
  onStartup,
  onFocus,
  onConsole,
  onReveal,
}: {
  r: ResourceInfo;
  byName: Map<string, ResourceInfo>;
  usedBy: string[];
  startup: Startup | null;
  startupError: string | null;
  busy: boolean;
  error: string | undefined;
  onRun: (verb: ResourceVerb) => void;
  onStartup: (on: boolean) => void;
  onFocus: (name: string) => void;
  onConsole: () => void;
  onReveal: () => void;
}) {
  const started = r.state === "started";
  const locked = r.name === BRIDGE;
  const deps = r.dependencies ?? [];
  const resourceDeps = deps.filter((d) => !d.startsWith("/"));
  const requirements = deps.map(requirement).filter((x): x is string => x !== null);
  const fixedBy = startup?.entry && !startup.entry.managed ? startup.entry : null;

  return (
    <div className="selectable flex flex-col gap-5 p-4 text-sm">
      <div>
        <h2 className="font-mono text-base break-all text-ink">{r.name}</h2>
        <p className="mt-0.5 flex flex-wrap gap-x-3 text-xs text-ink-3">
          <span className={started ? "text-ok" : r.state === "missing" ? "text-bad" : undefined}>{STATE_LABEL[r.state] ?? r.state}</span>
          {r.version && <span>v{r.version}</span>}
          {r.author && <span>{r.author}</span>}
        </p>
        {r.description && <p className="mt-2 text-xs text-ink-2">{r.description}</p>}
      </div>

      {!locked && (
        <div className="flex flex-wrap gap-1.5">
          {started ? (
            <>
              <Button variant="secondary" className="h-7 px-2.5 text-xs" disabled={busy} onClick={() => onRun("restart")}>
                <Icon name="restart" size={12} />
                Redémarrer
              </Button>
              <Button variant="secondary" className="h-7 px-2.5 text-xs" disabled={busy} onClick={() => onRun("stop")}>
                <Icon name="stop" size={11} />
                Arrêter
              </Button>
            </>
          ) : (
            <Button variant="secondary" className="h-7 px-2.5 text-xs" disabled={busy} onClick={() => onRun("start")}>
              <Icon name="play" size={12} />
              Démarrer
            </Button>
          )}
          <Button variant="ghost" className="h-7 px-2.5 text-xs" onClick={onConsole}>
            Console
          </Button>
          {busy && <Spinner className="ml-1 size-3 self-center text-ink-3" />}
        </div>
      )}
      {error && <p className="-mt-3 text-xs break-words text-bad">{error}</p>}

      <section>
        <h3 className="mb-1.5 text-xs text-ink-3">Dossier</h3>
        <button className="text-left font-mono text-xs break-all text-ink-2 hover:text-ink" onClick={onReveal} title="Afficher dans le Finder">
          {r.path || "—"}
        </button>
      </section>

      {!locked && (
        <section>
          <h3 className="mb-2 text-xs text-ink-3">Au démarrage du serveur</h3>
          {startup === null ? (
            <p className="text-xs text-ink-3">{startupError ?? "Lecture de server.cfg…"}</p>
          ) : (
            <>
              <Switch
                checked={startup.on}
                disabled={fixedBy !== null}
                onChange={() => onStartup(!startup.on)}
                label="Lancée au démarrage"
              />
              <p className="mt-1.5 text-xs text-ink-3">
                {fixedBy
                  ? `${fixedBy.verb === "stop" ? "Arrêtée" : "Lancée"} par ${where(fixedBy)}${fixedBy.target.startsWith("[") ? ` (catégorie ${fixedBy.target})` : ""} : à changer dans ce fichier.`
                  : `${startup.on ? "Ligne ensure dans le bloc Paddock de server.cfg." : "Ajoute une ligne ensure dans le bloc Paddock de server.cfg."} Pris en compte au prochain démarrage du serveur.`}
              </p>
              {startupError && <p className="mt-1 text-xs break-words text-bad">{startupError}</p>}
            </>
          )}
        </section>
      )}

      <section>
        <h3 className="mb-1.5 text-xs text-ink-3">Dépendances</h3>
        {resourceDeps.length === 0 && requirements.length === 0 ? (
          <p className="text-xs text-ink-3">Aucune déclarée dans fxmanifest.lua</p>
        ) : (
          <ul className="flex flex-col gap-0.5">
            {resourceDeps.map((d) => {
              const dep = byName.get(d.toLowerCase());
              return (
                <li key={d} className="flex items-center gap-2 text-xs">
                  <button className="truncate font-mono text-ink-2 hover:text-ink hover:underline disabled:no-underline" disabled={!dep} onClick={() => dep && onFocus(dep.name)}>
                    {d}
                  </button>
                  <span className={cx("ml-auto shrink-0", !dep ? "text-bad" : dep.state === "started" ? "text-ok" : "text-warn")}>
                    {!dep ? "absente" : (STATE_LABEL[dep.state] ?? dep.state)}
                  </span>
                </li>
              );
            })}
            {requirements.map((q) => (
              <li key={q} className="text-xs text-ink-3">
                {q}
              </li>
            ))}
          </ul>
        )}
      </section>

      <section>
        <h3 className="mb-1.5 text-xs text-ink-3">Utilisée par</h3>
        {usedBy.length === 0 ? (
          <p className="text-xs text-ink-3">Aucune ressource</p>
        ) : (
          <ul className="flex flex-wrap gap-x-3 gap-y-0.5">
            {usedBy.map((u) => (
              <li key={u}>
                <button className="font-mono text-xs text-ink-2 hover:text-ink hover:underline" onClick={() => onFocus(u)}>
                  {u}
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>
    </div>
  );
}

