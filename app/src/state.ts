// What a project's state is, in one place, so the sidebar, the status
// line and the buttons always agree.
import { frError, type Status, type UiError } from "./api";
import type { Run } from "./App";
import { bytes, plural } from "./format";
import type { Tone } from "./ui";

export type Kind =
  | "loading"
  | "unpaired"
  | "offline"
  | "failed"
  | "blocked"
  | "conflict"
  | "remote"
  | "local"
  | "synced";

export interface ProjectState {
  kind: Kind;
  tone: Tone;
  title: string;
  detail: string;
}

/** The glyph shown for a state, with its tone. */
export const KIND_ICON: Record<Kind, string> = {
  loading: "restart",
  unpaired: "offline",
  offline: "offline",
  failed: "alert",
  blocked: "alert",
  conflict: "alert",
  remote: "download",
  local: "upload",
  synced: "check",
};

export function projectState(status: Status | null | undefined, error: UiError | null | undefined): ProjectState {
  if (error) {
    if (error.code === "not_paired") return { kind: "unpaired", tone: "off", title: "Aucun PC appairé", detail: "" };
    if (error.code === "unauthorized") return { kind: "unpaired", tone: "off", title: "Délié par le PC", detail: "Appairer à nouveau (en bas à gauche)." };
    if (error.code === "unreachable") return { kind: "offline", tone: "off", title: "PC injoignable", detail: frError(error) };
    return { kind: "failed", tone: "bad", title: "Comparaison impossible", detail: frError(error) };
  }
  if (!status) return { kind: "loading", tone: "off", title: "Comparaison…", detail: "" };

  const blocking = status.problems.filter((p) => p.blocking).length;
  if (blocking)
    return { kind: "blocked", tone: "bad", title: `${plural(blocking, "nom refusé", "noms refusés")} par Windows`, detail: "" };
  if (status.pullConflicts.length)
    return { kind: "conflict", tone: "bad", title: `${plural(status.pullConflicts.length, "conflit")}`, detail: "Modifié des deux côtés." };
  if (status.pushConflicts.length)
    return { kind: "remote", tone: "warn", title: `${plural(status.pushConflicts.length, "fichier modifié", "fichiers modifiés")} sur le PC`, detail: "" };
  if (status.localChanges.length)
    return { kind: "local", tone: "warn", title: plural(status.localChanges.length, "fichier non déployé", "fichiers non déployés"), detail: "" };
  return { kind: "synced", tone: "ok", title: "À jour", detail: "" };
}

export const ACTION_LABEL: Record<string, string> = {
  push: "Déploiement",
  watch: "Déploiement (sauvegarde)",
  commit: "Déploiement (commit)",
  rollback: "Restauration",
  restart: "Redémarrage",
};

/** What a running action is doing, with a ratio while files are sent. */
export function runProgress(run: Run | undefined): { label: string; ratio: number | null } {
  const start = run?.action === "rollback" ? "Restauration…" : run?.action === "restart" ? "Redémarrage…" : "Préparation…";
  const last = run?.events[run.events.length - 1];
  if (!last) return { label: start, ratio: null };
  switch (last.type) {
    case "hook":
    case "hookOutput":
      return { label: "before_push…", ratio: null };
    case "progress":
      return last.total
        ? { label: `Transfert ${Math.round((last.done / last.total) * 100)} %`, ratio: last.done / last.total }
        : { label: "Transfert…", ratio: null };
    case "changes":
    case "pushed":
    case "rolledBack":
      return { label: "Redémarrage des ressources…", ratio: 1 };
    default:
      return { label: start, ratio: null };
  }
}

/** How a finished run ended, in one short line with its tone. */
export function runOutcome(run: Run): { tone: Tone; text: string } | null {
  if (run.ok === null) return null;
  const failed = run.events.find((e) => e.type === "failed");
  if (failed?.type === "failed") return { tone: "bad", text: frError(failed.error) };
  const warning = run.events.find((e) => e.type === "warning");
  if (warning?.type === "warning") return { tone: "warn", text: warning.message };
  const badRestart = run.events.flatMap((e) => (e.type === "restarted" ? e.results.filter((r) => !r.ok) : []));
  if (badRestart.length) return { tone: "bad", text: `${badRestart[0].resource} : ${badRestart[0].state}` };

  const files = run.events.find((e) => e.type === "changes");
  const pushed = run.events.find((e) => e.type === "pushed");
  const rolled = run.events.find((e) => e.type === "rolledBack");
  const restarted = run.events.find((e) => e.type === "restarted");
  if (pushed?.type === "pushed") {
    const n = files?.type === "changes" ? files.ops.length : 0;
    return { tone: "ok", text: `${plural(n, "fichier", "fichiers")} (${bytes(pushed.bytes)})` };
  }
  if (rolled?.type === "rolledBack") return { tone: "ok", text: "Version restaurée" };
  if (run.events.some((e) => e.type === "upToDate")) return { tone: "ok", text: "Déjà à jour" };
  if (restarted?.type === "restarted" && restarted.results.length) {
    const names = restarted.results.map((r) => r.resource).join(", ");
    return { tone: "ok", text: `${names} ${restarted.results.length > 1 ? "redémarrées" : "redémarrée"}` };
  }
  return null;
}

/** A server's run state in a few words. */
export function runText(run: import("./api").RunState | undefined): string {
  switch (run) {
    case "running":
      return "En marche";
    case "starting":
      return "Démarre…";
    case "stopping":
      return "S'arrête…";
    case "stopped":
      return "Arrêté";
    default:
      return "État inconnu";
  }
}
