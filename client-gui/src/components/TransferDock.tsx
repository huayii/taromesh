import { useState } from "react";

import {
  cancelTransfer,
  clearFinishedTransfers,
  formatRate,
  formatSize,
  isFinal,
  useTransfers,
} from "../rdp/transfers";
import type { TransferView } from "../types";
import { Icon } from "./icons";
import { t } from "../i18n";

const STATE_LABEL: Record<TransferView["state"], string> = {
  scanning: "Scanning",
  running: "Transferring",
  done: "Done",
  cancelled: "Cancelled",
  error: "Failed",
};

function tone(view: TransferView) {
  if (view.state === "error") return "text-bad";
  if (view.state === "done") return "text-ok";
  if (view.state === "cancelled") return "text-ink-400";
  return "text-brand-700";
}

function barTone(view: TransferView) {
  if (view.state === "error") return "bg-bad";
  if (view.state === "done") return "bg-ok";
  if (view.state === "cancelled") return "bg-ink-300";
  return "bg-gradient-to-r from-brand-500 to-brand-400";
}

function Row(props: { view: TransferView; compact: boolean }) {
  const { view } = props;
  const percent = view.bytes_total
    ? Math.min(100, (view.bytes_done / view.bytes_total) * 100)
    : view.state === "done"
      ? 100
      : 0;
  return (
    <div className={`rounded-xl border border-line bg-white p-2.5 ${props.compact ? "text-[11px]" : "text-xs"}`}>
      <div className="flex items-center gap-2">
        <span
          className={`flex h-6 w-6 shrink-0 items-center justify-center rounded-lg ${
            view.direction === "upload" ? "bg-brand-50 text-brand-600" : "bg-ok-soft text-ok"
          }`}
        >
          <Icon name={view.direction === "upload" ? "upload" : "download"} size={13} />
        </span>
        <span className="min-w-0 flex-1 truncate font-medium text-ink-800" title={view.label}>
          {view.label}
        </span>
        <span className={`shrink-0 font-mono ${tone(view)}`}>{t(STATE_LABEL[view.state])}</span>
        {!isFinal(view) ? (
          <button
            className="shrink-0 rounded-lg border border-line px-2 py-0.5 text-[10px] text-ink-500 transition hover:border-bad/30 hover:bg-bad-soft hover:text-bad"
            onClick={() => void cancelTransfer(view.id)}
            title={t("Cancel transfer")}
          >
            {t("Cancel")}
          </button>
        ) : null}
      </div>
      <div className="mt-1.5 h-1.5 overflow-hidden rounded-full bg-ink-100">
        <div
          className={`h-full rounded-full transition-[width] duration-300 ${barTone(view)}`}
          style={{ width: `${percent}%` }}
        />
      </div>
      <div className="mt-1 flex items-center gap-2 font-mono text-[10px] text-ink-400">
        <span>
          {formatSize(view.bytes_done)} / {formatSize(view.bytes_total)}
        </span>
        {view.state === "running" && view.speed_bps > 0 ? (
          <span className="text-brand-600">{formatRate(view.speed_bps)}</span>
        ) : null}
        {view.files_total > 1 ? (
          <span>
            {t("{done}/{total} files", { done: view.files_done, total: view.files_total })}
          </span>
        ) : null}
        {view.current ? <span className="min-w-0 flex-1 truncate">{view.current}</span> : null}
        {view.error ? (
          <span className="min-w-0 flex-1 truncate text-bad" title={view.error}>
            {view.error}
          </span>
        ) : null}
      </div>
    </div>
  );
}

/**
 * 传输列表：进行中的任务常驻，结束的任务最多保留 3 个。
 * `compact` 用于远程桌面窗口的浮层；完整模式用于文件传输窗口。
 */
export default function TransferDock(props: {
  compact?: boolean;
  className?: string;
  /** 全部结束且用户收起后隐藏（远程桌面窗口默认自动隐藏）。 */
  autoHide?: boolean;
}) {
  const transfers = useTransfers();
  const [collapsed, setCollapsed] = useState(false);
  const active = transfers.filter((view) => !isFinal(view));
  const finished = transfers.filter(isFinal).slice(0, props.compact ? 1 : 3);
  const shown = [...active, ...finished];
  if (!shown.length) return null;
  const allDone = active.length === 0;
  if (props.autoHide && allDone && collapsed) {
    return (
      <button
        className={`rounded-full border border-line bg-white/95 px-3 py-1.5 text-xs text-ink-500 shadow-float backdrop-blur ${props.className ?? ""}`}
        onClick={() => setCollapsed(false)}
      >
        {t("Transfers ({count})", { count: shown.length })}
      </button>
    );
  }
  return (
    <div
      className={`w-[340px] max-w-[calc(100vw-2rem)] rounded-2xl border border-line bg-white/95 p-2.5 shadow-float backdrop-blur ${props.className ?? ""}`}
    >
      <div className="mb-2 flex items-center gap-2 px-1">
        <Icon name="zap" size={14} className="text-brand-500" />
        <span className="text-xs font-semibold text-ink-800">{t("File Transfer")}</span>
        <span className="rounded-full bg-brand-50 px-1.5 py-0.5 text-[10px] text-brand-700">
          {active.length ? t("{count} in progress", { count: active.length }) : t("Completed")}
        </span>
        <div className="ml-auto flex items-center gap-1">
          {allDone ? (
            <button
              className="rounded-lg px-1.5 py-0.5 text-[10px] text-ink-400 hover:bg-muted hover:text-ink-700"
              onClick={() => void clearFinishedTransfers()}
            >
              {t("Clear")}
            </button>
          ) : null}
          {props.autoHide && allDone ? (
            <button
              className="rounded-lg px-1.5 py-0.5 text-[10px] text-ink-400 hover:bg-muted hover:text-ink-700"
              onClick={() => setCollapsed(true)}
            >
              {t("Collapse")}
            </button>
          ) : null}
        </div>
      </div>
      <div className="flex max-h-56 flex-col gap-1.5 overflow-y-auto">
        {shown.map((view) => (
          <Row key={view.id} view={view} compact={Boolean(props.compact)} />
        ))}
      </div>
    </div>
  );
}
