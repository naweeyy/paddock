import { useEffect, useState, type ReactNode } from "react";
import { api, asUiError, frError, type Check, type DeployMode, type ProjectInfo, type ProjectSettings, type RestartMode, type ServerInfo } from "./api";
import { homePath } from "./format";
import { Button, Icon, Segmented, Spinner, TONE_TEXT, cx, inputClass, type Tone } from "./ui";

interface Props {
  project: ProjectInfo;
  server: ServerInfo | null;
  connected: boolean;
  /** Run the diagnosis now (asked from ⌘K). */
  diagnoseRequest: boolean;
  onDiagnoseStarted: () => void;
}

const lines = (text: string) => text.split("\n").map((l) => l.trim()).filter(Boolean);

function Section({ title, hint, children }: { title: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <section className="flex flex-col gap-3 border-b border-line pb-6">
      <div>
        <h2 className="text-base font-medium">{title}</h2>
        {hint && <p className="mt-0.5 text-xs text-ink-3">{hint}</p>}
      </div>
      {children}
    </section>
  );
}

function Row({ label, hint, children }: { label: string; hint?: ReactNode; children: ReactNode }) {
  return (
    <div className="grid grid-cols-[200px_1fr] items-start gap-4">
      <div className="pt-1">
        <div className="text-sm">{label}</div>
        {hint && <div className="mt-0.5 text-xs text-ink-3">{hint}</div>}
      </div>
      <div className="min-w-0">{children}</div>
    </div>
  );
}

const textareaClass = "w-full resize-y rounded-control border border-line-strong bg-sunken px-2.5 py-1.5 font-mono text-xs text-ink placeholder:text-ink-3 focus:border-white/35 focus:outline-none";

function DeploySettings({ project }: { project: ProjectInfo }) {
  const [saved, setSaved] = useState<ProjectSettings | null>(null);
  const [form, setForm] = useState<{ source: string; exclude: string; before: string; restart: RestartMode; resources: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);

  const fill = (s: ProjectSettings) => {
    setSaved(s);
    setForm({ source: s.source, exclude: s.exclude.join("\n"), before: s.before_push.join("\n"), restart: s.restart, resources: s.resources.join(" ") });
  };

  useEffect(() => {
    api.projectSettings(project.path).then(fill, (e) => setError(frError(asUiError(e))));
  }, [project.path]);

  if (!form || !saved) return error ? <p className="text-xs text-bad">{error}</p> : <Spinner className="size-3 text-ink-3" />;

  const next: ProjectSettings = {
    source: form.source.trim(),
    exclude: lines(form.exclude),
    before_push: lines(form.before),
    restart: form.restart,
    resources: form.resources.split(/[\s,]+/).filter(Boolean),
  };
  const dirty = JSON.stringify(next) !== JSON.stringify(saved);

  const save = async () => {
    setSaving(true);
    setError(null);
    try {
      fill(await api.projectSaveSettings(project.path, next));
      setNotice("Enregistré dans .paddock.toml");
      setTimeout(() => setNotice(null), 3000);
    } catch (e) {
      setError(frError(asUiError(e)));
    } finally {
      setSaving(false);
    }
  };

  const setMode = (m: DeployMode) => api.setDeployMode(project.path, m).catch((e) => setError(frError(asUiError(e))));

  return (
    <>
      <Row label="Déployer" hint="Quand ce dossier est envoyé sur le PC.">
        <Segmented<DeployMode>
          value={project.mode}
          onChange={setMode}
          items={[
            { id: "commit", label: "Au commit" },
            { id: "save", label: "À la sauvegarde" },
            { id: "manual", label: "Manuel" },
          ]}
        />
      </Row>
      <Row label="Après un déploiement" hint="Ce que Paddock fait des ressources envoyées.">
        <Segmented<RestartMode>
          value={form.restart}
          onChange={(restart) => setForm({ ...form, restart })}
          items={[
            { id: "ensure", label: "Démarrer ou redémarrer" },
            { id: "restart", label: "Redémarrer si lancées" },
            { id: "none", label: "Ne rien faire" },
          ]}
        />
      </Row>
      <Row label="Ressources à redémarrer" hint="Vide : celles dont des fichiers ont changé.">
        <input className={inputClass} value={form.resources} placeholder="ox_lib myjob" onChange={(e) => setForm({ ...form, resources: e.target.value })} spellCheck={false} />
      </Row>
      <Row label="Dossier envoyé" hint="Relatif à ce dossier, par exemple dist après un build.">
        <input className={cx(inputClass, "font-mono")} value={form.source} onChange={(e) => setForm({ ...form, source: e.target.value })} spellCheck={false} />
      </Row>
      <Row label="Exclusions" hint="Une par ligne, comme dans .paddockignore. Le .gitignore compte aussi.">
        <textarea className={textareaClass} rows={3} value={form.exclude} placeholder="node_modules/" onChange={(e) => setForm({ ...form, exclude: e.target.value })} spellCheck={false} />
      </Row>
      <Row label="Avant chaque envoi" hint="Commandes lancées ici, une par ligne. L'envoi s'arrête si l'une échoue.">
        <textarea className={textareaClass} rows={2} value={form.before} placeholder="npm run build" onChange={(e) => setForm({ ...form, before: e.target.value })} spellCheck={false} />
      </Row>
      <div className="flex items-center justify-end gap-3">
        {error && <span className="min-w-0 flex-1 text-xs text-bad">{error}</span>}
        {notice && <span className="text-xs text-ok">{notice}</span>}
        <Button variant="ghost" disabled={!dirty || saving} onClick={() => fill(saved)}>
          Annuler
        </Button>
        <Button variant="primary" disabled={!dirty || saving} onClick={save}>
          {saving && <Spinner className="size-3" />}
          Enregistrer
        </Button>
      </div>
    </>
  );
}

const STATUS_TONE: Record<Check["status"], Tone> = { ok: "ok", warn: "warn", fail: "bad" };
const STATUS_ICON: Record<Check["status"], string> = { ok: "check", warn: "alert", fail: "close" };

/** What a check means, in French. */
function checkText(c: Check, running: boolean): { title: string; help?: string } {
  const d = c.detail ?? "";
  switch (c.id) {
    case "data_dir":
      return c.status === "ok" ? { title: "Dossier du serveur trouvé" } : { title: "Dossier du serveur introuvable", help: "Vérifier le chemin dans la configuration de l'agent sur le PC." };
    case "server_cfg":
      return c.status === "ok" ? { title: "server.cfg lisible" } : { title: "server.cfg illisible", help: d };
    case "bridge_files":
      return c.status === "ok"
        ? { title: "paddock-bridge installé" }
        : { title: "paddock-bridge mal installé", help: `${d}. Sur le PC : paddock-agent install-bridge, ou redémarrer l'agent.` };
    case "cfg_bridge":
      return c.status === "ok" ? { title: "server.cfg lance paddock-bridge" } : { title: "Lignes manquantes dans server.cfg", help: d };
    case "fxserver":
      if (c.status === "ok") return { title: "FXServer.exe trouvé" };
      return c.status === "warn"
        ? { title: "FXServer.exe non configuré", help: "Paddock ne peut pas démarrer ni arrêter ce serveur." }
        : { title: "FXServer.exe introuvable", help: "Paddock ne peut pas démarrer ce serveur." };
    case "txadmin_profile":
      return c.status === "ok" ? { title: "Profil txAdmin trouvé" } : { title: "Profil txAdmin introuvable" };
    case "bridge_online":
      if (c.status === "ok") return { title: "paddock-bridge connecté" };
      return running
        ? { title: "Serveur en marche, paddock-bridge non connecté", help: "Chercher [paddock-bridge] dans la console du serveur." }
        : { title: "paddock-bridge non connecté", help: "Le serveur est arrêté." };
    case "game_ports":
      if (c.status !== "ok") return { title: `Ports de jeu déjà pris : ${d}`, help: "Un autre programme les utilise : le serveur ne pourra pas démarrer." };
      return { title: running ? `Ports de jeu : ${d}` : `Ports de jeu libres : ${d}` };
    case "hitches": {
      if (c.status === "ok") return { title: "Aucun hitch ces 10 dernières minutes" };
      const [n, longest] = d.split(" ");
      return { title: `${n} hitch${n === "1" ? "" : "s"} ces 10 dernières minutes`, help: `Le plus long : ${longest} ms. Voir l'onglet Performances.` };
    }
    default:
      return { title: c.id, help: d };
  }
}

function Diagnostics({ server, connected, request, onStarted }: { server: ServerInfo | null; connected: boolean; request: boolean; onStarted: () => void }) {
  const [result, setResult] = useState<{ checks: Check[]; elapsed: number; at: number } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [running, setRunning] = useState(false);
  const [copied, setCopied] = useState(false);
  const serverRuns = server?.run === "running" || server?.run === "starting";

  const run = async () => {
    if (!server) return;
    setRunning(true);
    setError(null);
    try {
      const r = await api.diagnose(server.id);
      setResult({ checks: r.checks, elapsed: r.elapsed_ms, at: Date.now() });
    } catch (e) {
      setError(frError(asUiError(e)));
      setResult(null);
    } finally {
      setRunning(false);
    }
  };

  useEffect(() => {
    if (!request || !connected) return;
    onStarted();
    run();
  }, [request, connected]);

  const rows = result
    ? [
        ...result.checks.map((c) => ({ status: c.status, ...checkText(c, serverRuns) })),
        { status: (result.elapsed < 300 ? "ok" : "warn") as Check["status"], title: `Le PC a répondu en ${result.elapsed} ms`, help: result.elapsed < 300 ? undefined : "Réseau lent ou PC chargé." },
      ]
    : [];

  const copy = async () => {
    const report = [`Paddock, diagnostic de ${server?.name ?? "?"}, ${new Date(result?.at ?? Date.now()).toLocaleString("fr-FR")}`, ...rows.map((r) => `[${r.status}] ${r.title}${r.help ? ` : ${r.help}` : ""}`)].join("\n");
    await navigator.clipboard.writeText(report);
    setCopied(true);
    setTimeout(() => setCopied(false), 2000);
  };

  return (
    <div className="flex flex-col gap-3">
      <div className="flex items-center gap-2">
        <Button variant="secondary" disabled={!server || !connected || running} onClick={run}>
          {running ? <Spinner className="size-3" /> : <Icon name="search" size={13} />}
          {result ? "Relancer le diagnostic" : "Lancer le diagnostic"}
        </Button>
        {result && (
          <Button variant="ghost" onClick={copy}>
            {copied ? "Copié" : "Copier le rapport"}
          </Button>
        )}
        {!connected && <span className="text-xs text-ink-3">PC hors ligne</span>}
      </div>
      {error && <p className="text-xs text-bad">{error}</p>}
      {result && (
        <ul className="flex flex-col divide-y divide-line rounded-panel border border-line">
          {rows.map((r, i) => (
            <li key={i} className="flex gap-2.5 px-3 py-2">
              <Icon name={STATUS_ICON[r.status]} size={13} className={cx("mt-0.5 shrink-0", TONE_TEXT[STATUS_TONE[r.status]])} />
              <div className="min-w-0">
                <div className="text-sm">{r.title}</div>
                {r.help && <div className="mt-0.5 whitespace-pre-wrap break-words text-xs text-ink-3">{r.help}</div>}
              </div>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}

export function SettingsPage({ project, server, connected, diagnoseRequest, onDiagnoseStarted }: Props) {
  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto flex max-w-[860px] flex-col gap-6 p-6">
        <Section title="Déploiement" hint={<>Enregistré dans {homePath(project.path)}/.paddock.toml.</>}>
          <DeploySettings project={project} />
        </Section>
        <Section title="Diagnostic" hint="Vérifie sur le PC ce dont ce serveur a besoin pour marcher avec Paddock.">
          <Diagnostics server={server} connected={connected} request={diagnoseRequest} onStarted={onDiagnoseStarted} />
        </Section>
        {server && (
          <Section title="Sur le PC">
            <Row label="Identifiant">
              <span className="font-mono text-sm text-ink-2">{server.id}</span>
            </Row>
            <Row label="Dossier du serveur">
              <span className="break-all font-mono text-sm text-ink-2">{server.data_dir}</span>
            </Row>
            <Row label="Ports de jeu">
              <span className="font-mono text-sm text-ink-2">{server.game_ports.join(", ")}</span>
            </Row>
            <Row label="Port txAdmin">
              <span className="font-mono text-sm text-ink-2">{server.txadmin_port ?? "réglage de txAdmin"}</span>
            </Row>
          </Section>
        )}
      </div>
    </div>
  );
}
