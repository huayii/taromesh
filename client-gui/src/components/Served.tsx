import { useEffect, useState } from "react";

import { api } from "../api";
import { confirmDialog } from "../platform";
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

/**
 * 经本服务器发布的远程节点（Server 节点视角）。
 *
 * 谁把服务发布到了本节点：发布方 Peer、协议、实际占用的入口端口、实时
 * 速率；「断开」只关闭当前连接（发布方之后可以重新连接），「加入黑名单」
 * 才会永久拒绝该 Peer。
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
                  return (
                    <tr key={key}>
                      <td className="py-1.5 pr-3 font-mono text-ink-800">{service.peer_id}</td>
                      <td className="py-1.5 pr-3 text-ink-700">
                        {service.name || service.service_id}
                      </td>
                      <td className="py-1.5 pr-3 uppercase text-ink-500">{service.proto}</td>
                      <td className="py-1.5 pr-3 font-mono text-ink-700">
                        {service.proto === "http" || service.proto === "https" ? (
                          service.cname && service.domain ? (
                            <span className="text-ok">
                              {service.proto}://{service.cname}.{service.domain}
                            </span>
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
