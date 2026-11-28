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

export function Logo({ className }: { className?: string }) {
  return (
    <span
      className={
        "grid place-items-center rounded-xl bg-gradient-to-br from-brand-500 to-accent-500 text-[#fff] shadow-glow " +
        (className ?? "h-9 w-9")
      }
    >
      <svg viewBox="0 0 24 24" fill="none" className="h-5 w-5" aria-hidden="true">
        <path
          d="M12 3v4 M6 21v-3a2 2 0 0 1 2-2h8a2 2 0 0 1 2 2v3 M12 7a2.5 2.5 0 1 0 0 5 2.5 2.5 0 0 0 0-5Z"
          stroke="currentColor"
          strokeWidth={1.8}
          strokeLinecap="round"
          strokeLinejoin="round"
        />
      </svg>
    </span>
  );
}
