import { For, Show } from 'solid-js';
import { serverURL } from '@/lib/base';
import { fmtTime } from '@/lib/fmt';
import { hash, hrefFor, setHash } from '@/lib/hash';
import { S, runsVersion } from '@/stores/runs';
import { liveBadge, runState, wanted } from '@/stores/live';
import { accountId, claimProject, claimTokenFor, goAccount, setClaimIntent } from '@/stores/account';
import { advanced, setAdvanced, boardProject } from '@/stores/ui';
import { CopyLine, Msg, useAction } from '@/components/PortalBits';
import { showToast } from '@/stores/ui';
import { recallExpiry } from '@/stores/live';
import { claimable, claimAndSignIn, expiresText } from '@/components/KeepBanner';
import { ExternalButton } from '@/components/SignInMethods';
import type { Run } from '@/logic/types';

/** A project board's header: its name, the link to share (copy), "Unclaimed" while it is an unclaimed
 *  anonymous project this tab holds a token for (it made it, or was opened with its claim link): signed
 *  in, "Claim it" claims it at once; signed out, sign in and it is claimed; else the account's projects;
 *  and the simple / advanced switch. Replaces the keep banner on project boards. */
export default function ProjectBar() {
  const a = useAction();
  const claimNow = (p: string) => a.run(async () => {
    const t = claimTokenFor(p);
    if (!t) throw new Error('this tab no longer holds a token for ' + p);
    await claimProject(p, t);
    showToast(`${p} is now yours and no longer expires`);
  });
  const link = () => { const t = hash(); return serverURL() + hrefFor({ project: t.project, run: t.run, view: null, panel: null }); };
  return (
    <Show when={boardProject()}>{(p) => (
      <div class="projbar" role="group" aria-label="project">
        <span class="pname" title="this board's project"><span class="dim">project</span> <b>{p()}</b></span>
        <span class="plink"><CopyLine text={link()} what="the link to this board" /></span>
        <Show when={claimable()} fallback={
          <Show when={accountId()}><button type="button" title="your projects, tokens and sign-in methods" aria-label="your projects" onClick={goAccount}>your projects</button></Show>
        }>{(c) => (
          <span class="pclaim">
            {/* the expiry is known only for a project this tab made */}
            <span>Unclaimed{recallExpiry(c()) ? <>: it {expiresText(c())}</> : null}.</span>
            <Show when={accountId()} fallback={<>
              <span onClick={() => setClaimIntent(c())}><ExternalButton id="hf" next={'board:' + c()} primary /></span>
              <button type="button" title="sign in or make an account, and this project becomes yours" aria-label="sign in to keep this project" onClick={() => claimAndSignIn(c())}>Sign in to keep it</button>
            </>}>
              <button type="button" class="pri" disabled={a.busy()} title="make this project one of your account's: it stops expiring and becomes private" aria-label="claim this project" onClick={() => void claimNow(c())}>{a.busy() ? 'claiming…' : 'Claim it'}</button>
            </Show>
            <Msg err={a.err()} />
          </span>
        )}</Show>
        <span class="sp" />
        <button type="button" classList={{ on: advanced() }} aria-pressed={advanced()}
          title={advanced() ? 'back to the simple view: one chart per metric, read-only' : 'the board builder: series rail, presets, queries, inspector, anomalies, export/import'}
          aria-label="advanced board tools" onClick={() => setAdvanced(!advanced())}>advanced</button>
      </div>
    )}</Show>
  );
}

/** wall-clock length of a run: its last row's time (seconds since start; or unix time, less the start) */
function duration(r: Run): string {
  const t = r.last_t;
  if (typeof t !== 'number' || !Number.isFinite(t)) return '-';
  const s = r.meta?.start_unix;
  return t > 1e9 ? (typeof s === 'number' ? fmtTime(t - s) : '-') : fmtTime(t);
}

/** the simple view's runs: name, state, last step, duration */
export function RunsTable() {
  const runs = () => { runsVersion(); return S.runs.filter((r) => wanted(r.id) && !r.config.synthetic); };
  const short = (id: string) => { const p = boardProject(); return p && id.startsWith(p + '/') ? id.slice(p.length + 1) : id; };
  return (
    <Show when={runs().length}>
      <div class="simpleruns"><table class="runs">
        <thead><tr><th>run</th><th>state</th><th>last step</th><th>duration</th></tr></thead>
        <tbody>
          <For each={runs()}>{(r) => {
            const st = () => runState(r);
            const b = () => liveBadge(r.id);
            const state = () => (st() === 'finished' ? 'done' : b().text || st());
            return (
              <tr data-run={r.id}>
                <td title={r.id}>
                  <a href={hrefFor({ run: r.id, project: null, board: null, view: null, panel: null })}
                    onClick={(e) => { e.preventDefault(); setHash({ run: r.id, project: null, board: null, view: null, panel: null }, true); }}>
                    {short(r.name || r.id)}
                  </a>
                  <Show when={short(r.name || r.id) !== short(r.id)}> <span class="dim">{short(r.id)}</span></Show>
                </td>
                <td><span class={'state-pill ' + st()} title={b().title}><Show when={st() === 'live'}><span class="live-dot" aria-hidden="true" /></Show>{state()}</span></td>
                <td class="num">{(runsVersion(), r.last_step ?? '-')}</td>
                <td class="num">{(runsVersion(), duration(r))}</td>
              </tr>
            );
          }}</For>
        </tbody>
      </table></div>
    </Show>
  );
}
