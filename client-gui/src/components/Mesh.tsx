import { useEffect, useMemo, useState } from "react";

import { api } from "../api";
import { confirmDialog, openExternalUrl } from "../platform";
import Home from "./Home";
import type { AccessService, MeshPeer, UserPeer } from "../types";
import { Card, OnlineDot, Pager, StateBadge, usePaged } from "./ui";
import { t } from "../i18n";
import { formatNineDigitId } from "../ids";
import { downloadClientUrl } from "../update.ts";

/** 当前仍在参与组网的访问服务状态（其余归入历史）。 */
const ACTIVE_STATES = new Set(["Connected", "Connecting"]);

/** 已参与组网表格的列（可隐藏）。 */
const MESH_COLUMNS = [
  { key: "role", label: "Role" },
  { key: "service", label: "Mesh ID" },
  { key: "peer", label: "Peer ID" },
  { key: "vip", label: "Virtual IP" },
  { key: "pubip", label: "External IP" },
  { key: "mode", label: "Link" },
  { key: "allowips", label: "Allowed IP ranges" },
  { key: "speed", label: "Rate" },
] as const;

type MeshColumn = (typeof MESH_COLUMNS)[number]["key"];

const VISIBLE_KEY = "taromesh.mesh.columns";

function loadVisible(): Record<MeshColumn, boolean> {
  const defaults = Object.fromEntries(
    MESH_COLUMNS.map((column) => [column.key, true]),
  ) as Record<MeshColumn, boolean>;
  try {
    const raw = localStorage.getItem(VISIBLE_KEY);
    if (!raw) return defaults;
    const parsed = JSON.parse(raw) as Partial<Record<MeshColumn, boolean>>;
    for (const column of MESH_COLUMNS) {
      if (typeof parsed[column.key] === "boolean") {
        defaults[column.key] = parsed[column.key] as boolean;
      }
    }
  } catch {
    // 本地配置坏了就用默认值，不影响功能。
  }
  return defaults;
}

/** 生成默认名称：`wireguard1`、`wireguard2`… 取第一个未占用的序号。 */
function nextDefaultName(names: Iterable<string>, prefix: string): string {
  const used = new Set(names);
  let index = 1;
  while (used.has(`${prefix}${index}`)) index += 1;
  return `${prefix}${index}`;
}

/** 速率文本：0 显示 "—"，其余按 KB/s / MB/s。 */
function formatRate(value: number): string {
  if (!value) return "—";
  if (value >= 1024 * 1024) return `${(value / 1024 / 1024).toFixed(1)} MB/s`;
  if (value >= 1024) return `${(value / 1024).toFixed(1)} KB/s`;
  return `${value} B/s`;
}

/**
 * 组网页：
 * 1. 加入组网（输入对方的 9 位组网 ID + 访问密码）；
 * 2. **已参与组网**：当前连着/正在连的节点（放在加入卡片下面，最常用）；
 * 3. **历史组网**：曾经参与过的节点，按最近参与时间倒序；
 * 4. **我名下的节点**：只有绑定了用户（有账号/Token）才显示。
 *
 * 所有列表分页（页大小来自 `[Gui] page_size`）。
 */
export default function Mesh(props: {
  /** 官方网站地址（下载客户端链接跳转用）。 */
  websiteUrl: string;
  token: string;
  account: string | null;
  serverMode: boolean;
  userToken: string;
  connected: boolean;
  onTokenBound: (token: string) => void;
  /** 跳转到「用户」页重新登录/绑定（启动失败提示用）。 */
  onGoAccount?: () => void;
  pageSize: number;
  /** 顶栏"速度反馈"开关：开启时才显示速率列并轮询实时速率。 */
  speedFeedback: boolean;
  /** OpenWrt 版本（能力位 router）：首页默认允许网段额外提供 LAN/WAN 快捷勾选。 */
  router?: boolean;
  /** `[Wireguard] enabled`：关闭后组网模块彻底停用，这里只提示去设置启用。 */
  wireguardEnabled: boolean;
  onMessage: (kind: "ok" | "error" | "info", text: string) => void;
}) {
  const [history, setHistory] = useState<AccessService[]>([]);
  const [meshPeers, setMeshPeers] = useState<MeshPeer[]>([]);
  const [nodes, setNodes] = useState<UserPeer[]>([]);
  const [serviceId, setServiceId] = useState("");
  const [password, setPassword] = useState("");
  /** 加入组网的显示名称（默认 wireguardN，用户可改；不能为空）。 */
  const [name, setName] = useState("");
  /** 用户是否手动改过名称：没改过时随历史列表自动刷新默认名。 */
  const [nameTouched, setNameTouched] = useState(false);
  const [joining, setJoining] = useState(false);
  /** 历史组网过滤（名称 / 组网 ID / Peer ID 模糊匹配）。 */
  const [historyFilter, setHistoryFilter] = useState("");
  /** 正在重命名的历史记录（null = 关闭编辑器）。 */
  const [renameEditor, setRenameEditor] = useState<AccessService | null>(null);
  const [renameText, setRenameText] = useState("");
  const [renameBusy, setRenameBusy] = useState(false);
  const [visible, setVisible] = useState<Record<MeshColumn, boolean>>(() => loadVisible());
  /** 正在编辑允许网段的对端（null = 关闭编辑器）。 */
  const [allowEditor, setAllowEditor] = useState<MeshPeer | null>(null);
  const [allowText, setAllowText] = useState("");
  const [allowBusy, setAllowBusy] = useState(false);

  const reload = async () => {
    try {
      const { services } = await api.accessServices();
      setHistory(services);
    } catch (error) {
      props.onMessage("error", String(error));
    }
    try {
      const { peers } = await api.meshPeers();
      setMeshPeers(peers);
    } catch (error) {
      props.onMessage("error", String(error));
    }
    if (props.token) {
      try {
        const result = await api.userNodes(props.token);
        setNodes(result.peers);
      } catch (error) {
        props.onMessage("error", String(error));
      }
    } else {
      setNodes([]);
    }
  };

  useEffect(() => {
    void reload();
    // 组网建链是异步的（Offer/ICE/认证要几秒）：列表必须自己轮询，
    const timer = window.setInterval(() => void reload(), 3000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.token, props.speedFeedback]);

  const active = useMemo(
    () => history.filter((item) => ACTIVE_STATES.has(item.state)),
    [history],
  );
  const past = useMemo(
    () =>
      history
        .filter((item) => !ACTIVE_STATES.has(item.state))
        .sort((left, right) => right.updated_at - left.updated_at),
    [history],
  );

  // 加入名称默认值：跟随已有组网记录自动编号；用户手动改过就不再覆盖。
  const defaultJoinName = useMemo(
    () =>
      nextDefaultName(
        history.map((item) => item.name).filter(Boolean),
        "wireguard",
      ),
    [history],
  );
  useEffect(() => {
    if (!nameTouched) setName(defaultJoinName);
  }, [defaultJoinName, nameTouched]);

  const filteredPast = useMemo(() => {
    const query = historyFilter.trim().toLowerCase();
    if (!query) return past;
    return past.filter(
      (item) =>
        item.name.toLowerCase().includes(query) ||
        item.passive_service_id.toLowerCase().includes(query) ||
        (item.peer_id ?? "").toLowerCase().includes(query),
    );
  }, [past, historyFilter]);

  const pastPager = usePaged(filteredPast, props.pageSize);
  const nodePager = usePaged(nodes, props.pageSize);
  const meshPager = usePaged(meshPeers, props.pageSize);

  const toggleColumn = (key: MeshColumn) => {
    setVisible((current) => {
      const next = { ...current, [key]: !current[key] };
      try {
        localStorage.setItem(VISIBLE_KEY, JSON.stringify(next));
      } catch {
        // 存不进去就只在本次会话生效。
      }
      return next;
    });
  };

  const openAllowEditor = (peer: MeshPeer) => {
    setAllowEditor(peer);
    setAllowText(peer.allowips.join(", "));
  };

  const saveAllowIps = async () => {
    if (!allowEditor) return;
    const list = allowText
      .split(/[\s,，;；]+/)
      .map((item) => item.trim())
      .filter(Boolean);
    setAllowBusy(true);
    try {
      await api.setMeshAllowIps(allowEditor.peer_id, list);
      props.onMessage(
        "ok",
        list.length === 0
          ? t("Allowed ranges cleared (virtual IP routes only)")
          : t("Allowed ranges saved and applied immediately"),
      );
      setAllowEditor(null);
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setAllowBusy(false);
    }
  };

  const disconnectPeer = async (peer: MeshPeer) => {
    // `access_id > 0` 表示本机主动加入的访问服务；即使对端自述角色是 passive，
    if (peer.role === "passive" && peer.access_id === 0) {
      const ok = await confirmDialog(
        t("Disconnect the current mesh connection to {peerId}? They can reconnect later and will not be blacklisted.", { peerId: peer.peer_id }),
      );
      if (!ok) return;
      try {
        await api.disconnectPeer(peer.peer_id);
        props.onMessage("ok", t("{peerId} disconnected; they can reconnect", { peerId: peer.peer_id }));
        await reload();
      } catch (error) {
        props.onMessage("error", String(error));
      }
      return;
    }
    await leave(peer.service_id, t("Mesh disconnected; you can rejoin from History"));
  };

  const blacklistPeer = async (peer: MeshPeer) => {
    const ok = await confirmDialog(t("Add {peerId} to the blacklist?", { peerId: peer.peer_id }));
    if (!ok) return;
    try {
      await api.addBlacklist(peer.peer_id, t("Manually blacklisted from the Mesh page"));
      props.onMessage("ok", t("{peerId} added to the blacklist", { peerId: peer.peer_id }));
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  /** 速率列内容：逐对端 WireGuard 计数（主动/被动两侧都有）。 */
  const rateText = (peer: MeshPeer): string => {
    return `↑ ${formatRate(peer.up_per_sec)} ↓ ${formatRate(peer.down_per_sec)}`;
  };

  const join = async (id: string, pw: string, displayName: string) => {
    if (!id.trim() || !pw.trim()) {
      props.onMessage("error", t("Please enter the mesh ID and access password"));
      return;
    }
    if (!displayName.trim()) {
      props.onMessage("error", t("Please enter a mesh name"));
      return;
    }
    setJoining(true);
    try {
      const result = await api.joinMesh(id.trim(), pw, displayName.trim());
      props.onMessage(
        "ok",
        result.already ? t("Already in this mesh") : t("Joined the mesh; establishing connection…"),
      );
      setServiceId("");
      setPassword("");
      setName("");
      setNameTouched(false);
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setJoining(false);
    }
  };

  const openRenameEditor = (item: AccessService) => {
    setRenameEditor(item);
    setRenameText(item.name || item.passive_service_id);
  };

  const saveRename = async () => {
    if (!renameEditor) return;
    const value = renameText.trim();
    if (!value) {
      props.onMessage("error", t("Name cannot be empty"));
      return;
    }
    setRenameBusy(true);
    try {
      await api.renameAccessService(renameEditor.id, value);
      props.onMessage("ok", t("Name updated"));
      setRenameEditor(null);
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setRenameBusy(false);
    }
  };

  const leave = async (id: string, message: string) => {
    try {
      await api.leaveMesh(id);
      props.onMessage("ok", message);
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  /** 按 9 位组网 ID 回填表单；本地保存过密码时一并填入。 */
  const prefill = (id: string, fromNode = false) => {
    setServiceId(id);
    const record = history.find((item) => item.passive_service_id === id);
    if (record?.name) {
      setName(record.name);
      setNameTouched(true);
    }
    if (record?.password) {
      setPassword(record.password);
      props.onMessage(
        "info",
        fromNode
          ? t("Mesh ID and saved password filled in; click \"Join with one click\" to confirm")
          : t("ID and password filled in; click \"Join with one click\" to confirm"),
      );
    } else {
      setPassword("");
      props.onMessage("info", t("Mesh ID filled in; enter the other party's access password"));
    }
  };

  /** 某个节点当前是否已在已参与组网里（用于把「加入」换成「断开」）。 */
  const activeServiceIds = new Set(active.map((item) => item.passive_service_id));

  const forget = async (id: string) => {
    try {
      await api.forgetMesh(id);
      props.onMessage("ok", t("Mesh record deleted"));
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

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
      {props.wireguardEnabled ? null : (
        <div className="rounded-xl border border-bad/30 bg-bad-soft px-4 py-3 text-sm text-bad">
          {t("Mesh (WireGuard) is disabled in Settings → Core Modules; enable it and restart the backend service before you can join/manage mesh here.")}
        </div>
      )}
      <Home
        serverMode={props.serverMode}
        userToken={props.userToken}
        connected={props.connected}
        onTokenBound={props.onTokenBound}
        onMessage={props.onMessage}
        onGoAccount={props.onGoAccount}
        router={props.router}
      />
      <Card
        title={t("Join Mesh")}
        hint={t("Enter the other party's 9-digit mesh ID and access password to join with one click (once joined, this machine can access the peer's subnet directly)")}
      >
        <div className="flex flex-wrap items-end gap-3">
          <label className="field w-48">
            <span>{t("Name (required)")}</span>
            <input
              className="input"
              value={name}
              maxLength={64}
              placeholder="wireguard1"
              onChange={(event) => {
                setName(event.target.value);
                setNameTouched(true);
              }}
            />
          </label>
          <label className="field w-48">
            <span>{t("Mesh ID")}</span>
            <input
              className="input font-mono tracking-widest"
              value={serviceId}
              maxLength={9}
              placeholder="123456789"
              onChange={(event) => setServiceId(event.target.value.replace(/\D/g, ""))}
            />
          </label>
          <label className="field w-56">
            <span>{t("Access password")}</span>
            <input
              className="input"
              type="password"
              value={password}
              placeholder={t("The access password shown on the other party's Mesh page")}
              onChange={(event) => setPassword(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") void join(serviceId, password, name);
              }}
            />
          </label>
          <button
            className="btn-primary"
            disabled={
              joining ||
              serviceId.length === 0 ||
              password.length === 0 ||
              name.trim().length === 0
            }
            onClick={() => void join(serviceId, password, name)}
          >
            {joining ? t("Joining…") : t("Join with one click")}
          </button>
          <span className="text-xs text-ink-400">{t("After joining, manage it under \"Joined Mesh\" below.")}</span>
        </div>
      </Card>

      <Card
        title={t("Joined Mesh")}
        hint={t("Shows nodes you joined and nodes that joined this machine; allowed ranges apply only locally and can be edited, disconnected or blocked")}
        actions={
          <details className="relative">
            <summary className="cursor-pointer list-none rounded-xl border border-line px-2 py-1 text-xs text-ink-700 hover:bg-muted">
              {t("Columns")}
            </summary>
            <div className="absolute right-0 z-20 mt-2 w-44 space-y-1 rounded-xl border border-line bg-white/95 p-2 shadow-xl">
              {MESH_COLUMNS.map((column) => (
                <label key={column.key} className="flex items-center gap-2 text-xs text-ink-700">
                  <input
                    type="checkbox"
                    checked={visible[column.key]}
                    disabled={column.key === "speed" && !props.speedFeedback}
                    onChange={() => toggleColumn(column.key)}
                  />
                  {t(column.label)}
                </label>
              ))}
              {!props.speedFeedback ? (
                <p className="pt-1 text-[11px] text-ink-400">{t("Enable \"Speed feedback\" in the top bar to use the Rate column")}</p>
              ) : null}
            </div>
          </details>
        }
      >
        {allowEditor ? (
          <div className="mb-4 rounded-xl border border-indigo-500/30 bg-indigo-950/20 p-3">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-sm text-ink-800">
                {t("Allowed IP ranges for ")}
                <span className="font-mono">{allowEditor.peer_id}</span>
              </span>
              <span className="tag bg-muted text-ink-500">
                {allowEditor.role === "active" ? t("Active mesh") : t("Passive mesh")}
              </span>
            </div>
            <input
              className="input mt-2 font-mono"
              value={allowText}
              placeholder={t("198.18.10.0/24, 172.16.0.0/16 (comma or space separated)")}
              onChange={(event) => setAllowText(event.target.value)}
              onKeyDown={(event) => {
                if (event.key === "Enter") void saveAllowIps();
                if (event.key === "Escape") setAllowEditor(null);
              }}
            />
            <p className="mt-1 text-xs text-ink-400">
              {t("Separate multiple ranges with commas/spaces; leave empty = clear (virtual IP routes only). Ranges must not overlap with those set by other peers; takes effect immediately after saving.")}
              <span className="block pt-1 text-ink-500">
                {t("Allowed IP ranges apply only on this machine and are not synced to the peer; for the peer to reach a subnet, it must add it in its own mesh entry. If you enter the virtual IP of another mesh node and this machine has no direct link to it, traffic is automatically relayed through the current peer; a direct link is always preferred when available.")}
              </span>
            </p>
            <div className="mt-2 flex gap-2">
              <button className="btn-primary" disabled={allowBusy} onClick={() => void saveAllowIps()}>
                {allowBusy ? t("Saving…") : t("Save and apply")}
              </button>
              <button className="btn-ghost" disabled={allowBusy} onClick={() => setAllowEditor(null)}>
                {t("Cancel")}
              </button>
            </div>
          </div>
        ) : null}

        {meshPeers.length === 0 ? (
          <p className="text-sm text-ink-400">{t("No active mesh yet. Enter the other party's mesh ID above first.")}</p>
        ) : (
          <>
            <div className="overflow-x-auto">
              <table className="w-full min-w-[900px] text-sm">
                <thead>
                  <tr className="text-left text-xs uppercase tracking-wide text-ink-400">
                    {visible.role ? <th className="py-1 pr-3">{t("Role")}</th> : null}
                    {visible.service ? <th className="py-1 pr-3">{t("Mesh ID")}</th> : null}
                    {visible.peer ? <th className="py-1 pr-3">Peer ID</th> : null}
                    {visible.vip ? <th className="py-1 pr-3">{t("Virtual IP")}</th> : null}
                    {visible.pubip ? <th className="py-1 pr-3">{t("External IP")}</th> : null}
                    {visible.mode ? <th className="py-1 pr-3">{t("Link")}</th> : null}
                    {visible.allowips ? <th className="py-1 pr-3">{t("Allowed IP ranges")}</th> : null}
                    {props.speedFeedback && visible.speed ? <th className="py-1 pr-3">{t("Rate")}</th> : null}
                    <th className="py-1 text-right">{t("Actions")}</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-line">
                  {meshPager.slice.map((peer) => (
                    <tr key={peer.peer_id}>
                      {visible.role ? (
                        <td className="py-2 pr-3">
                          <span
                            className={`tag ${
                              peer.role === "active"
                                ? "bg-brand-50 text-brand-600"
                                : "bg-ok-soft text-ok"
                            }`}
                          >
                            {peer.role === "active" ? t("Active") : t("Passive")}
                          </span>
                        </td>
                      ) : null}
                      {visible.service ? (
                        <td className="py-2 pr-3 font-mono text-ink-800">{peer.service_id ? formatNineDigitId(peer.service_id) : "—"}</td>
                      ) : null}
                      {visible.peer ? (
                        <td className="py-2 pr-3">
                          <span className="inline-flex items-center gap-1.5 font-mono text-ink-800">
                            <OnlineDot online={peer.live} />
                            {peer.peer_id}
                          </span>
                        </td>
                      ) : null}
                      {visible.vip ? (
                        <td className="py-2 pr-3 font-mono text-ink-700">{peer.virtual_ip || "—"}</td>
                      ) : null}
                      {visible.pubip ? (
                        <td className="py-2 pr-3 font-mono text-ink-500">{peer.public_ip || "—"}</td>
                      ) : null}
                      {visible.mode ? (
                        <td className="py-2 pr-3">
                          {peer.transport === "turn" ? (
                            <span className="tag bg-warn-soft text-warn">TURN</span>
                          ) : peer.transport === "p2p" ? (
                            <span className="tag bg-ok-soft text-ok">P2P</span>
                          ) : (
                            <span className="text-xs text-ink-400">—</span>
                          )}
                        </td>
                      ) : null}
                      {visible.allowips ? (
                        <td className="py-2 pr-3 font-mono text-xs text-ink-700">
                          {peer.allowips.length > 0 ? peer.allowips.join(", ") : "—"}
                        </td>
                      ) : null}
                      {props.speedFeedback && visible.speed ? (
                        <td className="py-2 pr-3 font-mono text-xs text-ink-700">{rateText(peer)}</td>
                      ) : null}
                      <td className="py-2">
                        <div className="flex justify-end gap-1">
                          <button
                            className="btn-ghost px-2 py-1 text-xs"
                            onClick={() => openAllowEditor(peer)}
                          >
                            {t("Allowed ranges")}
                          </button>
                          <button
                            className="btn-danger px-2 py-1 text-xs"
                            onClick={() => void disconnectPeer(peer)}
                          >
                            {t("Disconnect")}
                          </button>
                          <button
                            className="btn-ghost px-2 py-1 text-xs"
                            onClick={() => void blacklistPeer(peer)}
                          >
                            {t("Block")}
                          </button>
                        </div>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            <Pager
              page={meshPager.page}
              pageCount={meshPager.pageCount}
              total={meshPager.total}
              pageSize={meshPager.pageSize}
              onChange={meshPager.setPage}
            />
          </>
        )}
      </Card>

      <Card
        title={t("Mesh History")}
        hint={t("Nodes you have joined, newest first; rename, rejoin with one click, and filter by name / mesh ID / Peer ID")}
      >
        <input
          className="input mb-3 max-w-md"
          value={historyFilter}
          placeholder={t("Filter: name / mesh ID / Peer ID")}
          onChange={(event) => setHistoryFilter(event.target.value)}
        />
        {renameEditor ? (
          <div className="mb-3 rounded-xl border border-indigo-500/30 bg-indigo-950/20 p-3">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-sm text-ink-800">
                {t("Rename")} <span className="font-mono">{formatNineDigitId(renameEditor.passive_service_id)}</span>
              </span>
              <span className="tag bg-muted text-ink-500">
                {renameEditor.name || t("Unnamed")}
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
                  if (event.key === "Escape") setRenameEditor(null);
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
                onClick={() => setRenameEditor(null)}
              >
                {t("Cancel")}
              </button>
            </div>
          </div>
        ) : null}
        {past.length === 0 ? (
          <p className="text-sm text-ink-400">{t("No mesh history yet.")}</p>
        ) : filteredPast.length === 0 ? (
          <p className="text-sm text-ink-400">{t("No records match \"{query}\".", { query: historyFilter.trim() })}</p>
        ) : (
          <>
            <ul className="divide-y divide-line">
              {pastPager.slice.map((item) => (
                <li key={item.id} className="flex flex-wrap items-center gap-2 py-2">
                  <span className="text-sm font-semibold text-ink-800">
                    {item.name || t("Unnamed")}
                  </span>
                  <span className="font-mono text-sm text-brand-600">
                    {formatNineDigitId(item.passive_service_id)}
                  </span>
                  <StateBadge state={item.state} />
                  <span className="text-xs text-ink-400">
                    {item.peer_id ? t("Host {peerId}", { peerId: item.peer_id }) : t("Host unknown")}
                  </span>
                  <span className="text-xs text-ink-400">
                    {item.updated_at > 0
                      ? new Date(item.updated_at * 1000).toLocaleString()
                      : "-"}
                  </span>
                  <div className="ml-auto flex gap-1">
                    <button
                      className="btn-ghost px-2 py-1 text-xs"
                      onClick={() => openRenameEditor(item)}
                    >
                      {t("Rename")}
                    </button>
                    <button
                      className="btn-ghost px-2 py-1 text-xs"
                      onClick={() => prefill(item.passive_service_id)}
                    >
                      {t("Rejoin")}
                    </button>
                    <button
                      className="btn-danger px-2 py-1 text-xs"
                      onClick={() => void forget(item.passive_service_id)}
                    >
                      {t("Delete record")}
                    </button>
                  </div>
                </li>
              ))}
            </ul>
            <Pager
              page={pastPager.page}
              pageCount={pastPager.pageCount}
              total={pastPager.total}
              pageSize={pastPager.pageSize}
              onChange={pastPager.setPage}
            />
          </>
        )}
      </Card>

      {props.account ? (
        <Card title={t("My Nodes")} hint={t("Nodes registered under account {account}; click \"Join\" to fill in the mesh ID automatically", { account: props.account ?? "" })}>
          {nodes.length === 0 ? (
            <p className="text-sm text-ink-400">{t("No nodes.")}</p>
          ) : (
            <>
              <ul className="divide-y divide-line">
                {nodePager.slice.map((node) => (
                  <li key={node.peer_id} className="flex items-center gap-2 py-2">
                    <OnlineDot online={node.online} />
                    <span className="font-mono text-sm text-ink-800">{node.peer_id}</span>
                    {node.node_type === "server" ? (
                      <span className="tag bg-brand-50 text-brand-600">server</span>
                    ) : null}
                    <span className="text-xs text-ink-400">{node.remote_ip}</span>
                    {node.mesh_service_id ? (
                      <span className="font-mono text-xs text-ink-500">
                        {t("Mesh ID {id}", { id: formatNineDigitId(node.mesh_service_id) })}
                      </span>
                    ) : (
                      <span className="text-xs text-ink-400">{t("Mesh not enabled")}</span>
                    )}
                    <div className="ml-auto">
                      {node.mesh_service_id && activeServiceIds.has(node.mesh_service_id) ? (
                        <button
                          className="btn-danger px-2 py-1 text-xs"
                          onClick={() =>
                            void leave(
                              node.mesh_service_id!,
                              t("Disconnected from this node's mesh; you can rejoin from History"),
                            )
                          }
                        >
                          {t("Disconnect")}
                        </button>
                      ) : (
                        <button
                          className="btn-ghost px-2 py-1 text-xs"
                          disabled={!node.mesh_service_id}
                          title={
                            node.mesh_service_id
                              ? t("Fill in the node's 9-digit mesh ID and password")
                              : t("This node has not registered a mesh service (_wireguard)")
                          }
                          onClick={() => node.mesh_service_id && prefill(node.mesh_service_id, true)}
                        >
                          {t("Join")}
                        </button>
                      )}
                    </div>
                  </li>
                ))}
              </ul>
              <Pager
                page={nodePager.page}
                pageCount={nodePager.pageCount}
                total={nodePager.total}
                pageSize={nodePager.pageSize}
                onChange={nodePager.setPage}
              />
            </>
          )}
        </Card>
      ) : null}
    </div>
  );
}
