// Live updates in server mode: turns LiveClient events (SSE, or polling fallback) into run-store
// changes. Rows are appended to the cached series of that run only, so only the panels reading it
// re-evaluate. Also: #new (anonymous project), the waiting panel, and the per-run live badges.
import { createSignal } from 'solid-js';
import { LiveClient, type HelloEv, type RowsEv, type CommittedEv, type RunEv, type SummaryEv, type EventsEv, type SamplesEv, type Row } from '@/logic/liveClient';
import { ssGet, ssSet } from '@/lib/storage';
import { hash, setHash } from '@/lib/hash';
import { ago } from '@/lib/fmt';
import { DATA, dataURL, isPathRoot, serverURL } from '@/lib/base';
import { fetchEntry } from '@/logic/catalogue';
import type { Run } from '@/logic/types';
import { S, appendRows, upsertRuns, reloadIndex, indexURL, touchRuns, runsVersion, invalidateEvents, bumpRun, setSelection, changed } from '@/stores/runs';
import { appendSamples } from '@/stores/samples';
import { readerCommitted, readerRefresh, readerUsable } from '@/logic/runReader';

const tokenKey = (p: string) => 'obs-anon-token:' + p;
export const recallToken = (project: string): string | null => ssGet(tokenKey(project));
/** when an anonymous project made in this tab expires (unix seconds), if the server said */
export const recallExpiry = (project: string): number | null => { const v = Number(ssGet('obs-anon-expires:' + project)); return Number.isFinite(v) && v > 0 ? v : null; };

/** #new: create an anonymous project and turn the URL into its board */
export async function prepareLive(): Promise<void> {
  if (!hash().isNew) return;
  try {
    const r = await fetch(dataURL('api/v1/projects'), { method: 'POST' });
    if (!r.ok) return;
    const j = await r.json() as { project: string; token: string; expires_unix?: number | null };
    ssSet(tokenKey(j.project), j.token);
    if (j.expires_unix) ssSet('obs-anon-expires:' + j.project, String(j.expires_unix));
    setHash({ project: j.project, run: null }, false);
  } catch { /* static mode or server away */ }
}

/** A run is considered actively LIVE if it is unfinished and logged within the last 3 minutes. */
export const LIVE_WINDOW_S = 180;

const [status, setStatus] = createSignal('');
export const liveStatus = status;
const [tick, setTick] = createSignal(Date.now() / 1000);
const [updatedVer, setUpdatedVer] = createSignal(0);
const updated = new Map<string, number>(); // run -> server unix time of its last row
let skew = 0; // server clock minus ours, seconds
let tickTimer: ReturnType<typeof setInterval> | null = null;
const markUpdated = (id: string, ts: number) => { if (ts > 0) { updated.set(id, ts); setUpdatedVer((v) => v + 1); } };

export function lastUpdated(id: string): number {
  updatedVer(); tick();
  return updated.get(id) ?? 0;
}
export function runActivity(r: Run): number {
  updatedVer(); runsVersion();
  return updated.get(r.id) || r.meta?.start_unix || 0;
}
export function isLive(id: string): boolean {
  const now = tick() + skew;
  updatedVer(); runsVersion();
  const r = S.byId.get(id), u = updated.get(id);
  return !!r && !r.finished && !!u && (now - u) < LIVE_WINDOW_S;
}
export function runState(r: Run): 'live' | 'idle' | 'finished' {
  runsVersion();
  if (r.finished) return 'finished';
  return isLive(r.id) ? 'live' : 'idle';
}

export function wanted(id: string): boolean {
  const t = hash();
  return t.run ? id === t.run : t.project ? id.startsWith(t.project + '/') : true;
}
/** the waiting panel: a run/project target with nothing to show yet */
export function waitingFor(): string | null {
  runsVersion();
  const t = hash();
  if (!S.api || !(t.run || t.project) || S.runs.some((r) => wanted(r.id))) return null;
  return t.run ? `run ${t.run}` : `project ${t.project}`;
}
export function liveBadge(id: string): { text: string; on: boolean; title: string } {
  const now = tick() + skew;
  updatedVer(); runsVersion();
  const r = S.byId.get(id), u = updated.get(id);
  if (!r || r.finished || !u) return { text: '', on: false, title: '' };
  const a = Math.max(0, now - u), on = a < LIVE_WINDOW_S;
  return {
    text: on ? 'LIVE ' + ago(a) : 'idle ' + ago(a),
    on,
    title: 'last row at ' + new Date(u * 1000).toISOString().replace('T', ' ').slice(0, 19) + ' UTC',
  };
}

let client: LiveClient | null = null;
export function reconnectLive(): void {
  if (client) { client.stop(); client = null; }
  if (S.api) attachLive();
}
export function attachLive(): LiveClient {
  if (client) { client.stop(); client = null; }
  const t = hash();
  const opts = { manifests: () => S.catalogue === 'manifests' && readerUsable(), ...(t.run && t.run.startsWith('anon-') ? { runs: [t.run] } : t.project ? { project: t.project } : {}) };
  const c = client = new LiveClient({ ...opts, base: DATA || (isPathRoot() ? '/' : '') });
  setStatus('live: connecting');
  if (!tickTimer) tickTimer = setInterval(() => setTick(Date.now() / 1000), 1000);
  c.addEventListener('status', (e) => { const d = (e as CustomEvent).detail as { mode: string; reason?: string }; setStatus('live: ' + (d.mode === 'sse' ? 'streaming' : d.mode === 'poll' ? 'polling (' + (d.reason || 'fallback') + ')' : d.mode)); });

  // rows arrive per step; batch them per run so a panel re-evaluates at most twice a second
  const pending = new Map<string, Row[]>();
  let timer: ReturnType<typeof setTimeout> | null = null;
  const flush = () => {
    timer = null;
    const batch = [...pending]; pending.clear();
    for (const [run, rows] of batch) appendRows(run, rows);
  };

  c.addEventListener('hello', (e) => {
    const d = (e as CustomEvent).detail as HelloEv;
    skew = d.unix - Date.now() / 1000;
    for (const x of d.runs) if (x.updated_unix) updated.set(x.run, x.updated_unix);
    setUpdatedVer((v) => v + 1);
    for (const r of S.runs) if (!r.finished && !r.local) c.watch(r.id, r.last_step ?? -1); // dropped runs live only in this browser
    touchRuns();
  });
  // a new run, or one whose config changed. With a manifest catalogue the entry is the run's manifest
  // (the stream's own entry is the server's parsed one); counts the manifest lacks stay as they are
  const applyEntry = (d: RunEv, entry: Run) => {
    markUpdated(d.run, d.unix);
    const known = S.byId.get(entry.id);
    if (wanted(entry.id) && !entry.config.synthetic) setSelection((s) => { s.add(entry.id); });
    if (known && entry.partial) {
      // metadata and facts; the counted fields (rows, keys, arrays, events) are the worker's
      const { metrics: _m, arrays: _a, n_rows: _n, last_step: _s, last_t: _t, n_events: _e, skipped_lines: _k, partial: _p, n_samples, ...meta } = entry;
      Object.assign(known, meta);
      if ((n_samples || 0) > (known.n_samples || 0)) known.n_samples = n_samples;
      for (const k of Object.keys(entry.metrics)) if (!known.metrics[k]) known.metrics[k] = known.partial ? {} : { n: 0 };
      for (const k of Object.keys(entry.arrays)) if (!known.arrays[k]) known.arrays[k] = known.partial ? {} : { kind: '', shape: [], n_steps: 0 };
      changed({ added: [], updated: [] });
    } else if (known) {
      // a re-sent entry (config changed, arrays landed): take its metadata; row counts and
      // series stay with the `rows` events so nothing is counted twice
      const { metrics: _m, n_rows: _n, last_step, last_t: _t, ...meta } = entry;
      Object.assign(known, meta);
      if (last_step != null && (known.last_step == null || last_step > known.last_step)) known.last_step = last_step;
      changed({ added: [], updated: [] });
    }
    else upsertRuns([entry], { select: wanted(entry.id) });
    c.watch(entry.id, entry.last_step ?? -1);
  };
  c.addEventListener('run', (e) => {
    const d = (e as CustomEvent).detail as RunEv, entry = d.entry;
    if (S.catalogue === 'manifests' && d.run && readerUsable()) {
      fetchEntry(serverURL() + '/', d.run, (u) => fetch(u, { cache: 'no-store' })).then(
        (en) => { if (en) applyEntry(d, en); else if (entry && entry.id) applyEntry(d, entry); else reloadIndex(indexURL(hash().project, hash().run)); },
        () => { if (entry && entry.id) applyEntry(d, entry); else reloadIndex(indexURL(hash().project, hash().run)); });
      return;
    }
    if (!entry || !entry.id) { reloadIndex(indexURL(hash().project, hash().run)); return; }
    applyEntry(d, entry);
  });
  c.addEventListener('rows', (e) => {
    const { run, rows, unix } = (e as CustomEvent).detail as RowsEv;
    if (!S.byId.has(run)) return; // its `run` event (or the next resync) brings it in
    markUpdated(run, unix);
    if (c.mode === 'poll') readerRefresh(run); // no `committed` events over polling: look at the manifest
    const q = pending.get(run); if (q) q.push(...rows); else pending.set(run, rows.slice());
    if (!timer) timer = setTimeout(flush, 500);
  });
  c.addEventListener('events', (e) => {
    const d = (e as CustomEvent).detail as EventsEv;
    const r = S.byId.get(d.run); if (!r) return;
    r.n_events = (r.n_events || 0) + d.events.length;
    invalidateEvents(d.run); bumpRun(d.run);
  });
  c.addEventListener('samples', (e) => {
    const d = (e as CustomEvent).detail as SamplesEv;
    const r = S.byId.get(d.run); if (!r) return;
    const first = !r.n_samples;
    r.n_samples = Math.max(r.n_samples || 0, d.n);
    appendSamples(d.run, d.samples, d.n); // cached under the next version, so the bump below finds it
    bumpRun(d.run);
    if (first) touchRuns(); // the run joins the Samples tab's run list
  });
  c.addEventListener('summary', (e) => {
    const d = (e as CustomEvent).detail as SummaryEv;
    const r = S.byId.get(d.run); if (!r) return;
    r.finished = !!d.finished;
    if (r.finished) c.unwatch(r.id);
    touchRuns(); bumpRun(r.id);
  });
  // offsets only: the run worker fetches the new byte range itself (a run it has not opened is ignored)
  c.addEventListener('committed', (e) => {
    const d = (e as CustomEvent).detail as CommittedEv;
    markUpdated(d.run, d.unix);
    readerCommitted(d.run, d.stream, d.committed, d.finished);
  });
  c.addEventListener('resync', () => {
    for (const r of S.runs) readerRefresh(r.id); reloadIndex(indexURL(hash().project, hash().run)); });
  c.start();
  return c;
}
export const liveClient = (): LiveClient | null => client;
