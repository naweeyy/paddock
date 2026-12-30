import { useState } from "react";
import { open } from "@tauri-apps/plugin-dialog";
import { api, asUiError, frError, type AgentInfo, type ProjectInfo, type ServerInfo } from "./api";
import { homePath } from "./format";
import { Button, Icon, Sheet, cx, inputClass } from "./ui";

interface Props {
  pc: AgentInfo | null;
  servers: ServerInfo[];
  /** Server to link the folder to, chosen beforehand. */
  preset?: string | null;
  onClose: () => void;
  onAdded: (p: ProjectInfo) => void;
}

/** A project is a server of the PC and its folder on this Mac. */
export function AddProjectDialog({ pc, servers, preset, onClose, onAdded }: Props) {
  const [folder, setFolder] = useState<string | null>(null);
  const [needsInit, setNeedsInit] = useState(false);
  const [server, setServer] = useState<string | null>(preset ?? (servers.length === 1 ? servers[0].id : null));
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const choose = async () => {
    const picked = await open({ directory: true, multiple: false, title: "Dossier du serveur" });
    if (typeof picked !== "string") return;
    setFolder(picked);
    setError(null);
    try {
      onAdded(await api.addProject(picked));
    } catch (e) {
      const u = asUiError(e);
      if (u.code === "not_a_project") {
        setNeedsInit(true);
        // Preselect the server whose name matches the folder, if any.
        const base = (picked.split("/").pop() ?? "").toLowerCase();
        const match = servers.find((s) => s.id === base || s.name.toLowerCase() === base);
        if (match && !preset) setServer(match.id);
      } else {
        setError(frError(u));
      }
    }
  };

  const create = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!folder || !server) return;
    setBusy(true);
    setError(null);
    try {
      onAdded(await api.initProject(folder, server));
    } catch (err) {
      setError(frError(asUiError(err)));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Sheet title={presetName(servers, preset) ? `Dossier de ${presetName(servers, preset)}` : "Lier un dossier"} onClose={onClose}>
      <form className="flex flex-col gap-4" onSubmit={create}>
        <div className="flex flex-col gap-1.5">
          <span className="text-xs text-ink-2">Dossier sur ce Mac</span>
          <div className="flex items-center gap-2">
            <div className={cx(inputClass, "flex items-center gap-2 font-mono", !folder && "text-ink-3")}>
              <span className="truncate">{folder ? homePath(folder) : "Aucun dossier choisi"}</span>
            </div>
            <Button type="button" onClick={choose}>
              Choisir…
            </Button>
          </div>
          {!needsInit && (
            <span className="text-xs text-ink-3">Un dossier qui a déjà un .paddock.toml est ajouté tout de suite.</span>
          )}
        </div>

        {needsInit && (
          <div className="flex flex-col gap-1.5">
            <span className="text-xs text-ink-2">Serveur sur le PC</span>
            {preset ? (
              <p className="text-base text-ink">{presetName(servers, preset) ?? preset}</p>
            ) : servers.length > 0 ? (
              <div className="flex flex-col gap-1">
                {servers.map((s) => (
                  <button
                    type="button"
                    key={s.id}
                    onClick={() => setServer(s.id)}
                    className={cx(
                      "flex h-9 items-center gap-2.5 rounded-control border px-3 text-left",
                      server === s.id ? "border-white/30 bg-selected" : "border-line-strong hover:bg-hover",
                    )}
                  >
                    <Icon name="desktop" size={16} className={server === s.id ? "text-ink" : "text-ink-3"} />
                    <span className="text-base text-ink">{s.name}</span>
                    <span className="ml-auto truncate font-mono text-xs text-ink-3" title={s.data_dir}>
                      {s.id}
                    </span>
                  </button>
                ))}
              </div>
            ) : (
              <p className="text-sm text-ink-3">
                {pc?.connected ? (
                  <>
                    Aucun serveur : « Ajouter un dossier de serveurs… » dans le menu de l'icône Paddock sur le PC.
                  </>
                ) : (
                  "PC hors ligne."
                )}
              </p>
            )}
            <span className="text-xs text-ink-3">
              Ce dossier devient la copie du serveur : server.cfg et cache/ restent sur le PC. S'il est vide, récupère
              ensuite les fichiers du PC.
            </span>
          </div>
        )}

        {!pc && needsInit && <p className="rounded-md bg-bad/10 px-3 py-2 text-sm text-bad">Appaire d'abord un PC.</p>}
        {error && <p className="rounded-md bg-bad/10 px-3 py-2 text-sm text-bad">{error}</p>}

        <div className="mt-1 flex justify-end gap-2">
          <Button type="button" onClick={onClose}>
            Annuler
          </Button>
          {needsInit && (
            <Button variant="primary" disabled={busy || !pc || !server}>
              {busy ? "Création…" : "Lier le dossier"}
            </Button>
          )}
        </div>
      </form>
    </Sheet>
  );
}

function presetName(servers: ServerInfo[], id: string | null | undefined): string | null {
  return id ? (servers.find((s) => s.id === id)?.name ?? null) : null;
}
