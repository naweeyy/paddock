// The sidebar's rows: the PC's servers, each with its folder on this Mac if it
// has one, then folders whose server the PC does not list.
import type { ProjectInfo, ServerInfo } from "./api";

export interface Entry {
  /** "server:<id>" or "project:<path>". */
  key: string;
  name: string;
  server: ServerInfo | null;
  project: ProjectInfo | null;
}

export function entries(servers: ServerInfo[], projects: ProjectInfo[]): Entry[] {
  const used = new Set<string>();
  const out: Entry[] = servers.map((s) => {
    const project = projects.find((p) => p.server === s.id && !used.has(p.path)) ?? null;
    if (project) used.add(project.path);
    return { key: `server:${s.id}`, name: s.name, server: s, project };
  });
  for (const p of projects) {
    if (used.has(p.path)) continue;
    const server = servers.find((s) => s.id === p.server) ?? null;
    out.push({ key: `project:${p.path}`, name: server?.name ?? p.name, server, project: p });
  }
  return out;
}
