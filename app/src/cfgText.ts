/** A part of server.cfg that should not show on screen: a key, a password… */
export interface SecretRange {
  from: number;
  to: number;
}

const SECRET_KEY = /(key|token|secret|pass|connection_?string|webhook|license)/i;
const SECRET_COMMANDS = new Set(["sv_licensekey", "rcon_password", "steam_webapikey", "sv_tebexsecret"]);
const WEBHOOK = /https?:\/\/(?:\w+\.)?discord(?:app)?\.com\/api\/webhooks\/\S+/gi;

/** The secret values of server.cfg, as offsets in `text`. */
export function secretRanges(text: string): SecretRange[] {
  const out: SecretRange[] = [];
  let start = 0;
  for (const line of text.split("\n")) {
    const m = /^(\s*)(\S+)(\s+)(\S+)?(\s*)(.*)$/.exec(line.replace(/\r$/, ""));
    if (m && !m[2].startsWith("#") && !m[2].startsWith("//")) {
      const cmd = m[2].toLowerCase();
      const valueAt = (skip: number, value: string) => {
        const v = value.trimEnd();
        if (v) out.push({ from: start + skip, to: start + skip + v.length });
      };
      if (SECRET_COMMANDS.has(cmd) && m[4] !== undefined) {
        valueAt(m[1].length + m[2].length + m[3].length, line.slice(m[1].length + m[2].length + m[3].length).replace(/\r$/, ""));
      } else if ((cmd === "set" || cmd === "sets" || cmd === "setr") && m[4] && SECRET_KEY.test(m[4]) && m[6]) {
        valueAt(m[1].length + m[2].length + m[3].length + m[4].length + m[5].length, m[6].replace(/\r$/, ""));
      }
    }
    for (const w of line.matchAll(WEBHOOK)) {
      const from = start + w.index;
      if (!out.some((r) => r.from <= from && r.to >= from)) out.push({ from, to: from + w[0].length });
    }
    start += line.length + 1;
  }
  return out.sort((a, b) => a.from - b.from);
}

export interface CfgWarning {
  line: number | null;
  text: string;
}

const BLOCK_BEGIN = "# paddock: added automatically, do not edit";

/** What looks wrong in server.cfg. `resources` is null when the server's list is unknown. */
export function cfgWarnings(text: string, resources: Set<string> | null): CfgWarning[] {
  const out: CfgWarning[] = [];
  const lines = text.split("\n").map((l) => l.replace(/\r$/, ""));
  const started = new Map<string, number[]>();
  let tcp: string | null = null;
  let udp: string | null = null;
  let license = false;
  lines.forEach((raw, i) => {
    const line = raw.trim();
    if (!line || line.startsWith("#") || line.startsWith("//")) return;
    const n = i + 1;
    if ((line.match(/"/g)?.length ?? 0) % 2 === 1) out.push({ line: n, text: "Guillemets non fermés" });
    const [cmd, arg] = line.split(/\s+/);
    const c = cmd.toLowerCase();
    if ((c === "ensure" || c === "start") && arg) {
      const name = arg.replace(/"/g, "");
      started.set(name.toLowerCase(), [...(started.get(name.toLowerCase()) ?? []), n]);
      if (resources && !name.startsWith("[") && !resources.has(name.toLowerCase())) {
        out.push({ line: n, text: `Ressource introuvable sur le serveur : ${name}` });
      }
    }
    if (c === "endpoint_add_tcp") tcp = arg?.replace(/"/g, "") ?? "";
    if (c === "endpoint_add_udp") udp = arg?.replace(/"/g, "") ?? "";
    if (c === "sv_licensekey") license = true;
  });
  for (const [name, at] of started) {
    if (at.length > 1) out.push({ line: at[1], text: `${name} est lancée plusieurs fois (lignes ${at.join(", ")})` });
  }
  if (tcp === null || udp === null) {
    out.push({ line: null, text: "endpoint_add_tcp ou endpoint_add_udp n'est pas dans ce fichier" });
  } else if (tcp !== udp) {
    out.push({ line: null, text: `endpoint_add_tcp (${tcp}) et endpoint_add_udp (${udp}) n'utilisent pas la même adresse` });
  }
  if (!license) out.push({ line: null, text: "sv_licenseKey n'est pas dans ce fichier" });
  const begin = lines.findIndex((l) => l.trim() === BLOCK_BEGIN);
  if (begin === -1) {
    out.push({ line: null, text: "Le bloc Paddock manque : l'agent le remet à son prochain démarrage" });
  } else {
    const end = lines.findIndex((l, i) => i > begin && l.trim() === "# /paddock");
    const block = lines.slice(begin, end === -1 ? undefined : end).map((l) => l.trim());
    if (end === -1) out.push({ line: begin + 1, text: "Le bloc Paddock n'est pas fermé (# /paddock) : l'agent ne pourra plus le mettre à jour" });
    else if (!block.includes("ensure paddock-bridge") || !block.includes("add_ace resource.paddock-bridge command allow")) {
      out.push({ line: begin + 1, text: "Le bloc Paddock est modifié : l'agent le remet en état à son prochain démarrage" });
    }
  }
  return out.sort((a, b) => (a.line ?? 0) - (b.line ?? 0));
}
