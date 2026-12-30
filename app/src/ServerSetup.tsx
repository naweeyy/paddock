import { useEffect, useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, asUiError, events, frError, type AgentInfo, type CloneProgress, type ConsoleLine, type ServerInfo } from "./api";
import { bytes, homePath, plural } from "./format";
import { ConsolePane } from "./ConsolePane";
import { ServerPower, usePower } from "./ServerPower";
import { runText } from "./state";
import { Button, Code, Spinner, TONE_TEXT, cx, tell, type Tone } from "./ui";

interface Props {
  server: ServerInfo;
  pc: AgentInfo | null;
  console: ConsoleLine[];
  onClearConsole: () => void;
  /** Link a folder that already exists on this Mac. */
  onUseFolder: () => void;
}

/**
 * A server of the PC with no folder on this Mac: bring it here (a new folder,
 * the server's files, a Git repository), or link an existing folder. Its
 * console and its start/stop work already.
 */
export function ServerSetup({ server, pc, console, onClearConsole, onUseFolder }: Props) {
  const [notice, setNotice] = useState<{ tone: Tone; text: string } | null>(null);
  const [focus, setFocus] = useState<string | null>(null);
  const { powering, power } = usePower(server, setNotice);
  const [parent, setParent] = useState<string | null>(null);
  const [withGit, setWithGit] = useState(true);
  const [cloning, setCloning] = useState(false);
  const [progress, setProgress] = useState<CloneProgress | null>(null);
  const connected = pc?.connected ?? false;

  useEffect(() => {
    api.cloneParent().then(setParent);
  }, []);
  useEffect(() => {
    const un = events.cloneProgress((p) => p.server === server.id && setProgress(p));
    return () => {
      un.then((f) => f());
    };
  }, [server.id]);

  const choose = async () => {
    const picked = await open({ directory: true, multiple: false, title: "Où créer le dossier du serveur ?", defaultPath: parent ?? undefined });
    if (typeof picked === "string") setParent(picked);
  };

  const clone = async () => {
    if (!parent) return;
    setCloning(true);
    setProgress(null);
    setNotice(null);
    try {
      const r = await api.serverClone(server.id, parent, withGit);
      // The window switches to the new project; say how it went there.
      const lines = [`${plural(r.files, "fichier")} (${bytes(r.bytes)}) → ${homePath(r.project.path)}`];
      if (r.commit) lines.push(`Commit initial ${r.commit}`);
      if (r.gitError) lines.push(`git : ${frError(r.gitError)}`);
      if (r.gitError) tell(lines.join("\n\n"));
    } catch (e) {
      setNotice({ tone: "bad", text: frError(asUiError(e)) });
    } finally {
      setCloning(false);
    }
  };

  const target = parent ? `${homePath(parent)}/${server.id}` : "…";
  const ratio = progress && progress.total > 0 ? Math.min(1, progress.done / progress.total) : null;

  return (
    <div className="flex h-full min-h-0 flex-col">
      <header className="flex h-12 shrink-0 items-center gap-2 border-b border-line pr-3 pl-4" data-tauri-drag-region>
        <div className="flex min-w-0 flex-1 items-baseline gap-2" data-tauri-drag-region>
          <h1 className="shrink-0 text-lg font-medium">{server.name}</h1>
          <span className="min-w-0 truncate text-xs text-ink-3" title={server.data_dir}>
            {runText(server.run)}
          </span>
        </div>
        <ServerPower server={server} connected={connected} busy={powering} onPower={power} />
      </header>

      <div className="shrink-0 border-b border-line px-6 py-6">
        <div className="max-w-[460px]">
          <h2 className="text-base text-ink">Pas de clone local</h2>
          <p className="mt-1 text-sm text-ink-3">
            <span className="font-mono text-xs">server.cfg</span>, <span className="font-mono text-xs">cache/</span> et{" "}
            <span className="font-mono text-xs">db/</span> restent sur le PC.
          </p>

          <div className="mt-4 flex items-center gap-2 text-sm">
            <span className="text-ink-3">Dossier</span>
            <Code>{target}</Code>
            <button className="text-xs text-ink-3 underline-offset-2 hover:text-ink-2 hover:underline" onClick={choose} disabled={cloning}>
              Changer…
            </button>
          </div>
          <label className="mt-2 flex items-center gap-2 text-sm text-ink-2">
            <input type="checkbox" checked={withGit} onChange={(e) => setWithGit(e.target.checked)} disabled={cloning} />
            git init + commit initial
          </label>

          {cloning ? (
            <div className="mt-4">
              <div className="flex items-center gap-2 text-sm text-ink-2">
                <Spinner className="size-2.5" />
                {progress && progress.total > 0
                  ? `Récupération : ${bytes(progress.done)} sur ${bytes(progress.total)}`
                  : "Comparaison…"}
              </div>
              <div className="mt-2 h-1 overflow-hidden rounded-full bg-white/[0.08]">
                <div className="h-full bg-ink-2 transition-[width]" style={{ width: `${(ratio ?? 0) * 100}%` }} />
              </div>
            </div>
          ) : (
            <div className="mt-4 flex items-center gap-2">
              <Button variant="primary" onClick={clone} disabled={!connected || !parent} title={connected ? undefined : "PC injoignable"}>
                Cloner
              </Button>
              <Button onClick={onUseFolder}>Utiliser un dossier existant…</Button>
            </div>
          )}
          {notice && <p className={cx("selectable mt-3 text-sm", notice.tone === "ok" ? "text-ink-2" : TONE_TEXT[notice.tone])}>{notice.text}</p>}
        </div>
      </div>

      <div className="min-h-0 flex-1">
        <ConsolePane lines={console} server={server} connected={connected} onClear={onClearConsole} focus={focus} onFocus={setFocus} />
      </div>
    </div>
  );
}
