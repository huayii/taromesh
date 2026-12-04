import ReactDOM from "react-dom/client";
import { useEffect, useState } from "react";

import App from "./App";
import FileTransferWindow from "./components/FileTransferWindow";
import RemoteDesktopWindow from "./components/RemoteDesktopWindow";
import { windowRoute } from "./api";
import "./index.css";

const params = new URLSearchParams(window.location.search);
const queryRdp = params.get("rdp");
const queryFiles = params.get("files");

function WindowRouter() {
  // Tauri passes session ids through a Rust-side label map (not URL query),
  const [route, setRoute] = useState<{ kind: string; id: string } | null>(null);
  useEffect(() => {
    let alive = true;
    void windowRoute().then((next) => {
      if (!alive) return;
      if (next.kind === "main" && queryRdp) setRoute({ kind: "rdp", id: queryRdp });
      else if (next.kind === "main" && queryFiles) setRoute({ kind: "files", id: queryFiles });
      else setRoute(next);
    });
    return () => {
      alive = false;
    };
  }, []);
  if (!route) return null;
  if (route.kind === "rdp") return <RemoteDesktopWindow sessionId={route.id} />;
  if (route.kind === "files") return <FileTransferWindow sessionId={route.id} />;
  return <App />;
}

// RDP windows open real sockets/tunnels; StrictMode's development-only double
ReactDOM.createRoot(document.getElementById("root") as HTMLElement).render(
  <WindowRouter />,
);
