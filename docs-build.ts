// Build-time docs pipeline. Reads a collection of markdown pages (src/docs/*.md: the
// tracker docs at /docs; src/research/*.md: the research pages at /research), parses
// frontmatter, renders HTML with markdown-it, injects heading ids + a table of contents.
// Shared by the Vite virtual-module plugin (dev/build) and prerender.ts (SEO).
import { readFileSync, readdirSync } from "fs";
import { join, dirname } from "path";
import { fileURLToPath } from "url";
import MarkdownIt from "markdown-it";

const ROOT = dirname(fileURLToPath(import.meta.url));

/** The two page collections: their source directory and their URL base. */
export const COLLECTIONS = {
  docs: { dir: join(ROOT, "src/docs"), base: "/docs" },
  research: { dir: join(ROOT, "src/research"), base: "/research" },
} as const;
export type Collection = keyof typeof COLLECTIONS;

const md = new MarkdownIt({ html: false, linkify: true, typographer: true });
// only link text that carries its scheme: a bare "app.modgrad.com" would become http://
md.linkify.set({ fuzzyLink: false });

// ```figure <name> fences become an interactive-figure slot: the fence body is the caption
// (inline markdown), written into the static HTML; src/pages/Docs.tsx mounts the figure
// component <name> into the slot when it scrolls near the viewport (lazy chunk).
const defaultFence = md.renderer.rules.fence!;
md.renderer.rules.fence = (tokens, idx, options, env, self) => {
  const t = tokens[idx];
  const m = t.info.trim().match(/^figure\s+([a-z0-9-]+)$/);
  if (!m) return defaultFence(tokens, idx, options, env, self);
  return (
    `<figure class="note-fig" data-figure="${m[1]}">` +
    `<div class="note-fig-slot" style="min-height:300px"></div>` +
    `<figcaption>${md.renderInline(t.content.trim())}</figcaption></figure>\n`
  );
};

export type TocItem = { level: number; text: string; id: string };
export type DocPage = {
  slug: string;
  title: string;
  section: string;
  order: number;
  description: string;
  html: string;
  toc: TocItem[];
};
export type DocSection = { title: string; pages: { slug: string; title: string }[] };

function slugify(s: string): string {
  return s
    .toLowerCase()
    .replace(/<[^>]+>/g, "")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/(^-|-$)/g, "");
}

function parseFrontmatter(raw: string): { meta: Record<string, string>; body: string } {
  if (!raw.startsWith("---")) return { meta: {}, body: raw };
  const end = raw.indexOf("\n---", 3);
  if (end === -1) return { meta: {}, body: raw };
  const block = raw.slice(3, end).trim();
  const body = raw.slice(end + 4).replace(/^\s*\n/, "");
  const meta: Record<string, string> = {};
  for (const line of block.split("\n")) {
    const i = line.indexOf(":");
    if (i === -1) continue;
    meta[line.slice(0, i).trim()] = line.slice(i + 1).trim().replace(/^["']|["']$/g, "");
  }
  return { meta, body };
}

function render(body: string): { html: string; toc: TocItem[] } {
  const toc: TocItem[] = [];
  let html = md.render(body);
  html = html.replace(/<h([23])>([\s\S]*?)<\/h\1>/g, (_m, lvl, inner) => {
    const text = inner.replace(/<[^>]+>/g, "").trim();
    const id = slugify(text);
    toc.push({ level: Number(lvl), text, id });
    return `<h${lvl} id="${id}">${inner}</h${lvl}>`;
  });
  // Wide tables scroll sideways inside their own box on narrow screens (the page body does not scroll).
  html = html.replace(/<table>/g, '<div class="table-scroll"><table>').replace(/<\/table>/g, "</table></div>");
  return { html, toc };
}

export function buildCollection(c: Collection): { pages: DocPage[]; sections: DocSection[] } {
  const dir = COLLECTIONS[c].dir;
  const files = readdirSync(dir).filter((f) => f.endsWith(".md"));
  const pages: DocPage[] = files.map((file) => {
    const raw = readFileSync(join(dir, file), "utf-8");
    const { meta, body } = parseFrontmatter(raw);
    const { html, toc } = render(body);
    return {
      slug: file.replace(/\.md$/, ""),
      title: meta.title ?? file,
      section: meta.section ?? "Docs",
      order: Number(meta.order ?? 999),
      description: meta.description ?? "",
      html,
      toc,
    };
  });

  pages.sort((a, b) => a.order - b.order);

  const sections: DocSection[] = [];
  for (const p of pages) {
    let sec = sections.find((s) => s.title === p.section);
    if (!sec) {
      sec = { title: p.section, pages: [] };
      sections.push(sec);
    }
    sec.pages.push({ slug: p.slug, title: p.title });
  }

  return { pages, sections };
}

export const buildDocs = () => buildCollection("docs");
export const buildResearch = () => buildCollection("research");
