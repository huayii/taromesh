import { useEffect, useState } from "react";

import { api } from "../api";
import type { AuditLogPage } from "../types";
import { Card } from "./ui";
import { t } from "../i18n";

const CATEGORIES = [
  ["", "All"],
  ["auth", "Auth"],
  ["user", "User"],
  ["service", "Service"],
  ["tunnel", "P2P Tunnel"],
  ["node", "Node"],
  ["policy", "Policy"],
  ["acl", "Access Control"],
  ["admin", "Admin"],
] as const;

function formatTime(timestamp: number): string {
  if (!Number.isFinite(timestamp) || timestamp <= 0) return "—";
  return new Date(timestamp * 1000).toLocaleString();
}

export default function Audit(props: {
  onMessage: (kind: "ok" | "error" | "info", text: string) => void;
}) {
  const [data, setData] = useState<AuditLogPage>({
    items: [],
    total: 0,
    page: 1,
    page_size: 50,
  });
  const [category, setCategory] = useState("");
  const [actor, setActor] = useState("");
  const [page, setPage] = useState(1);
  const [pageSize, setPageSize] = useState(50);
  const [loading, setLoading] = useState(false);

  const load = async (nextPage = page) => {
    setLoading(true);
    try {
      const result = await api.auditLogs({
        event_category: category || undefined,
        actor_id: actor.trim() || undefined,
        page: nextPage,
        page_size: pageSize,
      });
      setData(result);
      setPage(result.page);
    } catch (error) {
      props.onMessage("error", String(error));
    } finally {
      setLoading(false);
    }
  };

  useEffect(() => {
    void load(1);
    setPage(1);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [category, pageSize]);

  const pages = Math.max(1, Math.ceil(data.total / data.page_size));

  return (
    <Card
      title={t("Audit Log")}
      hint={t("Local audit logs are kept for up to 5 days. The standard edition stores them locally; the commercial edition can periodically upload them to the control plane via [Audit] upload_enabled.")}
      actions={
        <>
          <select
            className="rounded-xl border border-line bg-white px-2 py-1 text-xs text-ink-800 outline-none"
            value={category}
            onChange={(event) => setCategory(event.target.value)}
          >
            {CATEGORIES.map(([value, label]) => (
              <option key={value || "all"} value={value}>
                {t(label)}
              </option>
            ))}
          </select>
          <input
            className="w-40 rounded-xl border border-line bg-white px-2 py-1 text-xs text-ink-800 outline-none"
            placeholder={t("Actor / Peer ID")}
            value={actor}
            onChange={(event) => setActor(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === "Enter") void load(1);
            }}
          />
          <select
            className="rounded-xl border border-line bg-white px-2 py-1 text-xs text-ink-800 outline-none"
            value={pageSize}
            onChange={(event) => setPageSize(Number(event.target.value))}
          >
            {[20, 50, 100].map((value) => (
              <option key={value} value={value}>
                {t("{count} per page", { count: value })}
              </option>
            ))}
          </select>
          <button className="btn-ghost" disabled={loading} onClick={() => void load(page)}>
            {loading ? t("Reading…") : t("Refresh")}
          </button>
        </>
      }
    >
      <div className="overflow-x-auto">
        <table className="w-full text-left text-sm">
          <thead className="text-xs text-ink-400">
            <tr>
              <th className="py-1">{t("Time")}</th>
              <th className="py-1">{t("Category")}</th>
              <th className="py-1">{t("Action")}</th>
              <th className="py-1">{t("Actor")}</th>
              <th className="py-1">{t("Target")}</th>
              <th className="py-1">{t("Status")}</th>
              <th className="py-1">{t("Details")}</th>
            </tr>
          </thead>
          <tbody>
            {data.items.map((log) => (
              <tr key={log.id} className="border-t border-line align-top">
                <td className="whitespace-nowrap py-1.5 text-xs text-ink-500">
                  {formatTime(log.timestamp)}
                </td>
                <td className="py-1.5 text-xs">
                  <span className="tag text-ink-700">{log.event_category || "—"}</span>
                </td>
                <td className="py-1.5 font-mono text-xs text-ink-700">{log.action}</td>
                <td className="py-1.5 font-mono text-xs text-ink-500">
                  {log.actor_id || "—"}
                  {log.actor_ip ? <div className="text-[10px] text-ink-400">{log.actor_ip}</div> : null}
                </td>
                <td className="py-1.5 font-mono text-xs text-ink-500">{log.target || "—"}</td>
                <td className="py-1.5 text-xs">
                  <span
                    className={
                      log.status === "success"
                        ? "text-ok"
                        : log.status === "denied"
                          ? "text-warn"
                          : "text-bad"
                    }
                  >
                    {log.status || "—"}
                  </span>
                </td>
                <td className="max-w-[18rem] py-1.5 text-xs text-ink-400">
                  <details>
                    <summary className="cursor-pointer font-mono text-[10px] text-ink-400">
                      {JSON.stringify(log.details)}
                    </summary>
                    <pre className="mt-1 whitespace-pre-wrap break-all text-[10px] text-ink-500">
                      {JSON.stringify(log.details, null, 2)}
                    </pre>
                  </details>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {data.items.length === 0 ? (
          <p className="py-6 text-center text-sm text-ink-400">
            {loading ? t("Reading…") : t("No audit logs.")}
          </p>
        ) : null}
      </div>
      <div className="mt-3 flex items-center justify-between text-xs text-ink-400">
        <span>{t("{total} total", { total: data.total })}</span>
        <div className="flex items-center gap-2">
          <button className="btn-ghost" disabled={page <= 1 || loading} onClick={() => void load(page - 1)}>
            {t("Previous")}
          </button>
          <span>
            {page} / {pages}
          </span>
          <button
            className="btn-ghost"
            disabled={page >= pages || loading}
            onClick={() => void load(page + 1)}
          >
            {t("Next")}
          </button>
        </div>
      </div>
    </Card>
  );
}
