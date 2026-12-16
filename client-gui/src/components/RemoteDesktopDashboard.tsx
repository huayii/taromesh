import { useEffect, useMemo, useRef, useState } from "react";

import { api, closeWindow, openRdpWindow } from "../api";
import type { RdpRecent, RdpSessionView, RdpStatus } from "../types";
import { Card } from "./ui";
import { t } from "../i18n";
import { formatNineDigitId } from "../ids";
import { openExternalUrl } from "../platform.ts";
import { downloadClientUrl } from "../update.ts";

/** 生成默认名称：`Rdp1`、`Rdp2`… 取第一个未占用的序号。 */
function nextDefaultName(names: Iterable<string>, prefix: string): string {
  const used = new Set(names);
  let index = 1;
  while (used.has(`${prefix}${index}`)) index += 1;
  return `${prefix}${index}`;
}

function formatSpeed(value: number) {
  if (!Number.isFinite(value) || value <= 0) return "0 B/s";
  const units = ["B/s", "KB/s", "MB/s", "GB/s"];
  let size = value;
  let unit = 0;
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024;
    unit += 1;
  }
  return `${size.toFixed(unit === 0 ? 0 : 1)} ${units[unit]}`;
}

export default function RemoteDesktopDashboard(props: {
  /** 官方网站地址（下载客户端链接跳转用）。 */
  websiteUrl: string;
  /** `[Rdp] enabled`：关闭后本机被控端停用（仍可作为主控端连接别人）。 */
  rdpEnabled: boolean;
  onMessage: (kind: "ok" | "error" | "info", text: string) => void;
}) {
  const [status, setStatus] = useState<RdpStatus | null>(null);
  const [recent, setRecent] = useState<RdpRecent[]>([]);
  const [serviceId, setServiceId] = useState("");
  const [password, setPassword] = useState("");
  /** 连接记录的显示名称（默认 RdpN，用户可改；不能为空）。 */
  const [name, setName] = useState("");
  /** 用户是否手动改过名称：没改过时随最近连接/ID 自动刷新默认名。 */
  const [nameTouched, setNameTouched] = useState(false);
  /** 最近连接过滤（名称 / 服务 ID / Peer ID 模糊匹配）。 */
  const [recentFilter, setRecentFilter] = useState("");
  const [renameTarget, setRenameTarget] = useState<RdpRecent | null>(null);
  const [renameText, setRenameText] = useState("");
  const [renameBusy, setRenameBusy] = useState(false);
  const [ownPassword, setOwnPassword] = useState("");
  const [ownPasswordDirty, setOwnPasswordDirty] = useState(false);
  const [connecting, setConnecting] = useState(false);
  const [busy, setBusy] = useState(false);
  const [speeds, setSpeeds] = useState<Record<string, { up: number; down: number }>>({});
  const samples = useRef<Record<string, { up: number; down: number; at: number }>>({});

  const reload = async () => {
    try {
      const next = await api.rdpStatus();
      setStatus(next);
      if (!ownPasswordDirty && next.password) setOwnPassword(next.password);
    } catch {
      /* daemon may still be starting */
    }
  };

  const reloadRecent = async () => {
    try {
      const next = await api.rdpRecent();
      setRecent(next.items ?? []);
    } catch {
      /* ignore */
    }
  };

  useEffect(() => {
    void reload();
    void reloadRecent();
    const timer = window.setInterval(() => {
      void reload();
      void reloadRecent();
    }, 2000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [ownPasswordDirty]);

  // 名称默认值：该 ID 已有最近连接就沿用它的名称，否则按 RdpN 自动编号；
  const defaultRdpName = useMemo(
    () =>
      nextDefaultName(
        recent.map((item) => item.name).filter(Boolean),
        "Rdp",
      ),
    [recent],
  );
  useEffect(() => {
    if (nameTouched) return;
    const match = serviceId ? recent.find((item) => item.service_id === serviceId) : null;
    setName(match?.name?.trim() ? match.name : defaultRdpName);
  }, [serviceId, recent, defaultRdpName, nameTouched]);

  // 最近连接过滤：名称 / 服务 ID / Peer ID 模糊匹配（不区分大小写）。
  const filteredRecent = useMemo(() => {
    const query = recentFilter.trim().toLowerCase();
    if (!query) return recent;
    return recent.filter(
      (item) =>
        item.name.toLowerCase().includes(query) ||
        item.service_id.toLowerCase().includes(query) ||
        (item.peer_id ?? "").toLowerCase().includes(query),
    );
  }, [recent, recentFilter]);

  // Derive per-session speeds from byte totals, so the data plane pays no
  useEffect(() => {
    if (!status) return;
    const now = Date.now();
    const next: Record<string, { up: number; down: number }> = {};
    for (const session of status.sessions) {
      const previous = samples.current[session.session_id];
      if (previous) {
        const seconds = Math.max(0.5, (now - previous.at) / 1000);
        next[session.session_id] = {
          up: Math.max(0, Math.round((session.up_bytes - previous.up) / seconds)),
          down: Math.max(0, Math.round((session.down_bytes - previous.down) / seconds)),
        };
      } else {
        next[session.session_id] = { up: 0, down: 0 };
      }
      samples.current[session.session_id] = {
        up: session.up_bytes,
        down: session.down_bytes,
        at: now,
      };
    }
    setSpeeds(next);
  }, [status]);

  const saveOwnPassword = async () => {
    setBusy(true);
    try {
      const result = await api.rdpUpdatePassword(ownPassword);
      setOwnPassword(result.password);
      setOwnPasswordDirty(false);
      props.onMessage("ok", t("Remote Desktop password updated"));
      await reload();
    } catch (cause) {
      props.onMessage("error", String(cause));
    } finally {
      setBusy(false);
    }
  };

  const findSession = (id: string) =>
    status?.sessions.find((session) => session.service_id === id);
  const openSession = async (session: RdpSessionView) => {
    await openRdpWindow("rdp", session.session_id, t("Remote Desktop {id}", { id: session.service_id }));
  };

  const connect = async (): Promise<RdpSessionView | null> => {
    const id = serviceId.trim();
    if (!id || !password.trim()) {
      props.onMessage("error", t("Please enter the 9-digit ID and password"));
      return null;
    }
    if (!name.trim()) {
      props.onMessage("error", t("Please enter a connection name"));
      return null;
    }
    const existing = findSession(id);
    if (existing) return existing;
    setConnecting(true);
    try {
      const session = await api.rdpConnect(id, password.trim(), name.trim());
      await reload();
      await reloadRecent();
      return {
        session_id: session.session_id,
        service_id: session.service_id,
        peer_id: session.peer_id ?? "",
        access_id: session.access_id,
        width: session.width,
        height: session.height,
        codec: session.codec,
        ws_url: session.ws_url,
        direction: "active",
        remote_ip: "",
        transport: "",
        up_bytes: 0,
        down_bytes: 0,
        connected_at: Math.floor(Date.now() / 1000),
        file_addr: session.file_addr,
        file_password: session.file_password,
      };
    } catch (cause) {
      props.onMessage("error", String(cause));
      return null;
    } finally {
      setConnecting(false);
    }
  };

  const connectAndOpen = async () => {
    const session = await connect();
    if (session) {
      setPassword("");
      await openSession(session);
    }
  };

  const transferFiles = async () => {
    const session = await connect();
    if (!session) return;
    await openRdpWindow("files", session.session_id, t("File Transfer {id}", { id: session.service_id }));
  };

  const closeSessionWindows = async (session: RdpSessionView) => {
    // 主动端会打开 rdp-* 和 files-* 两个窗口；断开后都要关掉，否则
    await Promise.allSettled([
      closeWindow(`rdp-${session.session_id}`),
      closeWindow(`files-${session.session_id}`),
    ]);
  };

  const disconnect = async (session: RdpSessionView) => {
    try {
      // 被动端由后端把会话 ID 识别为 `passive-*`，只关闭本机 `_rdp`
      await api.rdpDisconnect(session.session_id);
      await closeSessionWindows(session);
      props.onMessage("ok", t("Remote Desktop disconnected"));
      await reload();
    } catch (cause) {
      props.onMessage("error", String(cause));
    }
  };

  const blacklist = async (session: RdpSessionView) => {
    if (!session.peer_id) return;
    try {
      await api.addBlacklist(session.peer_id, t("Blacklisted from a passive Remote Desktop connection"));
      await api.rdpDisconnect(session.session_id);
      await closeSessionWindows(session);
      props.onMessage("ok", t("Permanently denied {peerId}", { peerId: session.peer_id }));
      await reload();
    } catch (cause) {
      props.onMessage("error", String(cause));
    }
  };

  const openRename = (item: RdpRecent) => {
    setRenameTarget(item);
    setRenameText(item.name || item.service_id);
  };

  const saveRename = async () => {
    if (!renameTarget) return;
    const value = renameText.trim();
    if (!value) {
      props.onMessage("error", t("Name cannot be empty"));
      return;
    }
    setRenameBusy(true);
    try {
      await api.renameRdpRecent(renameTarget.service_id, value);
      props.onMessage("ok", t("Name updated"));
      setRenameTarget(null);
      await reloadRecent();
    } catch (cause) {
      props.onMessage("error", String(cause));
    } finally {
      setRenameBusy(false);
    }
  };

  const ownId = status?.service_id ? status.service_id.padStart(9, "0").slice(-9) : "";

  const sessions = useMemo(() => status?.sessions ?? [], [status]);

  const downloadUrl = downloadClientUrl(props.websiteUrl);

  return (
    <div className="space-y-4">
      <div className="flex items-center justify-end">
        <a
          href={downloadUrl}
          onClick={(event) => {
            event.preventDefault();
            void openExternalUrl(downloadUrl).catch(() => {});
          }}
          className="inline-flex items-center gap-1 rounded-full border border-line bg-white px-3 py-1 text-xs font-medium text-brand-600 shadow-sm transition hover:bg-brand-50"
        >
          {t("Download client")}
        </a>
      </div>
      {props.rdpEnabled ? null : (
        <div className="rounded-xl border border-bad/30 bg-bad-soft px-4 py-3 text-sm text-bad">
          {t("Local Remote Desktop (the `_rdp` host) is disabled in Settings → Core Modules / Remote Desktop; enable it and restart the backend service before others can connect to this machine with the 9-digit ID. Outgoing connections are unaffected.")}
        </div>
      )}
      <Card
        title={t("My Remote Desktop")}
        hint={t("Give the 9-digit ID and access password to the other party so they can connect to this machine. The password is verified only between this machine and the client.")}
        actions={
          <button className="btn-ghost" onClick={() => void reload()}>
            {t("Refresh")}
          </button>
        }
      >
        {status?.enabled ? (
          <div className="grid gap-6 lg:grid-cols-2">
            <div className="min-w-0">
              <p className="text-xs font-medium uppercase tracking-widest text-ink-400">{t("Remote Desktop ID")}</p>
              <div className="mt-2 flex flex-wrap items-center gap-3">
                <span className="select-all whitespace-nowrap font-mono text-2xl font-semibold tracking-normal text-brand-600 sm:text-3xl lg:text-4xl">
                  {ownId ? formatNineDigitId(ownId) : "—"}
                </span>
                <button
                  className="btn-ghost"
                  onClick={() => {
                    void navigator.clipboard?.writeText(ownId);
                    props.onMessage("ok", t("Remote Desktop ID copied"));
                  }}
                >
                  {t("Copy ID")}
                </button>
              </div>
              <p className="mt-2 text-xs text-ink-400">{t("9 digits · unique and fixed for this machine")}</p>
            </div>
            <div className="min-w-0">
              <p className="text-xs font-medium uppercase tracking-widest text-ink-400">{t("Access password")}</p>
              <div className="mt-2 flex flex-wrap items-center gap-2">
                <input
                  className="input font-mono text-xl tracking-[0.18em] sm:text-2xl lg:max-w-[16rem]"
                  value={ownPassword}
                  onChange={(event) => {
                    setOwnPassword(event.target.value);
                    setOwnPasswordDirty(true);
                  }}
                  placeholder={t("Access password")}
                />
                <button className="btn-primary" disabled={busy} onClick={() => void saveOwnPassword()}>
                  {t("Save")}
                </button>
                <button
                  className="btn-ghost"
                  onClick={() => {
                    void navigator.clipboard?.writeText(ownPassword);
                    props.onMessage("ok", t("Remote Desktop password copied"));
                  }}
                >
                  {t("Copy password")}
                </button>
              </div>
              <p className="mt-2 text-xs text-ink-400">
                {ownPasswordDirty ? t("Unsaved changes") : t("Takes effect immediately; the other party uses the new password on their next connection.")}
              </p>
            </div>
            <div className="flex flex-wrap items-center gap-3 text-xs text-ink-400 lg:col-span-2">
              <span className={`tag ${status.published ? "text-ok" : "text-warn"}`}>
                {status.published ? t("Registered") : t("Awaiting registration")}
              </span>
              <span>{t("Local port {port}", { port: status.local_port || "—" })}</span>
              <span>{t("Shared folder {dir}", { dir: status.shared_dir || "rdp-shared" })}</span>
            </div>
          </div>
        ) : (
          <p className="text-sm text-warn">
            {t("The local `_rdp` service is not enabled. Set enabled=1 under [Rdp] in config.ini and restart the backend service.")}
          </p>
        )}
      </Card>

      <Card
        title={t("Connect to Remote Desktop")}
        hint={t("Enter the 9-digit ID and password from the other party's \"My Remote Desktop\"; once connected it opens in a new window.")}
        actions={
          <>
            <button className="btn-primary" disabled={connecting} onClick={() => void connectAndOpen()}>
              {connecting ? t("Connecting…") : t("Connect")}
            </button>
            <button className="btn-ghost" disabled={connecting} onClick={() => void transferFiles()}>
              {t("Transfer files")}
            </button>
          </>
        }
      >
        <div className="grid gap-3 md:grid-cols-3">
          <input
            className="input"
            placeholder={t("Name (required)")}
            maxLength={64}
            value={name}
            onChange={(event) => {
              setName(event.target.value);
              setNameTouched(true);
            }}
          />
          <input
            className="input font-mono"
            placeholder={t("9-digit Remote Desktop ID")}
            value={serviceId}
            onChange={(event) => setServiceId(event.target.value.replace(/\D/g, "").slice(0, 9))}
          />
          <input
            className="input"
            type="password"
            placeholder={t("Access password")}
            value={password}
            onChange={(event) => setPassword(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") void connectAndOpen();
            }}
          />
        </div>
      </Card>

      <Card title={t("Active Connections")} hint={t("Active/passive connections, link type, external address and real-time up/down speed")}>
        {sessions.length === 0 ? (
          <p className="py-4 text-sm text-ink-400">{t("No Remote Desktop connections.")}</p>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full text-left text-sm">
              <thead className="text-xs text-ink-400">
                <tr>
                  <th className="py-1">{t("Direction")}</th>
                  <th className="py-1">{t("Service ID")}</th>
                  <th className="py-1">Peer ID</th>
                  <th className="py-1">{t("External IP")}</th>
                  <th className="py-1">{t("Link")}</th>
                  <th className="py-1">{t("Uplink")}</th>
                  <th className="py-1">{t("Downlink")}</th>
                  <th className="py-1 text-right">{t("Actions")}</th>
                </tr>
              </thead>
              <tbody>
                {sessions.map((session) => (
                  <tr key={session.session_id} className="border-t border-line">
                    <td className="py-1.5">
                      <span className="tag text-ink-700">
                        {session.direction === "passive" ? t("Passive") : t("Active")}
                      </span>
                    </td>
                    <td className="py-1.5 font-mono text-brand-600">{formatNineDigitId(session.service_id)}</td>
                    <td className="py-1.5 font-mono text-ink-500">{session.peer_id || "—"}</td>
                    <td className="py-1.5 font-mono text-ink-500">{session.remote_ip || "—"}</td>
                    <td className="py-1.5">
                      <span
                        className={
                          session.transport === "turn" ? "text-warn" : "text-ok"
                        }
                      >
                        {session.transport === "turn"
                          ? "TURN"
                          : session.transport === "p2p"
                            ? "P2P"
                            : "—"}
                      </span>
                    </td>
                    <td className="py-1.5 text-ink-500">
                      {formatSpeed(speeds[session.session_id]?.up ?? 0)}
                    </td>
                    <td className="py-1.5 text-ink-500">
                      {formatSpeed(speeds[session.session_id]?.down ?? 0)}
                    </td>
                    <td className="py-1.5 text-right">
                      {session.direction === "active" ? (
                        <button className="btn-ghost mr-1" onClick={() => void openSession(session)}>
                          {t("Open")}
                        </button>
                      ) : null}
                      {session.direction === "passive" && session.peer_id ? (
                        <button className="btn-danger mr-1" onClick={() => void blacklist(session)}>
                          {t("Add to blacklist")}
                        </button>
                      ) : null}
                      <button className="btn-danger" onClick={() => void disconnect(session)}>
                        {t("Disconnect")}
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </Card>

      <Card
        title={t("Recent Connections")}
        hint={t("Click a row to fill the name, Service ID and password into the fields above; supports renaming and filtering by name / Service ID / Peer ID")}
      >
        <input
          className="input mb-3 max-w-md"
          value={recentFilter}
          placeholder={t("Filter: name / Service ID / Peer ID")}
          onChange={(event) => setRecentFilter(event.target.value)}
        />
        {renameTarget ? (
          <div className="mb-3 rounded-xl border border-indigo-500/30 bg-indigo-950/20 p-3">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-sm text-ink-800">
                {t("Rename")} <span className="font-mono">{formatNineDigitId(renameTarget.service_id)}</span>
              </span>
              <span className="tag bg-muted text-ink-500">
                {renameTarget.name || t("Unnamed")}
              </span>
            </div>
            <div className="mt-2 flex flex-wrap gap-2">
              <input
                className="input max-w-sm"
                value={renameText}
                maxLength={64}
                placeholder={t("Name (required)")}
                onChange={(event) => setRenameText(event.target.value)}
                onKeyDown={(event) => {
                  if (event.key === "Enter") void saveRename();
                  if (event.key === "Escape") setRenameTarget(null);
                }}
              />
              <button
                className="btn-primary"
                disabled={renameBusy || renameText.trim().length === 0}
                onClick={() => void saveRename()}
              >
                {renameBusy ? t("Saving…") : t("Save")}
              </button>
              <button
                className="btn-ghost"
                disabled={renameBusy}
                onClick={() => setRenameTarget(null)}
              >
                {t("Cancel")}
              </button>
            </div>
          </div>
        ) : null}
        {recent.length === 0 ? (
          <p className="py-4 text-sm text-ink-400">{t("No recent connections.")}</p>
        ) : filteredRecent.length === 0 ? (
          <p className="py-4 text-sm text-ink-400">{t("No records match \"{query}\".", { query: recentFilter.trim() })}</p>
        ) : (
          <div className="space-y-1">
            {filteredRecent.map((item) => (
              <div
                key={item.service_id}
                className="flex cursor-pointer flex-wrap items-center gap-3 rounded-xl border border-line px-3 py-2 text-sm hover:bg-muted"
                onClick={() => {
                  setServiceId(item.service_id);
                  setPassword(item.password);
                  setName(item.name || "");
                  setNameTouched(true);
                  props.onMessage("info", t("Recent connection filled in; click \"Connect\"."));
                }}
              >
                <span className="font-semibold text-ink-800">{item.name || t("Unnamed")}</span>
                <span className="font-mono text-sm text-brand-600">{formatNineDigitId(item.service_id)}</span>
                <span className="font-mono text-xs text-ink-400">{item.peer_id || "—"}</span>
                <span className="ml-auto text-xs text-ink-400">
                  {item.last_seen ? new Date(item.last_seen * 1000).toLocaleString() : "—"}
                </span>
                <button
                  className="btn-ghost"
                  onClick={(event) => {
                    event.stopPropagation();
                    openRename(item);
                  }}
                >
                  {t("Rename")}
                </button>
                <button
                  className="btn-ghost"
                  onClick={(event) => {
                    event.stopPropagation();
                    void api.rdpForgetRecent(item.service_id).then(() => reloadRecent());
                  }}
                >
                  {t("Delete")}
                </button>
              </div>
            ))}
          </div>
        )}
      </Card>
    </div>
  );
}
