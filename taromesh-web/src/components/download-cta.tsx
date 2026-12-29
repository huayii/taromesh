"use client";

import { useRouter } from "next/navigation";
import { Icon } from "@/components/icons";
import { buildDownloadTarget } from "@/lib/client-platform";

export function DownloadCta({
  label,
  className,
  showIcon = false,
}: {
  label: string;
  className?: string;
  showIcon?: boolean;
}) {
  const router = useRouter();
  const handleClick = async (event: React.MouseEvent<HTMLAnchorElement>) => {
    if (
      event.defaultPrevented ||
      event.button !== 0 ||
      event.metaKey ||
      event.ctrlKey ||
      event.shiftKey ||
      event.altKey
    ) {
      return;
    }
    event.preventDefault();
    router.push(await buildDownloadTarget());
  };

  return (
    <a href="/download" onClick={handleClick} className={className}>
      {showIcon && <Icon name="download" className="h-4 w-4" />}
      {label}
    </a>
  );
}
