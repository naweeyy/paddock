import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { api, asUiError, frError, type ConsoleLine, type ServerInfo } from "./api";
import type { Run } from "./App";
import { isErrorLine, linkPieces, scriptLinks, type ScriptLink } from "./consoleText";
import { FX_CHANNEL, mergeLines, runLines, type PanelLine } from "./deployLines";
import { clock, fivemSegments, lineResource } from "./format";
import { ResourcesPane } from "./ResourcesPane";
import { Button, Empty, Icon, IconButton, TONE_TEXT, cx } from "./ui";

const RESOURCES_KEY = "paddock.resources";
const HISTORY_MAX = 100;

interface Props {
  lines: ConsoleLine[];
  /** Deploys of the open folder, shown among the lines. */
  runs?: Run[];
  server: ServerInfo | null;
  connected: boolean;
  onClear: () => void;
  /** What the console is narrowed to: a resource, a channel, or paddock's own lines. */
  focus: string | null;
  onFocus: (focus: string | null) => void;
  /** The folder on this Mac, to open the scripts named in errors. */
  project?: string;
  /** Show the command line; the reason it is off, if it is. */
  command?: { blocked: string | null };
}

const plain = (text: string) => text.replace(/\^\d/g, "").replace(/\x1b\[[0-9;]*m/g, "");

/** The server's console (with paddock's deploys in it) and its resources. */
export function ConsolePane({ lines, runs, server, connected, onClear, focus, onFocus, project, command }: Props) {
  const [query, setQuery] = useState("");
  const [errorsOnly, setErrorsOnly] = useState(false);
  const [openError, setOpenError] = useState<string | null>(null);
  const [follow, setFollow] = useState(true);
  const [showResources, setShowResources] = useState(() => localStorage.getItem(RESOURCES_KEY) !== "0");
  const box = useRef<HTMLDivElement>(null);

  const all = useMemo(() => mergeLines(lines, runs ? runLines(runs) : []), [lines, runs]);
  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    return all.filter((l) => {
      if (focus && !matchesFocus(l, focus)) return false;
      if (errorsOnly && (l.channel === FX_CHANNEL ? l.tone !== "bad" : !isErrorLine(plain(l.message)))) return false;
      return !q || l.message.toLowerCase().includes(q) || l.channel.toLowerCase().includes(q);
    });
  }, [all, focus, query, errorsOnly]);
  const errorCount = useMemo(() => all.filter((l) => l.channel !== FX_CHANNEL && isErrorLine(plain(l.message))).length, [all]);

  useEffect(() => {
    if (!openError) return;
    const t = setTimeout(() => setOpenError(null), 6000);
    return () => clearTimeout(t);
  }, [openError]);

  const openScript = project
    ? (l: ScriptLink) => {
        setOpenError(null);
        api.openScript(project, l.resource, l.file, l.line).catch((e) => setOpenError(frError(asUiError(e))));
      }
    : undefined;

  useLayoutEffect(() => {
    if (follow && box.current) box.current.scrollTop = box.current.scrollHeight;
  }, [shown, follow]);

  // Scrolling up pauses following; back at the bottom resumes it.
  useEffect(() => {
    const el = box.current;
    if (!el) return;
    const onScroll = () => setFollow(el.scrollHeight - el.scrollTop - el.clientHeight < 24);
    el.addEventListener("scroll", onScroll);
    return () => el.removeEventListener("scroll", onScroll);
  }, []);

  const toggleResources = () =>
    setShowResources((v) => {
      localStorage.setItem(RESOURCES_KEY, v ? "0" : "1");
      return !v;
    });

  return (
    <div className="flex h-full min-h-0">
      <div className="relative flex min-w-0 flex-1 flex-col">
        <div className="flex h-8 shrink-0 items-center gap-2 border-b border-line pr-2 pl-4">
          <span className="text-xs text-ink-2">Console</span>
          {focus && (
            <button
              className="flex h-5.5 max-w-48 shrink-0 items-center gap-1 rounded-md bg-white/[0.1] pr-1 pl-2 font-mono text-xs whitespace-nowrap text-ink hover:bg-white/[0.14]"
              onClick={() => onFocus(null)}
              title="Toute la console"
            >
              <span className="truncate">{focus}</span>
              <Icon name="close" size={11} className="shrink-0 text-ink-3" />
            </button>
          )}
          {!focus && runs && runs.length > 0 && (
            <button className="text-xs text-ink-3 hover:text-ink-2" onClick={() => onFocus(FX_CHANNEL)} title="Seulement les déploiements">
              Déploiements
            </button>
          )}
          <span className="flex-1" />
          {openError && (
            <span className="min-w-0 truncate text-xs text-bad" title={openError}>
              {openError}
            </span>
          )}
          {(errorCount > 0 || errorsOnly) && (
            <button
              className={cx("h-5.5 shrink-0 rounded-md px-2 text-xs tabular-nums", errorsOnly ? "bg-white/[0.1] text-ink" : "text-bad hover:bg-white/[0.06]")}
              aria-pressed={errorsOnly}
              onClick={() => setErrorsOnly((v) => !v)}
              title={errorsOnly ? "Toutes les lignes" : "Seulement les erreurs"}
            >
              {errorCount} {errorCount === 1 ? "erreur" : "erreurs"}
            </button>
          )}
          <div className="relative w-40">
            <Icon name="search" size={12} className="pointer-events-none absolute top-1/2 left-2 -translate-y-1/2 text-ink-3" />
            <input
              type="search"
              placeholder="Filtrer"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              aria-label="Filtrer les lignes de la console"
              className="h-6 w-full rounded-md bg-white/[0.06] pr-2 pl-6.5 text-xs text-ink placeholder:text-ink-3 focus:bg-white/[0.09] focus:outline-none"
            />
          </div>
          <Button variant="ghost" className="h-6 px-2 text-xs" disabled={lines.length === 0} onClick={onClear}>
            Effacer
          </Button>
          {server && (
            <IconButton className="size-6" label={showResources ? "Masquer les ressources" : "Afficher les ressources"} pressed={showResources} onClick={toggleResources}>
              <PanelIcon />
            </IconButton>
          )}
        </div>
        <div className="selectable @container min-h-0 flex-1 overflow-auto bg-sunken py-1 font-mono text-xs leading-[18px]" ref={box} role="log" aria-live="off">
          {shown.length === 0 ? (
            <Empty>{all.length === 0 ? (connected ? "Aucune sortie" : "PC hors ligne") : "Aucune ligne ne correspond"}</Empty>
          ) : (
            shown.map((l, i) => <Line key={i} line={l} onChannel={(c) => onFocus(c)} onOpen={openScript} />)
          )}
        </div>
        {!follow && (
          <Button
            className="absolute right-4 bottom-3 shadow-[0_6px_20px_rgb(0_0_0/0.5)]"
            onClick={() => {
              setFollow(true);
              if (box.current) box.current.scrollTop = box.current.scrollHeight;
            }}
          >
            <Icon name="download" size={13} />
            Suivre
          </Button>
        )}
        {command && server && (
          <CommandLine
            server={server.id}
            blocked={command.blocked}
            onSent={() => {
              setFollow(true);
              setErrorsOnly(false);
            }}
          />
        )}
      </div>
      {server && showResources && (
        <div className="w-60 shrink-0 border-l border-line @container">
          <ResourcesPane server={server} connected={connected} selected={focus && focus !== FX_CHANNEL ? focus : null} onSelect={onFocus} />
        </div>
      )}
    </div>
  );
}

/** A resource's lines are those of its script channel and the lines naming it (started, stopped…). */
function matchesFocus(l: PanelLine, focus: string): boolean {
  if (l.channel === focus) return true;
  if (focus === FX_CHANNEL) return false;
  if (lineResource(l.channel) === focus) return true;
  return new RegExp(`(^|[^\\w-])${focus.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}($|[^\\w-])`).test(l.message);
}

function Line({ line, onChannel, onOpen }: { line: PanelLine; onChannel: (channel: string) => void; onOpen?: (link: ScriptLink) => void }) {
  const fx = line.channel === FX_CHANNEL;
  const res = lineResource(line.channel);
  const label = res ?? line.channel;
  const segments = fivemSegments(fx ? agentText(line.message) : line.message);
  const links = onOpen && !fx ? scriptLinks(segments.map((s) => s.text).join("")) : [];
  return (
    <div className={cx("flex gap-3 px-3 hover:bg-white/[0.025] @lg:px-4", fx && "bg-white/[0.035]")}>
      <span className="hidden shrink-0 text-ink-3 tabular-nums @lg:inline">{clock(line.ts_ms)}</span>
      <button
        className={cx("w-20 shrink-0 truncate text-left hover:underline @2xl:w-32", fx && "font-medium text-ink")}
        style={fx ? undefined : { color: channelColor(line.channel) }}
        title={line.channel}
        onClick={() => onChannel(res ?? line.channel)}
      >
        {label}
      </button>
      <span className={cx("min-w-0 flex-1 break-words whitespace-pre-wrap", line.tone && line.tone !== "off" ? TONE_TEXT[line.tone] : fx ? "text-ink-2" : "text-ink")}>
        {linkPieces(segments, links).map((s, i) =>
          s.link && onOpen ? (
            <button
              key={i}
              className={cx("underline decoration-white/30 underline-offset-2 hover:decoration-current", s.color !== null && `fx-${s.color}`)}
              title={`Ouvrir ${s.link.resource}/${s.link.file}, ligne ${s.link.line}`}
              onClick={() => onOpen(s.link!)}
            >
              {s.text}
            </button>
          ) : (
            <span key={i} className={s.color !== null ? `fx-${s.color}` : undefined}>
              {s.text}
            </span>
          ),
        )}
      </span>
    </div>
  );
}

/** One line typed into the server's console, with the lines sent before (↑ ↓). */
function CommandLine({ server, blocked, onSent }: { server: string; blocked: string | null; onSent: () => void }) {
  const key = `paddock.history.${server}`;
  const [text, setText] = useState("");
  const [sending, setSending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const history = useRef<string[]>([]);
  const at = useRef(-1);
  const draft = useRef("");

  useEffect(() => {
    try {
      const saved = JSON.parse(localStorage.getItem(key) ?? "[]");
      history.current = Array.isArray(saved) ? saved.filter((s) => typeof s === "string") : [];
    } catch {
      history.current = [];
    }
    at.current = -1;
    setText("");
    setError(null);
  }, [key]);

  const send = async () => {
    const line = text.trim();
    if (!line || sending || blocked) return;
    setSending(true);
    setError(null);
    try {
      await api.consoleCommand(server, line);
      history.current = [line, ...history.current.filter((h) => h !== line)].slice(0, HISTORY_MAX);
      localStorage.setItem(key, JSON.stringify(history.current));
      at.current = -1;
      setText((t) => (t.trim() === line ? "" : t));
      onSent();
    } catch (e) {
      setError(frError(asUiError(e)));
    } finally {
      setSending(false);
    }
  };

  const browse = (step: 1 | -1) => {
    const h = history.current;
    if (at.current === -1) draft.current = text;
    const next = Math.max(-1, Math.min(h.length - 1, at.current + step));
    at.current = next;
    setText(next === -1 ? draft.current : h[next]);
  };

  return (
    <div className="flex h-9 shrink-0 items-center gap-2 border-t border-line bg-sunken pr-3 pl-4 font-mono text-xs">
      <span className={blocked ? "text-ink-3" : "text-ink-2"}>&gt;</span>
      <input
        value={text}
        disabled={!!blocked}
        spellCheck={false}
        autoCapitalize="off"
        autoCorrect="off"
        placeholder={blocked ?? "Commande serveur (status, restart ma-ressource, say …)"}
        aria-label="Commande serveur"
        onChange={(e) => {
          setText(e.target.value);
          setError(null);
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter") {
            e.preventDefault();
            send();
          } else if (e.key === "ArrowUp") {
            e.preventDefault();
            browse(1);
          } else if (e.key === "ArrowDown") {
            e.preventDefault();
            browse(-1);
          }
        }}
        className="h-full min-w-0 flex-1 bg-transparent text-ink placeholder:text-ink-3 focus:outline-none disabled:cursor-not-allowed"
      />
      {error && (
        <span className="max-w-[50%] truncate font-sans text-bad" title={error}>
          {error}
        </span>
      )}
    </div>
  );
}

/** The agent's own lines (in English, shared with the CLI), in the app's language. */
function agentText(message: string): string {
  return message
    .replace(/^(\^\d)?Starting (.+)…(\^\d)?$/, "$1Démarrage de $2…$3")
    .replace(/^(\^\d)?(.+) stopped\.(\^\d)?$/, "$1$2 arrêté$3");
}

// Each channel keeps its color, as in txAdmin's live console.
const CHANNEL_COLORS = ["#82aaff", "#c3e88d", "#ffcb6b", "#c792ea", "#89ddff", "#f78c6c", "#ff5370", "#7fdbca", "#e6b455", "#b2ccd6", "#abcf76", "#f07178"];
const QUIET = new Set(["fxserver", "citizen-server-impl", "resources", "svadhesive", "c-scripting-core", "cmd"]);

function channelColor(channel: string): string {
  if (QUIET.has(channel)) return "var(--color-ink-3)";
  let h = 0;
  for (let i = 0; i < channel.length; i++) h = (h * 31 + channel.charCodeAt(i)) >>> 0;
  return CHANNEL_COLORS[h % CHANNEL_COLORS.length];
}

function PanelIcon() {
  return (
    <svg viewBox="0 0 16 16" width={14} height={14} fill="none" stroke="currentColor" strokeWidth="1.4" strokeLinejoin="round" aria-hidden>
      <rect x="2" y="3" width="12" height="10" rx="1.2" />
      <path d="M10 3v10" />
    </svg>
  );
}
