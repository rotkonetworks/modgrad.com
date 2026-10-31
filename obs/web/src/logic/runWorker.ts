// Run reader worker (design docs/design/obs-client-side.md §4): owns the run-store wasm module
// (crates/modgrad-obs-store) and one RunStore per open run. The server serves committed bytes; this
// parses them: GET api/v1/runs/<run>/manifest, then api/v1/runs/<run>/raw/<stream> in 8 MiB Range
// pages, fed to RunStore.ingest. A stream is read only while someone wants it: metrics once a chart
// asked for a key, events once the overlay asked, arrays once a key was opened. Live: the main
// thread forwards the SSE `committed` events ({op: 'committed'}); only the new byte range is fetched.
//
// Requests are {id, op, ...}; replies {id, ...} or {id, error}. Unprompted messages:
//   {type: 'updated', run, streams}   new bytes were ingested (charts of that run are stale)
//   {type: 'evicted', run}            the run's store was dropped to stay in the budget
//   {type: 'notice', run, text}       a run alone exceeds the budget (it stops growing), or the reader refused keys
//                                     past the per-run cap, or a run's store failed: shown to the user
// Ops: open, series, events, array, committed, refresh, drop, config, stats, census.
//
// Budget: the stores together stay under `budget` bytes (default 512 MiB, op `config`). The budget is
// passed into each store (`set_budget`, what is left after the other runs) and checked inside its
// `ingest` before anything grows, so a wide run cannot overshoot it by a page (review r14); a store
// that reaches it keeps what it had and stops every stream (`truncated`). Before a page is ingested
// the least recently asked-for runs without a request in flight are dropped to make room (they
// reload on demand). A run asks for at most 256 keys (MAX_WANTED_KEYS in the store); the rest are
// answered `{refused: 'cap'}`, which the main thread must not turn into per-series server reads.
//
// Threads (design §4.3): a cross-origin isolated page (COOP/COEP from modgrad-server) loads the
// multithreaded build of the same module (pkg-mt/, copied next to the bundle by vite.config.ts),
// starts a wasm-bindgen-rayon pool and the store parses each fetched page in parallel pieces; any
// failure, or a page that is not isolated, runs the single-threaded module instead. The result is
// the same either way (crates/modgrad-obs-store tests). `threads` on a request: 'off' forces the
// single-threaded build, a number sets the pool size, otherwise min(cores, 8).
//
// Census: the run list is built from manifests, which hold no row counts. `census` reads a run's
// three streams once, counting only (rows, newest step, per-key points, array records, events), for
// runs the user has not opened; an opened run reports the same from the pass that fills its columns
// (the `series` reply). One census at a time.
import init, { RunStore, Census } from '@pkg/modgrad_obs_store.js';

type Wasm = { RunStore: typeof RunStore; Census: typeof Census; threads: () => number };
let wasm: Wasm = { RunStore, Census, threads: () => 1 };
let build: 'st' | 'mt' = 'st', poolThreads = 1, bootNote = '';
let booting: Promise<void> | null = null;
/** the multithreaded build and its pool when the page is isolated and `want` allows it, else the plain module */
function boot(want: string): Promise<void> {
  return booting ??= (async () => {
    const n = want === 'off' ? 1 : Number(want) > 0 ? Math.floor(Number(want)) : Math.min(navigator.hardwareConcurrency || 1, 8);
    if (n > 1 && self.crossOriginIsolated && typeof SharedArrayBuffer !== 'undefined') {
      try {
        // not a static import: the file exists only when scripts/build_obs_wasm.sh built it
        const m = await import(/* @vite-ignore */ new URL(['..', 'pkg-mt', 'modgrad_obs_store_mt.js'].join('/'), import.meta.url).href);
        await m.default();
        await m.initThreadPool(n);
        wasm = m as Wasm; build = 'mt'; poolThreads = m.threads();
        return;
      } catch (err) { bootNote = 'threads unavailable: ' + String((err as Error)?.message || err); }
    } else if (n > 1) bootNote = self.crossOriginIsolated ? 'no SharedArrayBuffer' : 'page is not cross-origin isolated';
    await init();
  })();
}
const post = (m: unknown, transfer: Transferable[] = []) => (self as unknown as Worker).postMessage(m, transfer);

type Stream = 'metrics' | 'arrays' | 'events';
const STREAMS: Stream[] = ['metrics', 'arrays', 'events'];
const DEFAULT_BUDGET = 512 << 20;
const BATCH_MS = 15; // keys asked for within this window share one pass over the stream
let budget = DEFAULT_BUDGET;
let tick = 0;

interface Entry {
  run: string; base: string; store: RunStore | null;
  committed: Record<Stream, number>; epoch: string; finished: boolean;
  keys: Set<string>; arrKeys: Set<string>; eventsOpen: boolean;
  pend: { keys: Set<string>; arrKeys: Set<string> }; flush: { keys: Promise<void> | null; arrKeys: Promise<void> | null };
  used: number; busy: number; chain: Promise<unknown>; told: { truncated: boolean; cap: boolean };
  /** time spent in fetch and in ingest (the parse), bytes ingested */
  fetchMs: number; parseMs: number; parsed: number;
}
const entries = new Map<string, Entry>();

const enc = (run: string) => run.split('/').map(encodeURIComponent).join('/');
type Ref = { run: string; base: string };
const url = (e: Ref, tail: string) => `${e.base}api/v1/runs/${enc(e.run)}/${tail}`;

/** run `fn` after everything queued for the run; the run is not evicted meanwhile */
function enqueue<T>(e: Entry, fn: () => Promise<T>): Promise<T> {
  e.busy++;
  const p = e.chain.then(fn);
  e.chain = p.catch(() => {}).then(() => { e.busy--; });
  return p;
}
const live = (e: Entry): RunStore => { if (!e.store) throw new Error('run store was evicted'); return e.store; };

async function fetchManifest(e: Ref): Promise<{ epoch: number | string; finished: boolean; committed: Record<string, number> }> {
  const r = await fetch(url(e, 'manifest'), { cache: 'no-store' });
  if (!r.ok) throw new Error(`manifest of ${e.run}: HTTP ${r.status}`);
  return r.json();
}
async function loadManifest(e: Entry): Promise<void> {
  const m = await fetchManifest(e);
  e.epoch = String(m.epoch); e.finished = !!m.finished;
  for (const s of STREAMS) e.committed[s] = m.committed[s] || 0;
}

/** runs whose store failed (a wasm panic poisons it): they are refused, not retried on every ask */
const failed = new Map<string, string>();
class Refused extends Error { constructor(msg: string, readonly why: string) { super(msg); } }

async function openEntry(run: string, base: string): Promise<Entry> {
  const f = failed.get(run);
  if (f) throw new Refused(f, 'failed');
  let e = entries.get(run);
  if (!e) {
    e = {
      run, base, store: new wasm.RunStore(), committed: { metrics: 0, arrays: 0, events: 0 }, epoch: '', finished: false,
      keys: new Set(), arrKeys: new Set(), eventsOpen: false, pend: { keys: new Set(), arrKeys: new Set() }, flush: { keys: null, arrKeys: null },
      used: 0, busy: 0, chain: Promise.resolve(), told: { truncated: false, cap: false }, fetchMs: 0, parseMs: 0, parsed: 0,
    };
    entries.set(run, e);
    const made = e;
    try { await enqueue(made, () => loadManifest(made)); } catch (err) { dispose(made); throw err; }
  }
  e.used = ++tick;
  return e;
}

function dispose(e: Entry): void {
  entries.delete(e.run);
  if (e.store) { e.store.free(); e.store = null; }
}

const total = () => { let t = 0; for (const e of entries.values()) if (e.store) t += e.store.mem_bytes(); return t; };

/** the part of the budget run `keep` may fill: what the other runs leave */
const share = (keep: Entry): number => Math.max(0, budget - (total() - (keep.store ? keep.store.mem_bytes() : 0)));

/** headroom wanted before a page is ingested: idle runs are dropped, least recently used first, until
 *  the stores together leave this much of the budget free (or only `keep` and busy runs remain) */
const HEADROOM = 64 << 20;
function makeRoom(keep: Entry): void {
  let t = total();
  if (t + HEADROOM <= budget) return;
  const idle = [...entries.values()].filter((x) => x !== keep && !x.busy && x.store).sort((a, b) => a.used - b.used);
  for (const o of idle) {
    if (t + HEADROOM <= budget) break;
    t -= o.store!.mem_bytes();
    dispose(o);
    post({ type: 'evicted', run: o.run });
  }
}

/** tell the user once when a run's store ran out of budget */
function noteTruncated(e: Entry): void {
  const st = e.store;
  if (!st || !st.truncated() || e.told.truncated) return;
  e.told.truncated = true;
  post({ type: 'notice', run: e.run, text: `run ${e.run} reached its share of the ${budget >> 20} MiB browser budget at ${st.rows().toLocaleString()} rows (${(st.mem_bytes() / 1048576).toFixed(0)} MiB, ${st.wanted_count()} series): the rest of it is not read, and its charts show only what was read before. Open fewer series or fewer runs, or raise the budget (localStorage obs-reader-budget).` });
}

interface Page { bytes: Uint8Array; committed: number; epoch: string }
async function page(e: Ref, s: Stream, from: number): Promise<Page> {
  const r = await fetch(url(e, `raw/${s}`), { headers: { Range: `bytes=${from}-` }, cache: 'no-store' });
  const committed = Number(r.headers.get('x-obs-committed') ?? NaN);
  const epoch = (r.headers.get('etag') || '').replace(/"/g, '').split('-')[0];
  if (r.status === 416) return { bytes: new Uint8Array(0), committed, epoch };
  if (!(r.status === 206 || (r.status === 200 && from === 0))) throw new Error(`${s} of ${e.run}: HTTP ${r.status}`);
  return { bytes: new Uint8Array(await r.arrayBuffer()), committed, epoch };
}

/** read `s` up to its committed length, one page at a time */
async function sync(e: Entry, s: Stream): Promise<boolean> {
  let grew = false;
  for (;;) {
    const st = live(e), next = st.next_offset(s);
    if (next >= e.committed[s] || st.truncated()) return grew;
    makeRoom(e);
    st.set_budget(share(e));
    const t0 = performance.now();
    const p = await page(e, s, next);
    e.fetchMs += performance.now() - t0;
    if (e.epoch && p.epoch && p.epoch !== e.epoch) {
      // visibility, claim or token change: what was read may not be readable now; start over
      st.clear();
      await loadManifest(e);
      grew = true;
      continue;
    }
    if (Number.isFinite(p.committed)) e.committed[s] = p.committed;
    if (e.committed[s] < next) { st.reset_stream(s); grew = true; continue; } // the stream shrank: reread
    if (!p.bytes.length) return grew;
    const t1 = performance.now();
    const out = st.ingest(s, next, p.bytes);
    e.parseMs += performance.now() - t1; e.parsed += p.bytes.length;
    out.free();
    grew = true;
    noteTruncated(e);
  }
}

const interest = (e: Entry): Stream[] => STREAMS.filter((s) => (s === 'metrics' ? e.keys.size : s === 'arrays' ? e.arrKeys.size : e.eventsOpen));
async function syncWanted(e: Entry): Promise<Stream[]> {
  const grew: Stream[] = [];
  for (const s of interest(e)) if (await sync(e, s)) grew.push(s);
  return grew;
}

/** declare keys wanted; keys asked for within BATCH_MS are materialised by one replay of the stream */
function want(e: Entry, kind: 'keys' | 'arrKeys', ks: string[]): Promise<void> {
  const fresh = ks.filter((k) => !e[kind].has(k));
  if (!fresh.length) return enqueue(e, async () => { await sync(e, kind === 'keys' ? 'metrics' : 'arrays'); });
  for (const k of fresh) e.pend[kind].add(k);
  return e.flush[kind] ??= new Promise<void>((resolve, reject) => {
    setTimeout(() => {
      e.flush[kind] = null;
      const batch = [...e.pend[kind]]; e.pend[kind].clear();
      enqueue(e, async () => {
        const st = live(e);
        for (const k of batch) e[kind].add(k);
        if (kind === 'keys') st.want_keys(batch); else st.want_array_keys(batch);
        if (kind === 'keys' && st.refused_keys() && !e.told.cap) {
          e.told.cap = true;
          post({ type: 'notice', run: e.run, text: `run ${e.run}: only the first 256 series are read per run; ${st.refused_keys()} more asked for are not drawn. Pick the series to look at (a panel's metric) instead of scanning them all.` });
        }
        st.set_budget(share(e));
        await sync(e, kind === 'keys' ? 'metrics' : 'arrays');
      }).then(resolve, reject);
    }, BATCH_MS);
  });
}

interface RowStats { n_rows: number; last_step: number | null; last_t: number | null; disordered: boolean }
let censusChain: Promise<unknown> = Promise.resolve();
/** count a run's three streams once (module doc); a run is read to the committed lengths of its manifest */
function census(ref: Ref): Promise<unknown> {
  const p = censusChain.then(async () => {
    const m = await fetchManifest(ref);
    const c = new wasm.Census();
    const e = { ...ref, epoch: String(m.epoch) };
    try {
      for (const s of STREAMS) {
        const end = m.committed[s] || 0;
        for (;;) {
          const next = c.next_offset(s);
          if (next >= end) break;
          const pg = await page(e, s, next);
          if (pg.epoch && pg.epoch !== e.epoch) throw new Error(`${ref.run}: changed while it was counted`);
          if (!pg.bytes.length) break;
          const out = c.ingest(s, next, pg.bytes);
          const ok = out.ok; out.free();
          if (!ok) throw new Error(`${ref.run}: ${s} offsets out of order`);
        }
      }
      return { ...JSON.parse(c.json()), committed: m.committed, finished: !!m.finished };
    } finally { c.free(); }
  });
  censusChain = p.catch(() => {});
  return p;
}

type Msg = { id: number; op: string; base?: string; run?: string; key?: string; from?: number; to?: number; maxPoints?: number; n?: number; maxSteps?: number; stream?: string; committed?: number; finished?: boolean; bytes?: number; threads?: string };

async function handle(m: Msg): Promise<{ out: unknown; transfer?: Transferable[] }> {
  switch (m.op) {
    case 'config':
      budget = Math.max(1 << 20, m.bytes || DEFAULT_BUDGET);
      return { out: { budget } };
    case 'stats':
      return { out: { budget, total: total(), build, threads: poolThreads, note: bootNote, runs: [...entries.values()].map((e) => ({ run: e.run, bytes: e.store ? e.store.mem_bytes() : 0, rows: e.store ? e.store.rows() : 0, keys: e.keys.size, truncated: e.store ? e.store.truncated() : false, committed: { ...e.committed }, fetchMs: e.fetchMs, parseMs: e.parseMs, parsed: e.parsed })) } };
    case 'drop': {
      const e = entries.get(m.run!);
      if (e) await e.chain.catch(() => {});
      if (e) dispose(e);
      return { out: {} };
    }
    case 'committed': case 'refresh': {
      const e = entries.get(m.run!);
      if (!e) return { out: { known: false } };
      const grew = await enqueue(e, async () => {
        if (m.op === 'refresh') await loadManifest(e);
        else if (m.stream && (STREAMS as string[]).includes(m.stream)) {
          const s = m.stream as Stream;
          if (typeof m.committed === 'number') { e.committed[s] = m.committed; if (e.store && m.committed < e.store.next_offset(s)) e.store.reset_stream(s); }
          if (m.finished !== undefined) e.finished = m.finished;
        } else return [] as Stream[]; // samples and the like are not read here
        return syncWanted(e);
      });
      if (grew.length) post({ type: 'updated', run: e.run, streams: grew });
      return { out: { known: true, grew } };
    }
  }
  await boot(m.threads ?? 'auto');
  if (m.op === 'census') return { out: await census({ run: m.run!, base: m.base! }) };
  const e = await openEntry(m.run!, m.base!);
  switch (m.op) {
    case 'open':
      await enqueue(e, async () => {}); // the manifest is in
      return { out: { epoch: e.epoch, finished: e.finished, committed: e.committed } };
    case 'series': {
      await want(e, 'keys', [m.key!]);
      return enqueue(e, async () => {
        if (!live(e).wants(m.key!)) return { out: { refused: 'cap' } };
        const c = live(e).chart(m.key!, m.from ?? NaN, m.to ?? NaN, m.maxPoints || 4000);
        if (!c || !c.n) { c?.free(); return { out: { empty: true, truncated: live(e).truncated() } }; }
        const steps = c.steps(), mean = c.mean(), min = c.min(), max = c.max(), n = c.n;
        c.free();
        // what the pass that filled the column counted on the way
        const rows = JSON.parse(live(e).row_stats_json()) as RowStats;
        return { out: { steps, mean, min, max, n, truncated: live(e).truncated(), rows }, transfer: [steps.buffer, mean.buffer, min.buffer, max.buffer] };
      });
    }
    case 'events':
      return enqueue(e, async () => {
        e.eventsOpen = true;
        await sync(e, 'events');
        return { out: { events: JSON.parse(live(e).events_json(m.n || 200)) as unknown[], total: live(e).events_total() } };
      });
    case 'array': {
      await want(e, 'arrKeys', [m.key!]);
      return enqueue(e, async () => {
        const j = live(e).array_file_json(m.key!, m.maxSteps || 200);
        return { out: { file: j ? JSON.parse(j) : null } };
      });
    }
  }
  throw new Error('unknown op ' + m.op);
}

self.onmessage = async (ev: MessageEvent<Msg>) => {
  const m = ev.data;
  try {
    const { out, transfer } = await handle(m);
    post({ id: m.id, ...(out as object) }, transfer);
  } catch (err) {
    const msg = String((err as Error)?.message || err);
    // a wasm trap leaves the store unusable ("recursive use of an object..."): drop it and say so once,
    // instead of every later ask failing the same way
    const e = m.run ? entries.get(m.run) : undefined;
    if (e && /recursive use of an object|unreachable|memory access out of bounds|RuntimeError/.test(msg)) {
      failed.set(e.run, `the reader failed on run ${e.run} (${msg}); it is not read again until the page is reloaded`);
      dispose(e);
      post({ type: 'notice', run: e.run, text: failed.get(e.run)! });
    }
    post({ id: m.id, error: msg, refused: err instanceof Refused ? err.why : undefined });
  }
};
