import { createMemo, createSignal, Show } from 'solid-js';
import { hash } from '@/lib/hash';
import { available, claimTokenFor, goLogin, me, setClaimIntent } from '@/stores/account';
import { recallExpiry, recallToken } from '@/stores/live';
import { ExternalButton } from '@/components/SignInMethods';

/** the anonymous project open on this page, when this tab holds a token that claims it (it made the
 *  project, or was opened with its claim link), the server has accounts and the account does not own it
 *  yet: it can be claimed (signed in, at once; else by signing in) */
export const claimable = (): string | null => {
  const p = hash().project;
  return p && p.startsWith('anon-') && available() && claimTokenFor(p) && !me()?.projects.some((x) => x.name === p) ? p : null;
};
/** "expires in N days" (or soon/today) for a project this tab made */
export function expiresText(project: string): string {
  const e = recallExpiry(project);
  const d = e ? Math.max(0, Math.ceil((e - Date.now() / 1000) / 86400)) : null;
  return d === null ? 'expires soon' : d === 0 ? 'expires today' : d === 1 ? 'expires in 1 day' : `expires in ${d} days`;
}
/** sign in, and the project is claimed when the sign-in lands */
export const claimAndSignIn = (project: string): void => { setClaimIntent(project); goLogin(); };

/** On an anonymous project's board in the browser that made it: "Keep this project, it expires in N days" -> sign in -> claim
 *  (docs/design/obs-external-identity.md section 1.2). Hidden once the account owns it, or when dismissed for this tab. */
export default function KeepBanner() {
  const project = () => { const p = hash().project; return p && p.startsWith('anon-') ? p : null; };
  const [dismissed, setDismissed] = createSignal(false);
  const held = createMemo(() => { const p = project(); return !!p && !!recallToken(p); });
  const owned = () => !!me()?.projects.some((x) => x.name === project());
  return (
    <Show when={available() && held() && !owned() && !dismissed()}>
      <div class="keepbanner" role="note">
        <span><b>Keep this project</b>, it {expiresText(project()!)}.</span>
        <ExternalButton id="hf" next={'board:' + project()} primary />
        <button type="button" title="sign in or make an account, and this project becomes yours" aria-label="sign in to keep this project" onClick={() => claimAndSignIn(project()!)}>Sign in to keep it</button>
        <button type="button" class="x" title="hide this for now" aria-label="dismiss" onClick={() => setDismissed(true)}>×</button>
      </div>
    </Show>
  );
}
