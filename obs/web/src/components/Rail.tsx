import { createMemo, createSignal, For, Show } from 'solid-js';
import { S, runsVersion, selection, setSelection, projectOf, shortRunName } from '@/stores/runs';
import { liveBadge, runActivity, runState } from '@/stores/live';
import { hrefFor, setHash } from '@/lib/hash';
import SeriesBrowser from '@/components/SeriesBrowser';
import type { Run } from '@/logic/types';

const [railTab, setRailTab] = createSignal<'series' | 'runs'>('series');

/** the left rail: series browser, and a grouped live-first run picker (full table is the Runs tab) */
export default function Rail(props: { onCollapse?: () => void }) {
  return (
    <aside class="bside" aria-label="series and runs">
      <div class="rtabs" role="tablist" aria-label="rail">
        <button type="button" role="tab" aria-selected={railTab() === 'series'} classList={{ on: railTab() === 'series' }} title="series browser: drag or + to build panels" aria-label="series browser" onClick={() => setRailTab('series')}>series</button>
        <button type="button" role="tab" aria-selected={railTab() === 'runs'} classList={{ on: railTab() === 'runs' }} title="select runs" aria-label="run selection" onClick={() => setRailTab('runs')}>runs ({selection().size}/{(runsVersion(), S.runs.length)})</button>
        <span class="sp" />
        <Show when={props.onCollapse}>
          <button type="button" title="hide the rail" aria-label="hide the series and runs rail" onClick={() => props.onCollapse!()}>{'<<'}</button>
        </Show>
      </div>
      <Show when={railTab() === 'series'} fallback={<RunPicker />}>
        <SeriesBrowser />
      </Show>
    </aside>
  );
}

const stateRank = (r: Run) => { const s = runState(r); return s === 'live' ? 2 : s === 'idle' ? 1 : 0; };

function RunPicker() {
  const [filter, setFilter] = createSignal('');
  const [liveOnly, setLiveOnly] = createSignal(false);
  const [collapsed, setCollapsed] = createSignal<Record<string, boolean>>({});

  const filtered = createMemo(() => {
    runsVersion();
    const ws = filter().toLowerCase().split(/\s+/).filter(Boolean);
    const onlyLive = liveOnly();
    return S.runs.filter((r) => {
      if (onlyLive && runState(r) !== 'live' && r.finished) return false;
      const hay = (r.id + ' ' + r.source + ' ' + (r.project || '') + ' ' + JSON.stringify(r.config)).toLowerCase();
      return ws.every((w) => hay.includes(w));
    });
  });

  const groups = createMemo(() => {
    const map = new Map<string, Run[]>();
    for (const r of filtered()) {
      const p = projectOf(r);
      const list = map.get(p);
      if (list) list.push(r); else map.set(p, [r]);
    }
    const out = [...map.entries()].map(([name, runs]) => {
      runs.sort((a, b) => stateRank(b) - stateRank(a) || runActivity(b) - runActivity(a) || a.id.localeCompare(b.id));
      const liveCount = runs.filter((r) => !r.finished).length;
      const latest = Math.max(0, ...runs.map(runActivity));
      return { name, runs, liveCount, latest };
    });
    out.sort((a, b) => (b.liveCount > 0 ? 1 : 0) - (a.liveCount > 0 ? 1 : 0) || b.latest - a.latest || a.name.localeCompare(b.name));
    return out;
  });

  const toggleGroup = (name: string) => setCollapsed((c) => ({ ...c, [name]: !c[name] }));
  const toggleGroupSel = (runs: Run[], on: boolean) => setSelection((s) => { for (const r of runs) if (on) s.add(r.id); else s.delete(r.id); });

  return (
    <div class="rpick">
      <div class="bhead">
        <input type="search" placeholder="filter runs: name, source, config" aria-label="filter runs" value={filter()} onInput={(e) => setFilter(e.currentTarget.value)} />
        <div class="brow">
          <button type="button" classList={{ on: liveOnly() }} aria-pressed={liveOnly()} title="show only unfinished / active runs" onClick={() => setLiveOnly(!liveOnly())}>live only</button>
          <button type="button" title="select the runs shown" aria-label="select the runs shown" onClick={() => setSelection((s) => { for (const r of filtered()) s.add(r.id); })}>select</button>
          <button type="button" title="clear the run selection" aria-label="clear the run selection" onClick={() => setSelection((s) => s.clear())}>clear</button>
          <a href={hrefFor({ view: 'runs', panel: null })} title="the full runs table with config and summary" onClick={(e) => { e.preventDefault(); setHash({ view: 'runs', panel: null }, true); }}>table</a>
        </div>
      </div>
      <div class="blist">
        <For each={groups()}>{(g) => {
          const isOpen = () => !collapsed()[g.name];
          const allSel = () => g.runs.every((r) => selection().has(r.id));
          return (
            <div class="rgroup">
              <div class="rgroup-hd">
                <button type="button" class="caret" aria-label={'toggle group ' + g.name} onClick={() => toggleGroup(g.name)}>{isOpen() ? '▾' : '▸'}</button>
                <input type="checkbox" checked={allSel()} aria-label={'select all runs in ' + g.name} onChange={(e) => toggleGroupSel(g.runs, e.currentTarget.checked)} />
                <a href={hrefFor({ project: g.name, run: null, board: null, view: null, panel: null })} class="gname"
                  onClick={(e) => { e.preventDefault(); setHash({ project: g.name, run: null, board: null, view: null, panel: null }, true); }}>{g.name}</a>
                <Show when={g.liveCount > 0}><span class="state-pill live"><span class="live-dot" aria-hidden="true" />{g.liveCount}</span></Show>
                <span class="sp" />
                <span class="cnt">{g.runs.length}</span>
              </div>
              <Show when={isOpen()}>
                <For each={g.runs}>{(r) => {
                  const st = () => runState(r);
                  const b = () => liveBadge(r.id);
                  return (
                    <div class="ritem" title={r.id}>
                      <input type="checkbox" checked={selection().has(r.id)} aria-label={'select run ' + r.id} onChange={(e) => { const on = e.currentTarget.checked; setSelection((s) => { if (on) s.add(r.id); else s.delete(r.id); }); }} />
                      <a href={hrefFor({ run: r.id, project: null, board: null, view: null, panel: null })} class="lab"
                        onClick={(e) => { e.preventDefault(); setHash({ run: r.id, project: null, board: null, view: null, panel: null }, true); }}>{shortRunName(r)}</a>
                      <Show when={r.last_step != null}><span class="rstep">s{r.last_step}</span></Show>
                      <Show when={r.config.synthetic}><span class="tag">syn</span></Show>
                      <Show when={r.local}><span class="tag">loc</span></Show>
                      <span class={'state-pill ' + st()} title={b().title || st()}>
                        <Show when={st() === 'live'}><span class="live-dot" aria-hidden="true" /></Show>
                        {st() === 'finished' ? 'done' : b().text || st()}
                      </span>
                    </div>
                  );
                }}</For>
              </Show>
            </div>
          );
        }}</For>
      </div>
      <div class="bfoot bnote">Sorted live first, then newest. Selection feeds presets and tabs; panel queries stay as written.</div>
    </div>
  );
}
