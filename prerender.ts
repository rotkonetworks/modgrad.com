// Post-build: write a per-route index.html with route-specific title,
// description, canonical, and OG/Twitter tags. The SPA still hydrates the same
// bundle — this is purely so crawlers and link unfurlers see the right metadata.
import { readFileSync, writeFileSync, mkdirSync } from "fs";
import { join, dirname } from "path";
import { fileURLToPath } from "url";
import { buildDocs, buildResearch, type DocPage } from "./docs-build";
import { redirects } from "./src/data/redirects";
import { siteCopy } from "./src/data/copy";
import { evidence, hero, open, status, track } from "./src/data/landing";
import { DEMOS_DESCRIPTION, DEMOS_INTRO, demos, listedDemos } from "./src/demos/registry";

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
  `<main data-prerender><h1>${h(hero.h1Start + hero.h1Accent)}</h1>${p(hero.sub)}` +
  `<p><a href="${hero.primaryHref}">${h(hero.primary)}</a> · <a href="${hero.exploreHref}">${h(hero.explore)}</a> · <a href="${hero.secondaryHref}">${h(hero.secondary)}</a></p>` +
  `<h2 id="${track.id}">${h(track.h2)}</h2>${p(track.sub)}` +
  `<p><a href="${track.primaryHref}">${h(track.primary)}</a></p>` +
  `<pre><code>${h(track.run)}</code></pre>${p(track.note)}` +
  `<figure><img src="${track.shot}" alt="${h(track.shotAlt)}" width="1400" height="860"><figcaption>${h(track.shotCaption)}</figcaption></figure>` +
  `<ul>${track.works.map(([a, b, c]) => `<li><strong><a href="${c}">${h(a)}</a></strong> ${h(b)}</li>`).join("")}</ul>` +
  track.details.map(p).join("") +
  `<h2>${h(evidence.h2)}</h2>${p(evidence.sub)}` +
  evidence.cards.map((c) => `<h3>${h(c.title)}</h3>${p(c.body)}<p><a href="${c.href}">${h(c.link)}</a></p>`).join("") +
  `<h2>${h(open.h2)}</h2>${p(open.body)}<p><a href="${open.link[1]}">${h(open.link[0])}</a></p>` +
  `<h2>${h(status.h2)}</h2>${p(status.body)}` +
  `<p><a href="${status.issues[1]}">${h(status.issues[0])}</a></p></main>`;
emit("/", variant(siteCopy.title, DEFAULT_DESC, "/").replace('<div id="app"></div>', `<div id="app">${homeBody}</div>`));

// demos: the hub and one page per demo, their text written into <div id="app"> as for the home page
const withText = (html: string, body: string) => html.replace('<div id="app"></div>', `<div id="app"><main data-prerender>${body}</main></div>`);
const hubDesc = DEMOS_DESCRIPTION;
emit(
  "/demos",
  withText(
    variant("Demos — modgrad", hubDesc, "/demos"),
    `<h1>Our models, running in your browser.</h1>${p(DEMOS_INTRO)}` +
      listedDemos().map((d) => `<h2><a href="/demos/${d.slug}">${h(d.title)}</a></h2>${p(d.line)}${p(`${d.number}: ${d.numberNote}`)}`).join("") +
      `<h2><a href="https://warlok.xyz/?boss=cmm">Play against our strongest CMM</a></h2>` +
      p("Fight our top zero-guardrail Continuous Memory Machine (v4_cmm/gen07) live in WebAssembly inside Warlok, a 240 Hz arena fighter.") +
      p("418 KB: #1 of 84 entrants (1329 True MMR, 49.5% FFA WR across 6,600 rounds; int8 .wlcm8 in browser WASM)."),
  ),
);
for (const d of demos) {
  const html = withText(variant(`${d.title} — modgrad`, d.description, `/demos/${d.slug}`), `<h1>${h(d.title)}</h1>${d.text.map(p).join("")}`);
  // an unlisted demo stays reachable by its URL but is kept out of search results
  emit(`/demos/${d.slug}`, d.listed ? html : html.replace("</head>", `<meta name="robots" content="noindex">\n</head>`));
}

// community / contact
emit(
  "/contact",
  variant(
    "Community & contact — modgrad",
    "Ask questions on GitHub Discussions, file issues, or write to us about building on modgrad or funding it.",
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
// unlisted demos (reachable by URL only) are left out of the sitemap
const urls = ["/", "/demos", ...listedDemos().map((d) => `/demos/${d.slug}`), "/contact", ...pagePaths];
const sitemap =
  `<?xml version="1.0" encoding="UTF-8"?>\n<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n` +
  urls.map((u) => `  <url><loc>${SITE}${u}</loc></url>`).join("\n") +
  `\n</urlset>\n`;
writeFileSync(join(dist, "sitemap.xml"), sitemap);

console.log(`prerendered ${pagePaths.length + 8} routes, ${Object.keys(redirects).length} redirects + sitemap`);
