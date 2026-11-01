import { createResource, onCleanup, onMount, Show } from 'solid-js';
import { api, ApiError } from '@/logic/account';
import { accountId, accountLabel, available, claimLink, claimProject, forgetClaimLink, goAccount, goBoard, me, recheckSignIn, setClaimIntent, setClaimLinkProject, goLogin } from '@/stores/account';
import { ExternalButton, externalMethod } from '@/components/SignInMethods';
import { Msg, useAction } from '@/components/PortalBits';
import { showToast } from '@/stores/ui';

/** #view=claim (entry: /claim#obsc_…, where a claim link printed by POST /api/v1/projects sends a browser):
 *  the project the link claims, what claiming does, and "Claim this project" signed in, else sign in first
 *  (the sign-in comes back to the project's board and claims it there, as the board's "keep it" does). */
export default function ClaimView() {
  const token = claimLink();
  const [target] = createResource(
    () => (available() ? token : null),
    async (t) => {
      try {
        const r = await api.claimPeek(t);
        // a link to a project an account owns already claims nothing: the board must not say Unclaimed
        if (r.claimed) forgetClaimLink(); else setClaimLinkProject(r.project);
        return r;
      } catch (e) {
        // spent (claimed), expired or deleted: nothing to keep in this tab
        if (e instanceof ApiError && e.status === 404) { forgetClaimLink(); return null; }
        throw e;
      }
    },
  );
  // signed in meanwhile in another tab (an email link opens one): look again when this tab comes back
  onMount(() => {
    const again = () => { if (!accountId()) void recheckSignIn(); };
    window.addEventListener('focus', again);
    onCleanup(() => window.removeEventListener('focus', again));
  });
  const a = useAction();
  const mine = (p: string) => !!me()?.projects.some((x) => x.name === p);
  const claim = (p: string) => a.run(async () => {
    await claimProject(p, token!);
    showToast(`${p} is now yours and no longer expires`);
    goBoard(p);
  });
  // a sign-in from here comes back and claims it (runClaimIntent, with this tab's claim link)
  const signInFirst = (p: string) => { setClaimIntent(p); goLogin(); };
  return (
    <section class="portal claim">
      <h2>Claim a project</h2>
      <Show when={available() === false}><p class="note">This server does not run accounts, so its projects cannot be claimed.</p></Show>
      <Show when={available() === null || target.loading}><p class="note">loading…</p></Show>
      <Show when={available() && !token}>
        <p class="note">This claim link is incomplete. Open the whole link the command printed, or paste it (or the project's token) under "Claim a project" on your account page.</p>
      </Show>
      <Show when={target.error}><div class="err" role="alert">Could not look up this claim link ({(target.error as Error).message || String(target.error)}). Reload the page to try again.</div></Show>
      <Show when={available() && token && !target.loading && !target.error && target() === null}>
        <p class="note">This claim link does not work any more: the project was already claimed with it, or it expired or was deleted.{accountId() ? <> Your projects are on <a href="#view=account" onClick={(e) => { e.preventDefault(); goAccount(); }}>your account page</a>.</> : null}</p>
      </Show>
      <Show when={!target.loading && target()}>{(t) => (
        <div class="pbox" role="group" aria-label="the project this link claims">
          <p>Project <b class="mono">{t().project}</b> <a href={'#project=' + encodeURIComponent(t().project)} onClick={(e) => { e.preventDefault(); goBoard(t().project); }}>open its board</a></p>
          <Show when={!t().claimed || !mine(t().project)} fallback={<p class="pok" role="status">This project is yours.</p>}>
            <Show when={!t().claimed} fallback={<p class="note">This project already belongs to an account.</p>}>
              <p class="note">It was started without an account (with curl, wandb or <span class="mono">ssh … token</span>) and expires unless someone claims it. Claiming makes it a project of your account: it stops expiring and becomes private, so its board opens only for you and for its tokens (you can make it public again on your account page). Its tokens keep working until they expire; make lasting ones on your account page.</p>
              <Show when={accountId()} fallback={
                <div class="signin">
                  <p class="note">Sign in (or make an account) first; it is claimed when you are back.</p>
                  <Show when={externalMethod('hf')}>
                    <span onClick={() => setClaimIntent(t().project)}><ExternalButton id="hf" next={'board:' + t().project} primary /></span>
                  </Show>
                  <div class="prow">
                    <button type="button" class={externalMethod('hf') ? '' : 'pri'} title="sign in or make an account, and this project becomes yours" aria-label="sign in to claim this project" onClick={() => signInFirst(t().project)}>{externalMethod('hf') ? 'Sign in another way' : 'Sign in to claim it'}</button>
                  </div>
                </div>
              }>
                <div class="prow">
                  <button type="button" class="pri" disabled={a.busy()} title={'make ' + t().project + ' a project of this account'} aria-label="claim this project" onClick={() => claim(t().project)}>{a.busy() ? 'claiming…' : 'Claim this project'}</button>
                </div>
                <p class="note">Signed in as <span class="mono">{accountLabel()}</span>.</p>
                <Msg err={a.err()} />
              </Show>
            </Show>
          </Show>
        </div>
      )}</Show>
    </section>
  );
}
