import { createMemo, createSignal, Show } from 'solid-js';
import { hash } from '@/lib/hash';
import { available, goLogin, me, setClaimIntent } from '@/stores/account';
import { recallExpiry, recallToken } from '@/stores/live';
import { ExternalButton } from '@/components/SignInMethods';

/** On an anonymous project's board in the browser that made it: "Keep this project, it expires in N days" -> sign in -> claim
 *  (docs/design/obs-external-identity.md section 1.2). Hidden once the account owns it, or when dismissed for this tab. */
export default function KeepBanner() {
  const project = () => { const p = hash().project; return p && p.startsWith('anon-') ? p : null; };
  const [dismissed, setDismissed] = createSignal(false);
  const held = createMemo(() => { const p = project(); return !!p && !!recallToken(p); });
  const owned = () => !!me()?.projects.some((x) => x.name === project());
  const days = () => { const e = project() ? recallExpiry(project()!) : null; return e ? Math.max(0, Math.ceil((e - Date.now() / 1000) / 86400)) : null; };
  const when = () => { const d = days(); return d === null ? 'expires soon' : d === 0 ? 'expires today' : d === 1 ? 'expires in 1 day' : `expires in ${d} days`; };
  const go = () => { setClaimIntent(project()!); goLogin(); };
  return (
    <Show when={available() && held() && !owned() && !dismissed()}>
      <div class="keepbanner" role="note">
        <span><b>Keep this project</b>, it {when()}.</span>
        <ExternalButton id="hf" next={'board:' + project()} primary />
        <button type="button" title="sign in or make an account, and this project becomes yours" aria-label="sign in to keep this project" onClick={go}>Sign in to keep it</button>
        <button type="button" class="x" title="hide this for now" aria-label="dismiss" onClick={() => setDismissed(true)}>×</button>
      </div>
    </Show>
  );
}
