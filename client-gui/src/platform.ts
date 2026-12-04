// 运行环境判别与跨环境桥接。
export function isTauri(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/**
 * OpenWrt 内嵌 Web 版（浏览器访问守护进程自带的界面）。
 *
 * 浏览器里没有 Tauri 注入；「路由功能」页与登录验证只在这个环境出现。
 */
export function isOpenWrt(): boolean {
  return !isTauri();
}

/** 桌面版调用 Tauri 命令（动态导入，浏览器构建里不会执行）。 */
export async function invokeTauri<T>(
  command: string,
  args?: Record<string, unknown>,
): Promise<T> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(command, args);
}

/** 桌面版订阅 Tauri 事件，返回取消订阅函数。 */
export async function listenTauri<T>(
  event: string,
  handler: (payload: T) => void,
): Promise<() => void> {
  const { listen } = await import("@tauri-apps/api/event");
  return listen<T>(event, (received) => handler(received.payload));
}

/**
 * 用系统默认浏览器打开链接：桌面端走 Tauri opener 插件，Web 版新开标签页。
 * 只接受 http/https，避免把任意 scheme 交给系统。
 */
export async function openExternalUrl(url: string): Promise<void> {
  const target = url.trim();
  if (!/^https?:\/\//i.test(target)) {
    throw new Error("Only http/https links can be opened");
  }
  if (isTauri()) {
    await invokeTauri("open_external_url", { url: target });
    return;
  }
  window.open(target, "_blank", "noopener,noreferrer");
}

/** 跨环境确认对话框：桌面用 Tauri 原生对话框，浏览器用 window.confirm。 */
export async function confirmDialog(
  message: string,
  options?: { title?: string; kind?: "info" | "warning" | "error" },
): Promise<boolean> {
  if (isTauri()) {
    const { confirm } = await import("@tauri-apps/plugin-dialog");
    return confirm(message, options);
  }
  return window.confirm(message);
}
