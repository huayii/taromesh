export interface SessionInfo {
  token: string;
  username: string;
  role: string;
  vip_level?: number;
  vip_expires_at?: number;
  vip_days_left?: number | null;
}

export interface MeInfo {
  username: string;
  role: string;
  vip_level: number;
  vip_expires_at: number;
  vip_days_left: number | null;
}

/** 是否当前生效的 VIP（Free/VIP/Admin/System）。 */
export function isVip(role: string | undefined | null): boolean {
  return /^(vip|admin|system)$/i.test(role ?? "");
}

export interface AccountPeer {
  peer_id: string;
  online: boolean;
  last_seen: number;
  remote_ip: string;
  node_type: string;
  mesh_service_id: string;
  app_version: string;
  os_name: string;
  os_version: string;
  mac_address: string;
}

export interface AccountPeersResponse {
  success: boolean;
  message: string;
  total: number;
  page: number;
  page_size: number;
  max_peers: number;
  peers: AccountPeer[];
}

export interface Branding {
  name: string;
  email: string;
  phone: string;
  text: string;
  logo_base64: string;
}

export interface MyBranding {
  success: boolean;
  account: string;
  editable: boolean;
  custom: boolean;
  branding: Branding;
  defaults: Branding;
  name: string;
  email: string;
  phone: string;
  text: string;
  logo_file: string;
}

export interface RelayServer {
  url: string;
  username: string;
  credential: string;
}

export interface StunServer {
  url: string;
}

export interface MyPolicy {
  success: boolean;
  account: string;
  role: string;
  user_type: string;
  max_connections: number;
  max_publish_ports: number;
  rate_limit_kbps: number | null;
  relays: RelayServer[];
  stuns: StunServer[];
}

export interface OrderView {
  success: boolean;
  message: string;
  order_id?: string;
  plan: string;
  amount: number;
  status: string;
}

export type PayType = "alipay" | "wxpay" | "paypal";
