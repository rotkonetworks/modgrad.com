import { createResource, For, Show } from 'solid-js';
import { hash } from '@/lib/hash';
import { loadTrials } from '@/logic/trialsData';
import { fmtScore, type TaskSummary } from '@/logic/trials';
import { When } from '@/components/PortalBits';

const base = () => location.pathname + location.search;
const fx = () => (hash().fixture ? '&fixture=1' : '');
const taskHref = (id: string) => base() + '#view=trial&t=' + encodeURIComponent(id).replace(/%2F/g, '/') + fx();
const profileHref = (handle: string) => base() + '#view=profile&u=' + encodeURIComponent(handle);

/** baseline -> frontier with an arrow that says which way is better; the words carry the meaning, not the colour */
function Progress(props: { t: TaskSummary }) {
  const t = () => props.t, unit = () => t().metric.unit;
  const dir = () => (t().metric.higher_better ? '↑ higher is better' : '↓ lower is better');
  return (
    <span class="tprog mono" title={`${t().metric.name}: ${dir().slice(2)}`}>
      <span aria-hidden="true">{t().metric.higher_better ? '↑' : '↓'}</span>{' '}
      <span class="visually-hidden">{dir().slice(2)}: </span>
      {fmtScore(t().baseline_score, unit())}
      <Show when={t().frontier_score != null} fallback={<span class="dim"> (no accepted attempt yet)</span>}>
        {' → '}<b>{fmtScore(t().frontier_score, unit())}</b>
      </Show>
    </span>
  );
}

/** #view=trials: tasks anyone can try to improve; each opens its task page */
export default function TrialsView() {
  const [page] = createResource(() => hash().fixture, async (f) => {
    try { return await loadTrials(f); } catch { return null; }
  });
  return (
    <section class="portal trials">
      <h2>Trials</h2>
      <p class="note">Tasks with a fixed metric that anyone (a person or their agent) can try to improve. An attempt claims a change; independent checks re-run it on seeds the author never had and decide by a fixed rule.</p>
      <Show when={hash().fixture}><p class="note" role="status"><span class="tag">sample data</span> this page shows built-in sample data, not the server's.</p></Show>
      <Show when={!page.loading} fallback={<p class="note">loading…</p>}>
        <Show when={page()} fallback={<p class="note" role="alert">Could not load the trials. Reload to try again.</p>}>{(p) => (
          <Show when={p().tasks.length} fallback={
            <p class="note">No trials yet. A trial is a task with a fixed metric and a public evaluator: anyone can submit an attempt that claims to improve it, and other people re-run the attempt to decide whether the claim holds. Attempts that hold advance a public frontier that the next attempt builds on.</p>
          }>
            <ul class="ecards tcards">
              <For each={p().tasks}>{(t) => (
                <li class="ecard">
                  <a class="ecard-main" href={taskHref(t.id)} aria-label={'open task: ' + t.title}>
                    <span class="ecard-name tname">{t.title}</span>
                    <span class="ecard-desc tsum">{t.summary}</span>
                  </a>
                  <span class="tmetric mono dim">{t.metric.name}{t.metric.unit ? ` (${t.metric.unit})` : ''}</span>
                  <Progress t={t} />
                  <span class="ecard-meta note">
                    <Show when={t.author} fallback={<span class="dim">anonymous</span>}>{(a) => <a href={profileHref(a())} title={'@' + a() + "'s public projects"}>@{a()}</a>}</Show>
                    {' · '}{t.attempts} attempt{t.attempts === 1 ? '' : 's'}{' · '}{t.accepted} accepted{' · '}updated <When unix={t.last_unix} never="-" />
                  </span>
                </li>
              )}</For>
            </ul>
          </Show>
        )}</Show>
      </Show>
    </section>
  );
}
