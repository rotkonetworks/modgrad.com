// Where data and the API live relative to the page. Default: root-absolute when served over HTTP
// (clean History-API SPA routes like /p/<project> and /r/<run> need `/api/...` instead of relative
// `api/...`). `?data=../../` (only ../ sequences are accepted) serves the app from a subfolder.
const q = new URLSearchParams(location.search).get('data');
export const DATA: string = q && /^(\.\.\/)+$/.test(q) ? q : '';
export const isPathRoot = (): boolean =>
  location.protocol !== 'file:' && !DATA && !location.pathname.endsWith('dashboard.html');
/** a data or API path -> fetchable URL (root-anchored under clean SPA routes) */
export const dataURL = (path: string): string =>
  isPathRoot() ? '/' + path.replace(/^\/+/, '') : DATA + path;
/** the server's base URL as users should type it (no trailing slash) */
export const serverURL = (): string =>
  isPathRoot() ? location.origin : new URL(DATA || './', location.href).href.replace(/\/$/, '');
