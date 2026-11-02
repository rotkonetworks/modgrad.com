// Chase replay drawing: one question's pointer attention as a tick x line grid (rows top to bottom
// in tick order), the hop-1 / hop-2 / fed columns tagged, masked (visited) cells hatched, each
// row's top line ringed; and the selected tick's attention as bars over the lines.
import { h, svgEl, showTip, hideTip } from '@/lib/dom';
import { fmt } from '@/lib/fmt';
import { colorScale } from '@/lib/color';
import { colorBar } from '@/charts/scene';
import { type ChaseKind, row, top, hopsOf, visited } from '@/logic/chase';

export interface ChaseOpts {
  title: string; d: ChaseKind; q: number; ticks: number[];
  /** selected row */
  k: number;
  /** mark visited lines as masked from the second row on */
  masked: boolean;
  /** colour by log10 of the score (floor 1e-6) instead of linearly over [0, 1] */
  log: boolean;
  onPick?: (k: number) => void;
}

const LOG_FLOOR = -6;
/** a column's role, its tag and colour token */
export function roles(d: ChaseKind, q: number): Map<number, { tag: string; color: string; name: string }[]> {
  const hp = hopsOf(d, q), m = new Map<number, { tag: string; color: string; name: string }[]>();
  const add = (l: number, tag: string, color: string, name: string) => { if (l >= 0) m.set(l, [...(m.get(l) || []), { tag, color, name }]); };
  add(hp.hop1, 'h1', '--c3', 'hop 1');
  add(hp.hop2, 'h2', '--c2', 'hop 2');
  add(hp.fed, 'fed', '--c4', 'fed');
  return m;
}

export function chaseGrid(parent: Element, o: ChaseOpts): HTMLDivElement {
  const { d, q } = o;
  const nk = d.nk, nl = d.nl;
  const W = 540, L = 62, R = 130, T = 34, cw = (W - L - R) / nl, ch = 26, H = T + nk * ch + 26;
  const panel = h('div', { class: 'panel' }, parent);
  h('div', { class: 'ptitle' }, panel, o.title);
  const svg = svgEl('svg', { viewBox: `0 0 ${W} ${H}`, role: 'img', 'aria-label': o.title }, panel);
  const pid = 'hatch' + Math.random().toString(36).slice(2, 8);
  const pat = svgEl('pattern', { id: pid, width: 5, height: 5, patternUnits: 'userSpaceOnUse', patternTransform: 'rotate(45)' }, svgEl('defs', {}, svg));
  svgEl('line', { x1: 0, y1: 0, x2: 0, y2: 5, style: 'stroke:var(--miss);stroke-width:1.2' }, pat);
  const sc = o.log ? colorScale(LOG_FLOOR, 0) : colorScale(0, 1);
  const val = (v: number) => (o.log ? Math.max(LOG_FLOOR, Math.log10(Math.max(v, 1e-30))) : v);
  const rl = roles(d, q), vis = o.masked ? new Set(visited(d, q)) : new Set<number>();
  const lab = svgEl('g', { style: 'font:10px var(--mono);fill:var(--ink)' }, svg);
  const text = (x: number, y: number, s: string, style = '', anchor = 'middle') => { const e = svgEl('text', { x, y, 'text-anchor': anchor, style }, lab); e.textContent = s; return e; };
  // column heads: line index, and the role tags above it
  for (let l = 0; l < nl; l++) {
    const x = L + (l + 0.5) * cw;
    text(x, T - 4, String(l), 'fill:var(--muted)');
    (rl.get(l) || []).forEach((r, i) => text(x, T - 15 - i * 10, r.tag, `font-weight:600;fill:var(${r.color})`));
  }
  text(L - 6, T - 4, 'line', 'fill:var(--muted)', 'end');
  const g = svgEl('g', { 'shape-rendering': 'crispEdges' }, svg);
  for (let k = 0; k < nk; k++) {
    const s = row(d, q, k), t = top(s), y = T + k * ch;
    for (let l = 0; l < nl; l++) {
      const masked = k > 0 && vis.has(l);
      const c = sc(val(s[l]));
      const r = svgEl('rect', { x: L + l * cw, y, width: cw + 0.3, height: ch + 0.3, style: masked ? `fill:url(#${pid})` : `fill:${c}` }, g);
      const tags = (rl.get(l) || []).map((x) => x.name).join(', ');
      r.addEventListener('mousemove', (ev) => showTip(ev, `tick ${o.ticks[k]}, line ${l}${tags ? ' (' + tags + ')' : ''}\nattention ${s[l] === 0 ? '0' : fmt(s[l])}${masked ? '\nmasked: visited' : ''}${l === t ? '\ntop of this tick' : ''}`));
      r.addEventListener('mouseleave', hideTip);
      if (o.onPick) { const pick = o.onPick, kk = k; r.style.cursor = 'pointer'; r.addEventListener('click', () => pick(kk)); }
    }
    // the row's top line: a ring in the hop-2 colour when it is hop 2, else ink
    const hit = t === hopsOf(d, q).hop2;
    svgEl('rect', { x: L + t * cw + 2, y: y + 2, width: cw - 4, height: ch - 4, style: `fill:none;stroke:var(${hit ? '--c2' : '--ink'});stroke-width:2;pointer-events:none` }, svg);
    text(L - 6, y + ch / 2 + 3, `tick ${o.ticks[k]}`, k === o.k ? 'font-weight:600' : 'fill:var(--muted)', 'end');
    const hp = hopsOf(d, q);
    const tag = t === hp.hop2 ? 'hop 2' : t === hp.hop1 ? 'hop 1' : t === hp.fed ? 'fed' : `line ${t}`;
    text(W - R + 6, y + ch / 2 + 3, `top ${tag}${hit ? ' ✓' : ''}`, `fill:var(${hit ? '--c2' : '--muted'})`, 'start');
  }
  // the role columns framed, the selected row in the accent
  for (const [l, rs] of rl) svgEl('rect', { x: L + l * cw + 0.5, y: T + 0.5, width: cw - 1, height: nk * ch - 1, style: `fill:none;stroke:var(${rs[rs.length - 1].color});stroke-width:1;stroke-dasharray:3 2;pointer-events:none` }, svg);
  svgEl('rect', { x: L - 0.5, y: T + o.k * ch - 0.5, width: nl * cw + 1, height: ch + 1, style: 'fill:none;stroke:var(--accent);stroke-width:2;pointer-events:none' }, svg);
  svgEl('rect', { x: L + 0.5, y: T + 0.5, width: nl * cw - 1, height: nk * ch - 1, style: 'fill:none;stroke:var(--frame);stroke-width:1;pointer-events:none', 'shape-rendering': 'crispEdges' }, svg);
  colorBar(svg, W - 40, T, 8, Math.min(nk * ch, 120), sc, '');
  const key = h('div', { class: 'sub' }, panel);
  key.textContent = `${o.log ? 'colour log10 attention (floor 1e-6)' : 'colour attention 0..1'}; ring = top line of the tick; ${o.masked ? 'hatched = masked (visited) from the second row on' : 'no visited mask in this run'}`;
  return panel;
}

/** the selected tick's attention per line as bars, roles coloured, masked lines hatched */
export function chaseBars(parent: Element, o: ChaseOpts): HTMLDivElement {
  const { d, q } = o;
  const nl = d.nl, s = row(d, q, o.k), t = top(s);
  const W = 540, H = 150, L = 62, R = 130, T = 10, B = 22, pw = W - L - R, ph = H - T - B, bw = pw / nl;
  const panel = h('div', { class: 'panel' }, parent);
  h('div', { class: 'ptitle' }, panel, `${o.title}: tick ${o.ticks[o.k]}`);
  const svg = svgEl('svg', { viewBox: `0 0 ${W} ${H}`, role: 'img', 'aria-label': `attention per line at tick ${o.ticks[o.k]}` }, panel);
  const pid = 'hatch' + Math.random().toString(36).slice(2, 8);
  const pat = svgEl('pattern', { id: pid, width: 5, height: 5, patternUnits: 'userSpaceOnUse', patternTransform: 'rotate(45)' }, svgEl('defs', {}, svg));
  svgEl('line', { x1: 0, y1: 0, x2: 0, y2: 5, style: 'stroke:var(--miss);stroke-width:1.2' }, pat);
  const rl = roles(d, q), vis = o.masked && o.k > 0 ? new Set(visited(d, q)) : new Set<number>();
  const Y = (v: number) => T + ph - Math.max(0, Math.min(1, v)) * ph;
  const lab = svgEl('g', { style: 'font:10px var(--mono);fill:var(--ink)' }, svg);
  for (const v of [0, 0.5, 1]) {
    svgEl('line', { x1: L, x2: L + pw, y1: Y(v), y2: Y(v), style: 'stroke:var(--grid);stroke-width:0.6' }, svg);
    const e = svgEl('text', { x: L - 4, y: Y(v) + 3, 'text-anchor': 'end', style: 'fill:var(--muted)' }, lab); e.textContent = String(v);
  }
  for (let l = 0; l < nl; l++) {
    const x = L + l * bw + 2, w = bw - 4, r = rl.get(l);
    const color = r ? `var(${r[r.length - 1].color})` : 'var(--seq-hi)';
    const bar = vis.has(l)
      ? svgEl('rect', { x, y: T, width: w, height: ph, style: `fill:url(#${pid});opacity:.6` }, svg)
      : svgEl('rect', { x, y: Y(s[l]), width: w, height: Math.max(0.5, T + ph - Y(s[l])), style: `fill:${color};opacity:${r ? 1 : 0.55}` }, svg);
    bar.addEventListener('mousemove', (ev) => showTip(ev, `line ${l}${r ? ' (' + r.map((x) => x.name).join(', ') + ')' : ''}\nattention ${s[l] === 0 ? '0' : fmt(s[l])}${vis.has(l) ? '\nmasked: visited' : ''}`));
    bar.addEventListener('mouseleave', hideTip);
    const e = svgEl('text', { x: x + w / 2, y: H - 8, 'text-anchor': 'middle', style: l === t ? 'font-weight:600' : 'fill:var(--muted)' }, lab);
    e.textContent = (r ? r.map((z) => z.tag).join('/') : String(l));
  }
  svgEl('line', { x1: L, x2: L + pw, y1: T + ph, y2: T + ph, style: 'stroke:var(--frame);stroke-width:1' }, svg);
  const hp = hopsOf(d, q);
  const e = svgEl('text', { x: W - R + 6, y: T + 12, style: `font:11px var(--mono);fill:var(${t === hp.hop2 ? '--c2' : '--ink'})` }, svg);
  e.textContent = `top: line ${t}`;
  const e2 = svgEl('text', { x: W - R + 6, y: T + 26, style: 'font:10px var(--mono);fill:var(--muted)' }, svg);
  e2.textContent = `p(hop 2) ${fmt(s[hp.hop2])}`;
  return panel;
}
