import { createSignal, For, Show } from 'solid-js';
import { webauthn } from '@/logic/account';
import { accountId, available, consumeError, consuming, goAccount, linkAsk, answerLink, extError, dismissExtError, extPending, extCreate, extCancel, claimIntent } from '@/stores/account';
import { EmailMethod, ExternalButton, externalMethods, PasskeyButton, PasskeyMethod, SshMethod, ZafuMethod } from '@/components/SignInMethods';
import { ExtUsed, Msg, useAction } from '@/components/PortalBits';
import type { ExtPending } from '@/logic/account';

/** #view=login: one obvious button, a passkey, and everything else under "Other ways"; also the landing for #email= / #ssh= links
 *  and for a Hugging Face / GitHub login no account has yet (docs/design/obs-external-identity.md section 1). */
export default function LoginView() {
  const keep = () => claimIntent() || '';
  // where a provider sends the person afterwards: the board they are keeping, else the account page
  const next = () => (keep().startsWith('anon-') ? 'board:' + keep() : 'account');
  const hasPrimary = () => !!externalMethods().find((m) => m.id === 'hf');
  return (
    <section class="portal">
      <h2>Sign in</h2>
      <Show when={consuming()}>{(k) => <div class="pok" role="status">Signing in with the {k() === 'email' ? 'email' : 'SSH'} link…</div>}</Show>
      <Show when={consumeError()}><div class="err" role="alert">{consumeError()}</div></Show>
      <Show when={extError()}><div class="err" role="alert">{extError()} <button type="button" title="hide this message" aria-label="dismiss" onClick={dismissExtError}>ok</button></div></Show>
      <Show when={linkAsk()}>{(l) => (
        <div class="pbox" role="alertdialog" aria-label="confirm the sign-in link">
          <p>This link signs in {l().kind === 'email' ? 'as' : 'with the SSH key'} <b class="mono">{l().who}</b>.</p>
          <p class="note">Continue only if you asked for it. A link someone else sent you would sign this browser in to their account.</p>
          <div class="prow">
            <button type="button" title="use this sign-in link" aria-label="continue signing in" onClick={() => void answerLink(true)}>continue</button>
            <button type="button" title="do not use this link" aria-label="cancel" onClick={() => void answerLink(false)}>cancel</button>
          </div>
        </div>
      )}</Show>
      <Show when={available() === false}>
        <p class="note">This server does not run accounts (static mode, or a modgrad-server without the portal). Boards here are read from files and need no sign-in.</p>
      </Show>
      <Show when={available() === null}><p class="note">loading…</p></Show>
      <Show when={available()}>
        <Show when={keep().startsWith('anon-')}><p class="note">Sign in to keep <span class="mono">{keep()}</span>. It becomes yours and stops expiring.</p></Show>
        <Show when={extPending()}>{(p) => <CreateOrLink p={p()} title={p().title} display={p().display} next={next()} />}</Show>
        <Show when={accountId()}>
          <p class="note">
            Signed in as <span class="mono">{accountId()}</span>. A method used here is added to this account.{' '}
            <a href="#view=account" onClick={(e) => { e.preventDefault(); goAccount(); }}>Account page</a>
          </p>
        </Show>
        <Show when={!extPending()}>
          <div class="signin">
            <Show when={hasPrimary()} fallback={<PasskeyButton primary />}>
              <ExternalButton id="hf" next={next()} primary />
              <PasskeyButton />
            </Show>
            <details class="other" open={!hasPrimary() && !webauthn().available() ? true : undefined}>
              <summary>Other ways</summary>
              <div class="pgrid">
                <Show when={externalMethods().find((m) => m.id === 'github')}><div class="pbox"><h3>GitHub</h3><ExternalButton id="github" next={next()} /></div></Show>
                <div class="pbox"><h3>Email</h3><EmailMethod /></div>
                <Show when={webauthn().available()}><div class="pbox"><h3>New passkey</h3><PasskeyMethod mode="login" /></div></Show>
                <div class="pbox"><h3>zafu wallet</h3><ZafuMethod mode="login" /></div>
                <div class="pbox"><h3>SSH key</h3><SshMethod /></div>
              </div>
            </details>
            <Show when={!accountId()}><p class="note">New here? Signing in with any of these makes your account the first time you choose to. You can add the others later as recovery.</p></Show>
          </div>
        </Show>
      </Show>
    </section>
  );
}

/** a login the provider vouched for that no account has: never silent, always a choice (design section 1.4) */
function CreateOrLink(props: { p: ExtPending; title: string; display: string; next: string }) {
  const a = useAction();
  const [other, setOther] = createSignal(false);
  return (
    <div class="pbox createlink" role="group" aria-label={`No modgrad account uses this ${props.title} login`}>
      {/* the provider's name in its own bidi run, wrapped anywhere: it cannot reorder or overflow the sentence (review r23, R23-04) */}
      <p><b>No modgrad account uses this {props.title} login:</b> <bdi class="extname">{props.display}</bdi>.</p>
      <ExtUsed p={props.p} />
      <Show when={!other()} fallback={<p class="note">Sign in below with a way this account already has. You will then be asked to add the {props.title} login to it.</p>}>
        <p class="note">Create an account for it, or sign in another way to add it to the account you already have.</p>
      </Show>
      <div class="prow">
        <button type="button" class="pri" disabled={a.busy()} title={`make a new modgrad account that signs in with ${props.title}`} aria-label="create an account" onClick={() => a.run(extCreate)}>{a.busy() ? 'creating…' : 'Create an account'}</button>
        <button type="button" disabled={a.busy()} title="sign in to an account you have, then add this login to it" aria-label="sign in another way" onClick={() => setOther(true)}>Sign in another way</button>
        <button type="button" disabled={a.busy()} title="forget this login and start over" aria-label="cancel" onClick={() => void extCancel()}>Cancel</button>
      </div>
      <Msg err={a.err()} />
      <Show when={other()}>
        <div class="signin">
          <PasskeyButton />
          {/* a provider started from here continues this login: it comes back to this tab and asks to add it (review r22) */}
          <For each={externalMethods().filter((m) => m.title !== props.title)}>{(m) => <ExternalButton id={m.id} next={props.next} />}</For>
          <div class="pgrid">
            <div class="pbox"><h3>zafu wallet</h3><ZafuMethod mode="login" /></div>
          </div>
          {/* an email link opens in another tab, and a sign-in outside this tab ends the waiting login (review r23, R23-01) */}
          <p class="note">With an email link: sign in with it, then add the {props.title} login from your account page.</p>
        </div>
      </Show>
    </div>
  );
}
