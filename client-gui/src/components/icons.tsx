import type { ReactNode } from "react";

/** 线性图标集：统一 24×24、1.7 描边，跟随 currentColor。 */
export type IconName =
  | "mesh"
  | "monitor"
  | "tunnel"
  | "shield"
  | "users"
  | "audit"
  | "settings"
  | "copy"
  | "check"
  | "close"
  | "upload"
  | "download"
  | "folder"
  | "file"
  | "refresh"
  | "plus"
  | "search"
  | "chevronDown"
  | "chevronRight"
  | "play"
  | "stop"
  | "server"
  | "wifi"
  | "lock"
  | "arrowRight"
  | "sparkles"
  | "clipboard"
  | "pen"
  | "volume"
  | "volumeOff"
  | "expand"
  | "minimize"
  | "camera"
  | "power"
  | "trash"
  | "info"
  | "alert"
  | "zap"
  | "key"
  | "terminal";

const paths: Record<IconName, ReactNode> = {
  mesh: (
    <>
      <circle cx="12" cy="5" r="2.4" />
      <circle cx="5" cy="18" r="2.4" />
      <circle cx="19" cy="18" r="2.4" />
      <path d="M10.4 6.6 6.6 15.8M13.6 6.6l3.8 9.2M7.4 18h9.2" />
    </>
  ),
  monitor: (
    <>
      <rect x="3" y="4" width="18" height="12.5" rx="2.2" />
      <path d="M9 20h6M12 16.5V20" />
    </>
  ),
  tunnel: (
    <>
      <path d="M4 7v10M20 7v10" />
      <path d="M7.5 12h9M13 8.8l3.2 3.2-3.2 3.2" />
    </>
  ),
  shield: (
    <>
      <path d="M12 3.2 19 6v5.1c0 4.5-2.9 7.8-7 9.7-4.1-1.9-7-5.2-7-9.7V6z" />
      <path d="m9.2 12 2 2 3.6-3.8" />
    </>
  ),
  users: (
    <>
      <circle cx="9" cy="8" r="3.1" />
      <path d="M3.5 19.5c.7-3.3 2.8-5 5.5-5s4.8 1.7 5.5 5" />
      <path d="M16 5.4a3 3 0 0 1 0 5.6M17.2 14.8c1.8.5 3 2.1 3.4 4.7" />
    </>
  ),
  audit: (
    <>
      <rect x="5" y="3.5" width="14" height="17" rx="2.2" />
      <path d="M9 8h6M9 12h6M9 16h4" />
    </>
  ),
  settings: (
    <>
      <circle cx="12" cy="12" r="3" />
      <path d="M12 3.5v2.2M12 18.3v2.2M3.5 12h2.2M18.3 12h2.2M6 6l1.6 1.6M16.4 16.4 18 18M18 6l-1.6 1.6M7.6 16.4 6 18" />
    </>
  ),
  copy: (
    <>
      <rect x="9" y="9" width="10.5" height="10.5" rx="2" />
      <path d="M6.5 14.5H5.2A1.7 1.7 0 0 1 3.5 12.8V5.2A1.7 1.7 0 0 1 5.2 3.5h7.6A1.7 1.7 0 0 1 14.5 5.2v1.3" />
    </>
  ),
  check: <path d="m5 12.5 4.2 4.2L19 7" />,
  close: <path d="M6 6l12 12M18 6 6 18" />,
  upload: (
    <>
      <path d="M12 16V4M7.5 8.5 12 4l4.5 4.5" />
      <path d="M4.5 15.5v2.8A1.7 1.7 0 0 0 6.2 20h11.6a1.7 1.7 0 0 0 1.7-1.7v-2.8" />
    </>
  ),
  download: (
    <>
      <path d="M12 4v12M7.5 11.5 12 16l4.5-4.5" />
      <path d="M4.5 15.5v2.8A1.7 1.7 0 0 0 6.2 20h11.6a1.7 1.7 0 0 0 1.7-1.7v-2.8" />
    </>
  ),
  folder: (
    <path d="M3.5 7.2A1.7 1.7 0 0 1 5.2 5.5h4l1.8 2h7.8a1.7 1.7 0 0 1 1.7 1.7v8.6a1.7 1.7 0 0 1-1.7 1.7H5.2a1.7 1.7 0 0 1-1.7-1.7z" />
  ),
  file: (
    <>
      <path d="M6.5 3.5h6.6L18.5 9v10.3a1.7 1.7 0 0 1-1.7 1.7H6.5a1.7 1.7 0 0 1-1.7-1.7V5.2a1.7 1.7 0 0 1 1.7-1.7z" />
      <path d="M13 3.8V9h5.2" />
    </>
  ),
  refresh: (
    <>
      <path d="M20 12a8 8 0 1 1-2.4-5.7" />
      <path d="M20 4.5V9h-4.5" />
    </>
  ),
  plus: <path d="M12 5v14M5 12h14" />,
  search: (
    <>
      <circle cx="11" cy="11" r="6.5" />
      <path d="m16 16 4 4" />
    </>
  ),
  chevronDown: <path d="m6 9.5 6 6 6-6" />,
  chevronRight: <path d="m9.5 6 6 6-6 6" />,
  play: <path d="M8 5.5v13l10.5-6.5z" />,
  stop: <rect x="6.5" y="6.5" width="11" height="11" rx="2" />,
  server: (
    <>
      <rect x="3.5" y="4" width="17" height="6.5" rx="1.8" />
      <rect x="3.5" y="13.5" width="17" height="6.5" rx="1.8" />
      <path d="M7 7.2h.01M7 16.8h.01" />
    </>
  ),
  wifi: (
    <>
      <path d="M4 9.5a12 12 0 0 1 16 0M7 12.8a7.5 7.5 0 0 1 10 0M9.8 16a3.3 3.3 0 0 1 4.4 0" />
      <circle cx="12" cy="19" r="0.9" fill="currentColor" stroke="none" />
    </>
  ),
  lock: (
    <>
      <rect x="4.5" y="10" width="15" height="10.5" rx="2.2" />
      <path d="M8 10V7.6a4 4 0 0 1 8 0V10" />
    </>
  ),
  arrowRight: <path d="M4 12h16M14 6l6 6-6 6" />,
  sparkles: (
    <>
      <path d="M12 3.5l1.5 4.2 4.2 1.5-4.2 1.5L12 15l-1.5-4.3L6.3 9.2l4.2-1.5z" />
      <path d="M18.5 15.5l.8 2.2 2.2.8-2.2.8-.8 2.2-.8-2.2-2.2-.8 2.2-.8z" />
    </>
  ),
  clipboard: (
    <>
      <rect x="5" y="5" width="14" height="15.5" rx="2" />
      <path d="M9 5V3.8h6V5" />
    </>
  ),
  pen: (
    <>
      <path d="M4.5 19.5l4.2-1 10-10a2.1 2.1 0 0 0 0-3l-.2-.2a2.1 2.1 0 0 0-3 0l-10 10z" />
      <path d="m14 6.5 3.5 3.5" />
    </>
  ),
  volume: (
    <>
      <path d="M4 9.5h3.5L12 5.5v13L7.5 14.5H4z" />
      <path d="M15.5 9a4.5 4.5 0 0 1 0 6M18 6.5a8 8 0 0 1 0 11" />
    </>
  ),
  volumeOff: (
    <>
      <path d="M4 9.5h3.5L12 5.5v13L7.5 14.5H4z" />
      <path d="m16 9.5 4 5M20 9.5l-4 5" />
    </>
  ),
  expand: <path d="M9 4H4v5M15 4h5v5M9 20H4v-5M15 20h5v-5" />,
  minimize: <path d="M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5" />,
  camera: (
    <>
      <rect x="3.5" y="6.5" width="12.5" height="11" rx="2.2" />
      <path d="m16 10.5 4.5-2.5v8l-4.5-2.5" />
    </>
  ),
  power: (
    <>
      <path d="M12 3.5v8" />
      <path d="M7.2 6.4a7 7 0 1 0 9.6 0" />
    </>
  ),
  trash: (
    <>
      <path d="M4.5 7h15M9.5 7V4.8h5V7M7 7l.9 13h8.2L17 7" />
      <path d="M10 11v5M14 11v5" />
    </>
  ),
  info: (
    <>
      <circle cx="12" cy="12" r="8.5" />
      <path d="M12 11v5M12 8h.01" />
    </>
  ),
  alert: (
    <>
      <path d="M12 4 21 20H3z" />
      <path d="M12 10v4M12 17h.01" />
    </>
  ),
  zap: <path d="M13 3 5 13.5h6L11 21l8-10.5h-6z" />,
  key: (
    <>
      <circle cx="8" cy="12" r="3.5" />
      <path d="M11.5 12H21M17 12v3M14 12v2.5" />
    </>
  ),
  terminal: (
    <>
      <rect x="3" y="4" width="18" height="16" rx="2.5" />
      <path d="m7 9 3 3-3 3M12.5 15H17" />
    </>
  ),
};

export function Icon(props: { name: IconName; size?: number; className?: string }) {
  return (
    <svg
      width={props.size ?? 18}
      height={props.size ?? 18}
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.7}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={props.className}
      aria-hidden="true"
    >
      {paths[props.name]}
    </svg>
  );
}
