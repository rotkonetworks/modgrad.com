import * as docs from "virtual:docs";
import * as research from "virtual:research";
import type { DocPage, DocSection } from "virtual:docs";

export type { DocPage, DocSection };

/** A page collection and the URL it is served under: /docs (the tracker and the Rust SDK)
 *  and /research (overview and results). */
export type Collection = { base: string; label: string; pages: DocPage[]; sections: DocSection[] };

export const collections = {
  docs: { base: "/docs", label: "Docs", pages: docs.pages, sections: docs.sections },
  research: { base: "/research", label: "Research", pages: research.pages, sections: research.sections },
} satisfies Record<string, Collection>;

export function getPage(c: Collection, slug: string | undefined): DocPage | undefined {
  if (!slug) return c.pages[0];
  return c.pages.find((p) => p.slug === slug);
}

export function adjacent(c: Collection, slug: string): { prev?: DocPage; next?: DocPage } {
  const i = c.pages.findIndex((p) => p.slug === slug);
  if (i === -1) return {};
  return { prev: c.pages[i - 1], next: c.pages[i + 1] };
}
