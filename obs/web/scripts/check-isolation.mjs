#!/usr/bin/env node
// The build-time guard for cross-origin isolation (design docs/design/obs-client-side.md §4.3):
// the dashboard is served with COEP `require-corp`, which blocks every cross-origin subresource
// that is not opted in, so a build that references one is a page that loses something at run time
// (CSP `connect-src 'self'` already refuses the fetches). This scans the built dist for
// references to another origin in subresource contexts and exits 1 on any:
//   * HTML (and tag strings inside JS: Solid compiles JSX to them): script/link/img/iframe/source/
//     video/audio/object/embed/track with an absolute http(s) or protocol-relative src/href/data/poster
//   * CSS: url(<absolute>) and @import <absolute>
//   * JS: fetch / importScripts / new Worker / SharedWorker / EventSource / WebSocket / sendBeacon /
//     import() / new URL / XMLHttpRequest.open with an absolute literal, and .src/.href = "<absolute>"
//     or setAttribute('src'|'href', "<absolute>")
// Links a user follows (<a href>) are navigation, not subresources, and are left alone. A URL built
// at run time cannot be seen here; the CSP covers that.
//
//   node scripts/check-isolation.mjs [dist]      (default: dist next to this script's package)
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { dirname, extname, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const ABS = String.raw`(?:(?:https?|wss?):)?\/\/(?!\/)[^\s"'\`)<>]+`; // http(s)/ws(s) or protocol-relative
const RULES = [
  { name: 'tag', re: new RegExp(String.raw`<(?:script|link|img|iframe|frame|source|video|audio|object|embed|track|input)\b[^>]*?\b(?:src|href|data|poster)\s*=\s*["']?\s*(${ABS})`, 'gi') },
  { name: 'css url', re: new RegExp(String.raw`url\(\s*["']?\s*(${ABS})`, 'gi') },
  { name: 'css import', re: new RegExp(String.raw`@import\s+(?:url\(\s*)?["']\s*(${ABS})`, 'gi') },
  { name: 'call', re: new RegExp(String.raw`\b(?:fetch|importScripts|Worker|SharedWorker|EventSource|WebSocket|sendBeacon|import|URL)\s*\(\s*["'\`]\s*(${ABS})`, 'g') },
  { name: 'xhr', re: new RegExp(String.raw`\.open\(\s*["'][A-Za-z]+["']\s*,\s*["'\`]\s*(${ABS})`, 'g') },
  { name: 'assign', re: new RegExp(String.raw`\.(?:src|href|data|poster)\s*=\s*["'\`]\s*(${ABS})`, 'g') },
  { name: 'setAttribute', re: new RegExp(String.raw`setAttribute\(\s*["'](?:src|href|data|poster)["']\s*,\s*["'\`]\s*(${ABS})`, 'g') },
];

/** the cross-origin references in `text`: [{rule, url, at}] */
export function scan(text) {
  const out = [];
  for (const { name, re } of RULES) {
    re.lastIndex = 0;
    for (let m; (m = re.exec(text)); ) out.push({ rule: name, url: m[1], at: m.index });
  }
  return out;
}

// the scanner must catch what it claims to, and pass the app's own references
function selfTest() {
  const bad = [
    '<script src="https://cdn.example.com/x.js"></script>',
    '<link rel="stylesheet" href="//fonts.example.com/css">',
    '<img src=http://img.example.com/a.png>',
    '<iframe src="https://e.example.com"></iframe>',
    'const t=`<video poster="https://e.example.com/p.jpg"></video>`',
    'body{background:url(https://e.example.com/b.png)}', '@import "https://e.example.com/a.css";',
    'fetch("https://api.example.com/x")', 'fetch(`https://api.example.com/x`)', 'new Worker("https://e.example.com/w.js")',
    'new EventSource("//e.example.com/s")', 'import("https://e.example.com/m.js")', 'new WebSocket("wss://e.example.com")',
    'x.open("GET","https://e.example.com/x")', 'img.src = "https://e.example.com/a.png"', 'el.setAttribute("src","http://e.example.com/a")',
    'navigator.sendBeacon("https://e.example.com/b", d)',
  ];
  const good = [
    '<a href="https://zafu.pro" target="_blank">Install</a>', '<script type="module" src="./assets/index.js"></script>', '<link rel="stylesheet" href="./assets/a.css">',
    'fetch("api/index")', 'new Worker(new URL("./w.js",import.meta.url),{type:"module"})', 'import("./x.js")', 'body{background:url(data:image/png;base64,AAAA)}',
    'document.createElementNS("http://www.w3.org/2000/svg","svg")', 'xmlns="http://www.w3.org/2000/svg"', 'new URL(u, location.href)', 'a.href = "#top"', 'fetch(url)',
  ];
  for (const t of bad) if (!scan(t).length) throw new Error('self-test: missed ' + t);
  for (const t of good) { const h = scan(t); if (h.length) throw new Error('self-test: flagged ' + t + ' as ' + JSON.stringify(h)); }
}

function files(dir) {
  const out = [];
  for (const n of readdirSync(dir)) {
    const p = join(dir, n);
    if (statSync(p).isDirectory()) out.push(...files(p)); else out.push(p);
  }
  return out;
}

function main() {
  selfTest();
  const dist = resolve(process.argv[2] || join(dirname(fileURLToPath(import.meta.url)), '..', 'dist'));
  const TEXT = new Set(['.html', '.htm', '.js', '.mjs', '.css', '.svg']);
  let seen = 0;
  const hits = [];
  for (const f of files(dist)) {
    if (!TEXT.has(extname(f))) continue;
    seen++;
    for (const h of scan(readFileSync(f, 'utf8'))) hits.push(`${relative(dist, f)}: ${h.rule} -> ${h.url}`);
  }
  if (!seen) { console.error(`check-isolation: no html/js/css under ${dist} (build first)`); process.exit(2); }
  if (hits.length) {
    console.error(`check-isolation: ${hits.length} cross-origin subresource reference${hits.length === 1 ? '' : 's'} in ${dist}:\n  ` + hits.join('\n  '));
    process.exit(1);
  }
  console.log(`check-isolation: ok (${seen} files under ${dist}, no cross-origin subresources)`);
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) main();
