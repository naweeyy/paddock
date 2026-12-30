export function bytes(n: number): string {
  if (n < 1024) return `${n} o`;
  const units = ["Ko", "Mo", "Go"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${(v < 10 ? v.toFixed(1) : String(Math.round(v))).replace(".", ",")} ${units[i]}`;
}

export function dateTime(unix: number): string {
  return new Date(unix * 1000).toLocaleString("fr-FR", {
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function ago(unix: number, now = Date.now()): string {
  const s = Math.max(0, Math.round(now / 1000 - unix));
  if (s < 45) return "à l'instant";
  const m = Math.round(s / 60);
  if (m < 60) return `il y a ${m} min`;
  const h = Math.round(m / 60);
  if (h < 24) return `il y a ${h} h`;
  return `le ${dateTime(unix)}`;
}

/** Compact age for lists, like VS Code's timeline: "3 min", "2 h", "4 j", "12 déc.". */
export function short(unix: number, now = Date.now()): string {
  const s = Math.max(0, Math.round(now / 1000 - unix));
  if (s < 60) return "<1 min";
  const m = Math.round(s / 60);
  if (m < 60) return `${m} min`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h} h`;
  const d = Math.round(h / 24);
  if (d < 7) return `${d} j`;
  return new Date(unix * 1000).toLocaleDateString("fr-FR", { day: "numeric", month: "short" });
}

export function clock(ms: number): string {
  return new Date(ms).toLocaleTimeString("fr-FR", { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

/** French plural: 0 and 1 are singular. */
export function plural(n: number, one: string, many = `${one}s`): string {
  return `${n} ${n > 1 ? many : one}`;
}

export function homePath(p: string): string {
  return p.replace(/^\/Users\/[^/]+/, "~");
}

/** FiveM color codes (^0 … ^9) to styled segments. */
export interface Segment {
  text: string;
  color: number | null;
}

export function fivemSegments(text: string): Segment[] {
  const out: Segment[] = [];
  let color: number | null = null;
  let buf = "";
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    const next = text[i + 1];
    if (c === "^" && next !== undefined && next >= "0" && next <= "9") {
      if (buf) out.push({ text: buf, color });
      buf = "";
      color = next === "0" || next === "7" ? null : Number(next);
      i++;
    } else {
      buf += c;
    }
  }
  if (buf) out.push({ text: buf, color });
  // Strip terminal escape sequences some resources print.
  return out.map((s) => ({ ...s, text: s.text.replace(/\x1b\[[0-9;]*m/g, "") }));
}

/** The resource a console line comes from, if any (`script:name` channels). */
export function lineResource(channel: string): string | null {
  return channel.startsWith("script:") ? channel.slice(7) : null;
}
