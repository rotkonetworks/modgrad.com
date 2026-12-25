// Account state for the header and the sign-in / account views. The portal lives in the same hash
// scheme as the rest of the app: #view=login, #view=account and #view=claim. The paths /login, /account
// and /claim (the sign-in mail link is <public>/login#email=<token>, `ssh … login` prints
// <public>/login#ssh=<token>, a claim link /api/v1/claim/<obsc_…> opened in a browser is sent to
// <public>/claim#<obsc_…>) are entry aliases only: on load they are rewritten to the parent path + #view=…, and a one-time
// token in the fragment is taken into memory and removed from the URL and history before anything
// else reads it.
import { createEffect, createSignal, on } from 'solid-js';
import { api, onReauth, onSignedOut, useLayers, useTabNonce, ApiError, CLAIM_TOKEN, type ExtPending, type Me, type Methods, type SignedIn } from '@/logic/account';
import { hash, parseHash, setHash } from '@/lib/hash';
import { serverURL } from '@/lib/base';
import { showToast } from '@/stores/ui';
import { ssGet, ssSet } from '@/lib/storage';
import { recallToken } from '@/stores/live';

export type PortalView = 'login' | 'account' | 'profile' | 'claim' | 'explore' | 'trials' | 'trial';
export const portalView = (): PortalView | null => { const v = hash().view; return v === 'login' || v === 'account' || v === 'claim' || v === 'explore' || v === 'trials' || ((v === 'profile') && hash().user) || (v === 'trial' && hash().trial) ? (v as PortalView) : null; };
export const goExplore = (): void => setHash({ view: 'explore', panel: null, project: null, run: null, board: null, user: null, trial: null }, true);
export const goTrials = (): void => setHash({ view: 'trials', panel: null, project: null, run: null, board: null, user: null, trial: null }, true);
export const goProfile = (handle: string): void => setHash({ view: 'profile', user: handle, panel: null, project: null, run: null, board: null, trial: null }, true);
export const goLogin = (): void => setHash({ view: 'login', panel: null, project: null, run: null, board: null, trial: null }, true);
export const goAccount = (): void => setHash({ view: 'account', panel: null, project: null, run: null, board: null, trial: null }, true);
export const goBoard = (project: string): void => setHash({ view: null, panel: null, run: null, board: null, user: null, trial: null, project }, true);

// ------------------------------------------------------------------ a claim link opened in this tab (/claim#obsc_…)
// The token is taken out of the URL and its history entry as the page loads, like a sign-in link's, and kept
// in this tab's sessionStorage (as the tab's anonymous project tokens are) so that it survives the round trip
// to a provider; it is dropped once the project is claimed or the server no longer knows it. Never in a URL
// the app requests: the page names the project with POST /api/v1/claim/peek.
const CLAIM_LINK = 'obs-claim-link', CLAIM_LINK_PROJECT = 'obs-claim-link-project';
/** the claim token this tab was opened with, if any */
export const claimLink = (): string | null => { const t = ssGet(CLAIM_LINK); return t && CLAIM_TOKEN.test(t) ? t : null; };
/** the project the claim link names, once the server said (set by the claim page) */
export const setClaimLinkProject = (project: string): void => ssSet(CLAIM_LINK_PROJECT, project);
/** the claim token this tab holds for `project` */
export const recallClaimToken = (project: string): string | null => (ssGet(CLAIM_LINK_PROJECT) === project ? claimLink() : null);
export const forgetClaimLink = (): void => { ssSet(CLAIM_LINK, ''); ssSet(CLAIM_LINK_PROJECT, ''); };
/** a token that claims `project` held by this tab: the one it made the project with, else its claim link */
export const claimTokenFor = (project: string): string | null => recallToken(project) || recallClaimToken(project);

// ------------------------------------------------------------------ entry: /login, /account, #email=, #ssh=
let pendingToken: { kind: 'email' | 'ssh'; token: string } | null = null;
/** run once, synchronously, before the app reads the URL */
export function takeEntry(): void {
  takeExt();
  extLoadedAt = place();
  const m = location.hash.match(/^#(email|ssh)=([A-Za-z0-9_-]{8,200})$/);
  if (m) pendingToken = { kind: m[1] as 'email' | 'ssh', token: m[2] };
  const p = location.pathname.match(/^(.*\/)(login|account|claim)\/?$/);
  if (!m && !p) return;
  if (p && p[2] === 'claim') {
    // whatever the fragment held, it leaves the URL; a claim token is kept for the claim page
    const c = location.hash.replace(/^#/, '');
    if (CLAIM_TOKEN.test(c) && c !== claimLink()) { ssSet(CLAIM_LINK, c); ssSet(CLAIM_LINK_PROJECT, ''); }
  }
  const view: PortalView = m ? 'login' : (p![2] as PortalView);
  const path = p ? p[1] : location.pathname;
  history.replaceState(null, '', path + location.search);
  setHash({ run: null, project: null, board: null, panel: null, user: null, trial: null, view }, false);
  extLoadedAt = place();
}

// ------------------------------------------------------------------ Hugging Face / GitHub (design obs-external-identity)
// The server's callback sends the browser back to #view=…&ext=pending&n=<ticket> (an identity no account has: choose)
// or #view=login&ext_error=<code> (a closed set of codes, mapped to words here), or to a project board with
// claim=1. These are read once and removed from the URL.
export const EXT_ERRORS: Record<string, string> = {
  ext_denied: 'You chose not to continue, so nothing was changed.',
  ext_failed: 'That sign-in did not work. Nothing was changed; try again, or use another way.',
  ext_expired: 'That sign-in took too long or was already used. Start it again.',
  ext_taken: 'That login already belongs to a different modgrad account. Sign out, then sign in with it there.',
  ext_reauth: 'Confirm it is you first: sign in again with a method this account already has, then add the login.',
  ext_limit: 'Too many new accounts from this network just now. Try again later.',
  ext_other_session: 'You signed in or out while that was going on. Start it again.',
  // a continuation that came back after the waiting login's few minutes were up (review r26)
  ext_stale: 'The login that was waiting to be added was used in this browser more than a few minutes ago, so it has ended and nothing was added. Start that sign-in again if you still want to add it.',
};
const [extError, setExtError] = createSignal('');
const [extPending, setExtPending] = createSignal<ExtPending | null>(null);
// "a login is waiting to be added" is asked only in the tab that came back from the provider: the server
// put a one-time claim ticket in that tab's fragment, which the page removes from the URL at once and trades
// (claimExt) for the tab's nonce. The nonce is kept in this page's memory only, never in a URL or in storage:
// a reload, a session restore after a browser restart, Ctrl+Shift+T, "Duplicate tab" or a window.open copy
// carries nothing (review r24, R24-01). A page brought back by Back from the back/forward cache keeps its
// memory, so it is treated as a reload on `pageshow` (review r25, R25-01). Leaving the sign-in or account page
// for another view of the app (same document) ends it too (review r26, R26-01). The server shows, adds or creates the login only with it. A link to
// #…&ext=pending, a URL from the browser's history (its ticket is spent) or another tab has no nonce: on a
// shared browser the waiting login may be someone else's (reviews r21 R21-02, r22 R22-01/02, r23 R23-01).
// A provider continuation comes back with a new ticket; a passkey or zafu one stays in the page. A provider
// sign-in from this tab is that continuation only if it starts with a one-use token the tab got for its
// nonce just before (extContinueTo; review r27, R27-01): another tab of the browser cannot get one.
// sessionStorage keeps only the fact that a login waited in this tab, and its provider's name once known
// (no secret), so that a reloaded or restored tab says the sign-in was interrupted instead of showing
// nothing, and a provider error during "sign in another way" says which login must be started again.
const EXT_TAB_KEY = 'obs-ext-pending';
const NONCE = /^[A-Za-z0-9_-]{43}$/;
let tabNonce = '';
const extNonce = (): string => tabNonce;
const extInThisTab = (): boolean => !!tabNonce;
const forgetExtTab = (): void => { tabNonce = ''; ssSet(EXT_TAB_KEY, ''); };
export const EXT_INTERRUPTED = 'This sign-in was interrupted (the page was reloaded, reopened or left), so nothing was changed. Start it again.';
const EXT_TITLES = ['GitHub', 'Hugging Face'];
/** a provider's error ended the login that waited in this tab (its continuation failed): name it (review r25, R25-04) */
const extEndedToo = (mark: string): string => {
  const what = EXT_TITLES.includes(mark) ? `the ${mark} sign-in` : 'the sign-in you were adding';
  return ` The login that was waiting to be added has ended too: start ${what} again if you still want to add it.`;
};
/** the tab lost its nonce (reloaded, reopened, restored from the back/forward cache, left for another view):
 *  say so, and end the waiting login server side (the DELETE needs only the pending cookie) */
async function interruptExt(): Promise<void> {
  const mark = ssGet(EXT_TAB_KEY) || '';
  forgetExtTab(); setExtPending(null);
  if (!extError()) setExtError(EXT_INTERRUPTED);
  else if (mark && extError() !== EXT_ERRORS.ext_stale) setExtError(extError() + extEndedToo(mark));
  try { await api.extCancel(); } catch { /* already gone */ }
}
// Back to a page kept in the back/forward cache: no new document, so no initAccount; its memory still holds
// the nonce. Behave as a reload. Not `pagehide`: "sign in another way" with a provider leaves the page that
// way, and ending the login there would end the login it continues (review r25, R25-01). Back onto an older
// create-or-link page after a provider continuation ends the newer one the same way (cookie-only DELETE).
window.addEventListener('pageshow', (e) => {
  if (e.persisted && tabNonce) void interruptExt();
});
// the views that show a waiting login: the create-or-link screen and the account page's "Add it"
const holdsExt = (v: PortalView | null | undefined): boolean => v === 'login' || v === 'account';
/** Leaving those views for any other view of this document (a header tab, a link, Back over a pushed
 *  hash) is leaving the sign-in: the page is still the same document, so no reload or `pageshow` path
 *  sees it, and the next person's "sign in" or Back would bring Create back (review r26, R26-01). It
 *  ends the login as a reload does. It fires on the transition only: a page that loads on another
 *  view with a nonce (a provider continuation that lands on the board it keeps, `#project=anon-…`)
 *  keeps it there. Called once from the app's root (a reactive owner). */
export function endExtOnLeavingPortal(): void {
  createEffect(on(portalView, (v, prev) => {
    if (holdsExt(prev) && !holdsExt(v) && tabNonce) void interruptExt();
  }));
}
/** past its few minutes (the server's act window, review r26) a waiting login ends; the server's
 *  message says to start again. True if `e` was that. */
function extStale(e: unknown): boolean {
  if (!(e instanceof ApiError && e.code === 'ext_stale')) return false;
  setExtPending(null); forgetExtTab();
  setExtError(e.message);
  return true;
}
// every API call from this tab carries the nonce: a passkey or zafu sign-in here continues the waiting
// login; a sign-in anywhere else in this browser ends it (review r23, R23-01)
useTabNonce(extNonce);
/** the ticket from this page load's fragment, in memory only until it is claimed */
let extTicket = '';
/** where this document loaded (view, project, board, profile), taken as it loads, before the claim */
let extLoadedAt = '';
const place = (): string => { const h = parseHash(); return [h.view ?? '', h.project ?? '', h.board ?? '', h.user ?? ''].join('|'); };
/** trade this load's ticket for the tab's nonce (once; a spent or expired ticket claims nothing). A tab
 *  where a login waited that comes back without a ticket (reloaded, restored) lost it: say so, and end it.
 *  If the person left for another view of the app while the claim was on its way, the leave rule
 *  (endExtOnLeavingPortal) found no nonce to end yet: a claim that lands on a view other than the sign-in,
 *  the account page or the place the page loaded on ends the login the same way (review r27) */
async function claimExt(): Promise<void> {
  const t = extTicket; extTicket = '';
  if (!t) {
    if (ssGet(EXT_TAB_KEY)) await interruptExt();
    return;
  }
  try {
    const n = (await api.extClaim(t)).nonce;
    if (NONCE.test(n)) { tabNonce = n; ssSet(EXT_TAB_KEY, '1'); }
  } catch { /* spent, expired or not ours: nothing waits for this tab */ }
  if (tabNonce && !holdsExt(portalView()) && place() !== extLoadedAt) await interruptExt();
}
const CLAIM_KEY = 'obs-claim-intent';
/** the anonymous project the person is signing in to keep (survives the round trip to the provider in this tab) */
export const claimIntent = (): string | null => ssGet(CLAIM_KEY);
export const setClaimIntent = (project: string): void => ssSet(CLAIM_KEY, project);
function takeExt(): void {
  const p = new URLSearchParams(location.hash.replace(/^#/, ''));
  const err = p.get('ext_error');
  const project = p.get('project');
  if (!err && p.get('ext') !== 'pending' && !(p.get('claim') === '1' && project)) return;
  if (err && /^ext_[a-z_]+$/.test(err)) setExtError(EXT_ERRORS[err] ?? EXT_ERRORS.ext_failed);
  const ticket = p.get('n') || '';
  if (p.get('ext') === 'pending' && NONCE.test(ticket)) extTicket = ticket;
  if (p.get('claim') === '1' && project && /^anon-[a-z0-9-]+$/.test(project)) setClaimIntent(project);
  p.delete('ext_error'); p.delete('ext'); p.delete('n'); p.delete('claim');
  const rest = p.toString();
  history.replaceState(null, '', location.pathname + location.search + (rest ? '#' + rest : ''));
}
export { extError, extPending };
export const dismissExtError = (): void => { setExtError(''); };
export async function refreshExtPending(): Promise<void> {
  if (!extInThisTab()) { setExtPending(null); return; }
  try {
    const p = await api.extPending(extNonce());
    setExtPending(p);
    if (EXT_TITLES.includes(p.title)) ssSet(EXT_TAB_KEY, p.title);
  } catch (e) { if (!extStale(e)) { setExtPending(null); forgetExtTab(); } }
}
/** the explicit choices of the create-or-link screen */
export async function extCreate(): Promise<void> {
  let r: SignedIn;
  try { r = await api.extCreate(extNonce()); } catch (e) { if (extStale(e)) return; throw e; }
  setExtPending(null); forgetExtTab();
  await signedIn(r, 'login');
}
export async function extLink(what: string): Promise<void> {
  let r: SignedIn;
  try { r = await api.extLink(extNonce()); } catch (e) { if (extStale(e)) return; throw e; }
  setExtPending(null); forgetExtTab();
  await signedIn(r, what);
}
export async function extCancel(): Promise<void> {
  try { await api.extCancel(); } catch { /* already gone */ }
  setExtPending(null); forgetExtTab();
}
/** "3 minutes ago" for the prompt, from the server's age in seconds */
export const extAge = (p: ExtPending): string => {
  const m = Math.floor((p.age ?? 0) / 60);
  return m < 1 ? 'just now' : m === 1 ? '1 minute ago' : `${m} minutes ago`;
};
/** the start link for a provider; `next` is one of the server's fixed names (account, login, board:<anon project>).
 *  A plain sign-in: opened anywhere but through `extContinueTo`, it ends a login waiting in this browser. */
export const extStartURL = (provider: string, next: string): string =>
  serverURL() + '/auth/ext/' + provider + '/start?next=' + encodeURIComponent(next);
/** does a provider sign-in from this tab continue the login waiting here (its create-or-link screen, the
 *  account page's "Confirm")? Then the button goes through `extContinueTo`. */
export const extContinues = (): boolean => extInThisTab() && !!extPending();
/** go to the provider as the waiting login's continuation: trade this tab's nonce for a one-use token
 *  (it lives a minute) and start with `pending=<token>`; coming back, this tab is told the login still
 *  waits, with a new ticket (reviews r22 R22-01, r27 R27-01). Past its few minutes the server's message
 *  is shown and nothing is started; if the nonce no longer finds it, a plain sign-in. */
export async function extContinueTo(provider: string, next: string): Promise<void> {
  let url = extStartURL(provider, next);
  try {
    const { token } = await api.extContinue(extNonce());
    if (NONCE.test(token)) url += '&pending=' + token;
  } catch (e) {
    if (extStale(e)) return;
    setExtPending(null); forgetExtTab();
  }
  location.assign(url);
}
/** claim the anonymous project the person signed in to keep, if this tab holds its token */
export async function runClaimIntent(): Promise<void> {
  const project = claimIntent();
  if (!project || !accountId()) return;
  const token = claimTokenFor(project);
  ssSet(CLAIM_KEY, '');
  if (!token) return;
  try { await claimProject(project, token); showToast(`${project} is now yours and no longer expires`); }
  catch (e) { showToast('could not keep ' + project + ': ' + ((e as Error).message || e)); }
}
/** claim `project` with `token` for the signed-in account; a claim link held for it is spent */
export async function claimProject(project: string, token: string): Promise<void> {
  await api.claim(project, token);
  if (recallClaimToken(project)) forgetClaimLink();
  await refreshMe();
}
/** signed in since (in another tab, by an email link): look again */
export async function recheckSignIn(): Promise<void> {
  await refreshMethods();
  if (methods()?.account) await refreshMe();
}

// ------------------------------------------------------------------ state
const [methods, setMethods] = createSignal<Methods | null>(null);
/** null while unknown; false = no portal on this server (static mode, old server) */
const [available, setAvailable] = createSignal<boolean | null>(null);
const [me, setMe] = createSignal<Me | null>(null);
const [meError, setMeError] = createSignal('');
const [consuming, setConsuming] = createSignal<'email' | 'ssh' | null>(null);
const [consumeError, setConsumeError] = createSignal('');
export { methods, available, me, meError, consuming, consumeError };
/** the signed-in account id (from /me, or from /auth/methods before /me has loaded) */
export const accountId = (): string | null => me()?.account.id ?? methods()?.account?.id ?? null;
/** what the header shows: the account's email (or first credential), else its id */
export const accountLabel = (): string | null => methods()?.account?.label || me()?.creds.find((c) => c.kind === 'email')?.label || accountId();

// a 401 can be a request that left with the cookie another tab just rotated (a sign-in again there):
// the browser already holds the new cookie, so ask once more before saying the session ended (review
// r22, R22-06). /auth/methods answers 200 signed in or out, so this cannot loop.
let recheck: Promise<void> | null = null;
onSignedOut(() => {
  recheck ??= (async () => {
    try {
      const m = await api.methods();
      if (m?.account) { setMethods(m); await refreshMe(); return; }
    } catch { /* fall through: signed out */ }
    setMe(null); setMethods((m) => (m ? { ...m, account: null } : m));
    if (portalView() === 'account') { showToast('your session ended; sign in again'); goLogin(); }
  })().finally(() => { recheck = null; });
});

export async function refreshMe(): Promise<void> {
  try { const m = await api.me(); setMe(m); setMeError(''); setFresh(m.fresh_for); }
  catch (e) { setMe(null); if (!(e instanceof ApiError && e.status === 401)) setMeError((e as Error).message); }
}

// "Confirm it's you" is shown only when it is needed: the session proved no credential in the last 10 minutes
// (the server's fresh_for runs out), or an action was refused with `reauth`
const [stale, setStale] = createSignal(true);
const [reauthAsked, setReauthAsked] = createSignal(false);
let staleTimer: ReturnType<typeof setTimeout> | undefined;
function setFresh(secs: number | undefined): void {
  clearTimeout(staleTimer);
  // an older server does not say: always offer it
  if (secs === undefined) { setStale(true); return; }
  setStale(secs <= 0);
  if (secs > 0) { setReauthAsked(false); staleTimer = setTimeout(() => setStale(true), secs * 1000); }
}
onReauth(() => setReauthAsked(true));
export const confirmNeeded = (): boolean => stale() || reauthAsked();
async function refreshMethods(): Promise<void> {
  try {
    const m = await api.methods();
    if (!m || typeof m !== 'object' || !('passkey' in m)) throw new Error('no portal');
    setMethods(m); setAvailable(true);
  } catch { setMethods(null); setAvailable(false); }
}

/** a sign-in (or link) succeeded: say what happened, reload the account, show it */
export async function signedIn(r: SignedIn, what: string): Promise<void> {
  showToast(r.linked ? `${what} added to this account` : r.created ? 'new account created' : 'signed in');
  await refreshMethods();
  await refreshMe();
  // only in the tab that came back from the provider (refreshExtPending checks)
  await refreshExtPending();
  await runClaimIntent();
  goAccount();
}

export async function signOut(): Promise<void> {
  try { await api.logout(); } catch { /* the cookie may already be gone */ }
  // the server ends a waiting login with the session (review r21, R21-02)
  setMe(null); setMethods((m) => (m ? { ...m, account: null } : m)); setExtPending(null); forgetExtTab();
  showToast('signed out');
  goLogin();
}

/** a sign-in link waiting for "sign in as …?" (login CSRF: a link someone else sent) */
const [linkAsk, setLinkAsk] = createSignal<{ kind: 'email' | 'ssh'; token: string; who: string } | null>(null);
export { linkAsk };
/** the answer to "sign in as …?": go on with the link, or drop it */
export async function answerLink(yes: boolean): Promise<void> {
  const t = linkAsk(); setLinkAsk(null);
  if (!t) return;
  if (!yes) { setConsumeError('Sign-in link dismissed.'); return; }
  pendingToken = { kind: t.kind, token: t.token };
  await consumePending(true);
}

async function consumePending(asked = false): Promise<void> {
  const t = pendingToken; pendingToken = null;
  if (!t) return;
  setConsuming(t.kind); setConsumeError('');
  if (!asked) {
    // say who the link signs in as before using it
    try {
      const p = await api.linkPeek(t.kind, t.token);
      setConsuming(null);
      setLinkAsk({ kind: t.kind, token: t.token, who: t.kind === 'email' ? String(p.address || '') : String(p.fingerprint || '') });
      return;
    } catch (e) {
      // never fall through to using the link unasked (review r4a): an expired or used link says
      // so; anything else (a rate limit, a network error) asks to try again
      setConsuming(null);
      const err = e as ApiError;
      if (err instanceof ApiError && err.status === 410) setConsumeError('This sign-in link has expired or was already used. Request a new one below.');
      else { pendingToken = t; setConsumeError('Could not check this sign-in link (' + ((e as Error).message || e) + '). Reload the page to try again.'); }
      return;
    }
  }
  try {
    const r = t.kind === 'email' ? await api.emailConsume(t.token) : await api.sshConsume(t.token);
    setConsuming(null);
    await signedIn(r, t.kind === 'email' ? 'email address' : 'SSH key');
  } catch (e) {
    setConsuming(null);
    const err = e as ApiError;
    if (err instanceof ApiError && err.code === 'paste_key_first') {
      setConsumeError('This SSH key is not on your account. To add it, paste its public key on the account page first, then run ssh … login from it again. To sign in to that key\'s own account instead, sign out first.');
      return;
    }
    if (err instanceof ApiError && err.code === 'link_other_session') {
      setConsumeError('This sign-in link was requested from another browser or session, so it cannot be added to the account you are signed in to. Sign out first to use it to sign in.');
      return;
    }
    // the contract names no code for an expired or used token: any 4xx other than these is that
    const generic = t.kind === 'email'
      ? 'This sign-in link has expired or was already used. Links work once, for 15 minutes. Request a new one below.'
      : 'This SSH sign-in link has expired or was already used. Links work once, for 10 minutes. Run the ssh command again.';
    setConsumeError(err instanceof ApiError && err.status >= 400 && err.status < 500 && !['cred_taken', 'rate_limited'].includes(err.code) ? generic : err.message);
  }
}

/** the dev-only mock (?mock in the dev server) swaps the API layers before the first call */
async function maybeMock(): Promise<void> {
  if (!import.meta.env.DEV) return;
  const q = new URLSearchParams(location.search);
  if (!q.has('mock')) return;
  const m = await import('@/logic/accountMock');
  useLayers(m.mockLayers(q.get('mock') || ''));
}

export async function initAccount(): Promise<void> {
  await maybeMock();
  // the ticket is claimed first, whatever /auth/methods answers: it is out of the URL already, and an
  // unclaimed one would stay usable in the history row for its 2 minutes (review r24, R24-05)
  await claimExt();
  await refreshMethods();
  if (!available()) return;
  if (pendingToken) await consumePending();
  else if (methods()?.account) await refreshMe();
  await refreshExtPending();
  await runClaimIntent();
  if (!me() && portalView() === 'account' && !consuming()) goLogin();
}

// ------------------------------------------------------------------ anonymous project tokens held by this browser
const ANON_PREFIX = 'obs-anon-token:';
export function heldAnonTokens(): { project: string; token: string }[] {
  const out: { project: string; token: string }[] = [];
  try {
    for (let i = 0; i < sessionStorage.length; i++) {
      const k = sessionStorage.key(i);
      if (!k || !k.startsWith(ANON_PREFIX)) continue;
      const v = sessionStorage.getItem(k);
      if (v) out.push({ project: k.slice(ANON_PREFIX.length), token: v });
    }
  } catch { /* storage blocked */ }
  return out.sort((a, b) => a.project.localeCompare(b.project));
}
