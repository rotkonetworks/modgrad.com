import { defineConfig, type Plugin } from 'vite';
import solid from 'vite-plugin-solid';
import unocss from 'unocss/vite';
import { fileURLToPath } from 'url';
import { copyFileSync, cpSync, createReadStream, existsSync, readdirSync, statSync } from 'fs';
import { join, normalize, resolve } from 'path';

// The dashboard's data lives next to the page: `index.json` plus per-run files under `runs/`
// (static mode), or the modgrad-server API under `api/` (server mode).
//   npm run dev                       proxies /api to OBS_SERVER (default http://127.0.0.1:8790)
//                                     and serves ../index.json and ../runs for static mode
//   npm run build                     -> dist/ (index.html, dashboard.html, assets incl. wasm + worker)
const OBS_DIR = fileURLToPath(new URL('..', import.meta.url));
const SERVER = process.env.OBS_SERVER || 'http://127.0.0.1:8790';

/** dev only: serve the static export (index.json, runs/, boards/) from the obs/ directory */
function staticData(): Plugin {
  return {
    name: 'obs-static-data',
    apply: 'serve',
    configureServer(server) {
      server.middlewares.use((req, res, next) => {
        const url = decodeURIComponent((req.url || '').split('?')[0]);
        if (url !== '/index.json' && !url.startsWith('/runs/') && !url.startsWith('/boards/')) return next();
        const full = normalize(join(OBS_DIR, url));
        if (!full.startsWith(resolve(OBS_DIR)) || !existsSync(full) || !statSync(full).isFile()) return next();
        res.setHeader('Content-Type', 'application/json');
        createReadStream(full).pipe(res);
      });
    },
  };
}

/** modgrad-server serves dashboard.html at `/`; ship the app under both names */
function dashboardAlias(): Plugin {
  let outDir = 'dist';
  return {
    name: 'obs-dashboard-alias',
    apply: 'build',
    configResolved(c) { outDir = c.build.outDir; },
    closeBundle() {
      const src = resolve(outDir, 'index.html');
      if (existsSync(src)) copyFileSync(src, resolve(outDir, 'dashboard.html'));
    },
  };
}

/** The multithreaded build of the run store (scripts/build_obs_wasm.sh: modgrad_obs_store_mt.js, its
 *  wasm and wasm-bindgen-rayon's helper worker under snippets/) is not bundled: runWorker.ts imports it
 *  by URL when the page is cross-origin isolated, and the helper worker imports it again by relative
 *  path. Ship the files as they are, next to assets/. Absent (no nightly build): the page runs the
 *  single-threaded module. */
function threadedPkg(): Plugin {
  let outDir = 'dist';
  const pkg = resolve(OBS_DIR, 'pkg');
  return {
    name: 'obs-threaded-pkg',
    apply: 'build',
    configResolved(c) { outDir = c.build.outDir; },
    closeBundle() {
      if (!existsSync(pkg)) return;
      const dest = resolve(outDir, 'pkg-mt');
      for (const f of readdirSync(pkg)) if (f.startsWith('modgrad_obs_store_mt') && !f.endsWith('.d.ts')) { cpSync(join(pkg, f), join(dest, f), { recursive: true }); }
      if (existsSync(join(pkg, 'snippets'))) cpSync(join(pkg, 'snippets'), join(dest, 'snippets'), { recursive: true });
    },
  };
}

/** what modgrad-server sends on the app's pages and files (crates/modgrad-obs-server/src/http.rs), so
 *  `vite` and `vite preview` are isolated too */
const ISOLATION = { 'Cross-Origin-Opener-Policy': 'same-origin', 'Cross-Origin-Embedder-Policy': 'require-corp', 'Cross-Origin-Resource-Policy': 'same-origin' };

export default defineConfig({
  base: './',
  resolve: {
    alias: {
      '@': fileURLToPath(new URL('./src', import.meta.url)),
      '@pkg': fileURLToPath(new URL('../pkg', import.meta.url)),
    },
  },
  plugins: [unocss(), solid(), staticData(), dashboardAlias(), threadedPkg()],
  worker: { format: 'es' },
  build: { outDir: 'dist', emptyOutDir: true, target: 'es2022', assetsInlineLimit: 0 },
  server: {
    port: 5178,
    headers: ISOLATION,
    fs: { allow: [OBS_DIR] },
    proxy: { '/api': { target: SERVER, changeOrigin: true } },
  },
  preview: { port: 5178, headers: ISOLATION },
});
