import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { basicSetup } from "codemirror";
import { Compartment, EditorState, RangeSetBuilder, type Extension } from "@codemirror/state";
import { Decoration, EditorView, ViewPlugin, WidgetType, type DecorationSet, type ViewUpdate } from "@codemirror/view";
import { HighlightStyle, StreamLanguage, syntaxHighlighting } from "@codemirror/language";
import { MergeView } from "@codemirror/merge";
import { tags } from "@lezer/highlight";
import { api, asUiError, frError, type CfgDoc, type ServerInfo } from "./api";
import { cfgWarnings, secretRanges } from "./cfgText";
import { bytes, dateTime } from "./format";
import { Button, Empty, Icon, Spinner, ask, cx } from "./ui";

interface Props {
  server: ServerInfo | null;
  connected: boolean;
  /** Whether the tab is on screen: the editor measures itself again when it shows. */
  visible: boolean;
}

type Mode = { kind: "edit" } | { kind: "review" } | { kind: "version"; id: string; saved: number; text: string };

const cfgLanguage = StreamLanguage.define<{ first: boolean }>({
  startState: () => ({ first: true }),
  token(stream, state) {
    if (stream.sol()) state.first = true;
    if (stream.eatSpace()) return null;
    if (state.first && (stream.match("#") || stream.match("//"))) {
      stream.skipToEnd();
      return "comment";
    }
    if (stream.peek() === '"') {
      stream.next();
      while (!stream.eol()) if (stream.next() === '"') break;
      state.first = false;
      return "string";
    }
    stream.eatWhile(/[^\s"]/);
    const word = stream.current();
    if (state.first) {
      state.first = false;
      return "keyword";
    }
    if (/^\[.+\]$/.test(word)) return "atom";
    if (/^[\d.:]+$/.test(word)) return "number";
    return null;
  },
});

const highlight = HighlightStyle.define([
  { tag: tags.comment, color: "#66666e" },
  { tag: tags.keyword, color: "#82aaff" },
  { tag: tags.string, color: "#c3e88d" },
  { tag: tags.atom, color: "#ffcb6b" },
  { tag: tags.number, color: "#f78c6c" },
]);

const theme = EditorView.theme(
  {
    "&": { height: "100%", backgroundColor: "var(--color-sunken)", color: "var(--color-ink)", fontSize: "12px" },
    ".cm-scroller": { fontFamily: "var(--font-mono)", lineHeight: "18px" },
    ".cm-content": { caretColor: "var(--color-ink)" },
    ".cm-cursor": { borderLeftColor: "var(--color-ink)" },
    ".cm-gutters": { backgroundColor: "var(--color-sunken)", color: "var(--color-ink-3)", border: "none" },
    ".cm-activeLine, .cm-activeLineGutter": { backgroundColor: "rgb(255 255 255 / 0.035)" },
    "&.cm-focused": { outline: "none" },
    "&.cm-focused .cm-selectionBackground, .cm-selectionBackground, ::selection": { backgroundColor: "rgb(130 170 255 / 0.28)" },
    ".cm-secret": {
      padding: "0 4px",
      borderRadius: "3px",
      backgroundColor: "rgb(255 255 255 / 0.08)",
      color: "var(--color-ink-3)",
      letterSpacing: "1px",
    },
    ".cm-panels": { backgroundColor: "var(--color-raised)", color: "var(--color-ink)" },
  },
  { dark: true },
);

class SecretWidget extends WidgetType {
  toDOM() {
    const span = document.createElement("span");
    span.className = "cm-secret";
    span.textContent = "••••••";
    span.title = "Masqué : « Afficher les secrets » pour le voir et le modifier";
    return span;
  }
  eq() {
    return true;
  }
}

function secretDecorations(view: EditorView): DecorationSet {
  const builder = new RangeSetBuilder<Decoration>();
  for (const r of secretRanges(view.state.doc.toString())) {
    builder.add(r.from, r.to, Decoration.replace({ widget: new SecretWidget() }));
  }
  return builder.finish();
}

const maskSecrets = ViewPlugin.define(
  (view) => ({
    decorations: secretDecorations(view),
    update(u: ViewUpdate) {
      if (u.docChanged) this.decorations = secretDecorations(u.view);
    },
  }),
  {
    decorations: (v) => v.decorations,
    provide: (plugin) => EditorView.atomicRanges.of((view) => view.plugin(plugin)?.decorations ?? Decoration.none),
  },
);

const phrases = EditorState.phrases.of({
  "$ unchanged lines": "$ lignes inchangées",
  "$ more lines": "$ lignes de plus",
});

const common: Extension = [basicSetup, cfgLanguage, syntaxHighlighting(highlight), theme, phrases];
const readOnly: Extension = [EditorState.readOnly.of(true), EditorView.editable.of(false)];

/** Two versions side by side, read-only, with what changed between them. */
function Diff({ a, b, masked, labels }: { a: string; b: string; masked: boolean; labels: [string, string] }) {
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!box.current) return;
    const ext = [common, readOnly, masked ? maskSecrets : []];
    const view = new MergeView({
      a: { doc: a, extensions: ext },
      b: { doc: b, extensions: ext },
      parent: box.current,
      collapseUnchanged: { margin: 3, minSize: 6 },
      gutter: true,
    });
    return () => view.destroy();
  }, [a, b, masked]);
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="grid h-7 shrink-0 grid-cols-2 border-b border-line text-xs text-ink-3">
        <span className="px-4 leading-7">{labels[0]}</span>
        <span className="border-l border-line px-4 leading-7">{labels[1]}</span>
      </div>
      <div ref={box} className="min-h-0 flex-1 overflow-auto bg-sunken [&_.cm-mergeView]:min-h-full" />
    </div>
  );
}

export function CfgEditor({ server, connected, visible }: Props) {
  const serverId = server?.id ?? null;
  const [base, setBase] = useState<CfgDoc | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [draft, setDraft] = useState("");
  const [masked, setMasked] = useState(true);
  const [mode, setMode] = useState<Mode>({ kind: "edit" });
  const [saving, setSaving] = useState(false);
  const [saveError, setSaveError] = useState<{ text: string; stale: boolean } | null>(null);
  const [resources, setResources] = useState<Set<string> | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const box = useRef<HTMLDivElement>(null);
  const view = useRef<EditorView | null>(null);
  const mask = useRef(new Compartment());

  const dirty = base !== null && draft !== base.text;

  const setDoc = useCallback((text: string) => {
    const v = view.current;
    if (v) v.dispatch({ changes: { from: 0, to: v.state.doc.length, insert: text } });
    setDraft(text);
  }, []);

  const load = useCallback(
    async (keepDraft: boolean) => {
      if (!serverId) return;
      setLoadError(null);
      try {
        const doc = await api.cfgRead(serverId);
        setBase(doc);
        if (!keepDraft) setDoc(doc.text);
      } catch (e) {
        setLoadError(frError(asUiError(e)));
      }
    },
    [serverId, setDoc],
  );

  useEffect(() => {
    setBase(null);
    setMode({ kind: "edit" });
    setSaveError(null);
    if (serverId && connected) load(false);
  }, [serverId, connected, load]);

  useEffect(() => {
    setResources(null);
    if (!serverId || !connected || server?.run !== "running") return;
    api.resources(serverId).then(
      (l) => setResources(l ? new Set(l.map((r) => r.name.toLowerCase())) : null),
      () => {},
    );
  }, [serverId, connected, server?.run]);

  useEffect(() => {
    if (!box.current) return;
    const v = new EditorView({
      parent: box.current,
      state: EditorState.create({
        doc: "",
        extensions: [
          common,
          mask.current.of(maskSecrets),
          EditorView.updateListener.of((u) => u.docChanged && setDraft(u.state.doc.toString())),
        ],
      }),
    });
    view.current = v;
    return () => {
      v.destroy();
      view.current = null;
    };
  }, []);

  useEffect(() => {
    view.current?.dispatch({ effects: mask.current.reconfigure(masked ? maskSecrets : []) });
  }, [masked]);

  const shown = visible && mode.kind === "edit" && base !== null;
  useEffect(() => {
    if (!shown) return;
    const id = requestAnimationFrame(() => view.current?.requestMeasure());
    return () => cancelAnimationFrame(id);
  }, [shown]);

  useEffect(() => {
    if (!notice) return;
    const t = setTimeout(() => setNotice(null), 4000);
    return () => clearTimeout(t);
  }, [notice]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey && e.key === "s" && box.current?.offsetParent) {
        e.preventDefault();
        if (dirty) setMode({ kind: "review" });
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [dirty]);

  const warnings = useMemo(() => cfgWarnings(draft, resources), [draft, resources]);

  const save = async () => {
    if (!serverId || !base) return;
    setSaving(true);
    setSaveError(null);
    try {
      const doc = await api.cfgSave(serverId, draft, base.hash);
      setBase(doc);
      setMode({ kind: "edit" });
      setNotice("Enregistré sur le PC, pris en compte au prochain démarrage");
    } catch (e) {
      const err = asUiError(e);
      const stale = err.code === "remote_changed";
      setSaveError({ text: stale ? "server.cfg a changé sur le PC depuis son ouverture." : frError(err), stale });
    } finally {
      setSaving(false);
    }
  };

  const openVersion = async (id: string, saved: number) => {
    if (!serverId) return;
    try {
      setMode({ kind: "version", id, saved, text: await api.cfgVersion(serverId, id) });
    } catch (e) {
      setNotice(frError(asUiError(e)));
    }
  };

  const goTo = (line: number) => {
    const v = view.current;
    if (!v || line < 1 || line > v.state.doc.lines) return;
    setMode({ kind: "edit" });
    v.dispatch({ selection: { anchor: v.state.doc.line(line).from }, scrollIntoView: true });
    v.focus();
  };

  const unavailable = !server ? "Aucun serveur" : !connected ? "PC hors ligne" : null;

  return (
    <div className="flex h-full min-h-0">
      <div className="flex min-w-0 flex-1 flex-col">
        <div className="flex h-10 shrink-0 items-center gap-2 border-b border-line px-3">
          <span className="font-mono text-xs text-ink-2">server.cfg</span>
          {base && <span className={cx("shrink-0 text-xs whitespace-nowrap", dirty ? "text-warn" : "text-ink-3")}>{dirty ? "modifié" : "à jour avec le PC"}</span>}
          {notice && (
            <span className="min-w-0 truncate text-xs text-ok" title={notice}>
              {notice}
            </span>
          )}
          <span className="flex-1" />
          <Button variant="ghost" className="h-6 px-2 text-xs" onClick={() => setMasked((m) => !m)}>
            {masked ? "Afficher les secrets" : "Masquer les secrets"}
          </Button>
          <Button
            variant="ghost"
            className="h-6 px-2 text-xs"
            disabled={!base}
            onClick={async () => {
              if (dirty && !(await ask("Recharger server.cfg depuis le PC ? Vos modifications seront perdues.", "Recharger"))) return;
              setMode({ kind: "edit" });
              load(false);
            }}
          >
            Recharger
          </Button>
          <Button variant="ghost" className="h-6 px-2 text-xs" disabled={!dirty} onClick={() => base && setDoc(base.text)}>
            Annuler les modifications
          </Button>
          <Button variant="primary" className="h-6 px-2.5 text-xs" disabled={!dirty || mode.kind !== "edit"} onClick={() => setMode({ kind: "review" })} title="⌘S">
            Vérifier et enregistrer…
          </Button>
        </div>

        {unavailable && <Empty>{unavailable}</Empty>}
        {loadError && <p className="border-b border-line px-4 py-2 text-xs text-bad">{loadError}</p>}
        {!base && !loadError && !unavailable && (
          <div className="flex justify-center pt-8">
            <Spinner className="size-3 text-ink-3" />
          </div>
        )}

        <div ref={box} className={cx("min-h-0 flex-1 overflow-hidden", (mode.kind !== "edit" || !base || unavailable) && "hidden")} />

        {mode.kind === "review" && base && (
          <>
            <Diff a={base.text} b={draft} masked={masked} labels={["Sur le PC", "Votre version"]} />
            <div className="flex h-11 shrink-0 items-center gap-2 border-t border-line px-3">
              <span className="min-w-0 flex-1 truncate text-xs text-ink-3">
                {saveError ? (
                  <span className="text-bad" title={saveError.text}>
                    {saveError.text}
                  </span>
                ) : (
                  "L'ancienne version est gardée dans server.cfg.bak et dans l'historique."
                )}
              </span>
              {saveError?.stale && (
                <Button variant="secondary" className="h-7 px-2.5 text-xs" onClick={() => load(true).then(() => setSaveError(null))}>
                  Comparer à la version du PC
                </Button>
              )}
              <Button variant="ghost" className="h-7 px-2.5 text-xs" onClick={() => setMode({ kind: "edit" })}>
                Retour à l'édition
              </Button>
              <Button variant="primary" className="h-7 px-3 text-xs" disabled={saving || !!saveError?.stale} onClick={save}>
                {saving ? <Spinner className="size-3" /> : <Icon name="upload" size={12} />}
                Enregistrer sur le PC
              </Button>
            </div>
          </>
        )}

        {mode.kind === "version" && base && (
          <>
            <Diff a={mode.text} b={base.text} masked={masked} labels={[`Version remplacée le ${dateTime(mode.saved / 1000)}`, "Sur le PC maintenant"]} />
            <div className="flex h-11 shrink-0 items-center justify-end gap-2 border-t border-line px-3">
              <Button variant="ghost" className="h-7 px-2.5 text-xs" onClick={() => setMode({ kind: "edit" })}>
                Retour à l'édition
              </Button>
              <Button
                variant="secondary"
                className="h-7 px-2.5 text-xs"
                onClick={async () => {
                  if (dirty && !(await ask("Remplacer le texte de l'éditeur par cette version ?", "Remplacer"))) return;
                  setDoc(mode.text);
                  setMode({ kind: "edit" });
                }}
              >
                <Icon name="undo" size={12} />
                Reprendre dans l'éditeur
              </Button>
            </div>
          </>
        )}
      </div>

      <aside className="flex w-72 shrink-0 flex-col overflow-y-auto border-l border-line">
        <section className="border-b border-line p-3">
          <h3 className="mb-2 text-xs text-ink-3">{warnings.length === 0 ? "Aucun avertissement" : `${warnings.length} ${warnings.length === 1 ? "avertissement" : "avertissements"}`}</h3>
          <ul className="flex flex-col gap-1">
            {warnings.map((w, i) => (
              <li key={i}>
                <button
                  className="flex w-full gap-2 rounded-md px-1.5 py-1 text-left text-xs text-ink-2 enabled:hover:bg-hover disabled:cursor-default"
                  disabled={w.line === null}
                  onClick={() => w.line && goTo(w.line)}
                >
                  <Icon name="alert" size={12} className="mt-0.5 shrink-0 text-warn" />
                  <span className="min-w-0 flex-1">{w.text}</span>
                  {w.line && <span className="shrink-0 font-mono text-ink-3">{w.line}</span>}
                </button>
              </li>
            ))}
          </ul>
        </section>
        <section className="p-3">
          <h3 className="mb-2 text-xs text-ink-3">Historique</h3>
          {!base || base.history.length === 0 ? (
            <p className="text-xs text-ink-3">Les versions remplacées depuis Paddock s'afficheront ici.</p>
          ) : (
            <ul className="flex flex-col">
              {base.history.map((v) => (
                <li key={v.id}>
                  <button
                    className={cx(
                      "flex w-full items-baseline gap-2 rounded-md px-1.5 py-1 text-left text-xs hover:bg-hover",
                      mode.kind === "version" && mode.id === v.id ? "bg-selected text-ink" : "text-ink-2",
                    )}
                    onClick={() => openVersion(v.id, v.saved_ms)}
                  >
                    <Icon name="history" size={12} className="shrink-0 self-center text-ink-3" />
                    <span className="flex-1">{dateTime(v.saved_ms / 1000)}</span>
                    <span className="text-ink-3 tabular-nums">{bytes(v.size)}</span>
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
      </aside>
    </div>
  );
}
