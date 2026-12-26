// Clean History-API path router + full legacy #hash compatibility.
//
// Path routes (when served over HTTP/HTTPS without ?data= or dashboard.html):
//   /                             all runs (board)
//   /<tab>                        samples | evals | cross | arrays | chase | research | runs
//   /p/<project>[/<tab>]          one project's board (or tab)
//   /r/<run...>[/<tab>]           one run's board (1..3 segments, optional trailing tab)
//   /b/<board>[/<tab>]            a shared board file
//   /explore | /trials | /trials/<project>/<slug> | /u/<handle>
//   /login | /account | /claim
// Query params: ?panel=<id>&fixture=1 (preserving ?data= / ?reader= when present).
// Legacy #project=..., #run=..., #view=..., #panel-..., #explore continue to parse seamlessly.
import { createSignal } from 'solid-js';
import { DATA } from '@/lib/base';

export const BOARD_NAME = /^[A-Za-z0-9._~-]+$/;
const PANEL_ID = /^[A-Za-z0-9-]+$/;
const HANDLE = /^[a-z0-9-]{3,32}$/;
const RUN_ID = /^[A-Za-z0-9_.-]+(\/[A-Za-z0-9_.-]+){0,2}$/;
const PROJECT = /^[A-Za-z0-9_.-]+$/;
const VIEW_TABS = new Set(['samples', 'evals', 'cross', 'arrays', 'chase', 'research', 'runs']);
const PORTAL_PATHS = new Set(['login', 'account', 'claim', 'explore', 'trials']);

export interface HashState {
  run: string | null;
  project: string | null;
  isNew: boolean;
  board: string | null;
  view: string | null;
  panel: string | null;
  user: string | null;
  trial: string | null;
  fixture: boolean;
}

const okId = (s: string | null, re: RegExp): string | null =>
  s && s.length <= 256 && re.test(s) && !s.split('/').some((x) => x === '.' || x === '..') ? s : null;

export const usePathRouter = (): boolean =>
  location.protocol !== 'file:' && !DATA && !location.pathname.endsWith('dashboard.html');

function emptyState(): HashState {
  return { run: null, project: null, isNew: false, board: null, view: null, panel: null, user: null, trial: null, fixture: false };
}

function parseLegacyHash(rawIn: string): HashState | null {
  const raw = rawIn.replace(/^#/, '');
  if (!raw) return null;
  const legacy = raw.match(/^panel-([A-Za-z0-9-]+)$/);
  if (legacy) return { ...emptyState(), panel: legacy[1] };
  const p = new URLSearchParams(raw);
  const hasAny = p.has('run') || p.has('project') || p.has('new') || p.has('board') || p.has('view') || p.has('explore') || p.has('panel') || p.has('u') || p.has('t') || p.has('fixture');
  if (!hasAny) return null;
  const board = p.get('board'), panel = p.get('panel');
  const u = (p.get('u') || '').toLowerCase();
  const t = p.get('t');
  return {
    run: okId(p.get('run'), RUN_ID),
    project: okId(p.get('project'), PROJECT),
    isNew: p.has('new'),
    board: board && BOARD_NAME.test(board) ? board : null,
    view: p.get('view') ?? (p.has('explore') ? 'explore' : null),
    panel: panel && PANEL_ID.test(panel) ? panel : null,
    user: HANDLE.test(u) ? u : null,
    trial: t && /^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(t) && okId(t, RUN_ID) ? t : null,
    fixture: p.get('fixture') === '1',
  };
}

function parsePath(pathname: string, search: string): HashState {
  const st = emptyState();
  const q = new URLSearchParams(search);
  const panel = q.get('panel');
  if (panel && PANEL_ID.test(panel)) st.panel = panel;
  if (q.get('fixture') === '1') st.fixture = true;
  if (q.has('new')) st.isNew = true;

  const segs = pathname.replace(/^\/+|\/+$/g, '').split('/').filter(Boolean).map((s) => {
    try { return decodeURIComponent(s); } catch { return s; }
  });
  if (!segs.length || segs[0] === 'index.html' || segs[0] === 'dashboard.html') return st;

  const [head, ...rest] = segs;
  if (head === 'p' && rest.length >= 1) {
    st.project = okId(rest[0], PROJECT);
    if (rest.length >= 2 && VIEW_TABS.has(rest[1])) st.view = rest[1];
    return st;
  }
  if (head === 'r' && rest.length >= 1) {
    const parts = rest.slice();
    if (parts.length > 1 && VIEW_TABS.has(parts[parts.length - 1])) st.view = parts.pop()!;
    st.run = okId(parts.join('/'), RUN_ID);
    return st;
  }
  if (head === 'b' && rest.length >= 1) {
    if (BOARD_NAME.test(rest[0])) st.board = rest[0];
    if (rest.length >= 2 && VIEW_TABS.has(rest[1])) st.view = rest[1];
    return st;
  }
  if (head === 'u' && rest.length >= 1) {
    const u = rest[0].toLowerCase();
    if (HANDLE.test(u)) { st.view = 'profile'; st.user = u; }
    return st;
  }
  if (head === 'trials' && rest.length === 2) {
    const tid = rest.join('/');
    if (/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(tid) && okId(tid, RUN_ID)) {
      st.view = 'trial';
      st.trial = tid;
    }
    return st;
  }
  if (head === 'new') {
    st.isNew = true;
    return st;
  }
  if (PORTAL_PATHS.has(head) || VIEW_TABS.has(head)) {
    st.view = head;
  }
  return st;
}

export function parseHash(h?: string): HashState {
  if (typeof h === 'string') return parseLegacyHash(h) ?? emptyState();
  const legacy = parseLegacyHash(location.hash);
  if (legacy) return legacy;
  return parsePath(location.pathname, location.search);
}

function formatLegacyHash(s: HashState): string {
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

export function formatURL(s: HashState): string {
  if (!usePathRouter()) {
    return location.pathname + location.search + formatLegacyHash(s);
  }
  const encSeg = (v: string) => v.split('/').map(encodeURIComponent).join('/');
  const v = s.view && s.view !== 'board' ? s.view : null;
  let path = '/';
  if (s.isNew && !s.project && !s.run && !s.board && !v) {
    path = '/new';
  } else if (v === 'login' || v === 'account' || v === 'claim' || v === 'explore' || v === 'trials') {
    path = '/' + v;
  } else if (v === 'trial' && s.trial) {
    path = '/trials/' + encSeg(s.trial);
  } else if (v === 'profile' && s.user) {
    path = '/u/' + encodeURIComponent(s.user);
  } else if (s.run) {
    path = '/r/' + encSeg(s.run) + (v && VIEW_TABS.has(v) ? '/' + v : '');
  } else if (s.project) {
    path = '/p/' + encodeURIComponent(s.project) + (v && VIEW_TABS.has(v) ? '/' + v : '');
  } else if (s.board) {
    path = '/b/' + encodeURIComponent(s.board) + (v && VIEW_TABS.has(v) ? '/' + v : '');
  } else if (v && VIEW_TABS.has(v)) {
    path = '/' + v;
  }
  // Preserve non-routing query params (e.g. ?reader=server, ?research=...).
  const q = new URLSearchParams(location.search);
  q.delete('panel');
  q.delete('fixture');
  q.delete('new');
  if (s.panel) q.set('panel', s.panel);
  if (s.fixture) q.set('fixture', '1');
  const qs = q.toString();
  return path + (qs ? '?' + qs : '');
}

const [hash, setHashSig] = createSignal<HashState>(parseHash());
export { hash };

/** Build a shareable href for a patched route state (keeps <a href> clean and native). */
export function hrefFor(patch: Partial<HashState>): string {
  const next: HashState = { ...hash(), ...patch, isNew: patch.isNew ?? false };
  return formatURL(next);
}

/** the data target (what the page loads and subscribes to) as one comparable string */
export const targetKey = (s: HashState): string => JSON.stringify([s.run, s.project, s.board]);

/** Update route (clean History API path when served over HTTP; legacy hash fallback otherwise).
 *  `push` defaults to true so browser Back/Forward works naturally. */
export function setHash(patch: Partial<HashState>, push = true): void {
  const next: HashState = { ...hash(), ...patch, isNew: patch.isNew ?? false };
  const url = formatURL(next);
  if (push) history.pushState(null, '', url); else history.replaceState(null, '', url);
  setHashSig(next);
}

export function onHashChange(fn: (prev: HashState, next: HashState) => void): void {
  const handler = () => {
    const prev = hash(), next = parseHash();
    setHashSig(next);
    fn(prev, next);
  };
  window.addEventListener('hashchange', handler);
  window.addEventListener('popstate', handler);
}
