import { createEffect, createMemo, createResource, createSignal, For, on, onCleanup, Show } from 'solid-js';
import LiveChase from '@/views/LiveChase';
import { f32 } from '@/lib/fmt';
import { themeVersion } from '@/lib/theme';
import { S, runsVersion, selection, arrayOf, err, runVersion } from '@/stores/runs';
import { chaseGrid, chaseBars } from '@/charts/chase';
import type { Run } from '@/logic/types';
import {
  type ChaseKind, kindsOf, ticksOf, stats, failures, maskHolds, hopsOf, topLabel, reported, matches, visited,
} from '@/logic/chase';

const [runId, setRunId] = createSignal('');
const [kindSel, setKindSel] = createSignal('');
const [cmpSel, setCmpSel] = createSignal(''); // '' = no comparison
const [qSel, setQSel] = createSignal(0);
const [kSel, setKSel] = createSignal<number | null>(null); // null = the last tick
const [failOnly, setFailOnly] = createSignal(false);
const [failK, setFailK] = createSignal<number | null>(null); // null = the last tick
const [logScale, setLogScale] = createSignal(false);
const [playing, setPlaying] = createSignal(false);
/** live: run a trained brain in the page (views/LiveChase); `?brain=<url>` opens it with that brain */
const [live, setLive] = createSignal(new URLSearchParams(location.search).has('brain'));

/** the bench's eval-kind order, when the config does not carry one (rl-* kinds after these) */
const KIND_ORDER = ['own', 'hard-own', 'gold', 'blank', 'wrong'];
const hasChase = (r: Run) => kindsOf(Object.keys(r.arrays)).length > 0;
const pc = (v: number) => (Number.isFinite(v) ? v.toFixed(1) : '-');

async function loadKinds(r: Run): Promise<Map<string, ChaseKind>> {
  const out = new Map<string, ChaseKind>();
  await Promise.all(kindsOf(Object.keys(r.arrays)).map(async (kind) => {
    const [s, hp] = await Promise.all([arrayOf(r, `chase/${kind}/scores`), arrayOf(r, `chase/${kind}/hops`)]);
    const i = s.step.length - 1, j = hp.step.length - 1;
    const [nq, nk, nl] = s.shape[i];
    out.set(kind, { kind, nq, nk, nl, scores: f32(s.b64[i]), hops: f32(hp.b64[j]) });
  }));
  return out;
}

/** Chase replay: a two-hop lookup's pointer attention per question and tick, per eval kind */
export default function ChaseView() {
  const runs = createMemo(() => { runsVersion(); return S.runs.filter(hasChase); });
  const run = () => { const l = runs(); const sel = selection(); return l.find((r) => r.id === runId()) || l.find((r) => sel.has(r.id)) || l[0]; };
  const [data] = createResource(() => { const r = run(); return r ? { r, v: runVersion(r.id) } : null; }, async ({ r }) => {
    try { return await loadKinds(r); } catch (e) { err(`chase replay: ${e}`); return new Map<string, ChaseKind>(); }
  });
  const order = () => { const r = run(); const d = data(); if (!r || !d) return []; const cfg = String(r.config['chase.kinds'] ?? ''); const pref = cfg ? cfg.split(',') : KIND_ORDER; return [...d.keys()].sort((a, b) => (pref.indexOf(a) + 1 || 99) - (pref.indexOf(b) + 1 || 99) || a.localeCompare(b)); };
  const kind = () => { const ks = order(); return ks.includes(kindSel()) ? kindSel() : ks.find((k) => k.startsWith('rl-')) || ks[0] || ''; };
  const cur = () => data()?.get(kind());
  const cmp = () => (cmpSel() && cmpSel() !== kind() ? data()?.get(cmpSel()) : undefined);
  const ticks = createMemo(() => { const d = cur(); return d && run() ? ticksOf(run()!.config, d.nk) : []; });
  const nk = () => cur()?.nk ?? 0;
  const k = () => Math.min(kSel() ?? nk() - 1, Math.max(0, nk() - 1));
  const fk = () => Math.min(failK() ?? nk() - 1, Math.max(0, nk() - 1));
  const masked = createMemo(() => { const d = cur(); return d ? maskHolds(d) : false; });
  const allStats = createMemo(() => { const d = data(); return d ? new Map([...d].map(([n, x]) => [n, stats(x)])) : new Map(); });
  const fails = createMemo(() => { const d = cur(); return d ? failures(d, fk()) : []; });
  const qList = () => (failOnly() ? fails() : Array.from({ length: cur()?.nq ?? 0 }, (_, i) => i));
  const q = () => { const n = cur()?.nq ?? 0; return Math.min(Math.max(0, qSel()), Math.max(0, n - 1)); };
  const stepQ = (dir: 1 | -1) => {
    const l = qList(); if (!l.length) return;
    const i = l.findIndex((x) => (dir > 0 ? x > q() : x >= q()));
    const at = dir > 0 ? (i < 0 ? 0 : i) : (i <= 0 ? l.length - 1 : i - 1);
    setQSel(l[at]);
  };
  const runReported = () => run()?.summary ?? {};

  // play: advance the tick every 700 ms, stop on the last
  let timer: ReturnType<typeof setInterval> | undefined;
  const stop = () => { clearInterval(timer); timer = undefined; setPlaying(false); };
  const play = () => {
    if (playing()) { stop(); return; }
    if (k() >= nk() - 1) setKSel(0);
    setPlaying(true);
    timer = setInterval(() => { if (k() >= nk() - 1) stop(); else setKSel(k() + 1); }, 700);
  };
  onCleanup(stop);

  let box!: HTMLDivElement;
  const sig = createMemo(() => JSON.stringify([run()?.id, kind(), cmpSel(), q(), k(), logScale(), data.loading, themeVersion()]));
  createEffect(on(sig, () => {
    if (!box) return;
    box.textContent = '';
    const d = cur(); if (!d) return;
    const opts = (x: ChaseKind) => ({ title: `${x.kind}, question ${q()}`, d: x, q: q(), ticks: ticks(), k: k(), masked: x === d ? masked() : maskHolds(x), log: logScale(), onPick: (kk: number) => { stop(); setKSel(kk); } });
    const c = cmp();
    const col = (x: ChaseKind) => { const div = document.createElement('div'); div.className = 'chasecol'; box.appendChild(div); chaseGrid(div, opts(x)); chaseBars(div, opts(x)); };
    col(d);
    if (c && c.nq === d.nq) col(c);
  }));

  const hopsLine = () => {
    const d = cur(); if (!d) return '';
    const h = hopsOf(d, q()), v = visited(d, q());
    return `hop 1 = line ${h.hop1}, hop 2 = line ${h.hop2}, fed ${h.fed >= 0 ? '= line ' + h.fed : 'none'}${masked() ? `; masked from tick ${ticks()[1]} on: line${v.length > 1 ? 's' : ''} ${v.join(', ')}` : ''}`;
  };
  const verdict = (x: ChaseKind | undefined) => {
    if (!x) return '';
    const t1 = topLabel(x, q(), 0), tl = topLabel(x, q(), x.nk - 1);
    return `${x.kind}: tick ${ticks()[0]} top ${t1.tag}, tick ${ticks()[x.nk - 1]} top ${tl.tag}${tl.hit ? ' (reaches hop 2)' : ' (misses hop 2)'}`;
  };

  return (
    <section class="chaseview">
      <h2>Chase {live() ? 'live' : 'replay'}</h2>
      <div class="controls modes" role="group" aria-label="chase mode">
        <button type="button" classList={{ on: !live() }} aria-pressed={!live()} title="replay a bench dump (C27_DUMP) imported as a run" onClick={() => setLive(false)}>replay</button>
        <button type="button" classList={{ on: live() }} aria-pressed={live()} title="load a trained brain (.brain, C27_SAVE) and run it here on any question" onClick={() => { stop(); setLive(true); }}>live</button>
      </div>
      <Show when={live()}><LiveChase /></Show>
      <Show when={!live()}>
      <Show when={runs().length} fallback={
        <div class="note">No run with chase arrays. Import a C27_DUMP file: <code>MODGRAD_URL=&lt;server&gt; python3 benchmarks/obs_feed.py chase dump_c27f/CHAINN_seed0.jsonl --result result_c27f_seed0.txt</code> (arrays <code>chase/&lt;kind&gt;/scores</code> [questions x ticks x lines] and <code>chase/&lt;kind&gt;/hops</code>).</div>
      }>
        <div class="note">One two-hop lookup per question: the pointer reads the episode's lines at each tick. Tick 1 should land on the hop-1 line, later ticks on the hop-2 line. With the visited mask, tick 1's top line and the fed line get exactly zero attention from the second tick on. Rows are the logged ticks of one run of the loop.</div>
        <div class="controls">
          <label>run <select aria-label="run with chase arrays" onChange={(e) => { stop(); setRunId(e.currentTarget.value); }}>
            <For each={runs()}>{(r) => <option value={r.id} selected={r.id === run()?.id}>{r.id}</option>}</For>
          </select></label>
          <label>kind <select aria-label="eval kind" onChange={(e) => setKindSel(e.currentTarget.value)}>
            <For each={order()}>{(x) => <option value={x} selected={x === kind()}>{x}</option>}</For>
          </select></label>
          <label>compare with <select aria-label="second kind, side by side" onChange={(e) => setCmpSel(e.currentTarget.value)}>
            <option value="" selected={!cmp()}>none</option>
            <For each={order().filter((x) => x !== kind())}>{(x) => <option value={x} selected={x === cmpSel()}>{x}</option>}</For>
          </select></label>
          <label><input type="checkbox" checked={logScale()} onChange={(e) => setLogScale(e.currentTarget.checked)} aria-label="log colour scale" /> log colour</label>
        </div>
        <Show when={data.loading}><div class="note">loading…</div></Show>
        <Show when={cur()}>{(d) => (
          <>
            <div class="chasewrap"><table class="runs chasesum">
              <thead><tr>
                <th>kind</th><th title="tick 1's top is the hop-1 line">hop 1 @1, tick {ticks()[0]}</th>
                <For each={ticks()}>{(t) => <th class="num" title={`top line is hop 2 at tick ${t}, % of questions`}>hop 2 @1, tick {t}</th>}</For>
                <th title="the run summary's chase/<kind>/reported values (from the bench's result file, obs_feed.py chase --result)">vs result file</th>
              </tr></thead>
              <tbody>
                <For each={order()}>{(x) => {
                  const st = () => allStats().get(x);
                  const rep = () => reported(runReported(), x, ticks());
                  const check = () => { const s = st(); const r = rep(); if (!s || r.every((v) => v === null)) return { text: 'not imported', ok: null as boolean | null };
                    const bad = r.map((v, i) => (v === null ? null : matches(s.hop2At1[i], v) ? null : `tick ${ticks()[i]}: ${pc(s.hop2At1[i])} vs ${v}`)).filter(Boolean);
                    return bad.length ? { text: bad.join('; '), ok: false } : { text: `matches (${r.filter((v) => v !== null).length} ticks)`, ok: true }; };
                  return (
                    <tr classList={{ on: x === kind() }} onClick={() => setKindSel(x)} title={`show ${x}`}>
                      <td class="lin"><button type="button" class="mini" aria-label={`show kind ${x}`} onClick={() => setKindSel(x)}>{x}</button></td>
                      <td class="num">{pc(st()?.hop1At1 ?? NaN)}</td>
                      <For each={ticks()}>{(_, i) => <td class="num" classList={{ cur: i() === k() }}>{pc(st()?.hop2At1[i()] ?? NaN)}</td>}</For>
                      <td classList={{ ok: check().ok === true, bad: check().ok === false }}>{check().text}</td>
                    </tr>
                  );
                }}</For>
              </tbody>
            </table></div>
            <div class="note">Computed in the browser from the dump ({d().nq} questions, {d().nl} lines); the top is the last argmax on ties, as the bench counts. {masked() ? 'The visited mask holds in every question of this kind.' : 'No visited mask in this kind (masked lines are not marked).'}</div>

            <div class="controls">
              <label>question <input type="number" min="0" max={d().nq - 1} value={q()} style={{ width: '5em' }} aria-label="question index" onChange={(e) => setQSel(+e.currentTarget.value || 0)} /></label>
              <button type="button" title="previous question in the list" aria-label="previous question" onClick={() => stepQ(-1)}>prev</button>
              <button type="button" title="next question in the list" aria-label="next question" onClick={() => stepQ(1)}>next</button>
              <label title="list only the questions whose top at the chosen tick is not hop 2"><input type="checkbox" checked={failOnly()} onChange={(e) => setFailOnly(e.currentTarget.checked)} aria-label="failures only" /> failures only</label>
              <label>misses hop 2 at <select aria-label="tick the failures are taken at" onChange={(e) => setFailK(+e.currentTarget.value)}>
                <For each={ticks()}>{(t, i) => <option value={i()} selected={i() === fk()}>tick {t}</option>}</For>
              </select></label>
              <span class="note">{fails().length} of {d().nq} miss</span>
            </div>
            <Show when={failOnly()}>
              <div class="chasefails" role="list" aria-label="questions that miss hop 2">
                <For each={fails()}>{(fq) => { const t = () => topLabel(d(), fq, fk()); return (
                  <button type="button" role="listitem" classList={{ mini: true, on: fq === q() }} title={`question ${fq}: top at tick ${ticks()[fk()]} is ${t().tag}, hop 2 is line ${hopsOf(d(), fq).hop2}`} onClick={() => setQSel(fq)}>q{fq} {'→'} {t().tag}</button>
                ); }}</For>
                <Show when={!fails().length}><span class="note">none: every question reaches hop 2 at tick {ticks()[fk()]}</span></Show>
              </div>
            </Show>
            <div class="controls">
              <button type="button" title={playing() ? 'pause' : 'play the ticks in order'} aria-label={playing() ? 'pause' : 'play ticks'} onClick={play}>{playing() ? 'pause' : 'play'}</button>
              <label>tick <input type="range" min="0" max={nk() - 1} value={k()} aria-label="tick" onInput={(e) => { stop(); setKSel(+e.currentTarget.value); }} /><span class="mono">{ticks()[k()]} ({k() + 1}/{nk()})</span></label>
              <span class="note mono">{hopsLine()}</span>
            </div>
            <div class="note mono">{verdict(d())}<Show when={cmp()}><br />{verdict(cmp())}</Show></div>
          </>
        )}</Show>
        <div class="grid chasegrid" ref={box} />
      </Show>
      </Show>
    </section>
  );
}
