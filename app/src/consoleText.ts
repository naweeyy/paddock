import type { Segment } from "./format";

/** A script position in a console line: `@resource/path/file.lua:42`. */
export interface ScriptLink {
  start: number;
  end: number;
  resource: string;
  file: string;
  line: number;
}

const LINK = /@([\w.-]+)\/([^\s:()'"]+\.(?:lua|js|ts)):(\d+)/g;

export function scriptLinks(text: string): ScriptLink[] {
  return [...text.matchAll(LINK)].map((m) => ({
    start: m.index,
    end: m.index + m[0].length,
    resource: m[1],
    file: m[2],
    line: Number(m[3]),
  }));
}

const ERROR = /SCRIPT ERROR|\berror\b|\bfailed\b|couldn't|could not|attempt to (?:index|call|compare|perform)/i;

export function isErrorLine(text: string): boolean {
  return ERROR.test(text);
}

/** Segments cut at the links, each piece with the link it belongs to. */
export function linkPieces(segments: Segment[], links: ScriptLink[]): (Segment & { link: ScriptLink | null })[] {
  const out: (Segment & { link: ScriptLink | null })[] = [];
  let pos = 0;
  for (const seg of segments) {
    const from = pos;
    const to = pos + seg.text.length;
    let cut = from;
    for (const l of links) {
      if (l.end <= cut || l.start >= to) continue;
      if (l.start > cut) out.push({ ...seg, text: seg.text.slice(cut - from, l.start - from), link: null });
      const end = Math.min(l.end, to);
      out.push({ ...seg, text: seg.text.slice(Math.max(l.start, cut) - from, end - from), link: l });
      cut = end;
    }
    if (cut < to) out.push({ ...seg, text: seg.text.slice(cut - from), link: null });
    pos = to;
  }
  return out;
}
