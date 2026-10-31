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
//   {type: 'notice', run, text}       a run alone exceeds the budget: it stops growing
// Ops: open, series, events, array, committed, refresh, drop, config, stats.
//
// Budget: the stores together stay under `budget` bytes (default 512 MiB, op `config`); over it, the
// least recently asked-for runs without a request in flight are dropped (they reload on demand).
// Single-threaded; the rayon pool is slice 4.
import init, { RunStore } from '@pkg/modgrad_obs_store.js';

const ready = init();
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
  used: number; busy: number; chain: Promise<unknown>; truncated: boolean;
}
const entries = new Map<string, Entry>();

const enc = (run: string) => run.split('/').map(encodeURIComponent).join('/');
const url = (e: Entry, tail: string) => `${e.base}api/v1/runs/${enc(e.run)}/${tail}`;

/** run `fn` after everything queued for the run; the run is not evicted meanwhile */
function enqueue<T>(e: Entry, fn: () => Promise<T>): Promise<T> {
  e.busy++;
  const p = e.chain.then(fn);
  e.chain = p.catch(() => {}).then(() => { e.busy--; });
  return p;
}
const live = (e: Entry): RunStore => { if (!e.store) throw new Error('run store was evicted'); return e.store; };

async function loadManifest(e: Entry): Promise<void> {
  const r = await fetch(url(e, 'manifest'), { cache: 'no-store' });
  if (!r.ok) throw new Error(`manifest of ${e.run}: HTTP ${r.status}`);
  const m = await r.json() as { epoch: number | string; finished: boolean; committed: Record<string, number> };
  e.epoch = String(m.epoch); e.finished = !!m.finished;
  for (const s of STREAMS) e.committed[s] = m.committed[s] || 0;
}

async function openEntry(run: string, base: string): Promise<Entry> {
  await ready;
  let e = entries.get(run);
  if (!e) {
    e = {
      run, base, store: new RunStore(), committed: { metrics: 0, arrays: 0, events: 0 }, epoch: '', finished: false,
      keys: new Set(), arrKeys: new Set(), eventsOpen: false, pend: { keys: new Set(), arrKeys: new Set() }, flush: { keys: null, arrKeys: null },
      used: 0, busy: 0, chain: Promise.resolve(), truncated: false,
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

/** drop least recently used runs until under budget; `keep` and runs with requests in flight stay */
function enforce(keep: Entry): void {
  let t = total();
  if (t <= budget) return;
  const idle = [...entries.values()].filter((x) => x !== keep && !x.busy && x.store).sort((a, b) => a.used - b.used);
  for (const o of idle) {
    if (t <= budget) break;
    t -= o.store!.mem_bytes();
    dispose(o);
    post({ type: 'evicted', run: o.run });
  }
  if (t > budget && !keep.truncated) {
    keep.truncated = true;
    post({ type: 'notice', run: keep.run, text: `run ${keep.run} alone is over the ${budget >> 20} MiB browser budget: showing what was read before it (${(live(keep).mem_bytes() / 1048576).toFixed(0)} MiB)` });
  }
}

interface Page { bytes: Uint8Array; committed: number; epoch: string }
async function page(e: Entry, s: Stream, from: number): Promise<Page> {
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
    if (next >= e.committed[s] || (e.truncated && s === 'metrics')) return grew;
    const p = await page(e, s, next);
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
    const out = st.ingest(s, next, p.bytes);
    out.free();
    grew = true;
    enforce(e);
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
        await sync(e, kind === 'keys' ? 'metrics' : 'arrays');
      }).then(resolve, reject);
    }, BATCH_MS);
  });
}

type Msg = { id: number; op: string; base?: string; run?: string; key?: string; from?: number; to?: number; maxPoints?: number; n?: number; maxSteps?: number; stream?: string; committed?: number; finished?: boolean; bytes?: number };

async function handle(m: Msg): Promise<{ out: unknown; transfer?: Transferable[] }> {
  switch (m.op) {
    case 'config':
      budget = Math.max(1 << 20, m.bytes || DEFAULT_BUDGET);
      return { out: { budget } };
    case 'stats':
      return { out: { budget, total: total(), runs: [...entries.values()].map((e) => ({ run: e.run, bytes: e.store ? e.store.mem_bytes() : 0, rows: e.store ? e.store.rows() : 0, keys: e.keys.size, truncated: e.truncated, committed: { ...e.committed } })) } };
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
  const e = await openEntry(m.run!, m.base!);
  switch (m.op) {
    case 'open':
      await enqueue(e, async () => {}); // the manifest is in
      return { out: { epoch: e.epoch, finished: e.finished, committed: e.committed } };
    case 'series': {
      await want(e, 'keys', [m.key!]);
      return enqueue(e, async () => {
        const c = live(e).chart(m.key!, m.from ?? NaN, m.to ?? NaN, m.maxPoints || 4000);
        if (!c || !c.n) { c?.free(); return { out: { empty: true, truncated: e.truncated } }; }
        const steps = c.steps(), mean = c.mean(), min = c.min(), max = c.max(), n = c.n;
        c.free();
        return { out: { steps, mean, min, max, n, truncated: e.truncated }, transfer: [steps.buffer, mean.buffer, min.buffer, max.buffer] };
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
    post({ id: m.id, error: String((err as Error)?.message || err) });
  }
};
