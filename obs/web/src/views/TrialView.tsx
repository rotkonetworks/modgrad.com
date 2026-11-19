import { createResource, createSignal, For, Show } from 'solid-js';
import { hash } from '@/lib/hash';
import { ApiError } from '@/logic/account';
import { loadTrial } from '@/logic/trialsData';
import {
  type AttemptRow, type CheckRow, type TrialDetail,
  effectiveVerdict, fmtGain, fmtScore, frontierSeries, lineageText, ruleInWords, shortHash, TIE_BAND_TEXT, shortCommit, shownCheck, sortedAttempts, statusLabel, tryItCommands, verdictLabel,
} from '@/logic/trials';
import { When } from '@/components/PortalBits';
import Sparkline from '@/components/Sparkline';

const base = () => location.pathname + location.search;
const profileHref = (handle: string) => base() + '#view=profile&u=' + encodeURIComponent(handle);
const runHref = (run: string) => base() + '#run=' + encodeURIComponent(run).replace(/%2F/g, '/');
const rowId = (run: string) => 'attempt-' + run.replace(/[^A-Za-z0-9_-]/g, '_');
const isHttps = (u: string) => u.startsWith('https://');

function Who(props: { handle: string | null }) {
  return <Show when={props.handle} fallback={<span class="dim">anonymous</span>}>{(a) => <a href={profileHref(a())} title={'@' + a() + "'s public projects"}>@{a()}</a>}</Show>;
}
/** a URL from the record: a link only when it is https, plain text otherwise (a value from a stranger's upload) */
function RepoRef(props: { repo: string }) {
  return <Show when={isHttps(props.repo)} fallback={<span class="mono">{props.repo}</span>}><a class="mono" href={props.repo} rel="noopener noreferrer nofollow" target="_blank">{props.repo}</a></Show>;
}
/** the status in words (never colour alone); a mark in front is decoration */
function StatusChip(props: { status: string; frontier: boolean }) {
  const mark = () => ({ accepted: '✓', rejected: '✗', disputed: '?', open: '…' } as Record<string, string>)[props.status] ?? '';
  return <span class={'rv tstat tstat-' + props.status.replace(/[^a-z]/g, '')}><span aria-hidden="true">{mark()} </span>{statusLabel(props.status, props.frontier)}</span>;
}
function VerdictChip(props: { v: string }) {
  return <span class={'rv tverd tverd-' + props.v.replace(/[^a-z_]/g, '')}><span aria-hidden="true">{props.v === 'holds' ? '✓ ' : '✗ '}</span>{verdictLabel(props.v)}</span>;
}

const FLAGS: [keyof CheckRow['check'] & string, string][] = [
  ['surface_ok', 'surface'], ['sealed_ok', 'sealed files'], ['budget_ok', 'budget'], ['dev_digest_match', 'dev digest'],
];
function Checks(props: { rows: CheckRow[]; unit: string; weight: boolean }) {
  return (
    <ul class="tchecks">
      <For each={props.rows}>{(c) => (
        <li>
          <a class="mono" href={runHref(c.run)} title="open the check run">{c.run}</a>{' '}
          by <Who handle={c.author} />{' '}
          <span class={'tag' + (c.listed ? ' cur' : '')} title={c.listed ? 'a listed verifier: this check can decide the attempt' : 'not a listed verifier: shown as a replication, it does not change the status'}>{c.listed ? 'listed verifier' : 'replication'}</span>{' '}
          <VerdictChip v={props.weight && c.check.content_ok !== true ? 'invalid' : c.check.verdict} />{' '}
          <span class="mono">hidden {fmtGain(c.hidden?.gain, c.hidden?.se)}{props.unit ? ' ' + props.unit : ''}</span>{' '}
          <Show when={props.weight && c.check.content_ok !== true}><span class="rv tflag" title="the rebuilt child's content hash was not confirmed: a weight attempt's check counts as invalid without content_ok"><span aria-hidden="true">⚠ </span>content hash {c.check.content_ok === false ? 'mismatch' : 'not confirmed'}</span>{' '}</Show>
          <For each={FLAGS}>{([k, label]) => (
            <Show when={c.check[k] === false}><span class="rv tflag" title={`${label}: failed`}><span aria-hidden="true">⚠ </span>{label} failed</span>{' '}</Show>
          )}</For>
          <When unix={c.check.created_unix} />
          <Show when={c.check.notes}><div class="tnotes">{c.check.notes}</div></Show>
        </li>
      )}</For>
    </ul>
  );
}

function AttemptTr(props: { a: AttemptRow; d: TrialDetail; open: boolean; toggle: () => void; goto: (run: string) => void }) {
  const a = () => props.a, unit = () => props.d.task.metric.unit;
  const onFrontier = () => props.d.frontier.includes(a().run);
  const shown = () => shownCheck(a());
  const hidden = () => shown()?.hidden ?? null;
  const parentKnown = () => props.d.attempts.some((x) => x.run === a().attempt.parent);
  const pid = () => 'checks-' + rowId(a().run);
  return (
    <tr id={rowId(a().run)} tabindex="-1" classList={{ tfront: onFrontier() }}>
      <td data-h="author"><Who handle={a().author} /></td>
      <td class="lab" data-h="attempt">
        <a href={runHref(a().run)} title={`open the attempt run ${a().run}`}>{a().attempt.title}</a>
        <Show when={a().attempt.weights}>{(w) => (
          <div class="note">weights <span class="mono">{w().format}</span> · <span class="mono" title={'content hash ' + w().content_hash}>{shortHash(w().content_hash)}</span></div>
        )}</Show>
      </td>
      <td data-h="parent">
        <Show when={a().attempt.parent !== 'baseline'} fallback={<span>baseline</span>}>
          <Show when={parentKnown()} fallback={<span class="mono" title={a().attempt.parent}>{a().attempt.parent}</span>}>
            <button type="button" class="mini" aria-label={'go to the parent attempt ' + a().attempt.parent} onClick={() => props.goto(a().attempt.parent)}>↑ parent attempt</button>
          </Show>
        </Show>
        <Show when={lineageText(a())}>{(l) => <div class="note mono" title="content hash lineage: parent content hash → this attempt's content hash">{l()}</div>}</Show>
      </td>
      <td class="num" data-h="predicted">{fmtGain(a().attempt.predicted_gain, null)}</td>
      <td class="num" data-h="dev">{fmtGain(a().dev?.gain, a().dev?.se)}</td>
      <td class="num" data-h="hidden" title={shown() ? (shown()!.check.verdict === 'holds' ? 'from the deciding check' : 'from the latest listed check') : 'no listed check yet'}>{fmtGain(hidden()?.gain, hidden()?.se)}</td>
      <td data-h="status"><StatusChip status={a().status} frontier={onFrontier()} />
        <Show when={a().tied_with_frontier_step === true}>{' '}<span class="tag ttie" tabindex="0" title={TIE_BAND_TEXT} aria-label={'tied with frontier step. ' + TIE_BAND_TEXT}>tied with frontier step</span></Show></td>
      <td class="act">
        <Show when={a().checks.length} fallback={<span class="dim">no checks</span>}>
          <button type="button" aria-expanded={props.open} aria-controls={pid()} onClick={props.toggle}>{props.open ? 'hide' : 'show'} {a().checks.length} check{a().checks.length === 1 ? '' : 's'}</button>
        </Show>
        <Show when={props.open}><div id={pid()} class="tdrop"><Checks rows={a().checks} unit={unit()} weight={!!a().attempt.weights} /></div></Show>
      </td>
    </tr>
  );
}

function TaskHead(props: { d: TrialDetail }) {
  const t = () => props.d.task, p = () => t().package;
  return (
    <>
      <h2>{t().title}</h2>
      <p class="tsummary">{t().summary}</p>
      <dl class="tmeta">
        <dt>author</dt><dd><Who handle={props.d.author} /></dd>
        <dt>metric</dt><dd>{t().metric.name}{t().metric.unit ? ` (${t().metric.unit})` : ''}, {t().metric.higher_better ? 'higher' : 'lower'} is better; baseline {fmtScore(frontierSeries(props.d)[0].score, t().metric.unit)}</dd>
        <dt>budget</dt><dd class="mono">{t().budget.wall_seconds} s wall, {t().budget.max_params.toLocaleString('en-US')} parameters</dd>
        <dt>rule</dt><dd>{ruleInWords(t())} Dev seeds are public ({t().protocol.dev_seeds.length}); {t().protocol.hidden_seeds} hidden seeds are kept by the verifiers.</dd>
        <dt>package</dt><dd><RepoRef repo={p().repo} /> at <span class="mono" title={p().commit}>{shortCommit(p().commit)}</span>, in <span class="mono">{p().path}</span>
          <div class="note">An attempt may change only: <span class="mono">{p().surface.join(', ') || 'nothing'}</span></div></dd>
        <Show when={p().weights}>{(w) => (
          <><dt>weights</dt><dd>Attempts may change weights: formats <span class="mono">{w().formats.join(', ')}</span>, base <span class="mono" title={w().base_content_hash}>{shortHash(w().base_content_hash)}</span>
            <Show when={w().frozen.length}><div class="note">Frozen (a change is invalid): <span class="mono">{w().frozen.join(', ')}</span></div></Show></dd></>
        )}</Show>
        <dt>verifiers</dt><dd><span class="dim">named by the task author: </span><Show when={t().verifiers.length} fallback={<span class="dim">none listed (no attempt can be accepted)</span>}>
          <For each={t().verifiers}>{(v, i) => <>{i() ? ', ' : ''}<a href={profileHref(v)}>@{v}</a></>}</For></Show></dd>
      </dl>
    </>
  );
}

function Frontier(props: { d: TrialDetail }) {
  const pts = () => frontierSeries(props.d), unit = () => props.d.task.metric.unit;
  return (
    <>
      <h3 class="psub">Frontier</h3>
      <Show when={pts().length > 1} fallback={<p class="note">No attempt has been accepted yet: the frontier is the baseline, {fmtScore(pts()[0].score, unit())}.</p>}>
        <div class="tfrontier">
          <Sparkline step={pts().map((_, i) => i)} value={pts().map((x) => x.score)} width={320} height={64} label={`Verified ${props.d.task.metric.name} along the accepted chain, from ${fmtScore(pts()[0].score, unit())} at baseline to ${fmtScore(pts()[pts().length - 1].score, unit())}`} />
          <ol class="tfpts">
            <For each={pts()}>{(x) => (
              <li><span class="mono">{fmtScore(x.score, unit())}</span> {x.run ? <a href={runHref(x.run)}>{x.label}</a> : <span>{x.label}</span>}</li>
            )}</For>
          </ol>
        </div>
      </Show>
    </>
  );
}

function TryIt(props: { d: TrialDetail }) {
  const lines = () => tryItCommands(props.d.task);
  return (
    <>
      <h3 class="psub">Try it</h3>
      <pre class="tryit mono" aria-label="commands to fetch the task and submit an attempt">
        <For each={lines()}>{(l) => <div>{l.text}{l.comingSoon ? '   (CLI coming)' : ''}</div>}</For>
      </pre>
    </>
  );
}

/** #view=trial&t=<project>/<slug>: one task, its frontier and every attempt with its checks */
export default function TrialView() {
  const [d] = createResource(() => [hash().trial, hash().fixture] as const, async ([id, f]): Promise<TrialDetail | { err: 'none' | 'missing' | 'fail' }> => {
    if (!id) return { err: 'none' };
    try { return await loadTrial(id, f); } catch (e) { return { err: e instanceof ApiError && e.status === 404 ? 'missing' : 'fail' }; }
  });
  const [open, setOpen] = createSignal<Set<string>>(new Set());
  const toggle = (run: string) => { const s = new Set(open()); if (s.has(run)) s.delete(run); else s.add(run); setOpen(s); };
  const goto = (run: string) => { const el = document.getElementById(rowId(run)); el?.scrollIntoView({ block: 'center' }); el?.focus({ preventScroll: true }); };
  const back = () => base() + '#view=trials' + (hash().fixture ? '&fixture=1' : '');
  return (
    <section class="portal trial">
      <p class="note"><a href={back()}>← all trials</a></p>
      <Show when={hash().fixture}><p class="note" role="status"><span class="tag">sample data</span> built-in sample, not the server's.</p></Show>
      <Show when={!d.loading} fallback={<p class="note">loading…</p>}>
        <Show when={d()} fallback={<p class="note">loading…</p>}>{(x) => (
          <Show when={'task' in x() ? (x() as TrialDetail) : null} fallback={
            <p class="note" role="alert">{(x() as { err: string }).err === 'missing' ? 'No such public task.' : (x() as { err: string }).err === 'none' ? 'No task named.' : 'Could not load this task. Reload to try again.'}</p>
          }>{(det) => (
            <>
              <TaskHead d={det()} />
              <Frontier d={det()} />
              <h3 class="psub">Attempts</h3>
              <Show when={det().attempts.length} fallback={<p class="note">No attempts yet. Be the first: see "Try it" below.</p>}>
                <div class="tscroll" role="region" aria-label="attempts" tabindex="0">
                  <table class="ptable tattempts">
                    <caption class="visually-hidden">Attempts on this task, accepted frontier first, then newest first</caption>
                    <thead><tr><th scope="col">author</th><th scope="col">attempt</th><th scope="col">parent</th><th scope="col">predicted gain</th><th scope="col">dev gain</th><th scope="col">hidden gain</th><th scope="col">status</th><th scope="col">checks</th></tr></thead>
                    <tbody>
                      <For each={sortedAttempts(det())}>{(a) => (
                        <AttemptTr a={a} d={det()} open={open().has(a.run)} toggle={() => toggle(a.run)} goto={goto} />
                      )}</For>
                    </tbody>
                  </table>
                </div>
                <p class="note">Gains are in {det().task.metric.unit || 'metric units'}, mean ± standard error over paired seeds. Hidden gain comes from the deciding check, else the latest listed check.</p>
              </Show>
              <TryIt d={det()} />
            </>
          )}</Show>
        )}</Show>
      </Show>
    </section>
  );
}
