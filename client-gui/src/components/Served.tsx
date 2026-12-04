import { useEffect, useState } from "react";

import { api } from "../api";
import { confirmDialog, openExternalUrl } from "../platform";
import type { BandwidthRate, ServedPublish } from "../types";
import { Card, Pager, usePaged } from "./ui";
import { t } from "../i18n";

/** 速率文本：0 显示 "—"，其余按 KB/s / MB/s。 */
function formatRate(value: number): string {
  if (!value) return "—";
  if (value >= 1024 * 1024) return `${(value / 1024 / 1024).toFixed(1)} MB/s`;
  if (value >= 1024) return `${(value / 1024).toFixed(1)} KB/s`;
  return `${value} B/s`;
}

function isWebProto(proto: string): boolean {
  return proto === "http" || proto === "https";
}

/** 非 80/443 部署时补上端口（与发布方 GUI 的显示保持一致）。 */
function webPortSuffix(service: ServedPublish): string {
  const port = service.proto === "https" ? service.https_port : service.http_port;
  const defaultPort = service.proto === "https" ? 443 : 80;
  return port && port !== defaultPort ? `:${port}` : "";
}

/** 泛域名访问地址；未分配短码时返回空串。 */
function servedUrl(service: ServedPublish): string {
  if (!isWebProto(service.proto) || !service.cname || !service.domain) return "";
  return `${service.proto}://${service.cname}.${service.domain}${webPortSuffix(service)}`;
}

/** 自定义域名访问地址（端口规则同上）。 */
function customUrls(service: ServedPublish): string[] {
  if (!isWebProto(service.proto)) return [];
  return (service.custom_domains ?? [])
    .filter(Boolean)
    .map((domain) => `${service.proto}://${domain}${webPortSuffix(service)}`);
}

/**
 * 经本服务器发布的远程节点（Server 节点视角）。
 *
 * 谁把服务发布到了本节点：发布方 Peer、协议、实际占用的入口端口、实时
 * 速率；「断开」只关闭当前连接（发布方之后可以重新连接），「加入黑名单」
 * 才会永久拒绝该 Peer。TCP/UDP 可以改入口端口，HTTP/HTTPS 可以改 5 位
 * 短码——改完会校验冲突并下发给发布方。
 */
export default function Served(props: {
  /** 顶栏"速度反馈"开关：开启时才显示速率列。 */
  speedFeedback: boolean;
  pageSize: number;
  onMessage: (kind: "ok" | "error" | "info", text: string) => void;
}) {
  const [services, setServices] = useState<ServedPublish[]>([]);
  const [rates, setRates] = useState<Record<string, BandwidthRate>>({});
  const [busy, setBusy] = useState<string>("");
  /** 正在改入口的行：`peer/service`；值为新端口或新短码。 */
  const [editKey, setEditKey] = useState("");
  const [editValue, setEditValue] = useState("");

  const reload = async () => {
    try {
      const result = await api.servedPublishes();
      setServices(result.services);
    } catch (error) {
      props.onMessage("error", String(error));
    }
    if (props.speedFeedback) {
      try {
        const result = await api.bandwidthRates();
        const map: Record<string, BandwidthRate> = {};
        for (const item of result.services) map[item.service_id] = item;
        setRates(map);
      } catch {
        // 统计未开启：保持空映射。
      }
    }
  };

  useEffect(() => {
    void reload();
    const timer = window.setInterval(() => void reload(), 3000);
    return () => window.clearInterval(timer);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [props.speedFeedback]);

  const pager = usePaged(services, props.pageSize);

  const openUrl = async (url: string) => {
    try {
      await openExternalUrl(url);
    } catch (error) {
      props.onMessage("error", String(error));
    }
  };

  const disconnect = async (peerId: string) => {
    const ok = await confirmDialog(
      t("Disconnect the current publishing connection from {peerId}? The publisher can reconnect and will not be blacklisted.", { peerId }),
    );
    if (!ok) return;
    setBusy(peerId);
    try {
      await api.disconnectPeer(peerId);
      props.onMessage("ok", t("{peerId} disconnected; the publisher can reconnect", { peerId }));
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy("");
    }
  };

  const blacklist = async (peerId: string) => {
    const ok = await confirmDialog(
      t("Add {peerId} to the blacklist? They will no longer be able to connect to this server's published services.", { peerId }),
    );
    if (!ok) return;
    setBusy(peerId);
    try {
      await api.addBlacklist(peerId, t("Remote node published through this server"));
      props.onMessage("ok", t("{peerId} added to the blacklist", { peerId }));
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy("");
    }
  };

  const startEdit = (service: ServedPublish) => {
    setEditKey(`${service.peer_id}/${service.service_id}`);
    setEditValue(isWebProto(service.proto) ? service.cname : String(service.remote_port));
  };

  const saveEdit = async (service: ServedPublish) => {
    const value = editValue.trim();
    if (!value) return;
    setBusy(service.peer_id);
    try {
      if (isWebProto(service.proto)) {
        await api.updateServedPublish({
          peer_id: service.peer_id,
          service_id: service.service_id,
          cname: value.toLowerCase(),
        });
        props.onMessage("ok", t("Access code updated and sent to the publisher"));
      } else {
        const port = Number.parseInt(value, 10);
        if (!Number.isFinite(port) || port <= 0 || port > 65535) {
          throw new Error(t("The entry port must be between 1 and 65535"));
        }
        await api.updateServedPublish({
          peer_id: service.peer_id,
          service_id: service.service_id,
          remote_port: port,
        });
        props.onMessage("ok", t("Entry port updated and sent to the publisher"));
      }
      setEditKey("");
      await reload();
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setBusy("");
    }
  };

  return (
    <Card
      title={t("Remote nodes published through this server")}
      hint={t("Publisher Peer ID · protocol · access address · rate; HTTP/HTTPS uses the server wildcard domain, other protocols use assigned ports")}
    >
      {services.length === 0 ? (
        <p className="text-sm text-ink-400">
          {t("No remote nodes have published services through this server yet.")}
        </p>
      ) : (
        <>
          <div className="overflow-x-auto">
            <table className="w-full min-w-[760px] text-sm">
              <thead>
                <tr className="text-left text-xs uppercase tracking-wide text-ink-400">
                  <th className="py-1 pr-3">{t("Publisher Peer ID")}</th>
                  <th className="py-1 pr-3">{t("Service")}</th>
                  <th className="py-1 pr-3">{t("Protocol")}</th>
                  <th className="py-1 pr-3">{t("Address")}</th>
                  {props.speedFeedback ? <th className="py-1 pr-3">{t("Rate")}</th> : null}
                  <th className="py-1 pr-3">{t("Last seen")}</th>
                  <th className="py-1 text-right">{t("Actions")}</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-line">
                {pager.slice.map((service) => {
                  const key = `${service.peer_id}/${service.service_id}`;
                  const rate = rates[service.service_id];
                  const web = isWebProto(service.proto);
                  const url = servedUrl(service);
                  const editing = editKey === key;
                  return (
                    <tr key={key}>
                      <td className="py-1.5 pr-3 font-mono text-ink-800">{service.peer_id}</td>
                      <td className="py-1.5 pr-3 text-ink-700">
                        {service.name || service.service_id}
                      </td>
                      <td className="py-1.5 pr-3 uppercase text-ink-500">{service.proto}</td>
                      <td className="py-1.5 pr-3 font-mono text-ink-700">
                        {web ? (
                          url ? (
                            <div className="flex flex-col gap-0.5">
                              <button
                                className="text-left text-ok underline decoration-dotted underline-offset-2"
                                onClick={() => void openUrl(url)}
                              >
                                {url}
                              </button>
                              {customUrls(service).map((custom) => (
                                <button
                                  key={custom}
                                  className="text-left text-brand-600 underline decoration-dotted underline-offset-2"
                                  onClick={() => void openUrl(custom)}
                                >
                                  {custom}
                                </button>
                              ))}
                            </div>
                          ) : (
                            <span className="text-ink-400">{t("Awaiting domain assignment")}</span>
                          )
                        ) : (
                          service.remote_port
                        )}
                      </td>
                      {props.speedFeedback ? (
                        <td className="py-1.5 pr-3 font-mono text-xs text-ink-700">
                          ↑ {formatRate(rate?.up ?? 0)} ↓ {formatRate(rate?.down ?? 0)}
                        </td>
                      ) : null}
                      <td className="py-1.5 pr-3 text-xs text-ink-400">
                        {service.last_seen > 0
                          ? new Date(service.last_seen * 1000).toLocaleString()
                          : "-"}
                      </td>
                      <td className="py-1.5">
                        <div className="flex justify-end gap-1">
                          {editing ? (
                            <>
                              <input
                                className="input w-24 px-2 py-1 font-mono text-xs"
                                value={editValue}
                                maxLength={5}
                                placeholder={web ? "abc12" : "port"}
                                onChange={(event) => setEditValue(event.target.value)}
                              />
                              <button
                                className="btn-primary px-2 py-1 text-xs"
                                disabled={busy === service.peer_id}
                                onClick={() => void saveEdit(service)}
                              >
                                {t("Save")}
                              </button>
                              <button
                                className="btn-ghost px-2 py-1 text-xs"
                                onClick={() => setEditKey("")}
                              >
                                {t("Cancel")}
                              </button>
                            </>
                          ) : (
                            <>
                              <button
                                className="btn-ghost px-2 py-1 text-xs"
                                disabled={busy === service.peer_id}
                                onClick={() => startEdit(service)}
                              >
                                {web ? t("Change code") : t("Change port")}
                              </button>
                              <button
                                className="btn-ghost px-2 py-1 text-xs"
                                disabled={busy === service.peer_id}
                                onClick={() => void disconnect(service.peer_id)}
                              >
                                {t("Disconnect")}
                              </button>
                              <button
                                className="btn-danger px-2 py-1 text-xs"
                                disabled={busy === service.peer_id}
                                onClick={() => void blacklist(service.peer_id)}
                              >
                                {t("Add to blacklist")}
                              </button>
                            </>
                          )}
                        </div>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
          <Pager
            page={pager.page}
            pageCount={pager.pageCount}
            total={pager.total}
            pageSize={pager.pageSize}
            onChange={pager.setPage}
          />
        </>
      )}
    </Card>
  );
}
