// URL hash = the app's address. Parameters (URLSearchParams syntax after '#'):
//   run=<id>        only that run is selected; waits for it if it does not exist yet (server mode)
//   project=<p>     a project board: only that project's runs, new ones appear live
//   new             issue an anonymous project, then become project=<p>
//   board=<name>    a shared board file (boards/<name>.json, written by the MCP make_board tool)
//   view=<tab>      samples | evals | cross | arrays | chase | research | runs (board is the default)
//   panel=<id>      focus view of one panel (the legacy form #panel-<id> is accepted too)
//   view=profile&u=<handle>  an account's public profile (its public projects)
//   view=trials     public trials: tasks anyone can try to improve (GET /api/v1/trials)
//   view=trial&t=<project>/<slug>  one task: frontier, attempts, checks
//   fixture=1       (trials views only) show the built-in sample data instead of calling the server
//   view=explore    public boards (GET /api/v1/explore), newest first; `#explore` alone is the same
import { createSignal } from 'solid-js';

export const BOARD_NAME = /^[A-Za-z0-9._~-]+$/;
const PANEL_ID = /^[A-Za-z0-9-]+$/;

export interface HashState { run: string | null; project: string | null; isNew: boolean; board: string | null; view: string | null; panel: string | null; user: string | null; trial: string | null; fixture: boolean }
const HANDLE = /^[a-z0-9-]{3,32}$/;
/** a run id as the server accepts it: 1 to 3 "/"-separated segments of [A-Za-z0-9_.-], none
 *  "." or "..". Anything else is dropped: the value is shown in copy-paste shell commands
 *  (components/Waiting), so it must never carry shell syntax (review r4a). */
const RUN_ID = /^[A-Za-z0-9_.-]+(\/[A-Za-z0-9_.-]+){0,2}$/;
const PROJECT = /^[A-Za-z0-9_.-]+$/;
const okId = (s: string | null, re: RegExp): string | null => (s && s.length <= 256 && re.test(s) && !s.split('/').some((x) => x === '.' || x === '..') ? s : null);
export function parseHash(h = location.hash): HashState {
  const raw = h.replace(/^#/, '');
  const legacy = raw.match(/^panel-([A-Za-z0-9-]+)$/);
  if (legacy) return { run: null, project: null, isNew: false, board: null, view: null, panel: legacy[1], user: null, trial: null, fixture: false };
  const p = new URLSearchParams(raw);
  const board = p.get('board'), panel = p.get('panel');
  return {
    run: okId(p.get('run'), RUN_ID), project: okId(p.get('project'), PROJECT), isNew: p.has('new'),
    board: board && BOARD_NAME.test(board) ? board : null,
    // `#explore` (the landing page's link) is `#view=explore`
    view: p.get('view') ?? (p.has('explore') ? 'explore' : null), panel: panel && PANEL_ID.test(panel) ? panel : null,
    user: (() => { const u = (p.get('u') || '').toLowerCase(); return HANDLE.test(u) ? u : null; })(),
    // a task id is <project>/<slug>: exactly two segments (the SDK's slug rule is [a-z0-9-]{1,40})
    trial: (() => { const t = p.get('t'); return t && /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(t) && okId(t, RUN_ID) ? t : null; })(),
    fixture: p.get('fixture') === '1',
  };
}
function format(s: HashState): string {
  const parts: string[] = [];
  const enc = (v: string) => encodeURIComponent(v).replace(/%2F/g, '/');
  if (s.run) parts.push('run=' + enc(s.run));
  if (s.project) parts.push('project=' + enc(s.project));
  if (s.board) parts.push('board=' + s.board);
  if (s.view && s.view !== 'board') parts.push('view=' + s.view);
  if (s.panel) parts.push('panel=' + s.panel);
  if (s.user) parts.push('u=' + s.user);
  if (s.trial && s.view === 'trial') parts.push('t=' + enc(s.trial));
  if (s.fixture) parts.push('fixture=1');
  return parts.length ? '#' + parts.join('&') : '';
}
const [hash, setHashSig] = createSignal<HashState>(parseHash());
export { hash };
/** the data target (what the page loads and subscribes to) as one comparable string */
export const targetKey = (s: HashState): string => JSON.stringify([s.run, s.project, s.board]);

/** update hash params; push = new history entry (focus view: browser Back closes it) */
export function setHash(patch: Partial<HashState>, push = false): void {
  const next = { ...hash(), ...patch, isNew: false };
  const url = location.pathname + location.search + format(next);
  if (push) history.pushState(null, '', url); else history.replaceState(null, '', url);
  setHashSig(next);
}
export function onHashChange(fn: (prev: HashState, next: HashState) => void): void {
  const handler = () => { const prev = hash(), next = parseHash(); setHashSig(next); fn(prev, next); };
  window.addEventListener('hashchange', handler);
  window.addEventListener('popstate', handler);
}
