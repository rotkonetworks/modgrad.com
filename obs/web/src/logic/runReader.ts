// Main-thread side of the run worker (runWorker.ts): run data read as committed bytes and parsed in
// wasm, instead of the server's parsed endpoints (design docs/design/obs-client-side.md).
//
// Switch: `?reader=server` (or localStorage obs-reader = 'server') keeps the old endpoints, `?reader=wasm`
// forces the new path; default is the new path. Anything the worker cannot do (no Worker, a server
// without the manifest/raw routes, a private run the session cannot read) rejects, and the caller
// falls back to the old endpoint for that read.
import { serverURL } from '@/lib/base';
import { lsGet, lsSet } from '@/lib/storage';
import type { ArrayFile, RunEvent } from '@/logic/types';

export const MAX_POINTS = 4000;
const EVENTS_SHOWN = 200;
const ARRAY_STEPS = 200;

/** is the wasm reader the data path? (`?reader=` sets and remembers; default yes) */
export function readerWanted(): boolean {
  const q = new URLSearchParams(location.search).get('reader');
  if (q === 'wasm' || q === 'server') { lsSet('obs-reader', q); return q === 'wasm'; }
  return lsGet('obs-reader') !== 'server';
}

/** `?threads=off` (or a pool size) sets and remembers how the worker parses; default: threads when the page is isolated */
export function readerThreads(): string {
  const q = new URLSearchParams(location.search).get('threads');
  if (q !== null) lsSet('obs-threads', q);
  return q ?? lsGet('obs-threads') ?? 'auto';
}

/** counted by the pass that fills a run's columns */
export interface RowStats { n_rows: number; last_step: number | null; last_t: number | null; disordered: boolean }
/** the full count of a run (worker op `census`) */
export interface Census extends RowStats {
  n_events: number; skipped_lines: number; metrics: Record<string, number>;
  arrays: Record<string, { kind: string; shape: number[]; n_steps: number }>; committed: Record<string, number>; finished: boolean;
}
export interface ReaderSeries { steps: Float64Array; mean: Float64Array; min: Float64Array; max: Float64Array; n: number }
export interface ReaderStats {
  budget: number; total: number; build: 'st' | 'mt'; threads: number; note: string;
  runs: { run: string; bytes: number; rows: number; keys: number; truncated: boolean; committed: Record<string, number>; fetchMs: number; parseMs: number; parsed: number }[];
}
export interface ReaderHooks {
  /** new bytes of these streams were ingested for `run` */
  updated?: (run: string, streams: string[]) => void;
  evicted?: (run: string) => void;
  notice?: (run: string, text: string) => void;
}

/** The reader declined this read on purpose (a key past the per-run cap, a run whose store failed): the
 *  server's per-series endpoint must not be asked instead, it is the flood this refusal prevents (review r14). */
export class ReaderRefused extends Error {
  constructor(msg: string, readonly why: string) { super(msg); this.name = 'ReaderRefused'; }
}

let worker: Worker | null = null, broken = false, seq = 0, hooks: ReaderHooks = {};
const pending = new Map<number, { ok: (v: unknown) => void; fail: (e: Error) => void }>();

export function setReaderHooks(h: ReaderHooks): void { hooks = h; }
/** can reads go through the worker right now? */
export const readerUsable = (): boolean => !broken && readerWanted() && typeof Worker !== 'undefined';

function getWorker(): Worker | null {
  if (worker || broken) return worker;
  try {
    const w = new Worker(new URL('./runWorker.ts', import.meta.url), { type: 'module' });
    w.onmessage = (e: MessageEvent<Record<string, unknown> & { id?: number; type?: string; error?: string; refused?: string }>) => {
      const m = e.data;
      if (m.type === 'updated') { hooks.updated?.(m.run as string, m.streams as string[]); return; }
      if (m.type === 'evicted') { hooks.evicted?.(m.run as string); return; }
      if (m.type === 'notice') { hooks.notice?.(m.run as string, m.text as string); return; }
      const p = pending.get(m.id!);
      if (!p) return;
      pending.delete(m.id!);
      if (m.error) p.fail(m.refused ? new ReaderRefused(m.error, String(m.refused)) : new Error(m.error)); else p.ok(m);
    };
    w.onerror = () => {
      // the worker died (or never started): reads fall back to the server endpoints
      broken = true; w.terminate(); worker = null;
      for (const p of pending.values()) p.fail(new Error('run worker failed'));
      pending.clear();
    };
    worker = w;
  } catch { broken = true; }
  return worker;
}

function call<T>(op: string, body: Record<string, unknown> = {}): Promise<T> {
  const w = getWorker();
  if (!w) return Promise.reject(new Error('no worker'));
  const id = ++seq;
  return new Promise<T>((ok, fail) => { pending.set(id, { ok: ok as (v: unknown) => void, fail }); w.postMessage({ id, op, base: serverURL() + '/', threads: readerThreads(), ...body }); });
}

const BUDGET = 512 << 20;
let configured = false;
function configure(): void {
  if (configured) return;
  configured = true;
  void call('config', { bytes: Number(lsGet('obs-reader-budget')) || BUDGET }).catch(() => {});
}

/** one metric of one run, at most `maxPoints` (block means; every point below that) */
export async function readSeries(run: string, key: string, maxPoints = MAX_POINTS): Promise<{ steps: number[]; values: number[]; n: number; rows: RowStats | null } | null> {
  configure();
  const r = await call<Partial<ReaderSeries> & { empty?: boolean; rows?: RowStats; refused?: string }>('series', { run, key, maxPoints });
  if (r.refused) throw new ReaderRefused(`${key} of ${run} is not read: more than 256 series asked of one run`, r.refused);
  if (r.empty || !r.steps || !r.mean) return null;
  return { steps: Array.from(r.steps), values: Array.from(r.mean), n: r.n ?? r.steps.length, rows: r.rows ?? null };
}
/** count a run's streams (rows, newest step, per-key points, array records, events) without opening it */
export function readerCensus(run: string): Promise<Census> {
  configure();
  return call<Census>('census', { run });
}
export async function readEvents(run: string): Promise<RunEvent[]> {
  configure();
  return (await call<{ events: RunEvent[] }>('events', { run, n: EVENTS_SHOWN })).events;
}
export async function readArray(run: string, key: string): Promise<ArrayFile> {
  configure();
  const r = await call<{ file: ArrayFile | null }>('array', { run, key, maxSteps: ARRAY_STEPS });
  if (!r.file) throw new Error(`array ${key} of ${run}: not found`);
  return r.file;
}
/** the SSE `committed` event: the stream is now `committed` bytes long */
export function readerCommitted(run: string, stream: string, committed: number, finished: boolean): void {
  if (worker) void call('committed', { run, stream, committed, finished }).catch(() => {});
}
/** re-read the manifests of the open runs (a missed event, or polling transport) */
export function readerRefresh(run: string): void {
  if (worker) void call('refresh', { run }).catch(() => {});
}
export function readerDrop(run: string): Promise<unknown> { return worker ? call('drop', { run }).catch(() => {}) : Promise.resolve(); }
export function readerStats(): Promise<ReaderStats> { return call<ReaderStats>('stats'); }
