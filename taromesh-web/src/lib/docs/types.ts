import type { IconName } from "@/components/icons";

export type DocTone = "info" | "tip" | "warn";

export type DocCard = {
  title: string;
  desc?: string;
  href: string;
  icon?: IconName;
  external?: boolean;
  badge?: string;
};

/** 文档正文的最小积木集合；由 DocBlocks 渲染，文案支持行内 `code`、**粗体**、[链接](href)。 */
export type DocBlock =
  | { type: "p"; text: string }
  | { type: "ul"; items: string[] }
  | { type: "ol"; items: string[] }
  | { type: "steps"; items: { title: string; text?: string }[] }
  | { type: "code"; lang?: string; title?: string; code: string }
  | { type: "table"; head: string[]; rows: string[][] }
  | { type: "note"; tone: DocTone; title?: string; text: string }
  | { type: "image"; src: string; alt: string; caption?: string }
  | { type: "cards"; items: DocCard[] };

export type DocSection = {
  /** 稳定的锚点 id（中英文一致，便于分享链接）。 */
  id: string;
  title: string;
  blocks: DocBlock[];
};

export type DocGroupKey = "guides" | "deploy";

export type DocPage = {
  slug: DocSlug;
  group: DocGroupKey;
  icon: IconName;
  title: string;
  summary: string;
  sections: DocSection[];
};

export type DocSlug =
  | "mesh"
  | "remote-desktop"
  | "publish"
  | "account"
  | "clients"
  | "server"
  | "web-server";

export const DOC_ORDER: readonly DocSlug[] = [
  "mesh",
  "remote-desktop",
  "publish",
  "account",
  "clients",
  "server",
  "web-server",
];

export const DOC_GROUPS: readonly DocGroupKey[] = ["guides", "deploy"];

export function isDocSlug(value: string): value is DocSlug {
  return (DOC_ORDER as readonly string[]).includes(value);
}
