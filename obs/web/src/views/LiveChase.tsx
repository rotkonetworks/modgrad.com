import { sameOrigin } from '@/logic/research';
import { createEffect, createMemo, createSignal, For, on, onCleanup, Show } from 'solid-js';
import { themeVersion } from '@/lib/theme';
import { svgEl, h, showTip, hideTip } from '@/lib/dom';
import { colorScale } from '@/lib/color';
import { fmt } from '@/lib/fmt';
import { chaseGrid, chaseBars } from '@/charts/chase';
import {
  type C27, type BrainInfo, type Question, type Tokens, type LiveRun, type Vocab, type TokKind,
  loadC27, c27Built, asKind, runLive, sameTokens, cloneTokens, swapNames, LINE_KINDS, Q_KINDS, offset, count,
} from '@/logic/liveChase';

const [mod, setMod] = createSignal<C27 | null>(null);
const [info, setInfo] = createSignal<BrainInfo | null>(null);
const [source, setSource] = createSignal('');
const [status, setStatus] = createSignal('');
const [busy, setBusy] = createSignal(false);
const [qSel, setQSel] = createSignal(0);
const [kTicks, setKTicks] = createSignal(8);
const [question, setQuestion] = createSignal<Question | null>(null);
const [tokens, setTokens] = createSignal<Tokens | null>(null);
const [run, setRun] = createSignal<LiveRun | null>(null);
const [runMs, setRunMs] = createSignal(0);
const [kSel, setKSel] = createSignal<number | null>(null);
const [playing, setPlaying] = createSignal(false);
const [logScale, setLogScale] = createSignal(false);
const [swapA, setSwapA] = createSignal(0);
const [swapB, setSwapB] = createSignal(1);
const [url, setUrl] = createSignal(sameOrigin(new URLSearchParams(location.search).get('brain')) || '');

async function loadBytes(bytes: Uint8Array, from: string) {
  setBusy(true); setStatus(`loading ${from}…`);
  try {
    const m = await loadC27();
    const inf = JSON.parse(m.load_brain(bytes)) as BrainInfo;
    setMod(m); setSource(from); setInfo(inf); setRun(null); setQuestion(null);
    setQSel(0); setStatus('');
    loadQuestion(0);
  } catch (e) {
    setStatus(`could not load ${from}: ${e instanceof Error ? e.message : String(e)}`);
  } finally { setBusy(false); }
}
async function loadUrl(u: string) {
  if (!u) return;
  setStatus(`fetching ${u}…`);
  try {
    const r = await fetch(u);
    if (!r.ok) throw new Error(`HTTP ${r.status}`);
    await loadBytes(new Uint8Array(await r.arrayBuffer()), u);
  } catch (e) { setStatus(`could not fetch ${u}: ${e instanceof Error ? e.message : String(e)}`); }
}
async function loadFile(f: File | undefined) { if (f) await loadBytes(new Uint8Array(await f.arrayBuffer()), f.name); }
if (url()) void loadUrl(url());

function loadQuestion(q: number) {
  const m = mod(), inf = info(); if (!m || !inf) return;
  const i = Math.max(0, Math.min(inf.n_test - 1, Math.floor(q)));
  setQSel(i);
  try {
    const qq = JSON.parse(m.question(i)) as Question;
    setQuestion(qq); setTokens(cloneTokens(qq)); setKSel(null);
  } catch (e) { setStatus(String(e)); }
}

const vocab = createMemo<Vocab | null>(() => { const m = mod(); return m ? (JSON.parse(m.vocab()) as Vocab) : null; });

/** one token cell: its index within its kind, editable; changed cells marked */
function TokInput(p: { kind: TokKind; id: number; orig: number; set: (id: number) => void; label: string }) {
  const v = () => vocab()!;
  return (
    <input type="number" class="tok" classList={{ changed: p.id !== p.orig }} min="0" max={count(v(), p.kind) - 1} value={p.id - offset(v(), p.kind)}
      aria-label={p.label} title={`${p.label}: ${p.kind} ${p.id - offset(v(), p.kind)}${p.id !== p.orig ? ` (was ${p.orig - offset(v(), p.kind)})` : ''}`}
      onChange={(e) => { const x = Math.max(0, Math.min(count(v(), p.kind) - 1, Math.floor(+e.currentTarget.value || 0))); p.set(offset(v(), p.kind) + x); }} />
  );
}

/** the selected tick's attention on every row: 12 lines x [name, attr, attr, filler] (+ the question) */
function rowGrid(parent: Element, r: LiveRun, k: number, log: boolean) {
  const rows = r.rows[k], nl = r.tok.length, W = 540, L = 62, T = 18, cw = (W - L - 130) / nl, ch = 16;
  const panel = h('div', { class: 'panel' }, parent);
  h('div', { class: 'ptitle' }, panel, `${r.kind} live: attention per row at tick ${k + 1}`);
  const H = T + 5 * ch + 30;
  const svg = svgEl('svg', { viewBox: `0 0 ${W} ${H}`, role: 'img', 'aria-label': `attention per row at tick ${k + 1}` }, panel);
  const sc = log ? colorScale(-6, 0) : colorScale(0, Math.max(1e-9, ...rows));
  const val = (v: number) => (log ? Math.max(-6, Math.log10(Math.max(v, 1e-30))) : v);
  const lab = svgEl('g', { style: 'font:10px var(--mono);fill:var(--muted)' }, svg);
  const text = (x: number, y: number, s: string, anchor = 'end') => { const e = svgEl('text', { x, y, 'text-anchor': anchor }, lab); e.textContent = s; };
  ['name', 'attr', 'attr', 'filler'].forEach((s, j) => text(L - 6, T + j * ch + ch / 2 + 3, s));
  for (let l = 0; l < nl; l++) {
    text(L + (l + 0.5) * cw, T - 5, String(l), 'middle');
    for (let j = 0; j < 4; j++) {
      const v = rows[3 + l * 4 + j];
      const rect = svgEl('rect', { x: L + l * cw, y: T + j * ch, width: cw + 0.3, height: ch + 0.3, style: `fill:${sc(val(v))}` }, svg);
      rect.addEventListener('mousemove', (ev) => showTip(ev, `line ${l}, ${['name', 'attr', 'attr', 'filler'][j]} row (${mod()?.label(r.tok[l][j])})\nattention ${v === 0 ? '0' : fmt(v)}`));
      rect.addEventListener('mouseleave', hideTip);
    }
  }
  // the question's own rows, below
  const qy = T + 4 * ch + 8;
  text(L - 6, qy + ch / 2 + 3, 'question');
  for (let j = 0; j < 3; j++) {
    const v = rows[j];
    const rect = svgEl('rect', { x: L + j * cw, y: qy, width: cw + 0.3, height: ch + 0.3, style: `fill:${sc(val(v))}` }, svg);
    rect.addEventListener('mousemove', (ev) => showTip(ev, `question row ${j} (${mod()?.label(r.qtok[j])})\nattention ${v === 0 ? '0' : fmt(v)}`));
    rect.addEventListener('mouseleave', hideTip);
  }
  svgEl('rect', { x: L + r.fed * cw + 1, y: T + r.fed_row * ch + 1, width: cw - 2, height: ch - 2, style: 'fill:none;stroke:var(--c4);stroke-width:2;pointer-events:none' }, svg);
  const key = h('div', { class: 'sub' }, panel);
  key.textContent = `${log ? 'colour log10 attention' : 'colour attention, 0 to this tick\'s max'}; mean over the pointer slots; outlined: the row fed from tick 2 on (line ${r.fed}'s ${['name', 'attr', 'attr', 'filler'][r.fed_row]})`;
}

/** Live mode of the chase view: a trained brain run in the browser on any question */
export default function LiveChase() {
  /** rerun whenever the brain, question, edits or K change */
  createEffect(on([mod, question, tokens, kTicks], () => {
    const m = mod(), q = question(), t = tokens(); if (!m || !q || !t) return;
    try {
      const t0 = performance.now();
      setRun(runLive(m, q.q, kTicks(), q, t));
      setRunMs(performance.now() - t0); setStatus('');
    } catch (e) { setStatus(`run: ${e instanceof Error ? e.message : String(e)}`); setRun(null); }
  }));
  const nk = () => run()?.k ?? 0;
  const k = () => Math.min(kSel() ?? nk() - 1, Math.max(0, nk() - 1));
  const ticks = () => Array.from({ length: nk() }, (_, i) => i + 1);
  const edited = () => { const q = question(), t = tokens(); return !!q && !!t && !sameTokens(q, t); };
  const setTok = (l: number, j: number, id: number) => { const t = tokens(); if (!t) return; const n = cloneTokens(t); n.tok[l][j] = id; setTokens(n); };
  const setQTok = (j: number, id: number) => { const t = tokens(); if (!t) return; const n = cloneTokens(t); n.qtok[j] = id; setTokens(n); };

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
  createEffect(on([run, k, logScale, themeVersion], () => {
    if (!box) return;
    box.textContent = '';
    const r = run(); if (!r) return;
    const d = asKind(r);
    const opts = { title: `${d.kind}, question ${r.q}`, d, q: 0, ticks: ticks(), k: k(), masked: r.visited.length > 0, log: logScale(), onPick: (kk: number) => { stop(); setKSel(kk); } };
    const col = document.createElement('div'); col.className = 'chasecol'; box.appendChild(col);
    chaseGrid(col, opts); chaseBars(col, opts);
    const col2 = document.createElement('div'); col2.className = 'chasecol'; box.appendChild(col2);
    rowGrid(col2, r, k(), logScale());
  }));

  const roleOf = (l: number) => { const r = run(); if (!r) return ''; return [l === r.hop1 && 'h1', l === r.hop2 && 'h2', l === r.fed && 'fed'].filter(Boolean).join('/'); };
  const summary = () => {
    const r = run(); if (!r) return '';
    const last = r.tops[r.k - 1];
    const tag = (t: number) => (t === r.hop2 ? 'hop 2' : t === r.hop1 ? 'hop 1' : `line ${t}`);
    return `tick 1 top: ${tag(r.tops[0])}${r.hop1 >= 0 && r.tops[0] === r.hop1 ? ' (right)' : ''}; fed line ${r.fed}'s ${['name', 'attr', 'attr', 'filler'][r.fed_row]} row from tick 2 on${r.visited.length ? `, masked line${r.visited.length > 1 ? 's' : ''} ${r.visited.join(', ')}` : ''}; tick ${r.k} top: ${tag(last)}${r.hop2 >= 0 ? (last === r.hop2 ? ' (reaches hop 2)' : ' (misses hop 2)') : ''}${r.hop1 < 0 ? '; no hop 1 in this edit (no line holds the question\'s attributes)' : r.hop2 < 0 ? '; no hop 2 in this edit (no other line has hop 1\'s name)' : ''}`;
  };

  return (
    <div class="livechase">
      <div class="note">Runs a trained C27 brain in this page (Rust compiled to wasm, CPU, nothing sent anywhere): its pointer loop over the episode's 12 lines, the bench's eval kind (C27f CHAINN: <code>rl-name@1</code>, tick 1's top line snapped to its name row and fed from tick 2 on, visited lines masked). Load a <code>.brain</code> file written by the bench with <code>C27_SAVE</code>; test questions are regenerated from its seeds, the same as the bench's <code>C27_DUMP</code>.</div>
      <Show when={!c27Built()}>
        <div class="note bad">The C27 wasm module is not built into this dashboard. In the modgrad repo: <code>OUT_DIR=&lt;obs&gt;/pkg scripts/build_c27_wasm.sh</code>, then <code>npm run build</code> here.</div>
      </Show>
      <div class="controls">
        <label class="drop" onDragOver={(e) => e.preventDefault()} onDrop={(e) => { e.preventDefault(); void loadFile(e.dataTransfer?.files?.[0]); }}
          title="choose or drop a .brain file">brain file <input type="file" accept=".brain,application/octet-stream" aria-label="brain checkpoint file" onChange={(e) => void loadFile(e.currentTarget.files?.[0])} /></label>
        <label>or URL <input type="text" value={url()} placeholder="brains/CHAINN_seed0.brain" style={{ width: '18em' }} aria-label="brain checkpoint URL" onInput={(e) => setUrl(e.currentTarget.value)} onKeyDown={(e) => { if (e.key === 'Enter') void loadUrl(url()); }} /></label>
        <button type="button" disabled={busy() || !url()} onClick={() => void loadUrl(url())}>load</button>
      </div>
      <Show when={status()}><div class="note mono" role="status">{status()}</div></Show>
      <Show when={info()}>{(inf) => (
        <>
          <div class="note mono">{source()}: arm {inf().arm}, seed {inf().seed}, {inf().steps} steps, {inf().params.toLocaleString()} parameters; kind {inf().kind}, visited mask {inf().visited ? 'on' : 'off'}; {inf().n_test} test questions</div>
          <div class="controls">
            <label>question <input type="number" min="0" max={inf().n_test - 1} value={qSel()} style={{ width: '5em' }} aria-label="test question" onChange={(e) => loadQuestion(+e.currentTarget.value || 0)} /></label>
            <button type="button" aria-label="previous question" onClick={() => loadQuestion(qSel() > 0 ? qSel() - 1 : inf().n_test - 1)}>prev</button>
            <button type="button" aria-label="next question" onClick={() => loadQuestion((qSel() + 1) % inf().n_test)}>next</button>
            <label title="ticks to run (the bench reads 1, 2, 4, 8, 16)">ticks <input type="number" min="1" max="64" value={kTicks()} style={{ width: '4em' }} aria-label="ticks" onChange={(e) => setKTicks(Math.max(1, Math.min(64, Math.floor(+e.currentTarget.value || 1))))} /></label>
            <label><input type="checkbox" checked={logScale()} onChange={(e) => setLogScale(e.currentTarget.checked)} aria-label="log colour scale" /> log colour</label>
            <Show when={run()}><span class="note mono">ran {kTicks()} ticks in {runMs().toFixed(0)} ms</span></Show>
          </div>
          <Show when={tokens() && vocab() && question()}>
            <details class="tokedit" open={edited()}>
              <summary>edit the question{edited() ? ' (edited)' : ''}: tokens of each row, as the index within its kind</summary>
              <div class="controls">
                <span>swap the names of line</span>
                <select aria-label="first line" onChange={(e) => setSwapA(+e.currentTarget.value)}><For each={tokens()!.tok}>{(_, l) => <option value={l()} selected={l() === swapA()}>{l()} {roleOf(l())}</option>}</For></select>
                <span>and line</span>
                <select aria-label="second line" onChange={(e) => setSwapB(+e.currentTarget.value)}><For each={tokens()!.tok}>{(_, l) => <option value={l()} selected={l() === swapB()}>{l()} {roleOf(l())}</option>}</For></select>
                <button type="button" disabled={swapA() === swapB()} onClick={() => setTokens(swapNames(tokens()!, swapA(), swapB()))}>swap</button>
                <button type="button" disabled={!edited()} onClick={() => setTokens(cloneTokens(question()!))}>reset edits</button>
              </div>
              <table class="runs tokens">
                <thead><tr><th>row</th><For each={['name (question: qword)', 'attr', 'attr', 'filler']}>{(c) => <th>{c}</th>}</For><th>role</th></tr></thead>
                <tbody>
                  <tr><td class="mono">question</td><For each={Q_KINDS}>{(kd, j) => <td><TokInput kind={kd} id={tokens()!.qtok[j()]} orig={question()!.qtok[j()]} set={(id) => setQTok(j(), id)} label={`question row ${j()}`} /></td>}</For><td /><td /></tr>
                  <For each={tokens()!.tok}>{(line, l) => (
                    <tr><td class="mono">line {l()}</td><For each={LINE_KINDS}>{(kd, j) => <td><TokInput kind={kd} id={line[j()]} orig={question()!.tok[l()][j()]} set={(id) => setTok(l(), j(), id)} label={`line ${l()} row ${j()}`} /></td>}</For><td class="mono">{roleOf(l())}</td></tr>
                  )}</For>
                </tbody>
              </table>
              <div class="note">A changed row is the new token's vector plus the noise that row had; unchanged rows stay exactly as generated. Hop 1 is the line holding the question's attributes, hop 2 the other line with hop 1's name; both are recomputed from the tokens.</div>
            </details>
          </Show>
          <Show when={run()}>
            <div class="controls">
              <button type="button" aria-label={playing() ? 'pause' : 'play ticks'} onClick={play}>{playing() ? 'pause' : 'play'}</button>
              <label>tick <input type="range" min="0" max={nk() - 1} value={k()} aria-label="tick" onInput={(e) => { stop(); setKSel(+e.currentTarget.value); }} /><span class="mono">{k() + 1} ({k() + 1}/{nk()})</span></label>
              <span class="note mono">hop 1 = line {run()!.hop1 >= 0 ? run()!.hop1 : 'none'}, hop 2 = line {run()!.hop2 >= 0 ? run()!.hop2 : 'none'}</span>
            </div>
            <div class="note mono">{summary()}</div>
          </Show>
        </>
      )}</Show>
      <div class="grid chasegrid" ref={box} />
    </div>
  );
}
