// Post-build: write a per-route index.html with route-specific title,
// description, canonical, and OG/Twitter tags. The SPA still hydrates the same
// bundle — this is purely so crawlers and link unfurlers see the right metadata.
import { readFileSync, writeFileSync, mkdirSync } from "fs";
import { join, dirname } from "path";
import { fileURLToPath } from "url";
import { buildDocs } from "./docs-build";
import { siteCopy } from "./src/data/copy";
import { hero, sections as sec } from "./src/data/landing";

const dist = join(dirname(fileURLToPath(import.meta.url)), "dist");
let template = readFileSync(join(dist, "index.html"), "utf-8");
const SITE = "https://modgrad.com";

// Inline the stylesheet so there's no render-blocking CSS request (performance).
const cssLink = template.match(/<link rel="stylesheet"[^>]*href="([^"]+)"[^>]*>/);
if (cssLink) {
  const css = readFileSync(join(dist, cssLink[1].replace(/^\//, "")), "utf-8");
  template = template.replace(cssLink[0], `<style>${css}</style>`);
}

const esc = (s: string) => s.replace(/&/g, "&amp;").replace(/"/g, "&quot;");

function variant(title: string, desc: string, path: string): string {
  const url = SITE + path;
  const t = esc(title);
  const d = esc(desc);
  return template
    .replace(/<title>[\s\S]*?<\/title>/, `<title>${t}</title>`)
    .replace(/(<meta name="description" content=")[^"]*(")/, `$1${d}$2`)
    .replace(/(<link rel="canonical" href=")[^"]*(")/, `$1${url}$2`)
    .replace(/(<meta property="og:title" content=")[^"]*(")/, `$1${t}$2`)
    .replace(/(<meta property="og:description" content=")[^"]*(")/, `$1${d}$2`)
    .replace(/(<meta property="og:url" content=")[^"]*(")/, `$1${url}$2`)
    .replace(/(<meta name="twitter:title" content=")[^"]*(")/, `$1${t}$2`)
    .replace(/(<meta name="twitter:description" content=")[^"]*(")/, `$1${d}$2`);
}

function emit(path: string, html: string) {
  const dir = path === "/" ? dist : join(dist, path);
  if (path !== "/") mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, "index.html"), html);
  console.log(`  ${path}`);
}

const DEFAULT_DESC = siteCopy.description;

// home: also write the page text into <div id="app">, so crawlers and readers without
// JS get the copy. src/index.tsx clears the container before the app renders.
const h = esc;
const p = (t: string) => `<p>${h(t)}</p>`;
const homeBody =
  `<main data-prerender><h1>${h(hero.h1)}</h1><p>${h(hero.sub)}</p>` +
  `<p>${h(hero.stepGet)} <a href="${hero.primaryHref}">${h(hero.primary)}</a></p>` +
  `<p>${h(hero.stepRun)}</p><pre><code>${h(hero.run)}</code></pre><p>${h(hero.note)}</p>` +
  `<figure><img src="${hero.shot}" alt="${h(hero.shotAlt)}" width="1400" height="860"><figcaption>${h(hero.shotCaption)}</figcaption></figure>` +
  `<p><a href="${process.env.VITE_APP_URL || "https://app.modgrad.com"}/">${h(hero.secondary)}</a></p>` +
  `<h2>${h(sec.noAccount.h2)}</h2>${sec.noAccount.body.map(p).join("")}` +
  `<h2>${h(sec.browser.h2)}</h2>${sec.browser.body.map(p).join("")}` +
  `<h2>${h(sec.works.h2)}</h2><ul>${sec.works.items.map(([a, b]) => `<li><strong>${h(a)}</strong> ${h(b)}</li>`).join("")}</ul>` +
  `<h2>${h(sec.neurons.h2)}</h2>${sec.neurons.body.map(p).join("")}` +
  `<h2>${h(sec.pricing.h2)}</h2>${sec.pricing.body.map(p).join("")}` +
  `<h2>${h(sec.research.h2)}</h2>${sec.research.body.map(p).join("")}` +
  `<ul>${sec.research.links.map(([a, b]) => `<li><a href="${b}">${h(a)}</a></li>`).join("")}</ul>` +
  `<h2>${h(sec.status.h2)}</h2>${sec.status.body.map(p).join("")}</main>`;
emit("/", variant(siteCopy.title, DEFAULT_DESC, "/").replace('<div id="app"></div>', `<div id="app">${homeBody}</div>`));

// docs index
emit(
  "/docs",
  variant(
    "Documentation — modgrad",
    "modgrad documentation — architecture, the SDK crates, compute, and the runtime.",
    "/docs",
  ),
);

// play — interactive demo
emit(
  "/play",
  variant(
    "Watch it think — modgrad",
    "A small 8-region CTM brain looks at a maze image and predicts a 20-step route over its internal ticks, live in your browser. Nothing else plans or decides. It is early: it usually gets the first steps right and then drifts. Runs client-side via wasm.",
    "/play",
  ),
);

// community / contact
emit(
  "/contact",
  variant(
    "Community & contact — modgrad",
    "Ask questions in the open on GitHub Discussions, file issues, or get in touch about building on modgrad or funding where it's headed.",
    "/contact",
  ),
);

// one page per doc
const { pages } = buildDocs();
for (const p of pages) {
  emit(`/docs/${p.slug}`, variant(`${p.title} — modgrad`, p.description || DEFAULT_DESC, `/docs/${p.slug}`));
}

// sitemap.xml
const urls = ["/", "/play", "/contact", "/docs", ...pages.map((p) => `/docs/${p.slug}`)];
const sitemap =
  `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n` +
  urls.map((u) => `  <url><loc>${SITE}${u}</loc></url>`).join("\n") +
  `\n</urlset>\n`;
writeFileSync(join(dist, "sitemap.xml"), sitemap);

console.log(`prerendered ${pages.length + 4} routes + sitemap`);
