import type { SVGProps } from "react";

export type IconName =
  | "network"
  | "desktop"
  | "tunnel"
  | "files"
  | "devices"
  | "opensource"
  | "check"
  | "arrow"
  | "download"
  | "shield"
  | "bolt"
  | "globe"
  | "sun"
  | "moon"
  | "menu";

const PATHS: Record<IconName, string> = {
  network:
    "M12 3v4 M6 21v-3a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v3 M12 7a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z M4 21v-3a2 2 0 0 1 2-2 M20 21v-3a2 2 0 0 0-2-2",
  desktop:
    "M3 5.25h18v10.5H3z M8 20.25h8 M12 15.75v4.5",
  tunnel:
    "M4 12h16 M7 8l-3 4 3 4 M17 8l3 4-3 4",
  files:
    "M8 3.75h6l4 4v11.5H8z M14 3.75v4h4 M11 13h5 M11 16.5h5",
  devices:
    "M8 3h8v18H8z M11 18h2",
  opensource:
    "M9 8 5 12l4 4 M15 8l4 4-4 4",
  check: "m5 13 4 4L19 7",
  arrow: "M5 12h14 M13 6l6 6-6 6",
  download: "M12 4v10 M8 10l4 4 4-4 M5 20h14",
  shield: "M12 3l7 3v6c0 4.5-3 7.5-7 9-4-1.5-7-4.5-7-9V6l7-3z",
  bolt: "M13 3 5 14h6l-1 7 8-11h-6l1-7z",
  globe:
    "M12 21a9 9 0 1 0 0-18 9 9 0 0 0 0 18Z M3 12h18 M12 3c2.4 2.6 2.4 15.4 0 18 M12 3c-2.4 2.6-2.4 15.4 0 18",
  sun: "M12 17a5 5 0 1 0 0-10 5 5 0 0 0 0 10Z M12 2v2 M12 20v2 M4.9 4.9l1.4 1.4 M17.7 17.7l1.4 1.4 M2 12h2 M20 12h2 M4.9 19.1l1.4-1.4 M17.7 6.3l1.4-1.4",
  moon: "M20 14.5A8.5 8.5 0 0 1 9.5 4a8.5 8.5 0 1 0 10.5 10.5Z",
  menu: "M4 7h16 M4 12h16 M4 17h16",
};

export function Icon({
  name,
  className,
  ...rest
}: { name: IconName } & SVGProps<SVGSVGElement>) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.7}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden="true"
      className={className}
      {...rest}
    >
      <path d={PATHS[name]} />
    </svg>
  );
}

/**
 * 品牌标识：与桌面端/移动端共用同一份矢量（assets/branding/taromesh-icon.svg，
 * 由 scripts/gen-icons.py 复制成 /icons/taromesh-icon.svg）。
 *
 * 直接内联 SVG：桌面端界面不再退化成首字母占位，站点头部/页脚/登录页/控制台
 * 与安装包图标完全一致，也不需要额外网络请求。
 */
export function Logo({ className }: { className?: string }) {
  return (
    <span className={"inline-grid place-items-center " + (className ?? "h-9 w-9")}>
      <svg
        viewBox="0 0 512 512"
        fill="none"
        className="h-full w-full"
        role="img"
        aria-label="TaroMesh"
      >
        <defs>
          <linearGradient id="taromesh-logo-grad" x1="75" y1="70" x2="430" y2="440" gradientUnits="userSpaceOnUse">
            <stop stopColor="#65E6C5" />
            <stop offset="0.52" stopColor="#4DBED2" />
            <stop offset="1" stopColor="#639BFF" />
          </linearGradient>
          <linearGradient id="taromesh-logo-core" x1="200" y1="190" x2="320" y2="330" gradientUnits="userSpaceOnUse">
            <stop stopColor="#173B55" />
            <stop offset="1" stopColor="#142943" />
          </linearGradient>
        </defs>
        <path
          d="M255 66 C302 91 344 119 365 160 C385 199 369 229 333 250 C371 264 407 294 413 335 C420 382 379 419 331 416 C297 414 275 389 256 357 C237 389 215 414 181 416 C133 419 92 382 99 335 C105 294 141 264 179 250 C143 229 127 199 147 160 C168 119 210 91 255 66Z"
          stroke="url(#taromesh-logo-grad)"
          strokeWidth="27"
          strokeLinecap="round"
          strokeLinejoin="round"
        />
        <path
          d="M255 91 C255 145 255 184 255 220 M190 253 C214 238 234 229 255 220 C277 229 298 238 322 253 M255 292 C255 319 255 340 255 361"
          stroke="url(#taromesh-logo-grad)"
          strokeWidth="22"
          strokeLinecap="round"
        />
        <path
          d="M255 176 C282 176 305 198 305 225 C305 252 282 274 255 274 C228 274 207 252 207 225 C207 198 228 176 255 176Z"
          fill="url(#taromesh-logo-core)"
          stroke="#d7fff5"
          strokeWidth="9"
        />
        <circle cx="255" cy="225" r="13" fill="#a5ffe6" />
        <circle cx="255" cy="76" r="17" fill="#65E6C5" stroke="#14283b" strokeWidth="8" />
        <circle cx="405" cy="338" r="17" fill="#639BFF" stroke="#14283b" strokeWidth="8" />
        <circle cx="105" cy="338" r="17" fill="#4DBED2" stroke="#14283b" strokeWidth="8" />
        <path d="M255 357 L255 411" stroke="url(#taromesh-logo-grad)" strokeWidth="22" strokeLinecap="round" />
        <circle cx="255" cy="422" r="17" fill="#639BFF" stroke="#14283b" strokeWidth="8" />
      </svg>
    </span>
  );
}
