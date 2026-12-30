// Deploys, restores and restarts as console lines, so they sit in the server's
// console at the moment they happened instead of in a separate tab.
import { frError, type ConsoleLine } from "./api";
import type { Run } from "./App";
import { bytes } from "./format";
import { ACTION_LABEL, runOutcome } from "./state";
import type { Tone } from "./ui";

/** The channel of paddock's own lines. */
export const FX_CHANNEL = "paddock";

export interface PanelLine extends ConsoleLine {
  /** Set on paddock's lines: the color of the whole line. */
  tone?: Tone;
}

const MAX_OPS = 40;

export function runLines(runs: Run[]): PanelLine[] {
  const out: PanelLine[] = [];
  const line = (ts_ms: number, message: string, tone: Tone = "off") => out.push({ ts_ms, channel: FX_CHANNEL, message, tone });
  for (const run of runs) {
    const label = ACTION_LABEL[run.action] ?? run.action;
    line(run.started, `${label}…`);
    for (const e of run.events) {
      switch (e.type) {
        case "hook":
          line(e.at, `$ ${e.command}`);
          break;
        case "hookOutput":
          line(e.at, e.line);
          break;
        case "changes":
          for (const c of e.ops.slice(0, MAX_OPS)) {
            const mark = c.kind === "added" ? "^2A" : c.kind === "deleted" ? "^1S" : "^3M";
            line(e.at, `${mark}^0 ${c.path}`);
          }
          if (e.ops.length > MAX_OPS) line(e.at, `… ${e.ops.length - MAX_OPS} de plus`);
          break;
        case "pushed":
          line(e.at, `Version ${e.version.id} en ligne, ${bytes(e.bytes)} en ${e.seconds.toFixed(1).replace(".", ",")} s`);
          break;
        case "rolledBack":
          line(e.at, `Version ${e.to} remise en ligne`);
          break;
        case "restarted":
          for (const r of e.results) {
            line(e.at, `${r.verb} ${r.resource} : ${r.state}${r.message ? `, ${r.message}` : ""}`, r.ok ? "off" : "bad");
          }
          break;
        case "warning":
          line(e.at, e.message, "warn");
          break;
        case "failed":
          line(e.at, frError(e.error), "bad");
          for (const p of e.error.paths) line(e.at, `  ${p}`, "bad");
          break;
        case "finished": {
          const outcome = runOutcome(run);
          line(e.at, `${e.ok ? "✓" : "✗"} ${label}${outcome && outcome.tone === "ok" ? ` : ${outcome.text}` : ""}`, e.ok ? "ok" : "bad");
          break;
        }
      }
    }
  }
  return out;
}

/** Console lines and paddock's lines, in time order (both lists already are). */
export function mergeLines(consoleLines: ConsoleLine[], fx: PanelLine[]): PanelLine[] {
  if (fx.length === 0) return consoleLines;
  const sortedFx = [...fx].sort((a, b) => a.ts_ms - b.ts_ms);
  const out: PanelLine[] = [];
  let i = 0;
  let j = 0;
  while (i < consoleLines.length || j < sortedFx.length) {
    if (j >= sortedFx.length || (i < consoleLines.length && consoleLines[i].ts_ms <= sortedFx[j].ts_ms)) out.push(consoleLines[i++]);
    else out.push(sortedFx[j++]);
  }
  return out;
}
