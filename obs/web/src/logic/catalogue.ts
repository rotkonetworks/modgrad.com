// The run catalogue built in the browser from manifests (design docs/design/obs-client-side.md §3.4,
// slice 5), instead of /api/index entries the server builds by parsing every run. A manifest is what
// the server wrote itself (config, summary, finished, key lists, committed lengths, mtime); an index
// entry also holds what only reading the rows gives: last_step, n_rows, each key's point count, the
// arrays' kind/shape/step count, event and skipped-line counts. A run built here is `partial` until
// the run worker has counted it (runWorker.ts op `census`, or the pass that opens it); see
// stores/runs.ts for when that happens and Run.partial for what is missing meanwhile.
//
// DOM-free: the live client (liveClient.ts) builds its entries with it too.
import type { Index, Run, Scalar } from '@/logic/types';

export interface Manifest {
  run: string; epoch: number | string; finished: boolean;
  committed: Record<string, number>;
  keys: { metrics: string[]; arrays: string[] };
  name?: string | null; config?: unknown; meta?: Record<string, unknown> | null; summary?: unknown;
  start_unix?: number | null; updated?: number | null; elapsed_s?: number; end_unix?: number;
}
export interface ManifestPage {
  manifests: Manifest[]; next_cursor: string | null; total: number; generated_unix: number;
  server?: boolean; dev?: boolean; project?: string | null; errors?: unknown[];
}

/** Most runs one catalogue holds. The listing is unbounded (pages), the browser is not. */
export const MAX_RUNS = 5000;
export const PAGE = 200;

/** `a.b` -> scalar, as the server's index entry flattens config (depth 3) and summary (depth 2):
 *  numbers and booleans, strings up to 120 bytes, numeric arrays of at most 16 as "1,2,3" */
export function flatten(prefix: string, v: unknown, out: Record<string, Scalar>, depth: number): void {
  if (v !== null && typeof v === 'object' && !Array.isArray(v)) {
    if (depth <= 0) return;
    for (const [k, x] of Object.entries(v as Record<string, unknown>)) flatten(prefix ? `${prefix}.${k}` : k, x, out, depth - 1);
  } else if (typeof v === 'number' || typeof v === 'boolean') out[prefix] = v;
  else if (typeof v === 'string') { if (new TextEncoder().encode(v).length <= 120) out[prefix] = v; }
  else if (Array.isArray(v) && v.length <= 16 && v.every((x) => typeof x === 'number')) out[prefix] = v.join(',');
}

const str = (v: unknown): string | undefined => (typeof v === 'string' ? v : undefined);

/** the run list entry a manifest describes; counts the manifest does not hold are left out */
export function runFromManifest(m: Manifest): Run {
  const meta = (m.meta || {}) as Record<string, unknown>;
  const extra = (meta.extra || {}) as Record<string, unknown>;
  const parts = m.run.split('/');
  const sum = (m.summary && typeof m.summary === 'object' ? m.summary : {}) as Record<string, unknown>;
  const config: Record<string, Scalar> = {}, summary: Record<string, Scalar> = {};
  flatten('', m.config, config, 3);
  flatten('', m.summary, summary, 2);
  const metrics: Run['metrics'] = {}, arrays: Run['arrays'] = {};
  for (const k of m.keys?.metrics || []) metrics[k] = {};
  for (const k of m.keys?.arrays || []) arrays[k] = {};
  const start = typeof meta.start_unix === 'number' ? meta.start_unix : null;
  const c = m.committed || {};
  return {
    id: m.run,
    name: str(m.name) ?? parts[parts.length - 1],
    source: str(extra.source) ?? (parts.length >= 2 ? parts[0] : str(meta.project) ?? 'local'),
    path: 'runs/' + m.run,
    project: str(meta.project),
    meta: { git: str(meta.git) ?? null, hostname: str(meta.hostname) ?? null, start_unix: start, legacy_log: str(extra.legacy_log) },
    config, summary,
    finished: !!m.finished,
    // the newest write, as seconds into the run: the clock liveAge() reads until the rows are counted
    last_t: start != null && typeof m.updated === 'number' ? Math.max(0, m.updated - start) : null,
    last_step: null,
    metrics, arrays,
    n_events: c.events > 0 ? 1 : 0,
    n_samples: c.samples > 0 ? 1 : 0,
    unparsed: Array.isArray(sum.legacy_unparsed) ? (sum.legacy_unparsed as unknown[]).filter((x): x is string => typeof x === 'string').slice(0, 50) : [],
    has_small: false,
    partial: true,
    committed: { ...c },
  };
}

/** a manifest page as the fields the dashboard reads from an index */
const hasPage = (j: unknown): j is ManifestPage => !!j && typeof j === 'object' && (j as ManifestPage).server === true && Array.isArray((j as ManifestPage).manifests);

/** `api/v1/manifests?...` for the query of an `api/index?...` url */
export const manifestsURL = (idxURL: string): string => idxURL.replace(/^api\/index/, 'api/v1/manifests');

/** Every page of the listing as an Index of partial runs. `null`: no manifest listing here (an older
 *  server, a static export), the caller takes the old path. A listing larger than MAX_RUNS stops there
 *  (by run id) and says so in `errors`. */
export async function fetchCatalogue(idxURL: string, get: (url: string) => Promise<Response>): Promise<(Index & { total: number }) | null> {
  const base = manifestsURL(idxURL);
  const runs: Run[] = [], errors: unknown[] = [];
  let cursor: string | null = null, first: ManifestPage | null = null;
  for (;;) {
    const sep = base.includes('?') ? '&' : '?';
    const r = await get(`${base}${sep}limit=${PAGE}${cursor ? '&cursor=' + encodeURIComponent(cursor) : ''}`);
    if (!r.ok) { if (!first) return null; throw new Error(`manifests: HTTP ${r.status}`); }
    let j: unknown;
    try { j = await r.json(); } catch { if (!first) return null; throw new Error('manifests: not JSON'); }
    if (!hasPage(j)) { if (!first) return null; throw new Error('manifests: unexpected page'); }
    first ??= j;
    for (const m of j.manifests) runs.push(runFromManifest(m));
    errors.push(...(j.errors || []));
    cursor = j.next_cursor;
    if (!cursor) break;
    if (runs.length >= MAX_RUNS) { errors.push(`the catalogue shows the first ${runs.length} of ${j.total} runs (by id); open a project to see the rest`); break; }
  }
  return { runs, generated_unix: first.generated_unix, errors, server: true, dev: !!first.dev, total: first.total };
}

/** the manifest of one run (a new run announced by the live stream), as a catalogue entry */
export async function fetchEntry(base: string, run: string, get: (url: string) => Promise<Response>): Promise<Run | null> {
  const r = await get(`${base}api/v1/runs/${run.split('/').map(encodeURIComponent).join('/')}/manifest`);
  if (!r.ok) return null;
  const m = await r.json() as Manifest;
  return m && typeof m.run === 'string' ? runFromManifest(m) : null;
}
