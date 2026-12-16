import type { Locale } from "@/lib/i18n";
import { zhDocs } from "./content.zh";
import { enDocs } from "./content.en";
import { DOC_GROUPS, DOC_ORDER, isDocSlug, type DocGroupKey, type DocPage, type DocSlug } from "./types";

export { DOC_GROUPS, DOC_ORDER, isDocSlug };
export type { DocBlock, DocCard, DocGroupKey, DocPage, DocSection, DocSlug, DocTone } from "./types";

export function getDocs(locale: Locale): DocPage[] {
  return locale === "zh" ? zhDocs : enDocs;
}

export function getDoc(locale: Locale, slug: string): DocPage | undefined {
  return getDocs(locale).find((page) => page.slug === slug);
}

export function getDocsByGroup(locale: Locale, group: DocGroupKey): DocPage[] {
  return getDocs(locale).filter((page) => page.group === group);
}

export function getDocNeighbors(locale: Locale, slug: DocSlug): { prev: DocPage | null; next: DocPage | null } {
  const pages = getDocs(locale);
  const index = pages.findIndex((page) => page.slug === slug);
  return {
    prev: index > 0 ? pages[index - 1] : null,
    next: index >= 0 && index < pages.length - 1 ? pages[index + 1] : null,
  };
}
