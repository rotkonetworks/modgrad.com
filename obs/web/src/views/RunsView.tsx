import { createEffect, createMemo, createResource, createSignal, For, onMount, Show } from 'solid-js';
import { fmt } from '@/lib/fmt';
import { S, runsVersion, selection, setSelection, eventsOf, fmtConfig, countRun, projectOf, shortRunName } from '@/stores/runs';
import { liveBadge, runActivity, runState } from '@/stores/live';
import { lineage, parentDraft, setParentDraft } from '@/stores/lineage';
import { openLineage, setRunParent } from '@/stores/board';
import { draggable } from '@/board/dnd';
import { lineageOf, resolveRun } from '@/logic/data';
import { STAGE_NAMES } from '@/logic/board';
import { hrefFor, setHash } from '@/lib/hash';
import type { Lineage, Run } from '@/logic/types';

const stateRank = (r: Run) => { const s = runState(r); return s === 'live' ? 2 : s === 'idle' ? 1 : 0; };

type Col = [string, ((r: Run) => string | number) | null];
const COLS: Col[] = [
  ['', null],
  ['run', (r) => shortRunName(r)],
  ['project', (r) => projectOf(r)],
  ['state', (r) => stateRank(r)],
  ['activity', (r) => stateRank(r) * 1e12 + runActivity(r)],
  ['last step', (r) => r.last_step ?? -1],
  ['metrics', (r) => Object.keys(r.metrics).length],
  ['arrays', (r) => Object.keys(r.arrays).length],
  ['continues from', (r) => lineageOf(r, lineage())?.parent || ''],
  ['source', (r) => r.source],
];

export function matches(r: Run, q: string): boolean {
  if (!q) return true;
  const hay = (r.id + ' ' + r.source + ' ' + (r.project || '') + ' ' + JSON.stringify(r.config)).toLowerCase();
  return q.toLowerCase().split(/\s+/).every((w) => hay.includes(w));
}

const [filter, setFilter] = createSignal('');
const [liveOnly, setLiveOnly] = createSignal(false);
const [grouped, setGrouped] = createSignal(true);
const [sort, setSort] = createSignal<{ k: string; dir: number }>({ k: 'activity', dir: -1 });
const [detail, setDetail] = createSignal<string | null>(null);

const lineageText = (l: Lineage): string => `${l.parent}${typeof l.step === 'number' ? '@' + fmt(l.step) : ''}${l.stage ? ` (${l.stage})` : ''}`;

/** the runs table: live-first sorting, project grouping, filter, lineage, and direct run links */
export default function RunsView() {
  const rows = createMemo(() => {
    runsVersion(); selection();
    const s = sort(), col = COLS.find((c) => c[0] === s.k) || COLS[4];
    const f = col[1]!;
    const onlyLive = liveOnly();
    return S.runs
      .filter((r) => (!onlyLive || !r.finished) && matches(r, filter()))
      .sort((a, b) => {
        const x = f(a), y = f(b);
        const cmp = x > y ? 1 : x < y ? -1 : 0;
        return cmp !== 0 ? cmp * s.dir : a.id.localeCompare(b.id);
      });
  });

  const groups = createMemo(() => {
    const map = new Map<string, Run[]>();
    for (const r of rows()) {
      const p = projectOf(r);
      const list = map.get(p);
      if (list) list.push(r); else map.set(p, [r]);
    }
    return [...map.entries()]
      .map(([name, runs]) => ({
        name,
        runs,
        liveCount: runs.filter((r) => !r.finished).length,
        latest: Math.max(0, ...runs.map(runActivity)),
      }))
      .sort((a, b) => (b.liveCount > 0 ? 1 : 0) - (a.liveCount > 0 ? 1 : 0) || b.latest - a.latest || a.name.localeCompare(b.name));
  });

  const renderRow = (r: Run) => {
    const st = () => runState(r);
    const b = () => liveBadge(r.id);
    const lin = () => lineageOf(r, lineage());
    const inLineage = () => { runsVersion(); const l = lineage(); return !!lin() || S.runs.some((o) => { const p = lineageOf(o, l); return !!p && resolveRun(S.runs, p.parent) === r; }); };
    const p = projectOf(r);
    return (
      <tr data-run={r.id} classList={{ 'is-live': st() === 'live' }}>
        <td><input type="checkbox" checked={selection().has(r.id)} aria-label={'select run ' + r.id} onChange={(e) => { const on = e.currentTarget.checked; setSelection((s) => { if (on) s.add(r.id); else s.delete(r.id); }); }} /></td>
        <td>
          <a href={hrefFor({ run: r.id, project: null, board: null, view: null, panel: null })} title={'open ' + r.id}
            onClick={(e) => { e.preventDefault(); setHash({ run: r.id, project: null, board: null, view: null, panel: null }, true); }}><b>{shortRunName(r)}</b></a>
          {' '}
          <button type="button" class="mini" onClick={() => setDetail(detail() === r.id ? null : r.id)}>{detail() === r.id ? 'hide' : 'info'}</button>
          <Show when={r.config.synthetic}> <span class="tag">synthetic</span></Show>
          <Show when={r.local}> <span class="tag" title="parsed in this browser from a dropped file; not uploaded">local</span></Show>
        </td>
        <td>
          <a href={hrefFor({ project: p, run: null, board: null, view: null, panel: null })} class="dimlink"
            onClick={(e) => { e.preventDefault(); setHash({ project: p, run: null, board: null, view: null, panel: null }, true); }}>{p}</a>
        </td>
        <td>
          <span class={'state-pill ' + st()} title={b().title || st()}>
            <Show when={st() === 'live'}><span class="live-dot" aria-hidden="true" /></Show>
            {st() === 'finished' ? 'done' : b().text || st()}
          </span>
        </td>
        <td class="num dim">{runActivity(r) ? new Date(runActivity(r) * 1000).toISOString().slice(11, 19) : '-'}</td>
        <td class="num">{(runsVersion(), r.last_step ?? '-')}</td>
        <td class="num">{(runsVersion(), Object.keys(r.metrics).length)}</td>
        <td class="num">{Object.keys(r.arrays).length}</td>
        <td class="lin">
          <Show when={lin()}>{(l) => <span title={lineage()[r.id] ? 'set in this browser (saved with the board)' : 'from the run config'}>{lineageText(l())}{lineage()[r.id] ? ' ' : ''}<Show when={lineage()[r.id]}><span class="tag">board</span></Show> </span>}</Show>
          <Show when={inLineage()}>
            <button type="button" class="mini" title={`new panel: the loss of ${r.id} and all its ancestors on one axis`} aria-label={'whole lineage of ' + r.id} onClick={() => openLineage(r.id)}>whole lineage</button>
          </Show>
          <button type="button" class="mini" ref={(el) => draggable(el, () => ({ type: 'run', run: r.id, label: r.id }))}
            title={`set the run ${r.id} continues from; or drag this onto another run's row`} aria-label={'set parent of ' + r.id}
            onClick={() => setParentDraft({ run: r.id, parent: lin()?.parent ?? null })}>set parent</button>
        </td>
        <td>{r.source}</td>
      </tr>
    );
  };

  return (
    <section class="runsview">
      <div class="controls">
        <label>filter <input placeholder="name, project, source, config" size="26" aria-label="filter runs" value={filter()} onInput={(e) => setFilter(e.currentTarget.value)} /></label>
        <button type="button" classList={{ on: liveOnly() }} aria-pressed={liveOnly()} onClick={() => setLiveOnly(!liveOnly())}>live only</button>
        <button type="button" classList={{ on: grouped() }} aria-pressed={grouped()} onClick={() => setGrouped(!grouped())}>group by project</button>
        <button type="button" title="select the runs shown" aria-label="select the runs shown" onClick={() => setSelection((s) => { for (const r of rows()) s.add(r.id); })}>select shown</button>
        <button type="button" title="clear the selection" aria-label="clear the run selection" onClick={() => setSelection((s) => s.clear())}>clear</button>
        <span class="note">{selection().size} of {(runsVersion(), S.runs.length)} selected, {rows().length} shown</span>
      </div>
      <Show when={parentDraft()} keyed>{(d) => <ParentEditor run={d.run} parent={d.parent} />}</Show>
      <div class="tablewrap"><table class="runs">
        <thead><tr>
          <For each={COLS}>{([name, f]) => (
            <th aria-sort={sort().k === name ? (sort().dir > 0 ? 'ascending' : 'descending') : undefined}>
              <Show when={f} fallback={name}>
                <button type="button" class="th" title={'sort by ' + name} aria-label={'sort by ' + name} onClick={() => setSort((s) => ({ k: name, dir: s.k === name ? -s.dir : (name === 'activity' || name === 'last step' || name === 'state' ? -1 : 1) }))}>{name + (sort().k === name ? (sort().dir > 0 ? ' +' : ' -') : '')}</button>
              </Show>
            </th>
          )}</For>
        </tr></thead>
        <tbody>
          <Show when={grouped()} fallback={<For each={rows()}>{renderRow}</For>}>
            <For each={groups()}>{(g) => (
              <>
                <tr class="group-row">
                  <td colSpan={COLS.length}>
                    <a href={hrefFor({ project: g.name, run: null, board: null, view: null, panel: null })}
                      onClick={(e) => { e.preventDefault(); setHash({ project: g.name, run: null, board: null, view: null, panel: null }, true); }}><b>{g.name}</b></a>
                    {' '}
                    <span class="cnt">{g.runs.length} run{g.runs.length === 1 ? '' : 's'}</span>
                    <Show when={g.liveCount > 0}> <span class="state-pill live"><span class="live-dot" aria-hidden="true" />{g.liveCount} active</span></Show>
                  </td>
                </tr>
                <For each={g.runs}>{renderRow}</For>
              </>
            )}</For>
          </Show>
        </tbody>
      </table></div>
      <Show when={detail() ? S.byId.get(detail()!) : undefined} keyed>{(r) => <Details run={r} />}</Show>
    </section>
  );
}

/** "<run> continues from <parent> at step <n>, stage <s>": the browser-side lineage of one run */
function ParentEditor(props: { run: string; parent: string | null }) {
  const cur = () => lineage()[props.run] || null;
  const own = () => { const r = S.byId.get(props.run); return r ? lineageOf(r) : null; };
  const [parent, setParent] = createSignal(props.parent || '');
  const [step, setStep] = createSignal('');
  const [stage, setStage] = createSignal('');
  createEffect(() => {
    const l = cur() || own();
    if (l && (!props.parent || props.parent === l.parent) && typeof l.step === 'number') setStep(String(l.step));
    setStage((l && l.stage) || '');
  });
  const pr = () => S.byId.get(parent());
  const save = () => {
    const p = parent(); if (!p) return;
    const st = step().trim() === '' ? null : Number(step());
    if (st !== null && !Number.isFinite(st)) return;
    setRunParent(props.run, { parent: p, ...(st !== null ? { step: st } : {}), ...(stage() ? { stage: stage() } : {}) });
    setParentDraft(null);
  };
  return (
    <div class="lineage-edit" role="group" aria-label={'set the parent of ' + props.run}>
      <span><b>{props.run}</b> continues from</span>
      <select aria-label="parent run" value={parent()} onChange={(e) => { setParent(e.currentTarget.value); setStep(''); }}>
        <option value="">(choose a run)</option>
        <For each={(runsVersion(), S.runs.filter((r) => r.id !== props.run))}>{(r) => <option value={r.id}>{r.id}</option>}</For>
      </select>
      <label>at step <input type="number" min="0" size="8" aria-label="parent step" placeholder={pr() && typeof pr()!.last_step === 'number' ? `last (${pr()!.last_step})` : 'last'} value={step()} onInput={(e) => setStep(e.currentTarget.value)} /></label>
      <label>stage <select aria-label="stage" value={stage()} onChange={(e) => setStage(e.currentTarget.value)}>
        <option value="">(none)</option>
        <For each={[...new Set([...STAGE_NAMES, ...(stage() ? [stage()] : [])])]}>{(s) => <option value={s}>{s}</option>}</For>
      </select></label>
      <button type="button" class="mini" disabled={!parent()} title="save: stored in the board (exported with it), not on the server" aria-label="save the parent" onClick={save}>save</button>
      <Show when={cur()}><button type="button" class="mini" title="remove the parent set in this browser" aria-label="clear the parent set in this browser" onClick={() => { setRunParent(props.run, null); setParentDraft(null); }}>clear</button></Show>
      <button type="button" class="mini" title="close without changes" aria-label="cancel" onClick={() => setParentDraft(null)}>cancel</button>
      <Show when={own() && !cur()}><span class="note">its config says {lineageText(own()!)}; saving overrides that on this board</span></Show>
    </div>
  );
}

function Details(props: { run: Run }) {
  const r = props.run;
  onMount(() => { void countRun(r); });
  const counts = () => { runsVersion(); return r.partial ? 'not counted yet' : `step ${r.last_step ?? '-'}, ${r.n_rows ?? 0} rows, ${r.n_events ?? 0} events${r.skipped_lines ? ', ' + r.skipped_lines + ' skipped lines' : ''}`; };
  const [ev] = createResource(() => r.id, (id) => eventsOf(id));
  const meta = r.meta || {};
  return (
    <details class="run" open>
      <summary>{`${r.id}  (${counts()})`}</summary>
      <pre>{`git ${meta.git || '-'}  host ${meta.hostname || '-'}  start ${meta.start_unix ? new Date(meta.start_unix * 1000).toISOString().replace('.000', '') : '-'}${meta.legacy_log ? '\nimported from ' + meta.legacy_log : ''}`}</pre>
      <div class="dh">config</div>
      <div class="kv"><For each={Object.entries(r.config)}>{([k, v]) => <div><span>{k}</span><span>{fmtConfig(v)}</span></div>}</For></div>
      <div class="dh">summary</div>
      <div class="kv"><For each={Object.entries(r.summary)}>{([k, v]) => <div><span>{k}</span><span>{fmtConfig(v)}</span></div>}</For></div>
      <Show when={r.unparsed.length}><div class="dh">unparsed log lines</div><pre>{r.unparsed.join('\n')}</pre></Show>
      <Show when={ev() && ev()!.length}><div class="dh">events</div><pre>{ev()!.map((e) => `step ${e.step}: ${e.text}`).join('\n')}</pre></Show>
    </details>
  );
}
