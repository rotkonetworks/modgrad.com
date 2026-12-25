// Prime Intellect / 3dobsmodgrad.mp4 dual-mode 3D obsidian ridge visualizer.
// Supports smooth animated morph between:
//   - LOSS CURVE: lush stippled monochrome wavefield + floating glowing blue mean curve + cross-section scrub
//   - LOSS DISTRIBUTIONS: inverted LOWER LOSS -> KDE mountain ridges + floor iso-loss grid + glowing mean floor track
import { h, svgEl, showTip, hideTip } from '@/lib/dom';
import { fmt, fmtTick } from '@/lib/fmt';
import type { Trace } from '@/logic/types';

export interface Ridge3DOpts {
  title: string;
  xs: number[];            // length T (steps / tokens / days)
  slices: number[][];      // S x T matrix (index 0 = front, S-1 = back)
  sliceLabels?: string[];  // length S
  sliceColors?: string[];  // optional CSS color per slice
  mean?: number[];         // length T (computed across finite slices if omitted)
  xlabel?: string;
  ylabel?: string;
  zlabel?: string;
  ylog?: boolean;
  H?: number;
  onpick?: (xIdx: number, sliceIdx: number) => void;
}

export interface RidgeData {
  xs: number[];
  slices: number[][];
  sliceLabels: string[];
  sliceColors?: string[];
  mean: number[];
}

const ACCENT_BLUE = '#6ea8ff';
const OBSIDIAN = '#07080a';
const OBSIDIAN_UNDER = 'rgba(7,8,10,0.72)';
const D_VIS = 56;
const KDE_BINS = 64;

const DEFAULT_AZ = 22;
const DEFAULT_EL = 22;
const DEFAULT_CAM_ZOOM = 1;
const MIN_EL = -85;
const MAX_EL = 85;
const MIN_CAM_ZOOM = 0.45;
const MAX_CAM_ZOOM = 4.5;

const CAM_PRESETS: { id: string; label: string; az: number; el: number; title: string }[] = [
  { id: 'iso', label: 'ISO', az: 22, el: 22, title: 'Isometric 3D view' },
  { id: 'side', label: 'SIDE', az: 84, el: 12, title: 'Side profile view' },
  { id: 'top', label: 'TOP', az: 0, el: 82, title: 'Top-down view' },
  { id: 'back', label: 'BACK', az: -158, el: 22, title: 'Rear 3D view' },
];

function clamp(v: number, lo: number, hi: number): number {
  return Math.max(lo, Math.min(hi, v));
}

function shortestAzDelta(fromDeg: number, toDeg: number): number {
  let d = ((toDeg - fromDeg) % 360 + 540) % 360 - 180;
  if (d < -180) d += 360;
  return d;
}

function readableAngle(dx: number, dy: number): number {
  let ang = Math.atan2(dy, dx);
  if (ang > Math.PI * 0.5) ang -= Math.PI;
  else if (ang <= -Math.PI * 0.5) ang += Math.PI;
  return ang;
}

interface ProjPt {
  x: number;
  y: number;
  depth: number;
  scale: number;
}

interface Camera3D {
  fx: number; fy: number; fz: number;
  rx: number; ry: number; rz: number;
  ux: number; uy: number; uz: number;
  proj: (u: number, d: number, hv: number) => ProjPt;
  projPt: (u: number, d: number, hv: number) => [number, number];
}

function makeCamera(
  azDeg: number,
  elDeg: number,
  camZoom: number,
  panX: number,
  panY: number,
  W: number,
  H: number,
  sx: number,
  sy: number,
  sz: number,
): Camera3D {
  const az = (azDeg * Math.PI) / 180;
  const el = (elDeg * Math.PI) / 180;
  const cosEl = Math.cos(el), sinEl = Math.sin(el);
  const cosAz = Math.cos(az), sinAz = Math.sin(az);
  const fx = cosEl * sinAz, fy = sinEl, fz = cosEl * cosAz;
  const rx = cosAz, ry = 0, rz = -sinAz;
  const ux = -sinEl * sinAz, uy = cosEl, uz = -sinEl * cosAz;
  const camDist = 3.8;
  const focal = Math.min(W * 0.78, H * 1.18) * camZoom * 1.12;
  const cx0 = W * 0.5 + panX;
  const cy0 = H * 0.53 + panY;

  const proj = (u: number, d: number, hv: number): ProjPt => {
    const wx = (u - 0.5) * sx;
    const wy = (hv - 0.42) * sy;
    const wz = (0.5 - d) * sz;
    const cx = wx * rx + wy * ry + wz * rz;
    const cy = wx * ux + wy * uy + wz * uz;
    const cz = wx * fx + wy * fy + wz * fz;
    const dist = Math.max(0.35, camDist - cz);
    const scale = focal / dist;
    return {
      x: cx0 + cx * scale,
      y: cy0 - cy * scale,
      depth: cz,
      scale,
    };
  };
  const projPt = (u: number, d: number, hv: number): [number, number] => {
    const p = proj(u, d, hv);
    return [p.x, p.y];
  };
  return { fx, fy, fz, rx, ry, rz, ux, uy, uz, proj, projPt };
}

function offsetOutward(
  ax: number, ay: number, bx: number, by: number,
  refX: number, refY: number, dist: number,
): [number, number] {
  const dx = bx - ax, dy = by - ay;
  const len = Math.hypot(dx, dy) || 1;
  let nx = -dy / len, ny = dx / len;
  const mx = (ax + bx) * 0.5, my = (ay + by) * 0.5;
  if (nx * (mx - refX) + ny * (my - refY) < 0) {
    nx = -nx;
    ny = -ny;
  }
  return [nx * dist, ny * dist];
}

function lerpAt(xs: ArrayLike<number>, ys: ArrayLike<number>, x: number): number {
  const n = xs.length;
  if (!n) return NaN;
  if (x <= xs[0]) return ys[0];
  if (x >= xs[n - 1]) return ys[n - 1];
  let lo = 0, hi = n - 1;
  while (hi - lo > 1) {
    const mid = (lo + hi) >> 1;
    if (xs[mid] <= x) lo = mid; else hi = mid;
  }
  const x0 = xs[lo], x1 = xs[hi];
  const y0 = ys[lo], y1 = ys[hi];
  if (!Number.isFinite(y0) || !Number.isFinite(y1)) return Number.isFinite(y0) ? y0 : y1;
  const dx = x1 - x0;
  return dx > 0 ? y0 + ((y1 - y0) * (x - x0)) / dx : y0;
}

function smooth1d(ys: number[], radius: number): number[] {
  const n = ys.length;
  if (n < 3 || radius < 1) return ys.slice();
  const out = new Array<number>(n);
  for (let i = 0; i < n; i++) {
    let s = 0, w = 0;
    const a = Math.max(0, i - radius), b = Math.min(n - 1, i + radius);
    for (let j = a; j <= b; j++) {
      const v = ys[j];
      if (!Number.isFinite(v)) continue;
      const kw = 1 + radius - Math.abs(j - i);
      s += v * kw; w += kw;
    }
    out[i] = w > 0 ? s / w : NaN;
  }
  return out;
}

function hash01(a: number, b: number): number {
  const s = Math.sin(a * 12.9898 + b * 78.233) * 43758.5453;
  return s - Math.floor(s);
}

function easeInOutCubic(t: number): number {
  return t < 0.5 ? 4 * t * t * t : 1 - Math.pow(-2 * t + 2, 3) / 2;
}

/** Build ridge matrix from board query traces. Single-trace panels synthesize K=24 staggered
 *  distribution slices using local rolling variance / lo-hi band so both 3D modes look rich. */
export function tracesToRidgeData(traces: Trace[], _paletteFn: (i: number) => string): RidgeData {
  if (!traces.length) return { xs: [], slices: [], sliceLabels: [], mean: [] };

  let xMin = Infinity, xMax = -Infinity;
  let maxLen = 0;
  for (const t of traces) {
    for (let i = 0; i < t.xs.length; i++) {
      const x = t.xs[i];
      if (Number.isFinite(x)) { if (x < xMin) xMin = x; if (x > xMax) xMax = x; }
    }
    if (t.xs.length > maxLen) maxLen = t.xs.length;
  }
  if (!Number.isFinite(xMin) || !Number.isFinite(xMax)) {
    return { xs: [], slices: [], sliceLabels: [], mean: [] };
  }
  const T = Math.min(180, Math.max(2, maxLen));
  const xs = traces.length === 1 && traces[0].xs.length <= 180
    ? Array.from(traces[0].xs)
    : Array.from({ length: T }, (_, i) => (T === 1 ? xMin : xMin + ((xMax - xMin) * i) / (T - 1)));

  if (traces.length >= 2) {
    const items = traces.map((t) => {
      const vals = xs.map((x) => lerpAt(t.xs, t.ys, x));
      let tail = 0, tn = 0;
      const start = Math.floor(vals.length * 0.7);
      for (let k = start; k < vals.length; k++) {
        if (Number.isFinite(vals[k])) { tail += vals[k]; tn++; }
      }
      return { label: t.label, vals, tail: tn ? tail / tn : Infinity };
    });
    items.sort((a, b) => a.tail - b.tail);
    const mean = xs.map((_, ti) => {
      let s = 0, n = 0;
      for (const it of items) {
        const v = it.vals[ti];
        if (Number.isFinite(v)) { s += v; n++; }
      }
      return n ? s / n : NaN;
    });
    return { xs, slices: items.map((x) => x.vals), sliceLabels: items.map((x) => x.label), mean };
  }

  // Single trace -> synthesize K=24 staggered rolling-distribution slices
  const t0 = traces[0];
  const base = xs.map((x) => lerpAt(t0.xs, t0.ys, x));
  const raw = xs.map((x) => lerpAt(t0.xs, t0.raw, x));
  const loArr = t0.band ? xs.map((x) => lerpAt(t0.xs, t0.lo, x)) : null;
  const hiArr = t0.band ? xs.map((x) => lerpAt(t0.xs, t0.hi, x)) : null;
  const n = xs.length;
  const win = Math.max(3, Math.floor(n / 12));
  let gVar = 0, gN = 0;
  for (let i = 0; i < n; i++) {
    if (Number.isFinite(raw[i]) && Number.isFinite(base[i])) {
      const d = raw[i] - base[i];
      gVar += d * d; gN++;
    }
  }
  const gStd = gN ? Math.sqrt(gVar / gN) : 0;
  const std = new Array<number>(n).fill(0);
  for (let i = 0; i < n; i++) {
    if (loArr && hiArr && Number.isFinite(loArr[i]) && Number.isFinite(hiArr[i])) {
      std[i] = Math.max(0, (hiArr[i] - loArr[i]) * 0.5);
    } else {
      let s2 = 0, cnt = 0;
      const a = Math.max(0, i - win), b = Math.min(n - 1, i + win);
      for (let j = a; j <= b; j++) {
        if (Number.isFinite(raw[j]) && Number.isFinite(base[j])) {
          const d = raw[j] - base[j];
          s2 += d * d; cnt++;
        }
      }
      std[i] = cnt ? Math.sqrt(s2 / cnt) : gStd;
    }
  }
  const K = 24;
  const slices: number[][] = [];
  const sliceLabels: string[] = [];
  for (let s = 0; s < K; s++) {
    const q = (s / (K - 1)) * 2 - 1;
    const lag = Math.round(((s - (K - 1) / 2) / K) * Math.min(6, Math.floor(n / 10)));
    const vals = new Array<number>(n);
    for (let i = 0; i < n; i++) {
      const j = Math.max(0, Math.min(n - 1, i + lag));
      const b = base[j];
      const absScale = Math.abs(b) * 0.035;
      const sp = Math.max(std[j], gStd * 0.25, absScale);
      const jitter = (hash01(i + 1, s + 1) - 0.5) * 0.22 * sp
        + Math.sin((i + 1) * 0.43 + s * 0.87) * 0.24 * sp
        + Math.cos((i + 1) * 0.21 - s * 0.63) * 0.14 * sp;
      vals[i] = Number.isFinite(b) ? b + q * sp * 1.15 + jitter : NaN;
    }
    slices.push(smooth1d(vals, 1));
    sliceLabels.push(`q${Math.round((s / (K - 1)) * 100)}%`);
  }
  return { xs, slices, sliceLabels, mean: smooth1d(base, 1) };
}

const ICON_CURVE = '<svg viewBox="0 0 20 20" width="16" height="16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M2 3.5C3.8 11 6.5 13 11 13.8S16.5 15 18.5 16.5"/></svg>';
const ICON_RIDGES = '<svg viewBox="0 0 20 20" width="16" height="16" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round"><path d="M1.5 14.5Q4.5 14.5 6.5 10.5T10.5 9.5Q12.5 10.5 13.5 12.5T18.5 14.5M1.5 10.5Q4.5 10.5 6.5 6.5T10.5 5.5Q12.5 6.5 13.5 8.5T18.5 10.5M1.5 17.5H18.5"/></svg>';
const ICON_ZOOM = (isTail: boolean) => `<svg viewBox="0 0 20 20" width="13" height="13" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round"><circle cx="8.5" cy="8.5" r="5.8"/><path d="M13 13l4.2 4.2M6 8.5h5${isTail ? '' : 'M8.5 6v5'}"/></svg>`;

function arrowPath(x0: number, y0: number, x1: number, y1: number, head = 4.5): string {
  const ang = Math.atan2(y1 - y0, x1 - x0);
  const a1 = ang + Math.PI * 0.82;
  const a2 = ang - Math.PI * 0.82;
  return `M${x0.toFixed(1)},${y0.toFixed(1)}L${x1.toFixed(1)},${y1.toFixed(1)}`
    + `M${(x1 + Math.cos(a1) * head).toFixed(1)},${(y1 + Math.sin(a1) * head).toFixed(1)}`
    + `L${x1.toFixed(1)},${y1.toFixed(1)}`
    + `L${(x1 + Math.cos(a2) * head).toFixed(1)},${(y1 + Math.sin(a2) * head).toFixed(1)}`;
}

export function ridge3d(parent: Element, o: Ridge3DOpts): HTMLDivElement {
  const panel = h('div', { class: 'panel ridge3d ridge3d-dark' }, parent);
  const H = Math.max(340, o.H || 360);
  const stage = h('div', { class: 'ridge3d-stage', style: `height:${H}px` }, panel);

  const canvas = document.createElement('canvas');
  canvas.className = 'ridge3d-canvas';
  canvas.setAttribute('aria-hidden', 'true');
  stage.appendChild(canvas);

  const svg = svgEl('svg', { class: 'ridge3d-overlay', role: 'img', 'aria-label': o.title, tabindex: 0 }, stage);

  // Top floating overlay inside stage (pointer-events pass-through except actions)
  const topBar = h('div', { class: 'ridge3d-top' }, stage);
  const readout = h('div', { class: 'ridge3d-readout' }, topBar);
  const rdTitle = h('span', { class: 'ridge3d-rd-main' }, readout, o.title.toUpperCase());
  const rdSub = h('span', { class: 'ridge3d-rd-sub' }, readout, '');
  const actions = h('div', { class: 'ridge3d-actions' }, topBar);
  const presetBtns = CAM_PRESETS.map((pr) => {
    const btn = h('button', {
      type: 'button',
      class: 'ridge3d-cam',
      title: pr.title,
      'aria-label': `Camera preset ${pr.label}`,
    }, actions, pr.label) as HTMLButtonElement;
    return { ...pr, btn };
  });
  const zoomBtn = h('button', { type: 'button', class: 'ridge3d-zoom', title: 'Animate zoom into final 30% tail window' }, actions) as HTMLButtonElement;
  const setZoomLabel = (isTail: boolean) => {
    zoomBtn.innerHTML = `${ICON_ZOOM(isTail)}<span>${isTail ? 'FULL RUN' : 'ZOOM TAIL'}</span>`;
    zoomBtn.classList.toggle('on', isTail);
  };
  setZoomLabel(false);
  h('div', { class: 'ridge3d-hint' }, stage, 'drag 360° orbit · shift/right-drag pan · click+wheel zoom · dbl-click reset');

  // Bottom footer bar matching video layout
  const foot = h('div', { class: 'ridge3d-foot' }, panel);
  const caption = h('div', { class: 'ridge3d-caption' }, foot, '');
  const modes = h('div', { class: 'ridge3d-modes' }, foot);
  const curveBtn = h('button', { type: 'button', class: 'ridge3d-tab on', 'aria-pressed': 'true' }, modes) as HTMLButtonElement;
  curveBtn.innerHTML = `${ICON_CURVE}<span>LOSS CURVE</span>`;
  const distBtn = h('button', { type: 'button', class: 'ridge3d-tab', 'aria-pressed': 'false' }, modes) as HTMLButtonElement;
  distBtn.innerHTML = `${ICON_RIDGES}<span>LOSS DISTRIBUTIONS</span>`;

  const xs = o.xs;
  const T = xs.length;
  const S = o.slices.length;
  if (!T || !S) {
    h('div', { class: 'bempty' }, stage, 'no ridge data');
    return panel;
  }

  const tf = (v: number): number => {
    if (!Number.isFinite(v)) return NaN;
    if (o.ylog) return v > 0 ? Math.log10(v) : NaN;
    return v;
  };
  const invTf = (vt: number): number => (o.ylog ? Math.pow(10, vt) : vt);

  const slicesT = o.slices.map((row) => row.map(tf));
  const meanRaw = o.mean && o.mean.length === T
    ? o.mean.slice()
    : xs.map((_, ti) => {
      let s = 0, n = 0;
      for (let si = 0; si < S; si++) {
        const v = o.slices[si][ti];
        if (Number.isFinite(v)) { s += v; n++; }
      }
      return n ? s / n : NaN;
    });
  const meanT = meanRaw.map(tf);

  // Precompute global/windowed spread for deterministic depth wavefield upsampling to D_VIS=56
  const xLabelU = (o.xlabel || 'TRAINING STEPS').toUpperCase();
  const yLabelU = (o.ylabel || 'LOSS').toUpperCase();
  const zLabelU = (o.zlabel || 'BATCH SLICES').toUpperCase();

  // Interpolated depth wavefield [D_VIS][T]
  const waveT: number[][] = Array.from({ length: D_VIS }, (_, d) => {
    const pos = S > 1 ? (d / (D_VIS - 1)) * (S - 1) : 0;
    const s0 = Math.floor(pos);
    const s1 = Math.min(S - 1, s0 + 1);
    const frac = pos - s0;
    const row = new Array<number>(T);
    for (let i = 0; i < T; i++) {
      const v0 = slicesT[s0][i], v1 = slicesT[s1][i];
      let base = Number.isFinite(v0) && Number.isFinite(v1)
        ? v0 + (v1 - v0) * frac
        : (Number.isFinite(v0) ? v0 : v1);
      if (Number.isFinite(base) && S < D_VIS) {
        const diff = Number.isFinite(v0) && Number.isFinite(v1) ? Math.abs(v1 - v0) : 0;
        const j = (hash01(d * 1.7 + 1, i + 1) - 0.5) * diff * 0.18
          + Math.sin(d * 0.41 + i * 0.31) * diff * 0.08;
        base += j;
      }
      row[i] = base;
    }
    return row;
  });

  const valueRange = (i0: number, i1: number): [number, number] => {
    let lo = Infinity, hi = -Infinity;
    for (let s = 0; s < S; s++) {
      for (let i = i0; i <= i1; i++) {
        const v = slicesT[s][i];
        if (Number.isFinite(v)) { if (v < lo) lo = v; if (v > hi) hi = v; }
      }
    }
    for (let i = i0; i <= i1; i++) {
      const v = meanT[i];
      if (Number.isFinite(v)) { if (v < lo) lo = v; if (v > hi) hi = v; }
    }
    if (!Number.isFinite(lo) || !Number.isFinite(hi)) return [0, 1];
    if (hi <= lo) { const pad = Math.abs(lo) * 0.12 || 0.5; return [lo - pad, hi + pad]; }
    const pad = (hi - lo) * 0.06;
    return [lo - pad, hi + pad];
  };

  let W = Math.max(360, stage.clientWidth || (parent as HTMLElement).clientWidth || 640);
  let zoom = 0;
  let zoomTarget = 0;
  let morph = 0;         // 0 = LOSS CURVE, 1 = LOSS DISTRIBUTIONS
  let morphTarget = 0;
  let az = DEFAULT_AZ;
  let azTarget = DEFAULT_AZ;
  let el = DEFAULT_EL;
  let elTarget = DEFAULT_EL;
  let camZoom = DEFAULT_CAM_ZOOM;
  let camZoomTarget = DEFAULT_CAM_ZOOM;
  let panX = 0;
  let panXTarget = 0;
  let panY = 0;
  let panYTarget = 0;
  let rafId = 0;
  let hoverXi: number | null = null;
  const ptrs = new Map<number, { x: number; y: number }>();
  let drag: {
    pan: boolean;
    x: number;
    y: number;
    az: number;
    el: number;
    panX: number;
    panY: number;
    moved: boolean;
  } | null = null;
  let pinch: {
    d: number;
    mx: number;
    my: number;
    camZoom: number;
    panX: number;
    panY: number;
  } | null = null;

  // Active hit state for angle-independent hover/click picking & readout
  let activeWindow: { i0: number; i1: number } = { i0: 0, i1: T - 1 };
  let curveAnchors: { xi: number; x: number; y: number }[] = [];
  let distAnchors: { xi: number; x: number; y: number }[] = [];
  let lastDistSteps: { xi: number; depth: number; meanV: number; stdV: number; kde: number[] }[] = [];

  const syncPresetButtons = () => {
    for (const pr of presetBtns) {
      const da = Math.abs(shortestAzDelta(az, pr.az));
      const de = Math.abs(el - pr.el);
      const isClose = da < 4 && de < 4 && Math.abs(camZoom - 1) < 0.08 && Math.hypot(panX, panY) < 8;
      pr.btn.classList.toggle('on', isClose);
      pr.btn.setAttribute('aria-pressed', String(isClose));
    }
  };

  const stopAnim = () => {
    if (rafId) {
      cancelAnimationFrame(rafId);
      rafId = 0;
    }
    azTarget = az;
    elTarget = el;
    camZoomTarget = camZoom;
    panXTarget = panX;
    panYTarget = panY;
  };

  const updateCaption = () => {
    const isTail = zoomTarget > 0.5;
    const isDist = morphTarget > 0.5;
    if (!isDist) {
      caption.textContent = isTail
        ? `Showing the final 30% tail window. The blue curve floats at mean ${yLabelU.toLowerCase()}; dotted lines trace ${S} staggered slices from front to back.`
        : `The blue curve shows mean ${yLabelU.toLowerCase()}. Across ${T} ${xLabelU.toLowerCase()}, ${S} staggered curves trace slice variation from front to back.`;
    } else {
      caption.textContent = isTail
        ? `During the final 30% tail window, each ridge shows the distribution across slices at one step. The blue floor track follows the mean drifting right as ${yLabelU.toLowerCase()} falls.`
        : `Each curve shows how ${yLabelU.toLowerCase()} varied across slices at one step. Time runs back to front; the blue floor line tracks the mean moving right toward lower values.`;
    }
  };
  updateCaption();

  const updateReadout = (xi: number) => {
    const mn = meanRaw[xi];
    let lo = Infinity, hi = -Infinity;
    for (let s = 0; s < S; s++) {
      const v = o.slices[s][xi];
      if (Number.isFinite(v)) { if (v < lo) lo = v; if (v > hi) hi = v; }
    }
    const stepStr = `${xLabelU.includes('DAY') ? 'DAY' : 'STEP'} ${fmt(xs[xi])}`;
    rdTitle.textContent = stepStr;
    const rangeTxt = Number.isFinite(lo) && Number.isFinite(hi) ? ` · ${fmt(lo)}–${fmt(hi)}` : '';
    const angleTxt = ` · az ${Math.round(((az % 360) + 540) % 360 - 180)}° el ${Math.round(el)}°`;
    rdSub.textContent = Number.isFinite(mn) ? `mean ${fmt(mn)}${rangeTxt}${angleTxt}` : angleTxt.slice(3);
  };

  // Draw Loss Curve mode (morph = 0) with true 3D perspective orbit camera
  const drawLossCurve = (
    ctx: CanvasRenderingContext2D,
    alpha: number,
    i0: number,
    i1: number,
    tiltShift: number,
  ) => {
    if (alpha <= 0.01) return;
    ctx.save();
    ctx.globalAlpha = alpha;
    const [yLo, yHi] = valueRange(i0, i1);
    const cam = makeCamera(az + tiltShift * 8, el, camZoom, panX, panY, W, H, 1.72, 0.92, 1.18);
    const fillCol = el < -2 ? OBSIDIAN_UNDER : OBSIDIAN;
    const floatLift = 0.42;

    const uOf = (xi: number) => (i1 > i0 ? (xi - i0) / (i1 - i0) : 0);
    const hOf = (vt: number) => (yHi > yLo ? Math.max(0, Math.min(1.06, (vt - yLo) / (yHi - yLo))) : 0.5);

    // Record 3D hover anchors along floating mean path
    curveAnchors = [];
    const anchorStride = Math.max(1, Math.floor((i1 - i0) / 180));
    for (let i = i0; i <= i1; i += anchorStride) {
      const vt = meanT[i];
      const hv = Number.isFinite(vt) ? hOf(vt) + floatLift * 0.52 : 0.35;
      const p = cam.proj(uOf(i), 0.5, hv);
      curveAnchors.push({ xi: i, x: p.x, y: p.y });
    }
    if (i1 % anchorStride !== 0) {
      const vt = meanT[i1];
      const hv = Number.isFinite(vt) ? hOf(vt) + floatLift * 0.52 : 0.35;
      const p = cam.proj(1, 0.5, hv);
      curveAnchors.push({ xi: i1, x: p.x, y: p.y });
    }

    // Dynamic silhouette axis rulers facing the camera
    const dFront = cam.fz >= 0 ? 0 : 1;
    const uSide = cam.fx >= 0 ? 1 : 0;
    const uLeft = cam.fx >= 0 ? 0 : 1;
    const [centerX, centerY] = cam.projPt(0.5, 0.5, 0.35);

    const [fl0x, fl0y] = cam.projPt(0, dFront, 0);
    const [fl1x, fl1y] = cam.projPt(1, dFront, 0);
    const [z0x, z0y] = cam.projPt(uSide, 0, 0);
    const [z1x, z1y] = cam.projPt(uSide, 1, 0);
    const [vl0x, vl0y] = cam.projPt(uLeft, dFront, 0);
    const [vl1x, vl1y] = cam.projPt(uLeft, dFront, 1.05 + floatLift * 0.55);

    const [xox, xoy] = offsetOutward(fl0x, fl0y, fl1x, fl1y, centerX, centerY, 12);
    const [zox, zoy] = offsetOutward(z0x, z0y, z1x, z1y, centerX, centerY, 12);
    const [yox, yoy] = offsetOutward(vl0x, vl0y, vl1x, vl1y, centerX, centerY, 16);

    ctx.strokeStyle = 'rgba(180,192,210,0.42)';
    ctx.lineWidth = 0.9;
    ctx.stroke(new Path2D(arrowPath(fl0x + xox, fl0y + xoy, fl1x + xox, fl1y + xoy, 4)));
    ctx.stroke(new Path2D(arrowPath(z0x + zox, z0y + zoy, z1x + zox, z1y + zoy, 4)));
    ctx.stroke(new Path2D(arrowPath(vl0x + yox, vl0y + yoy, vl1x + yox, vl1y + yoy, 4)));

    // Minimalist uppercase axis labels (always upright via readableAngle)
    ctx.fillStyle = 'rgba(202,212,226,0.68)';
    ctx.font = '10px ui-monospace, "DejaVu Sans Mono", Menlo, Consolas, monospace';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';

    const drawAxisLabel = (ax: number, ay: number, bx: number, by: number, ox: number, oy: number, text: string) => {
      const mx = (ax + bx) * 0.5 + ox * 2.1;
      const my = (ay + by) * 0.5 + oy * 2.1;
      ctx.save();
      ctx.translate(mx, my);
      ctx.rotate(readableAngle(bx - ax, by - ay));
      ctx.fillText(text, 0, 0);
      ctx.restore();
    };
    drawAxisLabel(fl0x, fl0y, fl1x, fl1y, xox, xoy, xLabelU);
    drawAxisLabel(z0x, z0y, z1x, z1y, zox, zoy, zLabelU);
    drawAxisLabel(vl0x, vl0y, vl1x, vl1y, yox, yoy, yLabelU);

    // Dynamic back-to-front painter's order sorting for D_VIS ridges
    const sliceOrder = Array.from({ length: D_VIS }, (_, dIdx) => {
      const d = D_VIS > 1 ? dIdx / (D_VIS - 1) : 0.5;
      return { dIdx, d, depth: cam.proj(0.5, d, 0.35).depth };
    });
    sliceOrder.sort((a, b) => a.depth - b.depth); // farthest first, nearest last

    const stride = Math.max(1, Math.floor((i1 - i0) / 140));
    for (let rank = 0; rank < sliceOrder.length; rank++) {
      const { dIdx, d } = sliceOrder[rank];
      const pts: [number, number][] = [];
      for (let i = i0; i <= i1; i += stride) {
        const vt = waveT[dIdx][i];
        if (!Number.isFinite(vt)) continue;
        pts.push(cam.projPt(uOf(i), d, hOf(vt)));
      }
      if (i1 % stride !== 0) {
        const vt = waveT[dIdx][i1];
        if (Number.isFinite(vt)) pts.push(cam.projPt(1, d, hOf(vt)));
      }
      if (pts.length < 2) continue;

      const [bx0, by0] = cam.projPt(0, d, 0);
      const [bx1, by1] = cam.projPt(1, d, 0);
      ctx.beginPath();
      ctx.moveTo(bx0, by0);
      for (let k = 0; k < pts.length; k++) ctx.lineTo(pts[k][0], pts[k][1]);
      ctx.lineTo(bx1, by1);
      ctx.closePath();
      ctx.fillStyle = fillCol;
      ctx.fill();

      // Highlight ridges closest to the viewer regardless of orbit direction
      const front = sliceOrder.length > 1 ? rank / (sliceOrder.length - 1) : 1;
      ctx.beginPath();
      for (let k = 0; k < pts.length; k++) {
        if (k === 0) ctx.moveTo(pts[k][0], pts[k][1]);
        else ctx.lineTo(pts[k][0], pts[k][1]);
      }
      ctx.setLineDash([]);
      ctx.strokeStyle = `rgba(224,232,244,${(0.11 + front * 0.24).toFixed(3)})`;
      ctx.lineWidth = 0.65;
      ctx.stroke();

      ctx.setLineDash([1.5, 2.1]);
      ctx.strokeStyle = `rgba(242,246,252,${(0.24 + front * 0.62).toFixed(3)})`;
      ctx.lineWidth = 0.85 + front * 0.35;
      ctx.stroke();
    }
    ctx.setLineDash([]);

    // Floating luminous blue mean curve in true 3D space above d = 0.5
    const mPts: [number, number][] = [];
    const mBase: [number, number][] = [];
    for (let i = i0; i <= i1; i++) {
      const vt = meanT[i];
      if (!Number.isFinite(vt)) continue;
      const u = uOf(i);
      const hv = hOf(vt);
      mPts.push(cam.projPt(u, 0.5, hv + floatLift));
      mBase.push(cam.projPt(u, 0.5, hv));
    }
    if (mPts.length >= 2) {
      let minY = Infinity, maxY = -Infinity;
      for (const q of mPts) { if (q[1] < minY) minY = q[1]; if (q[1] > maxY) maxY = q[1]; }
      for (const q of mBase) { if (q[1] < minY) minY = q[1]; if (q[1] > maxY) maxY = q[1]; }
      const grad = ctx.createLinearGradient(0, minY, 0, Math.max(minY + 1, maxY));
      grad.addColorStop(0, 'rgba(110,168,255,0.20)');
      grad.addColorStop(1, 'rgba(110,168,255,0.0)');
      ctx.beginPath();
      ctx.moveTo(mPts[0][0], mPts[0][1]);
      for (let k = 1; k < mPts.length; k++) ctx.lineTo(mPts[k][0], mPts[k][1]);
      for (let k = mBase.length - 1; k >= 0; k--) ctx.lineTo(mBase[k][0], mBase[k][1]);
      ctx.closePath();
      ctx.fillStyle = grad;
      ctx.fill();

      // Milestones: start, mid, tail boundary, latest
      const tailIdx = Math.min(i1, Math.max(i0, Math.floor(T * 0.7)));
      const milSet = new Set<number>([i0, Math.round((i0 + i1) * 0.5), tailIdx, i1]);
      ctx.font = '10px ui-monospace, "DejaVu Sans Mono", Menlo, Consolas, monospace';
      ctx.textAlign = 'center';
      ctx.textBaseline = 'bottom';
      for (const mi of milSet) {
        const vt = meanT[mi];
        if (!Number.isFinite(vt)) continue;
        const u = uOf(mi);
        const hv = hOf(vt);
        const [tx, ty] = cam.projPt(u, 0.5, hv + floatLift);
        const [bx, by] = cam.projPt(u, 0.5, hv);
        ctx.strokeStyle = 'rgba(180,206,255,0.28)';
        ctx.setLineDash([2, 3]);
        ctx.lineWidth = 0.8;
        ctx.beginPath();
        ctx.moveTo(tx, ty);
        ctx.lineTo(bx, by);
        ctx.stroke();
        ctx.setLineDash([]);
        ctx.fillStyle = 'rgba(220,232,250,0.82)';
        ctx.fillText(fmt(xs[mi]), tx, ty - 7);
        ctx.beginPath();
        ctx.arc(tx, ty, 2.3, 0, Math.PI * 2);
        ctx.fillStyle = ACCENT_BLUE;
        ctx.fill();
      }

      // Soft blue glow + crisp core stroke
      ctx.beginPath();
      ctx.moveTo(mPts[0][0], mPts[0][1]);
      for (let k = 1; k < mPts.length; k++) ctx.lineTo(mPts[k][0], mPts[k][1]);
      ctx.strokeStyle = 'rgba(110,168,255,0.32)';
      ctx.lineWidth = 5.2;
      ctx.lineJoin = 'round';
      ctx.lineCap = 'round';
      ctx.stroke();

      ctx.strokeStyle = ACCENT_BLUE;
      ctx.lineWidth = 2.0;
      ctx.stroke();
    }

    // Active / hovered glowing blue cross-section ridge front->back at hoverXi
    if (hoverXi !== null && hoverXi >= i0 && hoverXi <= i1) {
      const u = uOf(hoverXi);
      const cPts: [number, number][] = [];
      for (let dIdx = 0; dIdx < D_VIS; dIdx++) {
        const d = D_VIS > 1 ? dIdx / (D_VIS - 1) : 0.5;
        const vt = waveT[dIdx][hoverXi];
        if (!Number.isFinite(vt)) continue;
        cPts.push(cam.projPt(u, d, hOf(vt)));
      }
      if (cPts.length >= 2) {
        const [f0x, f0y] = cam.projPt(u, 0, 0);
        const [b0x, b0y] = cam.projPt(u, 1, 0);
        ctx.beginPath();
        ctx.moveTo(f0x, f0y);
        for (let k = 0; k < cPts.length; k++) ctx.lineTo(cPts[k][0], cPts[k][1]);
        ctx.lineTo(b0x, b0y);
        ctx.closePath();
        ctx.fillStyle = 'rgba(110,168,255,0.16)';
        ctx.fill();

        ctx.beginPath();
        ctx.moveTo(cPts[0][0], cPts[0][1]);
        for (let k = 1; k < cPts.length; k++) ctx.lineTo(cPts[k][0], cPts[k][1]);
        ctx.strokeStyle = ACCENT_BLUE;
        ctx.lineWidth = 1.9;
        ctx.stroke();
      }
      const mvt = meanT[hoverXi];
      if (Number.isFinite(mvt)) {
        const hv = hOf(mvt);
        const [tx, ty] = cam.projPt(u, 0.5, hv + floatLift);
        const [bx, by] = cam.projPt(u, 0.5, hv);
        ctx.strokeStyle = 'rgba(110,168,255,0.75)';
        ctx.setLineDash([2, 2]);
        ctx.lineWidth = 1;
        ctx.beginPath();
        ctx.moveTo(tx, ty);
        ctx.lineTo(bx, by);
        ctx.stroke();
        ctx.setLineDash([]);
        ctx.beginPath();
        ctx.arc(tx, ty, 4.4, 0, Math.PI * 2);
        ctx.fillStyle = '#eaf2ff';
        ctx.fill();
        ctx.lineWidth = 1.8;
        ctx.strokeStyle = ACCENT_BLUE;
        ctx.stroke();
      }
    }

    ctx.restore();
  };

  // Draw Loss Distributions mode (morph = 1) with true 3D perspective orbit camera
  const drawLossDistributions = (
    ctx: CanvasRenderingContext2D,
    alpha: number,
    i0: number,
    i1: number,
    tiltShift: number,
  ) => {
    if (alpha <= 0.01) return;
    ctx.save();
    ctx.globalAlpha = alpha;
    const [vMin, vMax] = valueRange(i0, i1);
    const span = Math.max(1e-6, vMax - vMin);
    const spanCount = Math.max(1, i1 - i0 + 1);
    const nSteps = Math.min(44, Math.max(8, spanCount));
    const stepIdx: number[] = [];
    for (let k = 0; k < nSteps; k++) {
      stepIdx.push(nSteps === 1 ? i1 : Math.round(i0 + ((i1 - i0) * k) / (nSteps - 1)));
    }

    // Build KDE profiles oriented LOWER LOSS -> (u=0 is vMax, u=1 is vMin)
    let maxDens = 0;
    const profiles = stepIdx.map((xi, k) => {
      const vals: number[] = [];
      for (let s = 0; s < S; s++) {
        const v = slicesT[s][xi];
        if (Number.isFinite(v)) vals.push(v);
      }
      let mn = meanT[xi];
      if (!Number.isFinite(mn) && vals.length) mn = vals.reduce((a, b) => a + b, 0) / vals.length;
      let variance = 0;
      if (vals.length > 1) {
        for (const v of vals) variance += (v - mn) * (v - mn);
        variance /= vals.length;
      }
      const std = Math.sqrt(variance);
      const bw = Math.max(span * 0.065, std * 0.85, 1e-5);
      const inv2bw2 = 0.5 / (bw * bw);
      const kde = new Array<number>(KDE_BINS).fill(0);
      if (vals.length) {
        for (let b = 0; b < KDE_BINS; b++) {
          const u = b / (KDE_BINS - 1);
          const xVal = vMax - u * span; // left = high loss, right = lower loss
          let sum = 0;
          for (const v of vals) {
            const d = xVal - v;
            sum += Math.exp(-d * d * inv2bw2);
          }
          const dens = sum / vals.length;
          kde[b] = dens;
          if (dens > maxDens) maxDens = dens;
        }
      }
      // d = 1 back (oldest, k=0), d = 0 front (newest, k=nSteps-1)
      const depth = nSteps > 1 ? 1 - k / (nSteps - 1) : 0;
      return { xi, depth, meanV: mn, stdV: std, kde };
    });
    if (maxDens <= 1e-9) maxDens = 1;
    lastDistSteps = profiles;

    const cam = makeCamera(az - tiltShift * 8, el, camZoom, panX, panY, W, H, 1.54, 0.90, 1.48);
    const fillCol = el < -2 ? OBSIDIAN_UNDER : OBSIDIAN;
    const uOfVal = (v: number) => Math.max(0, Math.min(1, (vMax - v) / span));

    // Record 3D hover anchors along projected floor mean track
    distAnchors = profiles.map((pr) => {
      const u = Number.isFinite(pr.meanV) ? uOfVal(pr.meanV) : 0.5;
      const p = cam.proj(u, pr.depth, 0);
      return { xi: pr.xi, x: p.x, y: p.y };
    });

    // Floor-plane dashed iso-loss lines (7 lines connecting equal loss values back -> front)
    ctx.lineWidth = 0.8;
    for (let g = 0; g < 7; g++) {
      const u = g / 6;
      const [aX, aY] = cam.projPt(u, 1, 0);
      const [bX, bY] = cam.projPt(u, 0, 0);
      ctx.setLineDash([2.2, 3.2]);
      ctx.strokeStyle = 'rgba(180,192,210,0.28)';
      ctx.beginPath();
      ctx.moveTo(aX, aY);
      ctx.lineTo(bX, bY);
      ctx.stroke();
    }
    ctx.setLineDash([]);

    // Dynamic silhouette edge rulers with arrowheads
    const dFront = cam.fz >= 0 ? 0 : 1;
    const uSide = cam.fx >= 0 ? 0 : 1;
    const dVert = cam.fz >= 0 ? 1 : 0;
    const [centerX, centerY] = cam.projPt(0.5, 0.5, 0.3);

    const [fl0x, fl0y] = cam.projPt(0, dFront, 0);
    const [fl1x, fl1y] = cam.projPt(1, dFront, 0);
    const [z0x, z0y] = cam.projPt(uSide, 1, 0);
    const [z1x, z1y] = cam.projPt(uSide, 0, 0);
    const [vl0x, vl0y] = cam.projPt(uSide, dVert, 0);
    const [vl1x, vl1y] = cam.projPt(uSide, dVert, 0.96);

    const [xox, xoy] = offsetOutward(fl0x, fl0y, fl1x, fl1y, centerX, centerY, 12);
    const [zox, zoy] = offsetOutward(z0x, z0y, z1x, z1y, centerX, centerY, 12);
    const [yox, yoy] = offsetOutward(vl0x, vl0y, vl1x, vl1y, centerX, centerY, 16);

    ctx.strokeStyle = 'rgba(180,192,210,0.48)';
    ctx.lineWidth = 0.9;
    ctx.stroke(new Path2D(arrowPath(fl0x + xox, fl0y + xoy, fl1x + xox, fl1y + xoy, 4)));
    ctx.stroke(new Path2D(arrowPath(z0x + zox, z0y + zoy, z1x + zox, z1y + zoy, 4)));
    ctx.stroke(new Path2D(arrowPath(vl0x + yox, vl0y + yoy, vl1x + yox, vl1y + yoy, 4)));

    ctx.fillStyle = 'rgba(202,212,226,0.7)';
    ctx.font = '10px ui-monospace, "DejaVu Sans Mono", Menlo, Consolas, monospace';
    ctx.textAlign = 'center';
    ctx.textBaseline = 'middle';
    const drawAxisLabel = (ax: number, ay: number, bx: number, by: number, ox: number, oy: number, text: string) => {
      const mx = (ax + bx) * 0.5 + ox * 2.1;
      const my = (ay + by) * 0.5 + oy * 2.1;
      ctx.save();
      ctx.translate(mx, my);
      ctx.rotate(readableAngle(bx - ax, by - ay));
      ctx.fillText(text, 0, 0);
      ctx.restore();
    };
    drawAxisLabel(fl0x, fl0y, fl1x, fl1y, xox, xoy, `LOWER ${yLabelU}`);
    drawAxisLabel(z0x, z0y, z1x, z1y, zox, zoy, xLabelU);
    drawAxisLabel(vl0x, vl0y, vl1x, vl1y, yox, yoy, 'COUNT');

    // Active ridge index (defaults to newest front ridge)
    let activeK = profiles.length - 1;
    if (hoverXi !== null && hoverXi >= i0 && hoverXi <= i1) {
      let bestDist = Infinity;
      for (let k = 0; k < profiles.length; k++) {
        const d = Math.abs(profiles[k].xi - hoverXi);
        if (d < bestDist) { bestDist = d; activeK = k; }
      }
    }

    // Dynamic back-to-front painter's order sorting for KDE ridges
    const order = profiles.map((pr, k) => ({
      pr,
      k,
      camDepth: cam.proj(0.5, pr.depth, 0.35).depth,
    }));
    order.sort((a, b) => a.camDepth - b.camDepth); // farthest first, nearest last

    for (let rank = 0; rank < order.length; rank++) {
      const { pr, k } = order[rank];
      const d = pr.depth;
      const front = order.length > 1 ? rank / (order.length - 1) : 1;
      const isActive = k === activeK;
      const pts: [number, number][] = [];
      for (let b = 0; b < KDE_BINS; b++) {
        pts.push(cam.projPt(b / (KDE_BINS - 1), d, (pr.kde[b] / maxDens) * 0.96));
      }
      const [bx0, by0] = cam.projPt(0, d, 0);
      const [bx1, by1] = cam.projPt(1, d, 0);

      ctx.beginPath();
      ctx.moveTo(bx0, by0);
      for (let b = 0; b < pts.length; b++) ctx.lineTo(pts[b][0], pts[b][1]);
      ctx.lineTo(bx1, by1);
      ctx.closePath();
      ctx.fillStyle = isActive ? 'rgba(110,168,255,0.18)' : fillCol;
      ctx.fill();

      ctx.beginPath();
      ctx.moveTo(pts[0][0], pts[0][1]);
      for (let b = 1; b < pts.length; b++) ctx.lineTo(pts[b][0], pts[b][1]);
      if (isActive) {
        ctx.setLineDash([]);
        ctx.strokeStyle = 'rgba(110,168,255,0.34)';
        ctx.lineWidth = 4.6;
        ctx.stroke();
        ctx.strokeStyle = ACCENT_BLUE;
        ctx.lineWidth = 2.0;
        ctx.stroke();
      } else {
        ctx.setLineDash([]);
        ctx.strokeStyle = `rgba(218,228,242,${(0.14 + front * 0.30).toFixed(3)})`;
        ctx.lineWidth = 0.7;
        ctx.stroke();
        ctx.setLineDash([1.6, 2.2]);
        ctx.strokeStyle = `rgba(242,246,252,${(0.28 + front * 0.62).toFixed(3)})`;
        ctx.lineWidth = 0.95 + front * 0.35;
        ctx.stroke();
      }
    }
    ctx.setLineDash([]);

    // Luminous blue mean track along the floor plane (drifting right as loss falls)
    const floorPts: [number, number][] = [];
    for (const pr of profiles) {
      if (!Number.isFinite(pr.meanV)) continue;
      floorPts.push(cam.projPt(uOfVal(pr.meanV), pr.depth, 0));
    }
    if (floorPts.length >= 2) {
      ctx.beginPath();
      ctx.moveTo(floorPts[0][0], floorPts[0][1]);
      for (let k = 1; k < floorPts.length; k++) ctx.lineTo(floorPts[k][0], floorPts[k][1]);
      ctx.strokeStyle = 'rgba(110,168,255,0.32)';
      ctx.lineWidth = 4.5;
      ctx.stroke();
      ctx.strokeStyle = ACCENT_BLUE;
      ctx.lineWidth = 1.9;
      ctx.stroke();
    }

    // Dotted vertical plumb line on active ridge from arch down to floor mean dot
    const ap = profiles[activeK];
    if (ap && Number.isFinite(ap.meanV)) {
      const um = uOfVal(ap.meanV);
      const binF = um * (KDE_BINS - 1);
      const b0 = Math.floor(binF);
      const b1 = Math.min(KDE_BINS - 1, b0 + 1);
      const densM = ap.kde[b0] + (ap.kde[b1] - ap.kde[b0]) * (binF - b0);
      const [fx, fy] = cam.projPt(um, ap.depth, 0);
      const [ax, ay] = cam.projPt(um, ap.depth, (densM / maxDens) * 0.96);

      ctx.strokeStyle = 'rgba(200,224,255,0.88)';
      ctx.setLineDash([2.2, 2.6]);
      ctx.lineWidth = 1.1;
      ctx.beginPath();
      ctx.moveTo(fx, fy);
      ctx.lineTo(ax, ay);
      ctx.stroke();
      ctx.setLineDash([]);

      // Floor dot (blue with crisp white border)
      ctx.beginPath();
      ctx.arc(fx, fy, 4.0, 0, Math.PI * 2);
      ctx.fillStyle = ACCENT_BLUE;
      ctx.fill();
      ctx.strokeStyle = '#ffffff';
      ctx.lineWidth = 1.4;
      ctx.stroke();

      // Arch crest dot (white with blue ring)
      ctx.beginPath();
      ctx.arc(ax, ay, 4.0, 0, Math.PI * 2);
      ctx.fillStyle = '#ffffff';
      ctx.fill();
      ctx.strokeStyle = ACCENT_BLUE;
      ctx.lineWidth = 1.6;
      ctx.stroke();
    }

    ctx.restore();
  };

  const render = () => {
    const dpr = Math.max(1, Math.min(2, window.devicePixelRatio || 1));
    canvas.width = Math.round(W * dpr);
    canvas.height = Math.round(H * dpr);
    canvas.style.width = `${W}px`;
    canvas.style.height = `${H}px`;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = OBSIDIAN;
    ctx.fillRect(0, 0, W, H);

    const tailStart = Math.min(T - 2, Math.max(0, Math.floor(T * 0.7)));
    const i0 = Math.max(0, Math.min(T - 2, Math.round(tailStart * zoom)));
    const i1 = T - 1;
    activeWindow = { i0, i1 };

    const m = morph;
    const tiltShift = Math.sin(m * Math.PI);
    drawLossCurve(ctx, 1 - m, i0, i1, tiltShift);
    drawLossDistributions(ctx, m, i0, i1, tiltShift);

    // Keep readout & preset highlights synced
    const showXi = hoverXi !== null && hoverXi >= i0 && hoverXi <= i1 ? hoverXi : i1;
    updateReadout(showXi);
    syncPresetButtons();

    // Update SVG viewBox size (kept lightweight since canvas draws the high-DPI ridges)
    svg.setAttribute('viewBox', `0 0 ${W} ${H}`);
    svg.setAttribute('width', String(W));
    svg.setAttribute('height', String(H));
    while (svg.firstChild) svg.removeChild(svg.firstChild);
    if (hoverXi !== null && morphTarget > 0.5 && lastDistSteps.length) {
      void invTf;
    }
  };

  const startAnim = () => {
    if (rafId) cancelAnimationFrame(rafId);
    const z0 = zoom, m0 = morph;
    const a0 = az, dAz = shortestAzDelta(a0, azTarget);
    const e0 = el, eT = elTarget;
    const cz0 = camZoom, czT = camZoomTarget;
    const px0 = panX, pxT = panXTarget;
    const py0 = panY, pyT = panYTarget;
    const t0 = performance.now();
    const dur = Math.max(
      Math.abs(zoomTarget - z0) * 420,
      Math.abs(morphTarget - m0) * 460,
      Math.max(Math.abs(dAz), Math.abs(eT - e0)) > 0.5 ? 380 : 0,
      Math.abs(czT - cz0) > 0.01 ? 300 : 0,
      Math.hypot(pxT - px0, pyT - py0) > 1 ? 300 : 0,
      1,
    );
    const step = (now: number) => {
      const k = Math.min(1, (now - t0) / dur);
      const e = easeInOutCubic(k);
      zoom = z0 + (zoomTarget - z0) * e;
      morph = m0 + (morphTarget - m0) * e;
      az = a0 + dAz * e;
      el = e0 + (eT - e0) * e;
      camZoom = cz0 + (czT - cz0) * e;
      panX = px0 + (pxT - px0) * e;
      panY = py0 + (pyT - py0) * e;
      render();
      if (k < 1) rafId = requestAnimationFrame(step);
      else rafId = 0;
    };
    rafId = requestAnimationFrame(step);
  };

  const animateCameraTo = (nextAz: number, nextEl: number, nextZoom = DEFAULT_CAM_ZOOM, nextPx = 0, nextPy = 0) => {
    azTarget = nextAz;
    elTarget = clamp(nextEl, MIN_EL, MAX_EL);
    camZoomTarget = clamp(nextZoom, MIN_CAM_ZOOM, MAX_CAM_ZOOM);
    panXTarget = nextPx;
    panYTarget = nextPy;
    startAnim();
  };

  const setMode = (toDist: boolean) => {
    morphTarget = toDist ? 1 : 0;
    curveBtn.classList.toggle('on', !toDist);
    curveBtn.setAttribute('aria-pressed', String(!toDist));
    distBtn.classList.toggle('on', toDist);
    distBtn.setAttribute('aria-pressed', String(toDist));
    updateCaption();
    startAnim();
  };

  curveBtn.addEventListener('click', () => setMode(false));
  distBtn.addEventListener('click', () => setMode(true));
  for (const pr of presetBtns) {
    pr.btn.addEventListener('click', () => animateCameraTo(pr.az, pr.el, 1, 0, 0));
  }
  zoomBtn.addEventListener('click', () => {
    zoomTarget = zoomTarget > 0.5 ? 0 : 1;
    setZoomLabel(zoomTarget > 0.5);
    updateCaption();
    startAnim();
  });

  const localXY = (e: PointerEvent | MouseEvent | WheelEvent): [number, number] => {
    const r = svg.getBoundingClientRect();
    return [e.clientX - r.left, e.clientY - r.top];
  };

  const pickXiAt = (mx: number, my: number): number => {
    const { i1 } = activeWindow;
    const anchors = morphTarget < 0.5 ? curveAnchors : distAnchors;
    if (!anchors.length) return i1;
    let bestXi = anchors[0].xi;
    let bestD2 = Infinity;
    for (let k = 0; k < anchors.length; k++) {
      const a = anchors[k];
      const dx = a.x - mx, dy = a.y - my;
      const d2 = dx * dx + dy * dy;
      if (d2 < bestD2) { bestD2 = d2; bestXi = a.xi; }
    }
    return bestXi;
  };

  const pinchState = () => {
    const [a, b] = [...ptrs.values()];
    return {
      d: Math.hypot(a.x - b.x, a.y - b.y) || 1,
      mx: (a.x + b.x) * 0.5,
      my: (a.y + b.y) * 0.5,
      camZoom,
      panX,
      panY,
    };
  };

  svg.addEventListener('contextmenu', (e) => e.preventDefault());
  svg.addEventListener('pointerdown', (e) => {
    e.preventDefault();
    svg.focus({ preventScroll: true });
    stopAnim();
    svg.setPointerCapture(e.pointerId);
    const [x, y] = localXY(e);
    ptrs.set(e.pointerId, { x, y });
    if (ptrs.size === 2) {
      drag = null;
      pinch = pinchState();
      return;
    }
    const pan = e.shiftKey || e.button === 1 || e.button === 2;
    drag = { pan, x, y, az, el, panX, panY, moved: false };
    svg.style.cursor = pan ? 'move' : 'grabbing';
  });
  svg.addEventListener('pointermove', (e) => {
    const [mx, my] = localXY(e);
    if (ptrs.has(e.pointerId)) {
      ptrs.set(e.pointerId, { x: mx, y: my });
      if (pinch && ptrs.size === 2) {
        const q = pinchState();
        camZoom = clamp(pinch.camZoom * (q.d / pinch.d), MIN_CAM_ZOOM, MAX_CAM_ZOOM);
        camZoomTarget = camZoom;
        panX = pinch.panX + (q.mx - pinch.mx);
        panY = pinch.panY + (q.my - pinch.my);
        panXTarget = panX;
        panYTarget = panY;
        hideTip();
        render();
        return;
      }
      if (drag) {
        const dx = mx - drag.x, dy = my - drag.y;
        if (Math.hypot(dx, dy) > 3) drag.moved = true;
        if (drag.pan) {
          panX = drag.panX + dx;
          panY = drag.panY + dy;
          panXTarget = panX;
          panYTarget = panY;
        } else {
          // Full 360° unbounded azimuth orbit + wide [-85°, +85°] elevation
          az = drag.az - dx * 0.45;
          el = clamp(drag.el + dy * 0.40, MIN_EL, MAX_EL);
          azTarget = az;
          elTarget = el;
        }
        hideTip();
        render();
        return;
      }
    }
    const xi = pickXiAt(mx, my);
    hoverXi = xi;
    render();
    const mn = meanRaw[xi];
    let lo = Infinity, hi = -Infinity;
    for (let s = 0; s < S; s++) {
      const v = o.slices[s][xi];
      if (Number.isFinite(v)) { if (v < lo) lo = v; if (v > hi) hi = v; }
    }
    const spread = Number.isFinite(lo) && Number.isFinite(hi) ? `${fmt(lo)} .. ${fmt(hi)}` : 'n/a';
    showTip(e, `${o.xlabel || 'step'} = ${fmt(xs[xi])}\nmean   = ${fmt(mn)}\nrange  = ${spread}\nslices = ${S}`);
  });
  const endDrag = (e: PointerEvent) => {
    ptrs.delete(e.pointerId);
    if (ptrs.size < 2) pinch = null;
    if (!drag) return;
    const wasClick = !drag.moved && !drag.pan;
    if (!ptrs.size) {
      drag = null;
      svg.style.cursor = '';
    }
    if (wasClick && o.onpick) {
      const [mx, my] = localXY(e);
      o.onpick(pickXiAt(mx, my), 0);
    }
  };
  svg.addEventListener('pointerup', endDrag);
  svg.addEventListener('pointercancel', endDrag);
  svg.addEventListener('pointerleave', () => {
    if (!drag && !pinch) {
      hoverXi = null;
      hideTip();
      render();
    }
  });
  svg.addEventListener('wheel', (e) => {
    if (!(e.ctrlKey || e.metaKey || document.activeElement === svg)) return;
    e.preventDefault();
    stopAnim();
    camZoom = clamp(camZoom * Math.pow(0.998, e.deltaY), MIN_CAM_ZOOM, MAX_CAM_ZOOM);
    camZoomTarget = camZoom;
    render();
  }, { passive: false });
  svg.addEventListener('keydown', (e) => {
    const k = e.key;
    if (k === 'ArrowLeft' || k === 'ArrowRight' || k === 'ArrowUp' || k === 'ArrowDown') {
      stopAnim();
      const dx = k === 'ArrowLeft' ? -1 : k === 'ArrowRight' ? 1 : 0;
      const dy = k === 'ArrowUp' ? -1 : k === 'ArrowDown' ? 1 : 0;
      if (e.shiftKey) {
        panX += dx * 24;
        panY += dy * 24;
        panXTarget = panX;
        panYTarget = panY;
      } else {
        az -= dx * 8;
        el = clamp(el + dy * 8, MIN_EL, MAX_EL);
        azTarget = az;
        elTarget = el;
      }
      e.preventDefault();
      render();
    } else if (k === '+' || k === '=') {
      stopAnim();
      camZoom = clamp(camZoom * 1.2, MIN_CAM_ZOOM, MAX_CAM_ZOOM);
      camZoomTarget = camZoom;
      e.preventDefault();
      render();
    } else if (k === '-' || k === '_') {
      stopAnim();
      camZoom = clamp(camZoom / 1.2, MIN_CAM_ZOOM, MAX_CAM_ZOOM);
      camZoomTarget = camZoom;
      e.preventDefault();
      render();
    } else if (k === '0' || k === 'Escape' || k === 'r' || k === 'R') {
      e.preventDefault();
      animateCameraTo(DEFAULT_AZ, DEFAULT_EL, DEFAULT_CAM_ZOOM, 0, 0);
    }
  });
  svg.addEventListener('dblclick', () => {
    zoomTarget = 0;
    setZoomLabel(false);
    updateCaption();
    animateCameraTo(DEFAULT_AZ, DEFAULT_EL, DEFAULT_CAM_ZOOM, 0, 0);
  });

  const ro = new ResizeObserver(() => {
    const nw = Math.max(320, Math.round(stage.clientWidth || 0));
    if (nw && Math.abs(nw - W) > 4) { W = nw; render(); }
  });
  ro.observe(stage);

  queueMicrotask(() => {
    W = Math.max(320, Math.round(stage.clientWidth || (parent as HTMLElement).clientWidth || 640));
    render();
  });

  return panel;
}
