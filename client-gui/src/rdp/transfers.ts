/**
 * 传输任务的前端状态：订阅后端 `rdp-transfer` 事件，给界面提供快照，
 * 并让调用方 `await` 某个任务的最终结果（剪贴板流程要等上传完成才能粘贴）。
 *
 * 每个窗口各自一份（Tauri 每个窗口是独立的 JS 上下文），数据都来自后端，
 * 因此任何窗口里发起的任务都会在所有窗口的任务列表里出现。
 */
import { useEffect, useSyncExternalStore } from "react";

import {
  onTransfer,
  transferCancel,
  transferClearFinished,
  transferList,
  transferStart,
} from "../api";
import type { TransferStartArgs, TransferView } from "../types";

const views = new Map<number, TransferView>();
const finalWaiters = new Map<number, Array<(view: TransferView) => void>>();
const listeners = new Set<() => void>();
let snapshot: TransferView[] = [];
let connecting: Promise<void> | null = null;

export function isFinal(view: TransferView): boolean {
  return view.state === "done" || view.state === "cancelled" || view.state === "error";
}

function publish() {
  snapshot = [...views.values()].sort((left, right) => right.id - left.id);
  for (const listener of listeners) listener();
}

function ingest(view: TransferView) {
  const known = views.get(view.id);
  // 初始列表与事件可能交错到达：只接受更新的快照。
  if (known && known.updated_ms > view.updated_ms) return;
  views.set(view.id, view);
  if (isFinal(view)) {
    const waiting = finalWaiters.get(view.id);
    if (waiting) {
      finalWaiters.delete(view.id);
      for (const resolve of waiting) resolve(view);
    }
  }
  publish();
}

function connect(): Promise<void> {
  if (!connecting) {
    connecting = (async () => {
      await onTransfer(ingest);
      for (const view of await transferList().catch(() => [] as TransferView[])) {
        ingest(view);
      }
    })().catch(() => {
      connecting = null;
    });
  }
  return connecting;
}

/** 开始一次传输，返回任务 id。 */
export async function startTransfer(args: TransferStartArgs): Promise<number> {
  await connect();
  return transferStart(args);
}

/** 等待任务结束（done / cancelled / error），返回最终快照。 */
export function awaitTransfer(id: number): Promise<TransferView> {
  const known = views.get(id);
  if (known && isFinal(known)) return Promise.resolve(known);
  return new Promise((resolve) => {
    finalWaiters.set(id, [...(finalWaiters.get(id) ?? []), resolve]);
  });
}

export const cancelTransfer = transferCancel;

export async function clearFinishedTransfers(): Promise<void> {
  await transferClearFinished();
  for (const [id, view] of [...views.entries()]) {
    if (isFinal(view)) views.delete(id);
  }
  publish();
}

/** 所有任务的快照（新任务在前）。 */
export function useTransfers(): TransferView[] {
  useEffect(() => {
    void connect();
  }, []);
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
    () => snapshot,
  );
}

/** 字节数 → "12.3 MB"。 */
export function formatSize(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let size = bytes;
  let unit = 0;
  while (size >= 1024 && unit < units.length - 1) {
    size /= 1024;
    unit += 1;
  }
  return `${size.toFixed(unit === 0 ? 0 : 1)} ${units[unit]}`;
}

/** 字节/秒 → "12.3 MB/s"。 */
export function formatRate(bytesPerSecond: number): string {
  return `${formatSize(bytesPerSecond)}/s`;
}

/** 路径最后一段（兼容 `/` 与 `\`）。 */
export function leafName(path: string): string {
  const parts = path.replace(/\\/g, "/").split("/").filter(Boolean);
  return parts[parts.length - 1] ?? path;
}
