// Summary comparison: a run's final numbers (its `summary`, not its step history) compared across
// runs grouped by config. Pure helpers, no DOM. A board may carry `summaries: [SummarySpec]`; each
// is drawn above the query panels (components/SummaryPanel.tsx).
//
// A spec names one summary key. Its points are the key itself, or the keys under it that end in a
// number: `chain/acc/k1`, `chain/acc/k4`, ... give a curve over k = 1, 4, ... Runs are grouped by
// the `by` config fields (all matched runs with the same values are one group, whatever else
// differs, e.g. the experiment that ran them); a group's value is the mean over its members, with
// the sd and the members' `over` values (default seed) beside it.
import type { Run } from '@/logic/types';

export interface SummarySpec { title?: string; key: string; match?: string; by?: string[]; over?: string }

/** keeps the fields it knows, drops a spec without a key */
export function validSummaries(j: unknown): SummarySpec[] {
  if (!Array.isArray(j)) return [];
  const out: SummarySpec[] = [];
  for (const s0 of j) {
    const s = (s0 || {}) as Record<string, unknown>;
    if (typeof s.key !== 'string' || !s.key.trim()) continue;
    const spec: SummarySpec = { key: s.key.trim() };
    if (typeof s.title === 'string' && s.title) spec.title = s.title;
    if (typeof s.match === 'string' && s.match.trim()) spec.match = s.match.trim();
    if (Array.isArray(s.by)) spec.by = s.by.map(String).filter(Boolean);
    else if (typeof s.by === 'string' && s.by.trim()) spec.by = s.by.split(',').map((x) => x.trim()).filter(Boolean);
    if (typeof s.over === 'string' && s.over.trim()) spec.over = s.over.trim();
    out.push(spec);
  }
  return out;
}

export interface SummaryPoint { label: string; x: number | null; key: string }
/** the points of `key` in one run's summary: numbered children (sorted by number), else the key */
export function summaryPoints(key: string, summary: Record<string, unknown>): SummaryPoint[] {
  const pre = key.replace(/\/+$/, '') + '/';
  const pts: SummaryPoint[] = [];
  for (const k of Object.keys(summary)) {
    if (!k.startsWith(pre)) continue;
    const m = k.slice(pre.length).match(/^([A-Za-z_]*)(\d+(?:\.\d+)?)$/);
    if (m) pts.push({ label: m[0], x: +m[2], key: k });
  }
  if (pts.length) return pts.sort((a, b) => (a.x as number) - (b.x as number));
  return key in summary ? [{ label: key.split('/').pop() || key, x: null, key }] : [];
}

const num = (v: unknown): number => (typeof v === 'number' ? v : typeof v === 'string' && v.trim() !== '' ? +v : NaN);
const cfg = (r: Run, f: string): string => { const v = r.config[f]; return v === undefined || v === null || typeof v === 'object' ? '-' : String(v); };

export interface SummaryGroup {
  label: string; runs: string[]; over: string[];
  /** per point (same order as SummaryTable.points): mean, sd (0 when n < 2), n with a finite value */
  mean: number[]; sd: number[]; n: number[];
}
export interface SummaryTable { points: SummaryPoint[]; groups: SummaryGroup[]; by: string[]; over: string }

/** config fields whose value differs among `runs`, except `over` */
export function varyingFields(runs: Run[], over: string): string[] {
  const vals = new Map<string, Set<string>>();
  for (const r of runs) for (const k of Object.keys(r.config)) if (k !== over && typeof r.config[k] !== 'object') vals.set(k, new Set());
  for (const r of runs) for (const k of vals.keys()) vals.get(k)!.add(cfg(r, k));
  return [...vals.entries()].filter(([, s]) => s.size > 1).map(([k]) => k).sort();
}

/** group `runs` (already matched) by spec.by (default: the config fields that vary, except over) */
export function summaryTable(spec: SummarySpec, runs: Run[]): SummaryTable {
  const over = spec.over || 'seed';
  const withKey = runs.filter((r) => summaryPoints(spec.key, r.summary || {}).length);
  const by = spec.by && spec.by.length ? spec.by : varyingFields(withKey, over);
  // the union of points over the runs, by key suffix
  const pm = new Map<string, SummaryPoint>();
  for (const r of withKey) for (const p of summaryPoints(spec.key, r.summary)) if (!pm.has(p.label)) pm.set(p.label, p);
  const points = [...pm.values()].sort((a, b) => (a.x ?? 0) - (b.x ?? 0) || a.label.localeCompare(b.label));
  const gm = new Map<string, Run[]>();
  for (const r of withKey) { const g = by.map((f) => cfg(r, f)).join('\u0001'); if (!gm.has(g)) gm.set(g, []); gm.get(g)!.push(r); }
  const groups: SummaryGroup[] = [...gm.entries()].map(([g, rs]) => {
    const parts = g.split('\u0001');
    const label = by.length ? by.map((f, i) => (by.length === 1 ? parts[i] : `${f}=${parts[i]}`)).join(' ') : 'all';
    const mean: number[] = [], sd: number[] = [], n: number[] = [];
    for (const p of points) {
      const vs = rs.map((r) => num(r.summary[p.key])).filter(Number.isFinite);
      const m = vs.length ? vs.reduce((a, b) => a + b, 0) / vs.length : NaN;
      mean.push(m); n.push(vs.length);
      sd.push(vs.length > 1 ? Math.sqrt(vs.reduce((a, b) => a + (b - m) ** 2, 0) / (vs.length - 1)) : 0);
    }
    return { label, runs: rs.map((r) => r.id), over: rs.map((r) => cfg(r, over)), mean, sd, n };
  });
  // numeric group values sort as numbers (wticks 1, 2, 4, 8), the rest by text
  groups.sort((a, b) => { const x = +a.label, y = +b.label; return Number.isFinite(x) && Number.isFinite(y) ? x - y : a.label.localeCompare(b.label, undefined, { numeric: true }); });
  return { points, groups, by, over };
}
