import { Component, StrictMode, type ReactNode } from "react";
import { createRoot } from "react-dom/client";
import App from "./App";
import "./index.css";

/** If the window fails to draw, say so instead of showing an empty window. */
class Crash extends Component<{ children: ReactNode }, { error: Error | null }> {
  state = { error: null as Error | null };
  static getDerivedStateFromError(error: Error) {
    return { error };
  }
  render() {
    if (!this.state.error) return this.props.children;
    return (
      <div className="flex h-full flex-col items-center justify-center gap-3 p-10 text-center" data-tauri-drag-region>
        <p className="text-lg text-ink">Paddock n'a pas pu afficher cette fenêtre.</p>
        <pre className="selectable max-w-xl text-xs whitespace-pre-wrap text-ink-3">{String(this.state.error.stack ?? this.state.error)}</pre>
        <button className="h-6.5 rounded-control bg-white/[0.08] px-3 text-sm" onClick={() => location.reload()}>
          Recharger
        </button>
      </div>
    );
  }
}

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <Crash>
      <App />
    </Crash>
  </StrictMode>,
);
