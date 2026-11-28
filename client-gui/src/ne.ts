// Network Extension（Packet Tunnel）管理：与 src-tauri/src/ne.rs 的命令一一对应。
import { invoke } from "@tauri-apps/api/core";

export interface NeStatus {
  platform: "macos" | "ios" | "other";
  state:
    | "installed"
    | "connected"
    | "connecting"
    | "disconnecting"
    | "disconnected"
    | "invalid"
    | "not_configured"
    | "unsupported";
  detail: string;
}

/** 拉起 NE：bundleId 为 NE 的 bundle identifier（如 com.taromesh.client.ne）。
 *  providerConfig 会被放进 NETunnelProviderProtocol.providerConfiguration，
 *  由 NE 读取（config 键），用于真实 WireGuard 配置下发。 */
export function neStart(bundleId: string, providerConfig?: string): Promise<NeStatus> {
  return invoke<NeStatus>("ne_start", { bundleId, providerConfig });
}

export function neStop(bundleId: string): Promise<NeStatus> {
  return invoke<NeStatus>("ne_stop", { bundleId });
}

export function neStatus(bundleId: string): Promise<NeStatus> {
  return invoke<NeStatus>("ne_status", { bundleId });
}

/// 默认 NE bundle id（App Group：group.com.taromesh 共享 config.ini）。
export const TAROMESH_NE_BUNDLE_ID = "com.taromesh.client.ne";
