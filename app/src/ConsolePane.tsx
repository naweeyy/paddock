import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import type { ConsoleLine, ServerInfo } from "./api";
import type { Run } from "./App";
import { FX_CHANNEL, mergeLines, runLines, type PanelLine } from "./deployLines";
import { clock, fivemSegments, lineResource } from "./format";
import { ResourcesPane } from "./ResourcesPane";
import { Button, Empty, Icon, IconButton, TONE_TEXT, cx } from "./ui";

const RESOURCES_KEY = "paddock.resources";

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
}

/** The server's console (with paddock's deploys in it) and its resources. */
export function ConsolePane({ lines, runs, server, connected, onClear, focus, onFocus }: Props) {
  const [query, setQuery] = useState("");
  const [follow, setFollow] = useState(true);
  const [showResources, setShowResources] = useState(() => localStorage.getItem(RESOURCES_KEY) !== "0");
  const box = useRef<HTMLDivElement>(null);

  const all = useMemo(() => mergeLines(lines, runs ? runLines(runs) : []), [lines, runs]);
  const shown = useMemo(() => {
    const q = query.trim().toLowerCase();
    return all.filter((l) => {
      if (focus && !matchesFocus(l, focus)) return false;
      return !q || l.message.toLowerCase().includes(q) || l.channel.toLowerCase().includes(q);
    });
  }, [all, focus, query]);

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
            shown.map((l, i) => <Line key={i} line={l} onChannel={(c) => onFocus(c)} />)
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

function Line({ line, onChannel }: { line: PanelLine; onChannel: (channel: string) => void }) {
  const fx = line.channel === FX_CHANNEL;
  const res = lineResource(line.channel);
  const label = res ?? line.channel;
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
        {fivemSegments(fx ? agentText(line.message) : line.message).map((s, i) => (
          <span key={i} className={s.color !== null ? `fx-${s.color}` : undefined}>
            {s.text}
          </span>
        ))}
      </span>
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
