import { useEffect, useMemo, useRef, useState } from "react";
import { open as openDialog } from "@tauri-apps/plugin-dialog";

import { api, closeWindow, rdpLocalFile, rdpLocalRoot } from "../api";
import { awaitTransfer, startTransfer } from "../rdp/transfers";
import type { RdpFileEntry, RdpFileResponse, RdpSessionView } from "../types";
import TransferDock from "./TransferDock";
import { Icon } from "./icons";
import { t } from "../i18n";
import { formatNineDigitId } from "../ids";

const CHUNK_TIMEOUT_MS = 30_000;

function joinPath(base: string, name: string) {
  const clean = base.replace(/\\/g, "/").replace(/^\/+|\/+$/g, "");
  return clean ? `${clean}/${name}` : name;
}
function parentPath(path: string) {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  parts.pop();
  return parts.join("/");
}
function absolutePath(root: string, relative: string) {
  return joinPath(root, relative);
}
function formatBytes(value: number) {
  if (!Number.isFinite(value) || value <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let size = value;
  let unit = 0;
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024;
    unit += 1;
  }
  return `${size.toFixed(unit === 0 ? 0 : 1)} ${units[unit]}`;
}

export default function FileTransferWindow(props: {
  sessionId: string;
  onMessage?: (kind: "ok" | "error" | "info", text: string) => void;
}) {
  const [session, setSession] = useState<RdpSessionView | null>(null);
  const [error, setError] = useState("");
  const [connected, setConnected] = useState(false);
  const [localPath, setLocalPath] = useState("");
  const [remotePath, setRemotePath] = useState("");
  const [localEntries, setLocalEntries] = useState<RdpFileEntry[]>([]);
  const [remoteEntries, setRemoteEntries] = useState<RdpFileEntry[]>([]);
  const [localRoot, setLocalRoot] = useState("");
  const [busy, setBusy] = useState(false);
  const wsRef = useRef<WebSocket | null>(null);
  const openedRef = useRef(false);
  const resolver = useRef<((response: RdpFileResponse) => void) | null>(null);
  const notify = props.onMessage ?? (() => undefined);

  useEffect(() => {
    void (async () => {
      try {
        const [status, root] = await Promise.all([api.rdpStatus(), rdpLocalRoot()]);
        setLocalRoot(root);
        const found = status.sessions.find((item) => item.session_id === props.sessionId);
        if (!found) {
          setError(t("The Remote Desktop session does not exist or has ended"));
          return;
        }
        setSession(found);
        const ws = new WebSocket(`${found.ws_url}&file=1`);
        wsRef.current = ws;
        ws.onopen = () => {
          openedRef.current = true;
          setConnected(true);
        };
        ws.onmessage = (event) => {
          if (typeof event.data !== "string") return;
          try {
            const message = JSON.parse(event.data) as {
              type: string;
              response?: RdpFileResponse;
            };
            if (message.type === "file" && message.response) {
              const resolve = resolver.current;
              resolver.current = null;
              resolve?.(message.response);
            }
          } catch {
            /* ignore malformed */
          }
        };
        ws.onclose = () => {
          const wasConnected = openedRef.current;
          openedRef.current = false;
          setConnected(false);
          setError((current) => current || t("The file channel was disconnected"));
          if (wasConnected) {
            window.setTimeout(() => {
              void closeWindow(`files-${props.sessionId}`);
            }, 900);
          }
        };
        ws.onerror = () => setError(t("File channel connection failed"));
      } catch (cause) {
        setError(String(cause));
      }
    })();
    return () => {
      openedRef.current = false;
      wsRef.current?.close();
      wsRef.current = null;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.sessionId]);

  const requestRemote = (request: unknown): Promise<RdpFileResponse> =>
    new Promise((resolve, reject) => {
      const ws = wsRef.current;
      if (ws?.readyState !== WebSocket.OPEN) {
        reject(new Error(t("The file channel is not connected")));
        return;
      }
      resolver.current = resolve;
      ws.send(JSON.stringify({ type: "file", request }));
      window.setTimeout(() => {
        if (resolver.current === resolve) {
          resolver.current = null;
          reject(new Error(t("File request timed out")));
        }
      }, CHUNK_TIMEOUT_MS);
    });

  const loadLocal = async (path: string) => {
    setBusy(true);
    try {
      const response = await rdpLocalFile({ type: "list", path });
      if (response.type === "listing") {
        setLocalEntries(response.entries);
        setLocalPath(response.path);
      } else if (response.type === "error") {
        notify("error", response.message);
      }
    } catch (cause) {
      notify("error", String(cause));
    } finally {
      setBusy(false);
    }
  };

  const loadRemote = async (path: string) => {
    setBusy(true);
    try {
      const response = await requestRemote({ type: "list", path });
      if (response.type === "listing") {
        setRemoteEntries(response.entries);
        setRemotePath(response.path);
      } else if (response.type === "error") {
        notify("error", response.message);
      }
    } catch (cause) {
      notify("error", String(cause));
    } finally {
      setBusy(false);
    }
  };

  useEffect(() => {
    if (connected) {
      void loadLocal("");
      void loadRemote("");
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [connected]);

  const requireSession = () => {
    if (!session?.file_addr || !session.file_password) {
      notify("error", t("The backend service is too old; restart it and try again"));
      return null;
    }
    return session;
  };

  const uploadPaths = async (paths: string[], label?: string) => {
    const current = requireSession();
    if (!current || !paths.length) return;
    try {
      const id = await startTransfer({
        direction: "upload",
        addr: current.file_addr,
        password: current.file_password,
        label: label ?? (paths.length === 1 ? paths[0].split(/[\\/]/).pop() || paths[0] : t("{count} items", { count: paths.length })),
        items: paths,
        dest: remotePath,
        conflict: "rename",
      });
      const final = await awaitTransfer(id);
      if (final.state === "error") notify("error", final.error || t("Upload failed"));
      else if (final.state === "cancelled") notify("info", t("Upload cancelled"));
      else await loadRemote(remotePath);
    } catch (cause) {
      notify("error", t("Upload failed: {error}", { error: String(cause) }));
    }
  };

  const downloadEntry = async (entry: RdpFileEntry) => {
    const current = requireSession();
    if (!current) return;
    try {
      const id = await startTransfer({
        direction: "download",
        addr: current.file_addr,
        password: current.file_password,
        label: entry.name,
        items: [entry.path],
        dest: absolutePath(localRoot, localPath),
        conflict: "rename",
      });
      const final = await awaitTransfer(id);
      if (final.state === "error") notify("error", final.error || t("Download failed"));
      else if (final.state === "cancelled") notify("info", t("Download cancelled"));
      else await loadLocal(localPath);
    } catch (cause) {
      notify("error", t("Download failed: {error}", { error: String(cause) }));
    }
  };

  const pickFiles = async (directory: boolean) => {
    try {
      const picked = await openDialog({
        multiple: !directory,
        directory,
        title: directory ? t("Choose a folder to upload") : t("Choose files to upload"),
      });
      if (!picked) return;
      const paths = Array.isArray(picked) ? picked : [picked];
      await uploadPaths(paths);
    } catch (cause) {
      notify("error", String(cause));
    }
  };

  const localSorted = useMemo(
    () =>
      [...localEntries].sort((left, right) =>
        left.is_dir === right.is_dir
          ? left.name.localeCompare(right.name)
          : left.is_dir
            ? -1
            : 1,
      ),
    [localEntries],
  );
  const remoteSorted = useMemo(
    () =>
      [...remoteEntries].sort((left, right) =>
        left.is_dir === right.is_dir
          ? left.name.localeCompare(right.name)
          : left.is_dir
            ? -1
            : 1,
      ),
    [remoteEntries],
  );

  const pane = (
    side: "local" | "remote",
    root: string,
    path: string,
    entries: RdpFileEntry[],
    load: (path: string) => Promise<void>,
    other: "local" | "remote",
  ) => (
    <div
      className="flex min-h-0 flex-1 flex-col overflow-hidden rounded-2xl border border-line bg-white shadow-card"
      onDragOver={(event) => event.preventDefault()}
      onDrop={(event) => {
        event.preventDefault();
        const localDrag = event.dataTransfer.getData("text/taromesh-local");
        const remoteDrag = event.dataTransfer.getData("text/taromesh-remote");
        if (side === "remote" && localDrag) void uploadPaths([absolutePath(localRoot, localDrag)]);
        if (side === "local" && remoteDrag) {
          const entry = remoteEntries.find((item) => item.path === remoteDrag);
          if (entry) void downloadEntry(entry);
        }
      }}
    >
      <div className="flex flex-wrap items-center gap-2 border-b border-line bg-muted/60 px-3 py-2 text-xs text-ink-500">
        <span className="flex items-center gap-1.5 font-semibold text-ink-800">
          <Icon name={side === "local" ? "monitor" : "server"} size={14} />
          {side === "local" ? t("Local") : t("Remote")}
        </span>
        <button className="btn-ghost btn-sm" disabled={busy} onClick={() => void load(parentPath(path))}>
          {t("Up")}
        </button>
        <button className="btn-ghost btn-sm" disabled={busy} onClick={() => void load(path)}>
          <Icon name="refresh" size={12} />
          {t("Refresh")}
        </button>
        <span className="min-w-0 max-w-[38%] truncate font-mono text-ink-400" title={`${root}/${path}`}>
          /{path}
        </span>
        {side === "local" ? (
          <div className="ml-auto flex items-center gap-1">
            <button className="btn-soft btn-sm" onClick={() => void pickFiles(false)}>
              <Icon name="upload" size={12} />
              {t("Upload files")}
            </button>
            <button className="btn-ghost btn-sm" onClick={() => void pickFiles(true)}>
              <Icon name="folder" size={12} />
              {t("Folder")}
            </button>
          </div>
        ) : (
          <span className="ml-auto text-[11px] text-ink-300">{t("Drag to the left to copy to local")}</span>
        )}
      </div>
      <div className="min-h-0 flex-1 overflow-auto p-2 text-sm">
        <div className="mb-1 flex items-center justify-between px-1 text-[11px] text-ink-400">
          <span>{t("{count} entries", { count: entries.length })}</span>
          <span className="truncate">{side === "local" ? localRoot : t("Remote shared folder")}</span>
        </div>
        {entries.length === 0 ? (
          <div className="py-10 text-center text-xs text-ink-400">
            {busy ? t("Reading…") : t("Empty folder")}
          </div>
        ) : (
          <div className="space-y-0.5">
            {entries.map((entry) => (
              <div
                key={`${side}-${entry.path}`}
                draggable
                onDragStart={(event) => {
                  event.dataTransfer.setData(
                    side === "local" ? "text/taromesh-local" : "text/taromesh-remote",
                    entry.path,
                  );
                  event.dataTransfer.effectAllowed = "copy";
                }}
                onDoubleClick={() => {
                  if (entry.is_dir) void load(entry.path);
                  else if (side === "local") {
                    void uploadPaths([absolutePath(localRoot, entry.path)], entry.name);
                  } else void downloadEntry(entry);
                }}
                className="group flex cursor-pointer items-center gap-2 rounded-lg px-2 py-1.5 transition hover:bg-brand-50"
              >
                <span className={entry.is_dir ? "text-brand-500" : "text-ink-400"}>
                  <Icon name={entry.is_dir ? "folder" : "file"} size={16} />
                </span>
                <span className="min-w-0 flex-1 truncate text-ink-700" title={entry.name}>
                  {entry.name}
                </span>
                <span className="shrink-0 font-mono text-[11px] text-ink-400">
                  {entry.is_dir ? "—" : formatBytes(entry.size)}
                </span>
                <button
                  className="btn-ghost btn-sm shrink-0 opacity-0 transition group-hover:opacity-100"
                  onClick={() => {
                    if (side === "local") void uploadPaths([absolutePath(localRoot, entry.path)], entry.name);
                    else void downloadEntry(entry);
                  }}
                >
                  {other === "remote" ? t("Upload") : t("Download")}
                </button>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );

  return (
    <div className="flex h-screen flex-col gap-3 bg-page p-3 text-ink-900">
      <div className="flex flex-wrap items-center gap-2 rounded-2xl border border-line bg-white px-3 py-2 shadow-card">
        <span className="flex h-8 w-8 items-center justify-center rounded-xl bg-brand-600 text-white">
          <Icon name="folder" size={17} />
        </span>
        <span className="text-sm font-semibold">{t("File Transfer")}</span>
        <span className="font-mono text-xs text-brand-700">
          {session ? formatNineDigitId(session.service_id) : props.sessionId.slice(0, 8)}
        </span>
        <span className={`tag ${connected ? "bg-ok-soft text-ok" : "bg-warn-soft text-warn"}`}>
          <span className={`h-1.5 w-1.5 rounded-full ${connected ? "bg-ok" : "bg-warn"}`} />
          {connected ? t("Channel connected") : t("Connecting…")}
        </span>
        <span className="hidden text-xs text-ink-400 md:inline">
          {t("Drag files between the two sides to copy; for large files, check the speed and cancel below.")}
        </span>
        <button
          className="btn btn-danger btn-sm ml-auto"
          onClick={() => void closeWindow(`files-${props.sessionId}`)}
        >
          <Icon name="close" size={13} />
          {t("Close")}
        </button>
      </div>
      {error ? (
        <p className="flex items-center gap-2 rounded-xl border border-bad/20 bg-bad-soft px-3 py-1.5 text-xs text-bad">
          <Icon name="alert" size={14} />
          {error}
        </p>
      ) : null}
      <div className="flex min-h-0 flex-1 flex-col gap-3 md:flex-row">
        {pane("local", localRoot, localPath, localSorted, loadLocal, "remote")}
        <div className="flex items-center justify-center md:hidden">
          <Icon name="arrowRight" size={18} className="rotate-90 text-ink-300" />
        </div>
        {pane("remote", "", remotePath, remoteSorted, loadRemote, "local")}
      </div>
      <div className="flex justify-end">
        <TransferDock className="w-full md:w-[420px]" />
      </div>
    </div>
  );
}
