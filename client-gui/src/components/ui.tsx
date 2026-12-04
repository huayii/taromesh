import { useCallback, useEffect, useRef, useState, type ReactNode } from "react";

import { Icon, type IconName } from "./icons";
import { t } from "../i18n";

/** 卡片容器：标题 + 右上角操作区。 */
export function Card(props: {
  title: string;
  hint?: string;
  icon?: IconName;
  actions?: ReactNode;
  className?: string;
  children: ReactNode;
}) {
  return (
    <section className={`card ${props.className ?? ""}`}>
      <header className="mb-4 flex items-start justify-between gap-3">
        <div className="flex min-w-0 items-start gap-3">
          {props.icon ? (
            <span className="mt-0.5 flex h-9 w-9 shrink-0 items-center justify-center rounded-xl bg-brand-50 text-brand-600">
              <Icon name={props.icon} size={18} />
            </span>
          ) : null}
          <div className="min-w-0">
            <h2 className="text-[15px] font-semibold text-ink-900">{props.title}</h2>
            {props.hint ? <p className="mt-0.5 text-xs leading-5 text-ink-500">{props.hint}</p> : null}
          </div>
        </div>
        {props.actions ? <div className="flex shrink-0 flex-wrap gap-2">{props.actions}</div> : null}
      </header>
      {props.children}
    </section>
  );
}

/** 页面标题区：标题 + 说明 + 右侧操作。 */
export function PageHeader(props: {
  title: string;
  subtitle?: string;
  icon?: IconName;
  actions?: ReactNode;
}) {
  return (
    <div className="mb-5 flex flex-wrap items-end justify-between gap-3">
      <div className="flex items-center gap-3">
        {props.icon ? (
          <span className="flex h-11 w-11 items-center justify-center rounded-2xl bg-brand-600 text-white shadow-card">
            <Icon name={props.icon} size={22} />
          </span>
        ) : null}
        <div>
          <h1 className="text-xl font-semibold tracking-tight text-ink-900">{props.title}</h1>
          {props.subtitle ? <p className="mt-0.5 text-sm text-ink-500">{props.subtitle}</p> : null}
        </div>
      </div>
      {props.actions ? <div className="flex flex-wrap items-center gap-2">{props.actions}</div> : null}
    </div>
  );
}

/** 指标卡：大数字 + 说明，用于首页/仪表盘聚合。 */
export function StatCard(props: {
  label: string;
  value: ReactNode;
  hint?: string;
  icon?: IconName;
  tone?: "brand" | "ok" | "warn";
}) {
  const tone =
    props.tone === "ok"
      ? "bg-ok-soft text-ok"
      : props.tone === "warn"
        ? "bg-warn-soft text-warn"
        : "bg-brand-50 text-brand-600";
  return (
    <div className="card flex items-center gap-4 p-4">
      {props.icon ? (
        <span className={`flex h-10 w-10 shrink-0 items-center justify-center rounded-xl ${tone}`}>
          <Icon name={props.icon} size={20} />
        </span>
      ) : null}
      <div className="min-w-0">
        <div className="truncate text-xs font-medium text-ink-400">{props.label}</div>
        <div className="mt-0.5 truncate text-lg font-semibold text-ink-900">{props.value}</div>
        {props.hint ? <div className="truncate text-[11px] text-ink-400">{props.hint}</div> : null}
      </div>
    </div>
  );
}

/** 空状态：图标 + 说明 + 可选操作。 */
export function EmptyState(props: { icon?: IconName; title: string; hint?: string; action?: ReactNode }) {
  return (
    <div className="flex flex-col items-center justify-center gap-2 px-6 py-10 text-center">
      <span className="flex h-12 w-12 items-center justify-center rounded-2xl bg-brand-50 text-brand-400">
        <Icon name={props.icon ?? "info"} size={24} />
      </span>
      <p className="text-sm font-medium text-ink-700">{props.title}</p>
      {props.hint ? <p className="max-w-md text-xs leading-5 text-ink-400">{props.hint}</p> : null}
      {props.action ? <div className="mt-2">{props.action}</div> : null}
    </div>
  );
}

export type ToastKind = "ok" | "error" | "info";
export interface Toast {
  id: number;
  kind: ToastKind;
  text: string;
}

/**
 * 轻量提示（右上角堆叠）。
 *
 * **同一错误只显示一条**：相同 `kind + text` 的提示可见期间，后续重复推送
 * 直接忽略；等它消失后再次出现才会重新弹出。不同错误仍可同时堆叠。
 * 这样网络抖动时不会刷屏十几条一模一样的「等待中转应答超时」。
 */
export function useToasts() {
  const [toasts, setToasts] = useState<Toast[]>([]);
  const activeKeys = useRef(new Set<string>());
  const push = useCallback((kind: ToastKind, text: string) => {
    const key = `${kind}:${text}`;
    if (activeKeys.current.has(key)) return;
    activeKeys.current.add(key);
    const id = Date.now() + Math.random();
    setToasts((current) => [...current, { id, kind, text }]);
    window.setTimeout(() => {
      activeKeys.current.delete(key);
      setToasts((current) => current.filter((toast) => toast.id !== id));
    }, 4200);
  }, []);
  return { toasts, push };
}

/** 提示条容器。 */
export function ToastStack(props: { toasts: Toast[] }) {
  return (
    <div className="pointer-events-none fixed right-4 top-4 z-[60] flex w-80 max-w-[calc(100vw-2rem)] flex-col gap-2">
      {props.toasts.map((toast) => (
        <div
          key={toast.id}
          className={`pointer-events-auto flex items-start gap-2 rounded-xl border px-3.5 py-2.5 text-sm shadow-float animate-fade-up ${
            toast.kind === "error"
              ? "border-bad/20 bg-bad-soft text-bad"
              : toast.kind === "ok"
                ? "border-ok/20 bg-ok-soft text-ok"
                : "border-line bg-white text-ink-700"
          }`}
        >
          <Icon
            name={toast.kind === "error" ? "alert" : toast.kind === "ok" ? "check" : "info"}
            size={16}
            className="mt-0.5 shrink-0"
          />
          <span className="min-w-0 break-words">{toast.text}</span>
        </div>
      ))}
    </div>
  );
}

/** 字节数 → 人类可读。 */
export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B/s";
  const units = ["B/s", "KB/s", "MB/s", "GB/s"];
  let value = bytes;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value.toFixed(unit === 0 ? 0 : 1)} ${units[unit]}`;
}

/** 在线状态点。 */
export function OnlineDot(props: { online: boolean }) {
  return (
    <span
      className={`inline-block h-2 w-2 shrink-0 rounded-full ${
        props.online ? "bg-ok shadow-[0_0_0_3px_#e8f8f1]" : "bg-ink-300"
      }`}
      title={props.online ? t("Online") : t("Offline")}
    />
  );
}

/**
 * 分页：长列表只渲染当前页。
 *
 * 页大小来自配置（`[Gui] page_size`，默认 10）；总数变化（筛选/增删）后
 * 自动把页码夹到合法范围。
 */
export function usePaged<T>(items: T[], pageSize: number) {
  const [page, setPage] = useState(1);
  const size = Math.max(1, pageSize);
  const pageCount = Math.max(1, Math.ceil(items.length / size));
  const current = Math.min(page, pageCount);
  useEffect(() => {
    if (page !== current) setPage(current);
  }, [current, page]);
  const slice = items.slice((current - 1) * size, current * size);
  return { page: current, pageCount, pageSize: size, slice, setPage, total: items.length };
}

/** 分页条。 */
export function Pager(props: {
  page: number;
  pageCount: number;
  total: number;
  pageSize: number;
  onChange: (page: number) => void;
}) {
  return (
    <div className="mt-3 flex items-center gap-2 text-xs text-ink-400">
      <span>
        {t("{total} total · {pageSize} per page", { total: props.total, pageSize: props.pageSize })}
      </span>
      {props.pageCount > 1 ? (
        <div className="ml-auto flex items-center gap-1">
          <button
            className="btn-ghost btn-sm"
            disabled={props.page <= 1}
            onClick={() => props.onChange(props.page - 1)}
          >
            {t("Previous")}
          </button>
          <span className="px-1 font-mono text-ink-600">
            {props.page} / {props.pageCount}
          </span>
          <button
            className="btn-ghost btn-sm"
            disabled={props.page >= props.pageCount}
            onClick={() => props.onChange(props.page + 1)}
          >
            {t("Next")}
          </button>
        </div>
      ) : null}
    </div>
  );
}

/** 服务状态徽标：把后端的英文状态翻成中文 + 颜色。 */
export function StateBadge(props: { state: string; disabled?: boolean }) {
  const state = props.disabled ? "Stopped" : props.state;
  const table: Record<string, { label: string; className: string }> = {
    Connected: { label: "Connected", className: "bg-ok-soft text-ok" },
    Listening: { label: "Listening", className: "bg-ok-soft text-ok" },
    Connecting: { label: "Connecting", className: "bg-warn-soft text-warn" },
    Disconnected: { label: "Disconnected", className: "bg-ink-100 text-ink-500" },
    Stopped: { label: "Stopped", className: "bg-ink-100 text-ink-500" },
    PeerOffline: { label: "Target offline", className: "bg-warn-soft text-warn" },
    InvalidTarget: { label: "Target is not a Server", className: "bg-bad-soft text-bad" },
    AuthFailed: { label: "Authentication failed", className: "bg-bad-soft text-bad" },
    BlacklistRejected: { label: "Blocked by peer", className: "bg-bad-soft text-bad" },
    Blacklisted: { label: "Rejected by local policy", className: "bg-bad-soft text-bad" },
    AccessDenied: { label: "Rejected by peer policy", className: "bg-bad-soft text-bad" },
  };
  const entry = table[state] ?? { label: state, className: "bg-ink-100 text-ink-500" };
  return <span className={`tag ${entry.className}`}>{t(entry.label)}</span>;
}

/** 分段切换（标签页）：用于设置/发布页的二级导航。 */
export function Segmented<T extends string>(props: {
  value: T;
  options: { value: T; label: string }[];
  onChange: (value: T) => void;
}) {
  return (
    <div className="inline-flex flex-wrap gap-1 rounded-xl bg-ink-100/70 p-1">
      {props.options.map((option) => (
        <button
          key={option.value}
          className={`rounded-xl px-3 py-1.5 text-xs font-medium transition ${
            props.value === option.value
              ? "bg-white text-brand-700 shadow-sm"
              : "text-ink-500 hover:text-ink-800"
          }`}
          onClick={() => props.onChange(option.value)}
        >
          {t(option.label)}
        </button>
      ))}
    </div>
  );
}
