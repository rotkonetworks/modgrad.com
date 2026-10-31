import { createMemo, createResource, createSignal, For, Show } from 'solid-js';
import { hash } from '@/lib/hash';
import {
  type Entry, type Ledger, type Track, type Verdict, VERDICTS,
  ledgerURL, parseLedger, ranked, best, threads, children, counts, matches, stem,
} from '@/logic/research';

const [program, setProgram] = createSignal(''); // '' = every program
const [verdictSel, setVerdictSel] = createSignal<Set<Verdict>>(new Set());
const [query, setQuery] = createSignal('');
const [selId, setSelId] = createSignal('');

async function load(project: string | null): Promise<Ledger> {
  const url = ledgerURL(project);
  const r = await fetch(url, { cache: 'no-cache', credentials: 'same-origin' });
  if (!r.ok) throw new Error(`${url}: HTTP ${r.status}${r.status === 401 || r.status === 403 ? ' (a private project: sign in as its owner)' : ''}`);
  return parseLedger(await r.json());
}

const VLABEL: Record<Verdict, string> = { yes: 'yes', no: 'no', mixed: 'mixed', partial: 'partial', void: 'void', note: 'no bar' };

function Chip(props: { v: Verdict }) {
  return <span class={'rv rv-' + props.v}>{VLABEL[props.v]}</span>;
}

function TrackCard(props: { t: Track; pick: (id: string) => void }) {
  const rows = () => ranked(props.t);
  const top = () => best(props.t);
  // bar length: share of the best value when higher is better; for losses the best gets the
  // longest bar and the worst 30% of it (a loss axis has no natural zero)
  const w = (x: number) => {
    const v = props.t.records.map((r) => r.value), mx = Math.max(...v), mn = Math.min(...v);
    return props.t.higher_better ? (mx > 0 ? x / mx : 0) : 0.3 + 0.7 * ((mx - x) / (mx - mn || 1));
  };
  return (
    <div class="rtrack" classList={{ void: !!props.t.void }}>
      <div class="rtitle">{props.t.title}<Show when={props.t.void}> <span class="tag" title="the experiment behind these numbers failed its own sanity bar">void</span></Show></div>
      <div class="note">{props.t.metric}, {props.t.higher_better ? 'higher' : 'lower'} is better. {props.t.spec}</div>
      <table class="rboard">
        <tbody>
          <For each={rows()}>{(r, i) => (
            <tr classList={{ top: r === top(), ref: !!r.reference }}>
              <td class="num">{r.reference ? '·' : i() + 1 - rows().slice(0, i()).filter((x) => x.reference).length}</td>
              <td class="lbl">{r.label}</td>
              <td class="bar"><span style={{ width: `${Math.max(2, 100 * w(r.value))}%` }} /></td>
              <td class="num val">{r.value}</td>
              <td class="num seeds" title={r.seeds === 1 ? 'one seed (or seed-free)' : `${r.seeds}-seed mean`}>{r.seeds === 1 ? '1 seed' : `${r.seeds} seeds`}</td>
              <td><button type="button" class="mini" title={`open ${r.entry} in the lineage below`} aria-label={`open ${r.entry}`} onClick={() => props.pick(r.entry)}>{r.entry}</button></td>
            </tr>
          )}</For>
        </tbody>
      </table>
    </div>
  );
}

function Detail(props: { e: Entry; all: Entry[]; pick: (id: string) => void }) {
  const kids = () => children(props.all, props.e.id);
  return (
    <div class="rdetail" aria-live="polite">
      <div class="rhead"><b>{props.e.id}</b> <Chip v={props.e.verdict} /> <span class="note">{props.e.date || 'no date'} · <span class="mono">{props.e.file}:{props.e.line}</span></span></div>
      <Show when={props.e.claims.length}>
        <div class="rclaims"><For each={props.e.claims}>{(c) => <span class="rclaim">{c.claim || 'verdict'} <Chip v={c.verdict} /></span>}</For></div>
      </Show>
      <pre class="rtext">{props.e.text}</pre>
      <Show when={props.e.prereg}>{(p) => (
        <details class="rprereg"><summary>pre-registration (line {p().line})</summary><pre class="rtext">{p().text}</pre></details>
      )}</Show>
      <div class="note">
        <Show when={props.e.commit} fallback={<>not committed</>}>{(c) => <>added in <span class="mono">{c().hash}</span> ({c().date}): {c().subject}</>}</Show>
      </div>
      <div class="rlinks">
        <Show when={props.e.parent}>{(p) => <span>follows <button type="button" class="mini" onClick={() => props.pick(p())}>{p()}</button></span>}</Show>
        <Show when={kids().length}><span>followed by <For each={kids()}>{(k) => <button type="button" class="mini" onClick={() => props.pick(k.id)}>{k.id}</button>}</For></span></Show>
      </div>
    </div>
  );
}

/** Research: the pre-registered experiments as tracks (leaderboards) and a lineage per bench file */
export default function ResearchView() {
  const [led] = createResource(() => hash().project ?? '', (p) => load(p || null));
  const all = () => led()?.entries ?? [];
  const inProgram = createMemo(() => all().filter((e) => !program() || e.program === program()));
  const shown = createMemo(() => { const vs = verdictSel(); const q = query(); return inProgram().filter((e) => (!vs.size || vs.has(e.verdict)) && matches(e, q)); });
  const th = createMemo(() => threads(shown()));
  const sel = () => all().find((e) => e.id === selId());
  const pick = (id: string) => {
    const e = all().find((x) => x.id === id); if (!e) return;
    if (program() && e.program !== program()) setProgram('');
    if (!shown().some((x) => x.id === id)) { setVerdictSel(new Set<Verdict>()); setQuery(''); }
    setSelId(id);
    requestAnimationFrame(() => document.getElementById('r-' + id.replace(/[^A-Za-z0-9_-]/g, '_'))?.scrollIntoView({ block: 'nearest' }));
  };
  const toggleV = (v: Verdict) => { const s = new Set(verdictSel()); if (s.has(v)) s.delete(v); else s.add(v); setVerdictSel(s); };
  const progCount = (p: string) => all().filter((e) => e.program === p).length;
  const domId = (id: string) => 'r-' + id.replace(/[^A-Za-z0-9_-]/g, '_');
  return (
    <section class="researchview">
      <h2>Research</h2>
      <Show when={!led.error} fallback={
        <div class="note">No research ledger at <code>{ledgerURL(hash().project)}</code> ({String(led.error)}). Push one into a project from the modgrad repo with <code>python3 scripts/research_ledger.py --push &lt;server&gt; &lt;project&gt;</code> (a <code>research</code> run in that project, read under its visibility), or open this page with <code>?research=&lt;url&gt;</code>.</div>
      }>
        <Show when={led()} fallback={<div class="note">loading…</div>}>{(d) => (
          <>
            <div class="note">{d().entries.length} pre-registered results from the bench sources at <span class="mono">{d().repo_head}</span>, generated {d().generated}. Each result is the RESULT block its bench file keeps, with the pre-registration it answers and the commit that added it. A result's parent is the one before it in the same file.</div>
            <Show when={d().tracks.length}>
              <h2>Tracks</h2>
              <div class="rtracks"><For each={d().tracks}>{(t) => <TrackCard t={t} pick={pick} />}</For></div>
            </Show>
            <h2>Lineage</h2>
            <div class="controls">
              <span class="modes" role="group" aria-label="program">
                <button type="button" classList={{ on: !program() }} onClick={() => setProgram('')}>all ({all().length})</button>
                <For each={d().programs.filter((p) => progCount(p.id))}>{(p) => (
                  <button type="button" classList={{ on: program() === p.id }} title={p.title} onClick={() => setProgram(program() === p.id ? '' : p.id)}>{p.title} ({progCount(p.id)})</button>
                )}</For>
              </span>
            </div>
            <div class="controls">
              <span class="modes" role="group" aria-label="verdict filter">
                <For each={VERDICTS}>{(v) => (
                  <button type="button" classList={{ on: verdictSel().has(v) }} aria-pressed={verdictSel().has(v)} onClick={() => toggleV(v)}><Chip v={v} /> {counts(inProgram())[v]}</button>
                )}</For>
              </span>
              <label>search <input type="search" value={query()} placeholder="id, word, file" aria-label="search results" onInput={(e) => setQuery(e.currentTarget.value)} /></label>
              <span class="note">{shown().length} shown</span>
            </div>
            <div class="rbody">
              <div class="rthreads">
                <For each={th()}>{(t) => (
                  <div class="rthread">
                    <div class="rfile mono" title={t.file}>{stem(t.file)}</div>
                    <ol>
                      <For each={t.items}>{(e) => (
                        <li id={domId(e.id)} classList={{ on: selId() === e.id }}>
                          <button type="button" class="rnode" aria-label={`${e.id}: ${VLABEL[e.verdict]}`} onClick={() => setSelId(selId() === e.id ? '' : e.id)}>
                            <span class="rid">{e.id}</span> <Chip v={e.verdict} /> <span class="rdate">{e.date?.slice(5) ?? ''}</span>
                            <span class="rline">{e.claims.length ? e.claims.map((c) => `${c.claim || 'verdict'} ${VLABEL[c.verdict]}`).join(' · ') : e.headline.replace(/^RESULT\s*/, '').slice(0, 140)}</span>
                          </button>
                        </li>
                      )}</For>
                    </ol>
                  </div>
                )}</For>
              </div>
              <div class="rside">
                <Show when={sel()} fallback={<div class="note">Pick a result to read it: its verdicts, the full RESULT text, the pre-registration it answers and the commit.</div>}>
                  {(e) => <Detail e={e()} all={all()} pick={pick} />}
                </Show>
              </div>
            </div>
          </>
        )}</Show>
      </Show>
    </section>
  );
}
