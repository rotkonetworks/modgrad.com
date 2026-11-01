// Post-build: write a per-route index.html with route-specific title,
// description, canonical, and OG/Twitter tags. The SPA still hydrates the same
// bundle — this is purely so crawlers and link unfurlers see the right metadata.
import { readFileSync, writeFileSync, mkdirSync } from "fs";
import { join, dirname } from "path";
import { fileURLToPath } from "url";
import { buildDocs, buildResearch, type DocPage } from "./docs-build";
import { redirects } from "./src/data/redirects";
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

const esc = (s: string) =>
  s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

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
  `<main data-prerender><h1>${h(hero.h1)}</h1>` +
  `<p>${h(hero.sub)} ${h(hero.source.pre)}<a href="${hero.source.href}">${h(hero.source.link)}</a>${h(hero.source.post)}</p>` +
  `<p>${h(hero.stepGet)} <a href="${hero.primaryHref}">${h(hero.primary)}</a></p>` +
  `<p>${h(hero.stepRun)}</p><pre><code>${h(hero.run)}</code></pre><p>${h(hero.note)}</p>` +
  `<figure><img src="${hero.shot}" alt="${h(hero.shotAlt)}" width="1400" height="860"><figcaption>${h(hero.shotCaption)}</figcaption></figure>` +
  `<p><a href="${process.env.VITE_APP_URL || "https://app.modgrad.com"}/">${h(hero.secondary)}</a></p>` +
  `<h2>${h(sec.noAccount.h2)}</h2>${sec.noAccount.body.map(p).join("")}` +
  `<h2>${h(sec.browser.h2)}</h2>${sec.browser.body.map(p).join("")}` +
  `<h2>${h(sec.works.h2)}</h2><ul>${sec.works.items.map(([a, b, c]) => `<li><strong><a href="${c}">${h(a)}</a></strong> ${h(b)}</li>`).join("")}</ul>` +
  `<h2>${h(sec.neurons.h2)}</h2>${sec.neurons.body.map(p).join("")}` +
  `<h2>${h(sec.pricing.h2)}</h2>${sec.pricing.body.map(p).join("")}` +
  `<h2>${h(sec.research.h2)}</h2>${sec.research.body.map(p).join("")}` +
  `<ul>${sec.research.links.map(([a, b]) => `<li><a href="${b}">${h(a)}</a></li>`).join("")}` +
  `<li><a href="${sec.research.source[1]}">${h(sec.research.source[0])}</a></li></ul>` +
  `<h2>${h(sec.status.h2)}</h2>${sec.status.body.map(p).join("")}` +
  `<p>${h(sec.status.source.pre)}<a href="${sec.status.source.href}">${h(sec.status.source.link)}</a>${h(sec.status.source.post)}</p>` +
  `<p><a href="${sec.status.issues[1]}">${h(sec.status.issues[0])}</a></p></main>`;
emit("/", variant(siteCopy.title, DEFAULT_DESC, "/").replace('<div id="app"></div>', `<div id="app">${homeBody}</div>`));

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

// docs and research: one page per markdown file, its text written into <div id="app"> as for
// the home page, and each collection's index (/docs, /research) as its first page.
const docBody = (p: DocPage) => `<main data-prerender><article>${p.html}</article></main>`;
const withBody = (html: string, p: DocPage) => html.replace('<div id="app"></div>', `<div id="app">${docBody(p)}</div>`);
const docs = buildDocs().pages;
const research = buildResearch().pages;
const indexDesc = {
  "/docs": "modgrad docs: track training runs on app.modgrad.com (wandb, HTTP, SSH, MCP, projects, limits) and the Rust SDK for Continuous Thought Machines.",
  "/research": "modgrad research: Continuous Thought Machines in Rust, memory, and a dated log of pre-registered results with their verdicts.",
};
const pagePaths: string[] = [];
for (const [base, pages, label] of [["/docs", docs, "Docs"], ["/research", research, "Research"]] as const) {
  // the index duplicates its first page (canonical points there), so it is not in the sitemap
  emit(base, withBody(variant(`${label} — modgrad`, indexDesc[base], `${base}/${pages[0].slug}`), pages[0]));
  for (const p of pages) {
    emit(`${base}/${p.slug}`, withBody(variant(`${p.title} — modgrad`, p.description || DEFAULT_DESC, `${base}/${p.slug}`), p));
    pagePaths.push(`${base}/${p.slug}`);
  }
}

// old docs URLs: a page that sends readers (and crawlers, via canonical) to the new home
for (const [from, to] of Object.entries(redirects)) {
  const target = to.split("#")[0];
  const html = variant("Moved — modgrad", DEFAULT_DESC, target)
    .replace("</head>", `<meta http-equiv="refresh" content="0; url=${esc(to)}"><meta name="robots" content="noindex"></head>`)
    .replace('<div id="app"></div>', `<div id="app"><main data-prerender><p>This page moved to <a href="${esc(to)}">${esc(to)}</a>.</p></main></div>`);
  emit(from, html);
}

// sitemap.xml
const urls = ["/", "/play", "/contact", ...pagePaths];
const sitemap =
  `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n` +
  urls.map((u) => `  <url><loc>${SITE}${u}</loc></url>`).join("\n") +
  `\n</urlset>\n`;
writeFileSync(join(dist, "sitemap.xml"), sitemap);

console.log(`prerendered ${pagePaths.length + 5} routes, ${Object.keys(redirects).length} redirects + sitemap`);
