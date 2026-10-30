// Chase replay: per-question pointer attention over the lines of an episode, at a few ticks, for
// each eval kind of a two-hop lookup (benchmarks/obs_feed.py `chase`). No DOM here.
//
// A run carries, per kind, the tensor arrays chase/<kind>/scores [questions x ticks x lines] and
// chase/<kind>/hops [questions x 3] (hop1, hop2, fed; fed -1 = none), and config chase.ks (the tick
// of each scores row, e.g. 1,2,4,8,16). Tick 1 should land on hop 1, later ticks on hop 2. With the
// visited mask on, the lines visited by then (tick 1's top and the fed line) score exactly 0 from
// the second row on.

export interface ChaseKind {
  kind: string; nq: number; nk: number; nl: number;
  /** [q][k][line] row-major */
  scores: Float32Array;
  /** [q][hop1, hop2, fed] */
  hops: Float32Array;
}

export const SCORES_KEY = /^chase\/(.+)\/scores$/;
export const kindsOf = (arrayKeys: string[]): string[] => arrayKeys.map((k) => k.match(SCORES_KEY)?.[1]).filter((k): k is string => !!k);

/** the tick of each scores row, from config chase.ks ("1,2,4,8,16" in the index, an array in the API) */
export function ticksOf(config: Record<string, unknown>, nk: number): number[] {
  const raw = config['chase.ks'] ?? (config.chase as Record<string, unknown> | undefined)?.ks;
  const ks = Array.isArray(raw) ? raw.map(Number) : typeof raw === 'string' ? raw.split(',').map(Number) : [];
  return ks.length === nk && ks.every(Number.isFinite) ? ks : Array.from({ length: nk }, (_, i) => i + 1);
}

export function row(d: ChaseKind, q: number, k: number): Float32Array {
  const o = (q * d.nk + k) * d.nl;
  return d.scores.subarray(o, o + d.nl);
}
/** argmax, the last one on ties (as the bench's Rust `max_by`, so counts match its result file) */
export function top(s: ArrayLike<number>): number {
  let b = 0;
  for (let i = 1; i < s.length; i++) if (s[i] >= s[b]) b = i;
  return b;
}
export interface Hops { hop1: number; hop2: number; fed: number }
export function hopsOf(d: ChaseKind, q: number): Hops {
  return { hop1: d.hops[q * 3], hop2: d.hops[q * 3 + 1], fed: d.hops[q * 3 + 2] };
}
/** lines masked from the second row on: tick 1's own top, and the fed line */
export function visited(d: ChaseKind, q: number): number[] {
  const t1 = top(row(d, q, 0)), fed = hopsOf(d, q).fed;
  return fed >= 0 && fed !== t1 ? [t1, fed] : [t1];
}
/** whether the dump agrees with the rule: every visited line is exactly 0 at every later row
 *  (false = no mask in this run, or a different rule; the view then marks nothing as masked) */
export function maskHolds(d: ChaseKind): boolean {
  for (let q = 0; q < d.nq; q++) {
    const v = visited(d, q);
    for (let k = 1; k < d.nk; k++) { const s = row(d, q, k); if (v.some((l) => s[l] !== 0)) return false; }
  }
  return d.nk > 1;
}

export interface KindStats {
  /** % of questions whose tick-1 top is hop 1 */
  hop1At1: number;
  /** per row: % whose top is hop 2 (the result file's "hop2 @1") */
  hop2At1: number[];
  /** per row: % whose top is the fed line (questions with one) */
  topFed: number[];
  nFed: number;
}
export function stats(d: ChaseKind): KindStats {
  const pc = (n: number, of: number) => (of ? (100 * n) / of : NaN);
  let h1 = 0, nFed = 0;
  const h2 = new Array<number>(d.nk).fill(0), tf = new Array<number>(d.nk).fill(0);
  for (let q = 0; q < d.nq; q++) {
    const h = hopsOf(d, q);
    if (top(row(d, q, 0)) === h.hop1) h1++;
    if (h.fed >= 0) nFed++;
    for (let k = 0; k < d.nk; k++) {
      const t = top(row(d, q, k));
      if (t === h.hop2) h2[k]++;
      if (h.fed >= 0 && t === h.fed) tf[k]++;
    }
  }
  return { hop1At1: pc(h1, d.nq), hop2At1: h2.map((n) => pc(n, d.nq)), topFed: tf.map((n) => pc(n, nFed)), nFed };
}

/** questions whose top at row k is not hop 2 */
export function failures(d: ChaseKind, k: number): number[] {
  const out: number[] = [];
  for (let q = 0; q < d.nq; q++) if (top(row(d, q, k)) !== hopsOf(d, q).hop2) out.push(q);
  return out;
}

/** what the top line at row k is, in words: "hop 2", "hop 1", "fed", or "line 3" */
export function topLabel(d: ChaseKind, q: number, k: number): { line: number; tag: string; hit: boolean } {
  const t = top(row(d, q, k)), h = hopsOf(d, q);
  const tag = t === h.hop2 ? 'hop 2' : t === h.hop1 ? 'hop 1' : t === h.fed ? 'fed' : `line ${t}`;
  return { line: t, tag, hit: t === h.hop2 };
}

/** reported values from the summary (chase/<kind>/reported/K<tick>, from the result file) */
export function reported(summary: Record<string, unknown>, kind: string, ticks: number[]): (number | null)[] {
  return ticks.map((t) => { const v = summary[`chase/${kind}/reported/K${t}`]; return typeof v === 'number' ? v : null; });
}
/** the result file prints one decimal: a dump value matches when it rounds to the reported one */
export const matches = (fromDump: number, rep: number): boolean => Math.abs(Math.round(fromDump * 10) / 10 - rep) < 0.05;
