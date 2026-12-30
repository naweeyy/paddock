import { useEffect, useState } from "react";
import { api, asUiError, frError } from "./api";
import type { Selection } from "./SourceControl";
import { Icon, IconButton, cx } from "./ui";

interface Props {
  path: string;
  selection: Selection | null;
  /** Changes when the file may have changed: the diff is read again. */
  version: string;
  onClose: () => void;
}

/** The selected file: its changes since HEAD, or between this Mac and the PC. */
export function DiffPane({ path, selection, version, onClose }: Props) {
  const [text, setText] = useState<string | null>(null);
  const [note, setNote] = useState<string | null>(null);

  useEffect(() => {
    if (!selection) return;
    let cancelled = false;
    const done = (t: string | null, n: string | null) => {
      if (cancelled) return;
      setText(t);
      setNote(n);
    };
    const read =
      selection.source === "git"
        ? api.git.diff(path, selection.path).then((d) => done(d, d ? null : "Aucune différence avec HEAD."))
        : api.diff(path, selection.path).then((d) => done(d?.text ?? null, d ? d.note ?? null : "Aucune différence avec le PC."));
    read.catch((e) => done(null, frError(asUiError(e))));
    return () => {
      cancelled = true;
    };
  }, [path, selection?.source, selection?.path, version]);

  if (!selection) {
    return <div className="flex h-full items-center justify-center bg-sunken text-xs text-ink-3">Aucun fichier sélectionné</div>;
  }
  const binary = text?.startsWith("Binary files") || text?.includes("\nBinary files");
  return (
    <div className="flex h-full min-h-0 flex-col bg-sunken">
      <div className="flex h-8 shrink-0 items-center gap-2 border-b border-line bg-chrome pr-1.5 pl-3 text-xs">
        <Icon name="file" size={13} className="text-ink-3" />
        <span className="selectable min-w-0 truncate font-mono text-ink-2">{selection.path}</span>
        <span className="shrink-0 rounded bg-white/[0.06] px-1.5 text-[11px] text-ink-3">{selection.source === "git" ? "HEAD ↔ arbre de travail" : "PC ↔ Mac"}</span>
        <span className="flex-1" />
        <IconButton label="Fermer" className="size-5.5" onClick={onClose}>
          <Icon name="close" size={12} />
        </IconButton>
      </div>
      <div className="min-h-0 flex-1 overflow-auto">
        {note || binary || text === null ? (
          <div className="flex h-full items-center justify-center text-xs text-ink-3">{binary ? "Fichier binaire" : note}</div>
        ) : (
          <DiffView text={text} />
        )}
      </div>
    </div>
  );
}

/** A unified diff, with line numbers on both sides. */
export function DiffView({ text }: { text: string }) {
  const rows: { cls: string; a: string; b: string; text: string }[] = [];
  let a = 0;
  let b = 0;
  for (const l of text.split("\n")) {
    if (l.startsWith("diff --git") || l.startsWith("index ") || l.startsWith("+++") || l.startsWith("---") || l.startsWith("new file") || l.startsWith("deleted file") || l.startsWith("\\"))
      continue;
    const hunk = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/.exec(l);
    if (hunk) {
      a = Number(hunk[1]);
      b = Number(hunk[2]);
      rows.push({ cls: "text-ink-3 bg-white/[0.03]", a: "", b: "", text: l });
    } else if (l.startsWith("+")) {
      rows.push({ cls: "bg-ok/[0.10] text-[#a6e9bd]", a: "", b: String(b++), text: l });
    } else if (l.startsWith("-")) {
      rows.push({ cls: "bg-bad/[0.10] text-[#f5aaaa]", a: String(a++), b: "", text: l });
    } else if (rows.length) {
      rows.push({ cls: "text-ink-2", a: String(a++), b: String(b++), text: l });
    }
  }
  // The split leaves an empty last line.
  if (rows.length && rows[rows.length - 1].text === "") rows.pop();
  return (
    <pre className="selectable min-w-max py-1 font-mono text-xs leading-[18px]">
      {rows.map((r, i) => (
        <div key={i} className={cx("flex", r.cls)}>
          <span className="w-10 shrink-0 pr-2 text-right text-ink-3/70 select-none">{r.a}</span>
          <span className="w-10 shrink-0 pr-3 text-right text-ink-3/70 select-none">{r.b}</span>
          <span className="pr-4">{r.text || " "}</span>
        </div>
      ))}
    </pre>
  );
}
