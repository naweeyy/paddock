import { useState } from "react";
import { api, asUiError, frError, type ServerAction, type ServerInfo } from "./api";
import { Button, Icon, Spinner, ask, type Tone } from "./ui";

/** Start, stop or restart a server, asking first when players would be dropped. */
export function usePower(server: ServerInfo | null, setNotice: (n: { tone: Tone; text: string } | null) => void) {
  const [powering, setPowering] = useState<ServerAction | null>(null);
  const power = async (action: ServerAction) => {
    if (!server) return;
    if (
      action !== "start" &&
      !(await ask(
        action === "stop"
          ? `Arrêter ${server.name} ? Les joueurs seront déconnectés.`
          : `Redémarrer ${server.name} ? Les joueurs seront déconnectés.`,
        action === "stop" ? "Arrêter" : "Redémarrer",
      ))
    )
      return;
    setPowering(action);
    setNotice(null);
    try {
      await api.serverAction(server.id, action);
      setNotice({
        tone: "ok",
        text: action === "start" ? `${server.name} démarre` : action === "stop" ? `${server.name} arrêté` : `${server.name} redémarre`,
      });
    } catch (e) {
      setNotice({ tone: "bad", text: frError(asUiError(e)) });
    } finally {
      setPowering(null);
    }
  };
  return { powering, power };
}

/** Start or stop the server, with its state. */
export function ServerPower({
  server,
  connected,
  busy,
  onPower,
}: {
  server: ServerInfo | null;
  connected: boolean;
  busy: ServerAction | null;
  onPower: (a: ServerAction) => void;
}) {
  if (!server || !connected) return null;
  if (busy || server.run === "stopping") {
    return (
      <Button disabled className="min-w-24">
        <Spinner className="size-2.5" />
        {busy === "start" ? "Démarrage…" : busy === "restart" ? "Redémarrage…" : "Arrêt…"}
      </Button>
    );
  }
  const run = server.run;
  if (run === "stopped") {
    return (
      <Button
        onClick={() => onPower("start")}
        disabled={!server.can_start}
        title={
          server.can_start
            ? "Lancer FXServer.exe"
            : "FXServer.exe introuvable (fxserver dans agent.toml)"
        }
      >
        <Icon name="play" size={13} />
        Démarrer
      </Button>
    );
  }
  const by = server.managed ? "Démarré par Paddock" : "Démarré à la main";
  const tx = server.txadmin_port ? `, txAdmin :${server.txadmin_port}` : "";
  return (
    <Button onClick={() => onPower("stop")} title={`${by}${tx}`}>
      <Icon name="power" size={13} />
      Arrêter
    </Button>
  );
}

