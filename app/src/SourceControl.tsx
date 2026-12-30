// The left column of a server, in the spirit of VS Code's Source Control view:
// branch and remote, commit box, working tree changes, the PC's state, and the
// deploys kept on the PC.
import { useEffect, useState, type ReactNode } from "react";
import {
  api,
  asUiError,
  frError,
  type Change,
  type DeployMode,
  type GitChange,
  type GitStatus,
  type History,
  type ProjectInfo,
  type Status,
  type UiError,
  type VersionInfo,
} from "./api";
import type { Run } from "./App";
import { ago, dateTime, plural, short } from "./format";
import { KIND_ICON, projectState, runOutcome, runProgress } from "./state";
import { Button, Icon, StateIcon, IconButton, MenuButton, Sheet, Spinner, TONE_TEXT, ask, cx, inputClass, type Tone } from "./ui";

/** What the diff pane shows: a file against the last commit, or against the PC. */
export interface Selection {
  source: "git" | "pc";
  path: string;
}

interface Props {
  project: ProjectInfo;
  status: Status | null;
  error: UiError | null;
  git: GitStatus | null;
  refreshGit: () => void;
  runs: Run[];
  selected: Selection | null;
  onSelect: (s: Selection | null) => void;
  /** The folder's files changed (pull, discard). */
  onFilesChanged: () => void;
  onShowOutput: () => void;
}

export function SourceControl(props: Props) {
  const { project, git } = props;
  const [collapsed, setCollapsed] = useCollapsed();
  return (
    <aside className="flex w-[300px] shrink-0 flex-col border-r border-line bg-chrome">
      <BranchBar path={project.path} name={project.name} git={git} refresh={props.refreshGit} onFilesChanged={props.onFilesChanged} />
      <div className="min-h-0 flex-1 overflow-y-auto pb-3">
        <CommitBox path={project.path} mode={project.mode} git={git} refresh={props.refreshGit} />
        {git?.repo && (
          <Section id="changes" title="Modifications" count={git.changeCount} collapsed={collapsed} setCollapsed={setCollapsed}>
            <GitChanges {...props} git={git} />
          </Section>
        )}
        <Section
          id="pc"
          title="PC"
          collapsed={collapsed}
          setCollapsed={setCollapsed}
          action={<ModeMenu path={project.path} mode={project.mode} />}
        >
          <PcState {...props} />
        </Section>
        <Section id="deploys" title="Déploiements" collapsed={collapsed} setCollapsed={setCollapsed}>
          <Deploys path={project.path} status={props.status} runs={props.runs} headSha={git?.head?.sha ?? null} />
        </Section>
      </div>
    </aside>
  );
}

function useCollapsed(): [Record<string, boolean>, (id: string, v: boolean) => void] {
  const KEY = "paddock.sections";
  const [state, setState] = useState<Record<string, boolean>>(() => {
    try {
      return JSON.parse(localStorage.getItem(KEY) ?? "{}");
    } catch {
      return {};
    }
  });
  const set = (id: string, v: boolean) =>
    setState((s) => {
      const next = { ...s, [id]: v };
      localStorage.setItem(KEY, JSON.stringify(next));
      return next;
    });
  return [state, set];
}

function Section(props: {
  id: string;
  title: string;
  count?: number;
  action?: ReactNode;
  collapsed: Record<string, boolean>;
  setCollapsed: (id: string, v: boolean) => void;
  children: ReactNode;
}) {
  const closed = !!props.collapsed[props.id];
  return (
    <section className="mt-1">
      <div className="flex h-7 items-center pr-2 pl-1">
        <button
          className="flex min-w-0 flex-1 items-center gap-1 text-left text-xs font-medium text-ink-2 hover:text-ink"
          onClick={() => props.setCollapsed(props.id, !closed)}
          aria-expanded={!closed}
        >
          <Icon name={closed ? "chevronRight" : "chevron"} size={11} className="text-ink-3" />
          {props.title}
          {!!props.count && <span className="ml-1 rounded-full bg-white/[0.08] px-1.5 text-[11px] font-normal text-ink-2 tabular-nums">{props.count}</span>}
        </button>
        {!closed && props.action}
      </div>
      {!closed && props.children}
    </section>
  );
}

function BranchBar({
  path,
  name,
  git,
  refresh,
  onFilesChanged,
}: {
  path: string;
  name: string;
  git: GitStatus | null;
  refresh: () => void;
  onFilesChanged: () => void;
}) {
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [linking, setLinking] = useState(false);

  const act = async (label: string, run: () => Promise<unknown>) => {
    setBusy(label);
    setError(null);
    try {
      await run();
    } catch (e) {
      setError(frError(asUiError(e)));
    } finally {
      setBusy(null);
      refresh();
    }
  };

  if (!git?.repo) return <div className="h-9 shrink-0 border-b border-line" />;
  const upstream = git.upstream;
  return (
    <div className="shrink-0 border-b border-line">
      <div className="flex h-9 items-center gap-1 pr-1.5 pl-3">
        <Icon name="branch" size={13} className="text-ink-3" />
        <span className="min-w-0 truncate text-sm text-ink" title={git.head ? `${git.head.short} ${git.head.subject}` : "Aucun commit"}>
          {git.branch ?? "HEAD détachée"}
        </span>
        {upstream && (git.ahead > 0 || git.behind > 0) && (
          <span className="ml-1 text-xs text-ink-3 tabular-nums" title={upstream}>
            {git.behind > 0 && `↓${git.behind} `}
            {git.ahead > 0 && `↑${git.ahead}`}
          </span>
        )}
        <span className="flex-1" />
        {git.remote && (
          <>
            <IconButton
              label={upstream ? `Pull (${upstream})` : "Pas de branche suivie"}
              disabled={busy !== null || !upstream}
              onClick={() => act("pull", () => api.git.pull(path).then(onFilesChanged))}
            >
              {busy === "pull" ? <Spinner className="size-2.5" /> : <Icon name="download" size={14} />}
            </IconButton>
            <IconButton
              label={upstream ? `Push (${upstream})` : "Publier la branche"}
              disabled={busy !== null || !git.head}
              onClick={() => act("push", () => api.git.push(path))}
            >
              {busy === "push" ? <Spinner className="size-2.5" /> : <Icon name="upload" size={14} />}
            </IconButton>
          </>
        )}
        <MenuButton
          label="Git"
          items={[
            { label: "Fetch", disabled: !git.remote || busy !== null, onSelect: () => act("fetch", () => api.git.fetch(path)) },
            { label: "Ouvrir sur GitHub", disabled: !git.web, onSelect: () => git.web && api.openUrl(git.web) },
            { label: git.remote ? "Changer de remote…" : "Ajouter un remote…", separator: true, onSelect: () => setLinking(true) },
          ]}
        />
      </div>
      {error && (
        <p className="selectable flex items-start gap-1.5 px-3 pb-2 text-xs text-bad">
          <span className="min-w-0 flex-1">{error}</span>
          <button className="text-ink-3 hover:text-ink" onClick={() => setError(null)} aria-label="Masquer">
            <Icon name="close" size={11} />
          </button>
        </p>
      )}
      {linking && <RemoteSheet path={path} name={name} git={git} onClose={() => setLinking(false)} onDone={refresh} />}
    </div>
  );
}

function RemoteSheet({ path, name, git, onClose, onDone }: { path: string; name: string; git: GitStatus; onClose: () => void; onDone: () => void }) {
  const [repo, setRepo] = useState(name);
  const [priv, setPriv] = useState(true);
  const [url, setUrl] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = async (f: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    try {
      await f();
      onDone();
      onClose();
    } catch (e) {
      setError(frError(asUiError(e)));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Sheet title="Remote origin" onClose={onClose}>
      {git.gh && !git.remote && (
        <form
          className="flex flex-col gap-2 border-b border-line pb-4"
          onSubmit={(e) => {
            e.preventDefault();
            run(() => api.git.createGithub(path, repo, priv));
          }}
        >
          <span className="text-xs text-ink-2">Nouveau dépôt GitHub (gh)</span>
          <div className="flex gap-2">
            <input className={cx(inputClass, "font-mono")} value={repo} onChange={(e) => setRepo(e.target.value)} aria-label="Nom du dépôt" />
            <label className="flex shrink-0 items-center gap-1.5 text-xs text-ink-2">
              <input type="checkbox" checked={priv} onChange={(e) => setPriv(e.target.checked)} />
              Privé
            </label>
          </div>
          <Button variant="primary" className="self-end" disabled={busy || !repo.trim()}>
            Créer et pousser
          </Button>
        </form>
      )}
      <form
        className={cx("flex flex-col gap-2", git.gh && !git.remote && "pt-4")}
        onSubmit={(e) => {
          e.preventDefault();
          run(() => api.git.setRemote(path, url));
        }}
      >
        <span className="text-xs text-ink-2">URL{git.remote ? ` (actuelle : ${git.remote})` : ""}</span>
        <div className="flex gap-2">
          <input
            className={cx(inputClass, "font-mono")}
            placeholder="git@github.com:moi/serveur.git"
            value={url}
            onChange={(e) => setUrl(e.target.value)}
            aria-label="URL du remote"
            autoFocus
          />
          <Button disabled={busy || !url.trim()}>Définir</Button>
        </div>
      </form>
      {error && <p className="selectable mt-3 text-xs text-bad">{error}</p>}
    </Sheet>
  );
}

function CommitBox({ path, mode, git, refresh }: { path: string; mode: DeployMode; git: GitStatus | null; refresh: () => void }) {
  const [message, setMessage] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  if (!git) return <div className="h-20" />;
  if (!git.available) return <p className="px-3 py-3 text-xs text-ink-3">git introuvable (xcode-select --install)</p>;
  if (!git.repo) {
    return (
      <div className="flex flex-col gap-2 px-3 py-3">
        <p className="text-xs text-ink-3">Pas un dépôt Git.</p>
        <Button
          disabled={busy}
          onClick={async () => {
            setBusy(true);
            setError(null);
            try {
              await api.git.init(path);
            } catch (e) {
              setError(frError(asUiError(e)));
            } finally {
              setBusy(false);
              refresh();
            }
          }}
        >
          git init
        </Button>
        {error && <p className="selectable text-xs text-bad">{error}</p>}
      </div>
    );
  }

  const can = !busy && message.trim() !== "" && git.changeCount > 0;
  const commit = async () => {
    if (!can) return;
    setBusy(true);
    setError(null);
    try {
      await api.git.commit(path, message);
      setMessage("");
    } catch (e) {
      setError(frError(asUiError(e)));
    } finally {
      setBusy(false);
      refresh();
    }
  };
  return (
    <div className="flex flex-col gap-2 px-3 pt-3 pb-2">
      <textarea
        className={cx(inputClass, "h-auto min-h-[30px] resize-none py-1.5 leading-5")}
        rows={message.includes("\n") ? 4 : 1}
        placeholder={`Message (⌘↩ commit sur ${git.branch ?? "HEAD"})`}
        value={message}
        onChange={(e) => setMessage(e.target.value)}
        onKeyDown={(e) => {
          if (e.metaKey && e.key === "Enter") {
            e.preventDefault();
            commit();
          }
        }}
      />
      <Button variant="primary" disabled={!can} onClick={commit} title="git add -A && git commit">
        {busy ? <Spinner className="size-2.5" /> : <Icon name="check" size={13} />}
        {mode === "commit" ? "Commit et déployer" : "Commit"}
      </Button>
      {error && <p className="selectable text-xs text-bad">{error}</p>}
    </div>
  );
}

const GIT_KIND: Record<GitChange["kind"], { letter: string; className: string }> = {
  added: { letter: "A", className: "text-ok" },
  untracked: { letter: "U", className: "text-ok" },
  modified: { letter: "M", className: "text-warn" },
  renamed: { letter: "R", className: "text-warn" },
  deleted: { letter: "D", className: "text-bad" },
  conflict: { letter: "!", className: "text-bad" },
};

function GitChanges({ project, git, selected, onSelect, onFilesChanged, refreshGit }: Props & { git: GitStatus }) {
  if (git.changeCount === 0) return <p className="px-6 pb-1 text-xs text-ink-3">Arbre de travail propre.</p>;
  const discard = async (c: GitChange) => {
    const isNew = c.kind === "untracked" || c.kind === "added";
    if (!(await ask(isNew ? `Supprimer ${c.path} ?` : `Annuler les modifications de ${c.path} ?`, isNew ? "Supprimer" : "Annuler les modifications")))
      return;
    try {
      await api.git.discard(project.path, c.path);
    } catch (e) {
      await ask(frError(asUiError(e)), "OK");
    }
    if (selected?.source === "git" && selected.path === c.path) onSelect(null);
    refreshGit();
    onFilesChanged();
  };
  return (
    <ul>
      {git.changes.map((c) => (
        <FileRow
          key={c.path}
          path={c.path}
          letter={GIT_KIND[c.kind].letter}
          letterClass={GIT_KIND[c.kind].className}
          active={selected?.source === "git" && selected.path === c.path}
          onClick={() => onSelect({ source: "git", path: c.path })}
          actions={
            c.kind !== "conflict" && (
              <IconButton label="Annuler les modifications" className="size-5" onClick={() => discard(c)}>
                <Icon name="undo" size={12} />
              </IconButton>
            )
          }
        />
      ))}
    </ul>
  );
}

function FileRow(props: {
  path: string;
  letter: string;
  letterClass: string;
  active: boolean;
  onClick: () => void;
  actions?: ReactNode;
  note?: ReactNode;
}) {
  const name = props.path.split("/").pop();
  const dir = props.path.split("/").slice(0, -1).join("/");
  return (
    <li
      className={cx(
        "group flex h-6 cursor-default items-center gap-2 pr-1.5 pl-6 text-sm",
        props.active ? "bg-selected text-ink" : "text-ink-2 hover:bg-hover hover:text-ink",
      )}
      onClick={props.onClick}
      title={props.path}
    >
      <span className="shrink-0 truncate">{name}</span>
      <span className="min-w-0 flex-1 truncate text-xs text-ink-3">{dir}</span>
      {props.note}
      <span className="hidden shrink-0 group-hover:flex" onClick={(e) => e.stopPropagation()}>
        {props.actions}
      </span>
      <span className={cx("w-3 shrink-0 text-center font-mono text-xs", props.letterClass)}>{props.letter}</span>
    </li>
  );
}

const MODE_LABEL: Record<DeployMode, string> = { commit: "Au commit", save: "À la sauvegarde", manual: "Manuel" };

function ModeMenu({ path, mode }: { path: string; mode: DeployMode }) {
  const set = (m: DeployMode) => api.setDeployMode(path, m).catch((e) => ask(frError(asUiError(e)), "OK"));
  return (
    <MenuButton
      label="Déploiement automatique"
      trigger={MODE_LABEL[mode]}
      items={(["commit", "save", "manual"] as DeployMode[]).map((m) => ({
        label: m === "commit" ? "Déployer à chaque commit" : m === "save" ? "Déployer à chaque sauvegarde" : "Manuel",
        checked: m === mode,
        onSelect: () => set(m),
      }))}
    />
  );
}

const PC_KIND: Record<Change["kind"], { letter: string; className: string }> = {
  added: { letter: "A", className: "text-ok" },
  modified: { letter: "M", className: "text-warn" },
  deleted: { letter: "D", className: "text-bad" },
};

function PcState({ project, status, error, git, runs, selected, onSelect, onFilesChanged, onShowOutput }: Props) {
  const [pulling, setPulling] = useState(false);
  const [note, setNote] = useState<{ tone: Tone; text: string } | null>(null);
  const path = project.path;
  const state = projectState(status, error);
  const last = runs[0];
  const running = last?.ok === null;
  const outcome = last && !running ? runOutcome(last) : null;
  // A failed or warned deploy stays visible until the next one.
  const problem = outcome && outcome.tone !== "ok" ? outcome : null;

  const push = (force = false) => {
    setNote(null);
    api.push(path, force);
  };
  const pull = async () => {
    const conflicts = status?.pullConflicts.length ?? 0;
    if (conflicts && !(await ask(`Écraser ${plural(conflicts, "fichier local", "fichiers locaux")} par la version du PC ?`, "Récupérer"))) return;
    setPulling(true);
    setNote(null);
    try {
      const r = await api.pull(path, conflicts > 0);
      setNote({ tone: "ok", text: r.ops.length ? `${plural(r.ops.length, "fichier récupéré", "fichiers récupérés")}` : "Rien à récupérer" });
      onFilesChanged();
    } catch (e) {
      setNote({ tone: "bad", text: frError(asUiError(e)) });
    } finally {
      setPulling(false);
    }
  };
  const overwrite = async () => {
    const n = status?.pushConflicts.length ?? 0;
    if (await ask(`Écraser ${plural(n, "fichier", "fichiers")} sur le PC ? La version actuelle reste dans les déploiements.`, "Écraser le PC")) push(true);
  };

  const progress = running ? runProgress(last) : null;
  const live = status?.live ?? null;
  const conflictPaths = new Set(status?.pullConflicts.map((c) => c.path) ?? []);
  const blocking = status?.problems.filter((p) => p.blocking) ?? [];

  return (
    <div className="flex flex-col">
      <div className="px-6 pb-1.5">
        {progress ? (
          <div>
            <div className="flex items-center gap-2 text-sm text-ink">
              <Spinner className="size-2.5 text-ink-2" />
              {progress.label}
            </div>
            <div className="mt-1.5 h-0.5 overflow-hidden rounded-full bg-white/[0.08]">
              {progress.ratio === null ? (
                <div className="h-full w-1/3 animate-indeterminate bg-ink/60" />
              ) : (
                <div className="h-full bg-ink/70 transition-[width]" style={{ width: `${progress.ratio * 100}%` }} />
              )}
            </div>
          </div>
        ) : (
          <div className="flex items-center gap-2 text-sm">
            {state.kind === "loading" ? <Spinner className="size-2.5 text-ink-3" /> : <StateIcon name={KIND_ICON[state.kind]} tone={state.tone} />}
            <span className="min-w-0 flex-1 truncate text-ink" title={state.detail || undefined}>
              {state.title}
            </span>
            {state.kind === "local" && (
              <Button className="h-5.5 px-2 text-xs" onClick={() => push()} title="Déployer l'arbre de travail (⌘⇧↩)">
                Déployer
              </Button>
            )}
          </div>
        )}
        {project.mode === "commit" && git && !git.repo && <p className="mt-1 text-xs text-warn">Pas de dépôt Git : aucun déploiement au commit.</p>}
        {(state.kind === "offline" || state.kind === "failed" || state.kind === "unpaired") && (
          <p className="selectable mt-1 text-xs text-ink-3">{state.detail}</p>
        )}
        {live && !progress && (
          <p className="mt-1 flex items-baseline gap-1.5 text-xs text-ink-3" title={live.id}>
            {live.git ? (
              <>
                <span className="font-mono">{live.git.commit.slice(0, 7)}</span>
                <span className="min-w-0 truncate text-ink-2">{live.git.subject}</span>
                {live.git.dirty && <span className="shrink-0 text-warn">+wip</span>}
              </>
            ) : (
              <span className="min-w-0 truncate">{kindLabel(live)}</span>
            )}
            <span className="ml-auto shrink-0">{ago(live.created)}</span>
          </p>
        )}
        {problem && !progress && (
          <p className={cx("selectable mt-1.5 text-xs", TONE_TEXT[problem.tone])}>
            {problem.text}{" "}
            <button className="text-ink-3 underline-offset-2 hover:text-ink hover:underline" onClick={onShowOutput}>
              Sortie
            </button>
          </p>
        )}
        {note && <p className={cx("selectable mt-1.5 text-xs", note.tone === "ok" ? "text-ink-3" : TONE_TEXT[note.tone])}>{note.text}</p>}
        {status && status.hooks.length > 0 && (
          <p className="mt-1 truncate font-mono text-[11px] text-ink-3" title="before_push (.paddock.toml)">
            $ {status.hooks.join(" && ")}
          </p>
        )}
      </div>

      {blocking.length > 0 && (
        <ul className="mx-3 mb-1.5 rounded-md bg-bad/10 px-3 py-2 text-xs">
          {blocking.map((p) => (
            <li key={p.path} className="text-ink-2">
              <span className="selectable font-mono text-ink">{p.path}</span> {p.message}
            </li>
          ))}
        </ul>
      )}

      {status && status.remoteChanges.length > 0 && (
        <>
          <div className="flex items-center gap-1.5 px-6 pt-1 pb-1">
            <span className="flex-1 text-xs text-ink-3">Modifié sur le PC</span>
            <Button className="h-5.5 px-2 text-xs" disabled={pulling || running} onClick={pull}>
              {pulling && <Spinner className="size-2" />}
              Récupérer
            </Button>
            {status.pushConflicts.length > 0 && (
              <Button variant="danger" className="h-5.5 px-2 text-xs" disabled={pulling || running} onClick={overwrite}>
                Écraser
              </Button>
            )}
          </div>
          <ul>
            {status.remoteChanges.map((c) => (
              <FileRow
                key={c.path}
                path={c.path}
                letter={PC_KIND[c.kind].letter}
                letterClass={PC_KIND[c.kind].className}
                active={selected?.source === "pc" && selected.path === c.path}
                onClick={() => onSelect({ source: "pc", path: c.path })}
                note={conflictPaths.has(c.path) && <span className="shrink-0 text-[11px] text-bad">conflit</span>}
              />
            ))}
          </ul>
        </>
      )}

      {status && status.localChanges.length > 0 && (
        <>
          <div className="px-6 pt-1 pb-1 text-xs text-ink-3">Non déployé</div>
          <ul>
            {status.localChanges.map((c) => (
              <FileRow
                key={c.path}
                path={c.path}
                letter={PC_KIND[c.kind].letter}
                letterClass={PC_KIND[c.kind].className}
                active={selected?.source === "pc" && selected.path === c.path}
                onClick={() => onSelect({ source: "pc", path: c.path })}
                note={conflictPaths.has(c.path) && <span className="shrink-0 text-[11px] text-bad">conflit</span>}
              />
            ))}
          </ul>
        </>
      )}
    </div>
  );
}

function Deploys({ path, status, runs, headSha }: { path: string; status: Status | null; runs: Run[]; headSha: string | null }) {
  const [history, setHistory] = useState<History | null>(null);
  const [error, setError] = useState<string | null>(null);
  const live = status?.live?.id ?? null;
  const reachable = status !== null;
  const busy = runs[0]?.ok === null;

  useEffect(() => {
    let cancelled = false;
    setError(null);
    api
      .history(path)
      .then((h) => !cancelled && setHistory(h))
      .catch((e) => !cancelled && setError(frError(asUiError(e))));
    return () => {
      cancelled = true;
    };
  }, [path, live, reachable]);

  if (error) return <p className="px-6 text-xs text-ink-3">{error}</p>;
  if (!history) return null;
  const rows = [...(history.live ? [{ v: history.live, isLive: true }] : []), ...history.versions.map((v) => ({ v, isLive: false }))];
  if (rows.length === 0) return <p className="px-6 text-xs text-ink-3">Aucun déploiement.</p>;

  const restore = async (v: VersionInfo) => {
    const what = v.git ? `${v.git.commit.slice(0, 7)} ${v.git.subject}` : kindLabel(v);
    if (await ask(`Restaurer « ${what} » (${ago(v.created)}) sur le PC ?`, "Restaurer")) api.rollback(path, v.id);
  };

  return (
    <ul>
      {rows.map(({ v, isLive }) => (
        <li
          key={v.id}
          className="group flex h-6 items-center gap-2 pr-1.5 pl-6 text-sm text-ink-2 hover:bg-hover"
          title={`${v.id}\n${kindLabel(v)}, ${plural(v.files, "fichier")}${v.git?.branch ? `\n${v.git.branch}` : ""}`}
        >
          <span className={cx("size-1.5 shrink-0 rounded-full", isLive ? "bg-ok" : "bg-transparent")} />
          {v.git ? (
            <>
              <span className={cx("shrink-0 font-mono text-xs", v.git.commit === headSha ? "text-ink-2" : "text-ink-3")}>{v.git.commit.slice(0, 7)}</span>
              <span className={cx("min-w-0 flex-1 truncate", isLive && "text-ink")}>{v.git.subject}</span>
              {v.git.dirty && <span className="shrink-0 text-[11px] text-warn">+wip</span>}
            </>
          ) : (
            <span className={cx("min-w-0 flex-1 truncate", isLive && "text-ink")}>{kindLabel(v)}</span>
          )}
          {!isLive && (
            <span className="hidden shrink-0 group-hover:flex">
              <IconButton label="Restaurer" className="size-5" disabled={busy || !reachable} onClick={() => restore(v)}>
                <Icon name="history" size={12} />
              </IconButton>
            </span>
          )}
          <span className="w-11 shrink-0 text-right text-[11px] text-ink-3 tabular-nums" title={dateTime(v.created)}>
            {short(v.created)}
          </span>
        </li>
      ))}
    </ul>
  );
}

function kindLabel(v: VersionInfo): string {
  switch (v.kind) {
    case "push":
      return "Déploiement hors Git";
    case "rollback":
      return v.from ? `Restauration de ${v.from}` : "Restauration";
    case "server-edit":
      return "Modifié sur le PC";
    case "initial":
      return "État initial du PC";
    default:
      return v.kind;
  }
}
