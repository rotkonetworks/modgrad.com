import { createEffect, createMemo, For, on, Show } from 'solid-js';
import { fmtTick } from '@/lib/fmt';
import { PALETTE } from '@/lib/color';
import { themeVersion } from '@/lib/theme';
import { chart2d } from '@/charts/chart2d';
import { planOf } from '@/logic/data';
import { summaryTable, type SummarySpec } from '@/logic/summaries';
import { S, catalog, runsVersion, catalogVersion } from '@/stores/runs';

/** runs a spec's matcher text selects (the query engine's matchers: `experiment=~"c28a|c28c", seed<4`) */
function matchedRuns(match: string | undefined) {
  if (!match) return S.runs;
  const ids = new Set(planOf(`{${match}}`, catalog()).map((s) => s[0]));
  return S.runs.filter((r) => ids.has(r.id));
}

/** one board summary: a curve over the key's numbered children (k1, k2, ...) per config group,
 *  mean ± sd over the other runs of the group, and the same numbers as a table */
export default function SummaryPanel(props: { spec: SummarySpec }) {
  let box!: HTMLDivElement;
  const t = createMemo(() => { runsVersion(); catalogVersion(); return summaryTable(props.spec, matchedRuns(props.spec.match)); });
  const curve = () => t().points.length > 1 && t().points.every((p) => p.x !== null);
  const title = () => props.spec.title || props.spec.key;
  createEffect(on([t, themeVersion], () => {
    box.textContent = '';
    const tb = t();
    if (!curve() || !tb.groups.length) return;
    // a K sweep (1, 2, 4, ... 16) is drawn on log2(x) with ticks labelled in x, so the points sit evenly
    const xlog = (tb.points[0].x as number) > 0 && (tb.points[tb.points.length - 1].x as number) / (tb.points[0].x as number) >= 8;
    const xs = tb.points.map((p) => (xlog ? Math.log2(p.x as number) : (p.x as number)));
    const unit = tb.points[0].label.replace(/[\d.]+$/, '');
    chart2d(box, {
      title: `${props.spec.key}${tb.by.length ? ' by ' + tb.by.join(', ') : ''}`,
      xlabel: (unit || 'x') + (xlog ? ' (log2 axis)' : ''), xfmt: xlog ? (v: number) => fmtTick(2 ** v) : undefined, legendHead: `mean over ${tb.over}`,
      width: Math.max(360, Math.min(720, box.clientWidth || 540)),
      series: tb.groups.map((g, i) => ({
        name: `${g.label} (n=${Math.max(...g.n)})`, color: PALETTE[i % PALETTE.length], area: false, xs, ys: g.mean,
        band: g.n.some((n) => n > 1) ? { lo: g.mean.map((m, j) => m - g.sd[j]), hi: g.mean.map((m, j) => m + g.sd[j]) } : null,
      })),
    });
  }));
  return (
    <div class="sumpanel">
      <div class="sumhead"><b>{title()}</b>
        <span class="note">{' '}summary <code>{props.spec.key}</code>{props.spec.match ? <> of runs <code>{'{' + props.spec.match + '}'}</code></> : ''}, grouped by {t().by.join(', ') || 'nothing'}, mean ± sd over {t().over}</span>
      </div>
      <Show when={t().groups.length} fallback={<div class="note">No run{props.spec.match ? ' matching the filter' : ''} has summary key <code>{props.spec.key}</code> (or keys under it ending in a number).</div>}>
        <div class="sumbody">
          <div ref={box} class="sumchart" />
          <div class="evalwrap">
            <table class="evals">
              <thead><tr>
                <th>{t().by.join(' ') || 'group'}</th><th>{t().over}</th>
                <For each={t().points}>{(p) => <th class="num">{p.label}</th>}</For>
              </tr></thead>
              <tbody>
                <For each={t().groups}>{(g, gi) => (
                  <tr>
                    <td><span class="sw-line" style={{ 'border-top-color': `var(${PALETTE[gi() % PALETTE.length]})` }} /> {g.label}</td>
                    <td class="rn" title={g.runs.join('\n')}>{g.over.join(' ')}</td>
                    <For each={t().points}>{(_, j) => (
                      <td class="num" title={`n=${g.n[j()]}`}>
                        <Show when={Number.isFinite(g.mean[j()])} fallback={<span class="miss">-</span>}>
                          {+g.mean[j()].toPrecision(4)}<Show when={g.n[j()] > 1}><span class="sd"> ±{+g.sd[j()].toPrecision(2)}</span></Show>
                        </Show>
                      </td>
                    )}</For>
                  </tr>
                )}</For>
              </tbody>
            </table>
          </div>
        </div>
      </Show>
    </div>
  );
}
