import Link from "next/link";
import { SITE, githubBase, githubReleaseUrl } from "@/lib/site-config";

/**
 * 文档正文的最小行内 Markdown：**粗体**、`code`、[文字](链接)。
 * 链接支持两个动态占位：releases-link → 发布页，issues-link → GitHub Issues。
 */
const TOKEN = /(\*\*[^*]+\*\*|`[^`]+`|\[[^\]]+\]\([^)]+\))/g;

function resolveHref(raw: string): { href: string; external: boolean } {
  if (raw === "releases-link") return { href: githubReleaseUrl(SITE.repo), external: true };
  if (raw === "issues-link") return { href: `${githubBase(SITE.repo)}/issues`, external: true };
  return { href: raw, external: /^(https?:|mailto:)/i.test(raw) };
}

const LINK_CLASS =
  "font-medium text-brand-300 underline decoration-brand-400/40 underline-offset-4 transition hover:text-brand-200";

export function Inline({ text }: { text: string }) {
  const parts = text.split(TOKEN).filter((part) => part.length > 0);
  return (
    <>
      {parts.map((part, index) => {
        if (part.startsWith("**") && part.endsWith("**")) {
          return (
            <strong key={index} className="font-semibold text-white">
              {part.slice(2, -2)}
            </strong>
          );
        }
        if (part.startsWith("`") && part.endsWith("`")) {
          return (
            <code
              key={index}
              className="rounded-md bg-white/[0.08] px-1.5 py-0.5 font-mono text-[0.85em] text-brand-200 ring-1 ring-inset ring-white/10"
            >
              {part.slice(1, -1)}
            </code>
          );
        }
        const link = /^\[([^\]]+)\]\(([^)]+)\)$/.exec(part);
        if (link) {
          const { href, external } = resolveHref(link[2]);
          return external ? (
            <a key={index} href={href} target="_blank" rel="noreferrer" className={LINK_CLASS}>
              {link[1]}
            </a>
          ) : (
            <Link key={index} href={href} className={LINK_CLASS}>
              {link[1]}
            </Link>
          );
        }
        return <span key={index}>{part}</span>;
      })}
    </>
  );
}
