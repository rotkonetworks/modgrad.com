import { For, Show } from 'solid-js';
import { serverURL } from '@/lib/base';
import { fmtTime } from '@/lib/fmt';
import { hash } from '@/lib/hash';
import { S, runsVersion } from '@/stores/runs';
import { liveBadge, wanted } from '@/stores/live';
import { accountId, goAccount } from '@/stores/account';
import { advanced, setAdvanced, boardProject } from '@/stores/ui';
import { CopyLine } from '@/components/PortalBits';
import { claimable, claimAndSignIn, expiresText } from '@/components/KeepBanner';
import { ExternalButton } from '@/components/SignInMethods';
import type { Run } from '@/logic/types';

/** A project board's header: its name, the link to share (copy), "keep it" (sign in, and it is
 *  claimed) while it is an unclaimed anonymous project this browser made, else the account's
 *  projects; and the simple / advanced switch. Replaces the keep banner on project boards. */
export default function ProjectBar() {
  const link = () => { const t = hash(); return serverURL() + '/#' + (t.project ? 'project=' + t.project : 'run=' + t.run); };
  return (
    <Show when={boardProject()}>{(p) => (
      <div class="projbar" role="group" aria-label="project">
        <span class="pname" title="this board's project"><span class="dim">project</span> <b>{p()}</b></span>
        <span class="plink"><CopyLine text={link()} what="the link to this board" /></span>
        <Show when={claimable()} fallback={
          <Show when={accountId()}><button type="button" title="your projects, tokens and sign-in methods" aria-label="your projects" onClick={goAccount}>your projects</button></Show>
        }>{(c) => (
          <span class="pclaim">
            <span>Unclaimed: it {expiresText(c())}.</span>
            <ExternalButton id="hf" next={'board:' + c()} primary />
            <button type="button" title="sign in or make an account, and this project becomes yours" aria-label="sign in to keep this project" onClick={() => claimAndSignIn(c())}>Sign in to keep it</button>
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
            const b = () => liveBadge(r.id);
            const state = () => { runsVersion(); return r.finished ? 'finished' : b().text || 'running'; };
            return (
              <tr data-run={r.id}>
                <td title={r.id}>{short(r.name || r.id)}<Show when={short(r.name || r.id) !== short(r.id)}> <span class="dim">{short(r.id)}</span></Show></td>
                <td><span classList={{ 'live-badge': !r.finished, on: !r.finished && b().on }} title={b().title}>{state()}</span></td>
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
