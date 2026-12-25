// Runs: the catalogue (manifest pages built in the browser, the server's api/index, or a static
// index.json), selection, and data access.
//
// Reactivity: run objects are plain (live updates mutate them in place); signals say what changed:
//   runsVersion()      the run list or any run's table fields changed (runs table, browser)
//   catalogVersion()   runs were added/removed or a run gained metric keys: every query re-plans
//   runVersion(id)     that run's rows changed: only panels reading it re-evaluate
// Series are cached per run and metric as mutable arrays; live rows are appended in place.
import { createSignal, type Accessor, type Setter } from 'solid-js';
import { fmt, nums } from '@/lib/fmt';
import type { ArrayFile, Index, Run, RunEvent } from '@/logic/types';
import { catalogText } from '@/logic/data';
import { dataURL } from '@/lib/base';
import { lineage } from '@/stores/lineage';
import { readSeries, readEvents, readArray, readerUsable, readerDrop, readerCensus, readerWanted, setReaderHooks, ReaderRefused, type Census } from '@/logic/runReader';
import { fetchCatalogue } from '@/logic/catalogue';

/** `catalogue`: where the run list came from. 'manifests': built here from api/v1/manifests pages (runs are
 *  `partial` until counted); 'index': the server's api/index (or index.json), counts included */
export const S = { api: false, dev: false, catalogue: 'index' as 'manifests' | 'index', index: null as Index | null, runs: [] as Run[], byId: new Map<string, Run>() };

const [runsVersion, setRunsVersion] = createSignal(0);
const [catalogVersion, setCatalogVersion] = createSignal(0);
export { runsVersion, catalogVersion };
export const touchRuns = (): void => { setRunsVersion((v) => v + 1); };
let catalogCache: { v: number; l: unknown; text: string } = { v: -1, l: null, text: '' };
/** the query catalog (tab-separated), recomputed when the catalog version or the browser-set
 *  lineage (stores/lineage.ts) changes */
export function catalog(): string {
  const v = catalogVersion(), l = lineage();
  if (catalogCache.v !== v || catalogCache.l !== l) catalogCache = { v, l, text: catalogText(S.runs, l) };
  return catalogCache.text;
}
function bumpCatalog(): void { setCatalogVersion((v) => v + 1); setRunsVersion((v) => v + 1); }

const runSigs = new Map<string, [Accessor<number>, Setter<number>]>();
function runSig(id: string): [Accessor<number>, Setter<number>] {
  let s = runSigs.get(id);
  if (!s) { s = createSignal(0); runSigs.set(id, s); }
  return s;
}
export const runVersion = (id: string): number => runSig(id)[0]();
export const bumpRun = (id: string): void => { runSig(id)[1]((v) => v + 1); };

// ------------------------------------------------------------ selection (Runs table checkboxes)
const [selSig, setSelSig] = createSignal<Set<string>>(new Set(), { equals: false });
export const selection = selSig;
export function setSelection(fn: (s: Set<string>) => void): void { const s = selSig(); fn(s); setSelSig(s); }
export const selectedRuns = (): Run[] => { const s = selSig(); runsVersion(); return S.runs.filter((r) => s.has(r.id)); };

// ------------------------------------------------------------ errors
const [errs, setErrs] = createSignal<string[]>([]);
export const errors = errs;
export function err(msg: string): void { setErrs((e) => (e.includes(msg) ? e : [...e, msg])); }
export function dismissErrors(): void { setErrs([]); }

// ------------------------------------------------------------ fetch cache
const cache = new Map<string, Promise<unknown>>();
// Snapshot mode: a `bundle.json` next to the data ({path: json}) carries every static file in one
// request, so a shared snapshot is a single data file. Absent bundle → per-file fetches as usual.
let bundle: Promise<Record<string, unknown> | null> | null = null;
function loadBundle(): Promise<Record<string, unknown> | null> {
  bundle ??= fetch(dataURL('bundle.json'), { cache: 'no-store' })
    .then((r) => (r.ok ? (r.json() as Promise<Record<string, unknown>>) : null))
    .catch(() => null);
  return bundle;
}
function fetchJSON(path: string): Promise<unknown> {
  const direct = () => fetch(dataURL(path), { cache: 'no-store' }).then((r) => { if (!r.ok) throw new Error(path + ': HTTP ' + r.status); return r.json(); });
  if (path.startsWith('api/')) return direct();
  return loadBundle().then((b) => (b && path in b ? b[path] : direct()));
}
export function getJSON<T>(path: string): Promise<T> {
  let p = cache.get(path);
  if (!p) {
    p = fetchJSON(path);
    p.catch(() => cache.delete(path));
    cache.set(path, p);
  }
  return p as Promise<T>;
}
const enc = encodeURIComponent;
/** the one place that knows where data lives: static export files or the server API */
export const src = {
  metric: (run: Run, key: string) => (S.api ? `api/runs/${enc(run.id)}/metrics/${enc(key)}?max_points=4000` : run.path + '/' + run.metrics[key].file),
  array: (run: Run, key: string) => (S.api ? `api/runs/${enc(run.id)}/arrays/${enc(key)}?max_steps=200` : run.path + '/' + run.arrays[key].file),
  events: (run: Run) => (S.api ? `api/runs/${enc(run.id)}/events` : run.path + '/events.json'),
};

// ------------------------------------------------------------ series store
export interface SeriesData { steps: number[]; values: number[] }
const series = new Map<string, Promise<SeriesData | null>>();
const skey = (id: string, k: string) => id + '\u0001' + k;
/** series served by the run worker: live bytes re-read them (reader hooks below), rows are not appended */
const readerKeys = new Set<string>();
/** series of a run read from the server's per-series endpoint because the worker failed, and the most that is done */
const fallbacks = new Map<string, number>();
export const SERVER_FALLBACK_MAX = 4;
// Local runs (dropped files) are served from memory; like the server's ?max_points, long series
// are strided (never averaged).
const LOCAL_MAX_POINTS = 4000;
function localSeries(m: { step: ArrayLike<number>; value: ArrayLike<number> }): SeriesData {
  const n = m.step.length;
  if (n <= LOCAL_MAX_POINTS) return { steps: Array.from(m.step), values: Array.from(m.value) };
  const k = Math.ceil(n / LOCAL_MAX_POINTS), steps: number[] = [], values: number[] = [];
  for (let i = 0; i < n; i++) if (i % k === 0 || i === n - 1) { steps.push(m.step[i]); values.push(m.value[i]); }
  return { steps, values };
}
async function fetchSeries(run: Run, key: string): Promise<SeriesData | null> {
  if (run.local) return run.local.metrics[key] ? localSeries(run.local.metrics[key]) : null;
  if (run.data && run.data[key]) return { steps: run.data[key].step, values: Array.from(nums(run.data[key].value)) };
  if (!S.api && run.has_small) {
    const sm = await getJSON<{ step: number[]; keys: Record<string, (number | null)[]> }>(run.path + '/metrics.small.json');
    return { steps: sm.step.slice(), values: Array.from(nums(sm.keys[key] || [])) };
  }
  if (!run.metrics[key]) return null;
  if (S.api && readerUsable()) {
    // committed bytes parsed in the run worker; the server's parsed endpoint is the fallback, for a few
    // series only (review r14: a store that failed or ran out of budget sent one server read per series,
    // 1,359 of them from the Anomalies panel). A refusal on purpose is never retried on the server.
    try {
      const r = await readSeries(run.id, key);
      readerKeys.add(skey(run.id, key));
      if (r) noteRows(run, key, r.n, r.rows);
      return r ? { steps: r.steps, values: r.values } : { steps: [], values: [] };
    } catch (e) {
      if (e instanceof ReaderRefused) return { steps: [], values: [] }; // the worker said why (a notice is shown)
      const n = (fallbacks.get(run.id) ?? 0) + 1;
      fallbacks.set(run.id, n);
      if (n > SERVER_FALLBACK_MAX) {
        if (n === SERVER_FALLBACK_MAX + 1) err(`run ${run.id}: the browser reader is not working (${String((e as Error)?.message || e)}); more than ${SERVER_FALLBACK_MAX} series are not fetched from the server one by one. Reload the page, or add ?reader=server.`);
        return { steps: [], values: [] };
      }
    }
  }
  const j = await getJSON<{ step: number[]; value: (number | null)[] }>(src.metric(run, key));
  return { steps: j.step.slice(), values: Array.from(nums(j.value)) };
}
/** one metric of one run: cached, kept current by live rows */
export function metricSeries(run: Run, key: string): Promise<SeriesData | null> {
  const k = skey(run.id, key);
  let p = series.get(k);
  if (!p) { p = fetchSeries(run, key); p.catch(() => series.delete(k)); series.set(k, p); }
  return p;
}
function dropRunCaches(r: Run): void {
  for (const k of [...series.keys()]) if (k.startsWith(r.id + '\u0001')) series.delete(k);
  for (const k of [...readerKeys]) if (k.startsWith(r.id + '\u0001')) readerKeys.delete(k);
  fallbacks.delete(r.id);
  for (const k of [...arrays.keys()]) if (k.startsWith(r.id + '\u0001')) arrays.delete(k);
  void readerDrop(r.id);
  for (const k of [...cache.keys()]) if ((r.path && k.startsWith(r.path + '/')) || k.startsWith(`api/runs/${enc(r.id)}/`)) cache.delete(k);
  events.delete(r.id);
}

/** live rows: append to loaded series in place (a re-send of the last step overwrites it) */
export async function appendRows(runId: string, rows: { step: number; [k: string]: number | undefined }[]): Promise<{ newKeys: boolean }> {
  const r = S.byId.get(runId);
  if (!r) return { newKeys: false };
  let newKeys = false;
  const waits: Promise<unknown>[] = [];
  for (const row of rows) {
    if (r.last_step == null || row.step > r.last_step) r.last_step = row.step;
    if (typeof row.t === 'number') r.last_t = row.t;
    for (const [k, v] of Object.entries(row)) {
      if (k === 'step' || k === 't' || typeof v !== 'number') continue;
      if (!r.metrics[k]) { r.metrics[k] = r.partial ? {} : { file: 'metrics/' + k + '.json', n: 0 }; newKeys = true; }
      if (!r.partial) r.metrics[k].n = (r.metrics[k].n ?? 0) + 1; // a run not counted yet has no base to add to
      const p = readerKeys.has(skey(runId, k)) ? undefined : series.get(skey(runId, k));
      if (p) waits.push(p.then((s) => {
        if (!s) return;
        const n = s.steps.length;
        if (!n || row.step > s.steps[n - 1]) { s.steps.push(row.step); s.values.push(v); }
        else if (row.step === s.steps[n - 1]) s.values[n - 1] = v;
      }).catch(() => {}));
    }
  }
  if (!r.partial) r.n_rows = (r.n_rows || 0) + rows.length;
  await Promise.all(waits);
  bumpRun(runId);
  // new metric keys change the catalog: queries re-plan and the default board may follow
  if (newKeys) changed({ added: [], updated: [] }); else touchRuns();
  return { newKeys };
}

// ------------------------------------------------------------ counting the runs of a manifest catalogue
/** What opening a run's key counted on the way (the worker's pass that fills the column): rows, newest
 *  step and time of the run, and the key's points. The rest of a partial run stays uncounted. */
function noteRows(run: Run, key: string, n: number, rows: { n_rows: number; last_step: number | null; last_t: number | null } | null): void {
  if (!run.partial || !rows) return;
  run.n_rows = rows.n_rows;
  if (rows.last_step != null) run.last_step = Math.max(run.last_step ?? -1, rows.last_step);
  if (rows.last_t != null) run.last_t = rows.last_t;
  if (run.metrics[key]) run.metrics[key].n = n;
  touchRuns();
}

function applyCensus(r: Run, c: Census): void {
  r.n_rows = c.n_rows; r.n_events = c.n_events; r.skipped_lines = c.skipped_lines;
  r.last_step = c.last_step;
  if (c.last_t != null) r.last_t = c.last_t;
  // the counted keys are the index entry's: keys with a value in some row
  r.metrics = {};
  for (const [k, n] of Object.entries(c.metrics)) r.metrics[k] = { n };
  r.arrays = c.arrays;
  r.committed = c.committed;
  r.partial = false;
}

/** a reloaded catalogue keeps the counts of a run whose streams have not changed since */
function carryCounts(old: Run, r: Run): void {
  if (old.partial || !r.partial || JSON.stringify(old.committed) !== JSON.stringify(r.committed)) return;
  Object.assign(r, { n_rows: old.n_rows, last_step: old.last_step, last_t: old.last_t, n_events: old.n_events, skipped_lines: old.skipped_lines, metrics: old.metrics, arrays: old.arrays, partial: false });
}

/** the worker counts one run at a time; runs asked for while one is counted queue up */
const counting = new Map<string, Promise<void>>();
let countedBatch: string[] = [], countedTimer: ReturnType<typeof setTimeout> | null = null;
/** Count a partial run's rows, keys and arrays (once; resolves when done or failed). Many runs finishing
 *  together re-plan the queries once: the catalogue bump is batched. */
export function countRun(r: Run): Promise<void> {
  if (!r.partial || r.local) return Promise.resolve();
  let p = counting.get(r.id);
  if (!p) {
    p = readerCensus(r.id).then((c) => {
      const cur = S.byId.get(r.id);
      if (!cur || !cur.partial) return;
      applyCensus(cur, c);
      countedBatch.push(cur.id);
      countedTimer ??= setTimeout(() => {
        const ids = countedBatch; countedBatch = []; countedTimer = null;
        changed({ added: [], updated: ids });
      }, 250);
    }).catch(() => { /* stays partial: the manifest's facts */ }).finally(() => { counting.delete(r.id); });
    counting.set(r.id, p);
  }
  return p;
}
/** committed bytes of a run's streams, from its manifest */
const committedBytes = (r: Run): number => Object.values(r.committed || {}).reduce((a, b) => a + b, 0);
/** Runs counted without being asked: those that are small, and those whose manifest listed no metric
 *  keys for a metrics stream that holds bytes (an old run: its keys are only in the rows). The rest
 *  are counted when a view needs it (Details, Arrays) or when their first chart opens them. */
export const AUTO_COUNT_BYTES = 4 << 20;
export const AUTO_COUNT_RUNS = 300;
function countSmallRuns(): void {
  const todo = S.runs.filter((r) => r.partial && !r.local && (committedBytes(r) <= AUTO_COUNT_BYTES || (r.committed?.metrics && !Object.keys(r.metrics).length)));
  (async () => { for (const r of todo.slice(0, AUTO_COUNT_RUNS)) await countRun(r); })();
}

// ------------------------------------------------------------ events and arrays
const events = new Map<string, Promise<RunEvent[]>>();
export function eventsOf(runId: string): Promise<RunEvent[]> {
  let p = events.get(runId);
  if (!p) {
    const run = S.byId.get(runId);
    const old = (r: Run) => getJSON<RunEvent[]>(src.events(r)).catch(() => []);
    p = !run ? Promise.resolve([]) : run.local ? Promise.resolve(run.local.events || []) : run.n_events ? (S.api && readerUsable() ? readEvents(run.id).catch(() => old(run)) : old(run)) : Promise.resolve([]);
    events.set(runId, p);
  }
  return p;
}
export function invalidateEvents(runId: string): void { events.delete(runId); }
const arrays = new Map<string, Promise<ArrayFile>>();
export function arrayOf(run: Run, key: string): Promise<ArrayFile> {
  if (run.local) return Promise.resolve(run.local.arrays[key]);
  if (!(S.api && readerUsable())) return getJSON<ArrayFile>(src.array(run, key));
  const k = skey(run.id, key);
  let p = arrays.get(k);
  if (!p) { p = readArray(run.id, key).catch(() => getJSON<ArrayFile>(src.array(run, key))); p.catch(() => arrays.delete(k)); arrays.set(k, p); }
  return p;
}

// New bytes ingested by the run worker (SSE `committed` events, forwarded in stores/live.ts): the
// run's worker-served series and arrays are stale. Re-read at most every 400 ms per run.
const refresh = new Map<string, ReturnType<typeof setTimeout>>();
setReaderHooks({
  updated: (run, streams) => {
    if (streams.includes('events')) invalidateEvents(run);
    if (refresh.has(run)) return;
    refresh.set(run, setTimeout(() => {
      refresh.delete(run);
      if (streams.includes('metrics')) for (const k of [...readerKeys]) if (k.startsWith(run + '\u0001')) { series.delete(k); readerKeys.delete(k); }
      if (streams.includes('arrays')) for (const k of [...arrays.keys()]) if (k.startsWith(run + '\u0001')) arrays.delete(k);
      bumpRun(run);
    }, 400));
  },
  notice: (_run, text) => { err(text); },
});

// ------------------------------------------------------------ run list changes
const DEFAULTS = (): Omit<Run, 'id'> => ({ source: 'added', project: '', config: {}, summary: {}, metrics: {}, arrays: {}, unparsed: [], meta: {}, n_rows: 0, n_events: 0 });
export interface RunsChanged { added: string[]; updated: string[] }
const listeners = new Set<(c: RunsChanged) => void>();
export function onRunsChanged(fn: (c: RunsChanged) => void): () => void { listeners.add(fn); return () => listeners.delete(fn); }
export function changed(c: RunsChanged): void {
  bumpCatalog();
  for (const id of c.updated) bumpRun(id);
  for (const fn of listeners) fn(c);
  document.dispatchEvent(new CustomEvent('obs:runs-changed', { detail: c }));
}
/** Register new runs or replace existing ones (by id), e.g. from a live feed or another module.
 *  Each run needs at least {id, metrics: {key: {file, n}}}; missing fields get defaults. Cached
 *  data of an updated run is dropped so it is re-read. */
export function upsertRuns(runs: Partial<Run>[] | Partial<Run>, opts: { select?: boolean } = {}): RunsChanged {
  const added: string[] = [], updated: string[] = [];
  const sel = selSig();
  for (const r0 of ([] as Partial<Run>[]).concat(runs)) {
    if (!r0 || !r0.id) continue;
    const r = { ...DEFAULTS(), ...r0 } as Run;
    const i = S.runs.findIndex((x) => x.id === r.id);
    if (i >= 0) { dropRunCaches(S.runs[i]); S.runs[i] = r; updated.push(r.id); }
    else { S.runs.push(r); added.push(r.id); }
    S.byId.set(r.id, r);
    if (opts.select !== false && !r.config.synthetic) sel.add(r.id);
  }
  setSelSig(sel);
  changed({ added, updated });
  return { added, updated };
}
/** add runs under unique ids (dropped files: a second drop of the same name becomes name~2) */
export function addRunsUnique(runs: Run[], { select = true } = {}): string[] {
  const sel = selSig(), ids: string[] = [];
  for (const r of runs) {
    let id = r.id, k = 2; while (S.byId.has(id)) id = `${r.id}~${k++}`; r.id = id;
    S.runs.push(r); S.byId.set(r.id, r); if (select) sel.add(r.id); ids.push(id);
  }
  setSelSig(sel);
  changed({ added: ids, updated: [] });
  return ids;
}
export function removeRuns(pred: (r: Run) => boolean): void {
  for (const r of S.runs.filter(pred)) dropRunCaches(r);
  S.runs = S.runs.filter((r) => !pred(r)); S.byId.clear(); for (const r of S.runs) S.byId.set(r.id, r);
  setSelection((s) => { for (const id of [...s]) if (!S.byId.has(id)) s.delete(id); });
  changed({ added: [], updated: [] });
}
export function indexURL(project: string | null, run: string | null): string {
  const p = project || (run && run.startsWith('anon-') ? run.split('/')[0] : null);
  return 'api/index' + (p ? '?project=' + enc(p) : '');
}
/** re-read the index (reload button, live resync); local runs stay */
export async function reloadIndex(idxURL: string): Promise<void> {
  cache.clear(); series.clear(); events.clear(); arrays.clear(); readerKeys.clear();
  try {
    const idx = S.api && S.catalogue === 'manifests' ? await fetchCatalogue(idxURL, getNoStore).catch(() => null) : null;
    if (idx) S.index = idx; else { S.catalogue = 'index'; S.index = S.api ? await (await fetch(dataURL(idxURL), { cache: 'no-store' })).json() : await getJSON<Index>('index.json'); }
  } catch (e) { err(String(e)); return; }
  for (const e of S.index!.errors || []) err(typeof e === 'string' ? e : 'listing error: ' + JSON.stringify(e));
  const local = S.runs.filter((r) => r.local);
  for (const r of S.index!.runs) { const old = S.byId.get(r.id); if (old) carryCounts(old, r); }
  S.runs = S.index!.runs.concat(local); S.byId.clear(); for (const r of S.runs) S.byId.set(r.id, r);
  setSelection((s) => { for (const id of [...s]) if (!S.byId.has(id)) s.delete(id); });
  changed({ added: [], updated: S.runs.map((r) => r.id) });
  if (S.catalogue === 'manifests') countSmallRuns();
}
const getNoStore = (url: string): Promise<Response> => fetch(dataURL(url), { cache: 'no-store' });
/** first load: server mode when the API answers, else static files next to the page */
export async function loadIndex(idxURL: string): Promise<void> {
  // server mode: the manifest listing (the catalogue is built here, runs are counted by the worker) when the
  // reader is on and the server has it; else the server's index
  if (readerWanted() && typeof Worker !== 'undefined') {
    try { const idx = await fetchCatalogue(idxURL, getNoStore); if (idx) { S.api = true; S.dev = !!idx.dev; S.index = idx; S.catalogue = 'manifests'; } } catch { /* the old index */ }
  }
  if (!S.api) {
    try { const r = await fetch(dataURL(idxURL), { cache: 'no-store' }); if (r.ok) { const j = await r.json() as Index; if (j.server) { S.api = true; S.dev = !!j.dev; S.index = j; } } } catch { /* static mode */ }
  }
  if (!S.api) {
    try { S.index = await getJSON<Index>('index.json'); }
    catch (e) { err('could not load index.json (' + e + '). Put index.json and runs/ next to this page (scripts/obs_collect.sh writes them), or run modgrad-server. Dropped log files still work.'); S.index = { runs: [], generated_unix: Date.now() / 1000 }; }
  }
  S.runs = S.index!.runs; S.byId.clear(); for (const r of S.runs) S.byId.set(r.id, r);
  for (const e of S.index!.errors || []) err(typeof e === 'string' ? e : 'export error: ' + JSON.stringify(e));
  setSelection((s) => { for (const r of S.runs) if (!r.config.synthetic) s.add(r.id); });
  bumpCatalog();
  if (S.catalogue === 'manifests') countSmallRuns();
}
export function genMeta(): string {
  runsVersion();
  if (!S.index && !S.runs.length) return 'loading runs…'; // not "static mode, 0 runs" before the index answers
  const n = new Set(S.runs.map((r) => r.source)).size;
  const when = S.index ? new Date(S.index.generated_unix * 1000).toISOString().slice(0, 16).replace('T', ' ') + ' UTC' : '';
  return `${S.api ? 'server mode' : 'static mode'}, ${S.runs.length} run${S.runs.length === 1 ? '' : 's'} from ${n} source${n === 1 ? '' : 's'}${when ? ', index built ' + when : ''}`;
}
export const fmtConfig = (v: unknown): string => (typeof v === 'number' ? fmt(v) : String(v));

// ------------------------------------------------------------ project hierarchy helpers
export const projectOf = (r: Run): string =>
  r.project || (r.id.includes('/') ? r.id.split('/')[0] : 'ungrouped');

export const shortRunName = (r: Run): string => {
  const p = projectOf(r);
  return r.id.startsWith(p + '/') ? r.id.slice(p.length + 1) : r.id;
};

export interface ProjectSummary {
  name: string;
  count: number;
  live: number;
  latest: number;
  liveRunId: string | null;
}

const [allProjectsSig, setAllProjects] = createSignal<ProjectSummary[]>([]);
export const allProjects = allProjectsSig;

function buildProjects(runs: Run[]): ProjectSummary[] {
  const map = new Map<string, ProjectSummary>();
  for (const r of runs) {
    const name = projectOf(r);
    const ts = r.meta?.start_unix || 0;
    const isActive = !r.finished;
    let p = map.get(name);
    if (!p) { p = { name, count: 0, live: 0, latest: 0, liveRunId: null }; map.set(name, p); }
    p.count += 1;
    if (ts > p.latest) p.latest = ts;
    if (isActive) {
      p.live += 1;
      if (!p.liveRunId) p.liveRunId = r.id;
    }
  }
  return [...map.values()].sort((a, b) =>
    (b.live > 0 ? 1 : 0) - (a.live > 0 ? 1 : 0) || b.latest - a.latest || a.name.localeCompare(b.name),
  );
}

/** Refresh the global project list used by the header switcher (works even inside /p/<proj> or /r/<run>). */
export async function refreshProjects(): Promise<void> {
  if (!S.api) {
    setAllProjects(buildProjects(S.runs));
    return;
  }
  try {
    const r = await fetch(dataURL('api/index'), { cache: 'no-store' });
    if (r.ok) {
      const j = await r.json() as Index;
      setAllProjects(buildProjects(j.runs || []));
      return;
    }
  } catch { /* fall back to currently loaded runs */ }
  setAllProjects(buildProjects(S.runs));
}
