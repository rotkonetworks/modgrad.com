import { createSignal } from 'solid-js';
import { hrefFor, setHash } from '@/lib/hash';

type SnippetTab = 'wandb' | 'ssh' | 'http';

const SNIPPETS: Record<SnippetTab, { label: string; hint: string; code: string }> = {
  wandb: {
    label: 'wandb (1-line)',
    hint: 'Drop-in replacement for the unmodified Python wandb package — press Start tracking to mint a token.',
    code: `export WANDB_BASE_URL=https://app.modgrad.com
export WANDB_API_KEY=<token>
export WANDB_PROJECT=<project>
python train.py`,
  },
  ssh: {
    label: 'SSH pipe',
    hint: 'Zero SDK or token needed — your SSH key is your identity. Pipes stdout directly into a live board.',
    code: `python train.py 2>&1 | ssh ssh.modgrad.com`,
  },
  http: {
    label: 'Rust / HTTP',
    hint: 'Post JSON metric rows from Rust, Go, C++, or curl directly into any project/run.',
    code: `curl -X POST https://app.modgrad.com/api/v1/runs/<project>/<run>/rows \\
  -H "Authorization: Bearer <token>" \\
  -H "Content-Type: application/json" \\
  -d '{"step": 1, "metrics": {"loss": 0.42}}'`,
  },
};

const newPatch = { isNew: true, project: null, run: null, board: null, view: null, panel: null, user: null, trial: null };
const explorePatch = { view: 'explore' as const, project: null, run: null, board: null, panel: null, user: null, trial: null };
const loginPatch = { view: 'login' as const, project: null, run: null, board: null, panel: null, user: null, trial: null };

/** Front page when there is nothing to show yet (no board in the URL and no public runs). */
export default function Welcome() {
  const [tab, setTab] = createSignal<SnippetTab>('wandb');
  const [copied, setCopied] = createSignal(false);
  const copy = () => {
    void navigator.clipboard?.writeText(SNIPPETS[tab()].code).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1600);
    });
  };
  return (
    <div class="live-wait welcome welcome-rich" role="region" aria-label="welcome">
      <h2 class="wsub">Track ML, RL &amp; robotics runs live. No signup to start.</h2>
      <p class="welcome-lead">
        Drop-in <code>wandb</code> compatibility, zero-dependency SSH piping, browser-WASM charts,
        360° 3D loss &amp; histogram ridges, and MCP agent analysis.
      </p>
      <div class="welcome-actions">
        <a class="btn btn-primary" href={hrefFor(newPatch)}
          onClick={(e) => { e.preventDefault(); setHash(newPatch, true); }}>+ Start tracking (no signup)</a>
        <a class="btn" href={hrefFor(explorePatch)}
          onClick={(e) => { e.preventDefault(); setHash(explorePatch, true); }}>Browse public boards</a>
        <a class="btn" href={hrefFor(loginPatch)}
          onClick={(e) => { e.preventDefault(); setHash(loginPatch, true); }}>Sign in</a>
      </div>
      <div class="welcome-qs">
        <div class="welcome-tabs" role="tablist" aria-label="quickstart">
          {(['wandb', 'ssh', 'http'] as SnippetTab[]).map((k) => (
            <button type="button" role="tab" aria-selected={tab() === k}
              classList={{ on: tab() === k }} onClick={() => { setTab(k); setCopied(false); }}>
              {SNIPPETS[k].label}
            </button>
          ))}
          <span class="sp" />
          <button type="button" class="copybtn" onClick={copy}>{copied() ? 'Copied' : 'Copy'}</button>
        </div>
        <pre class="welcome-code"><code>{SNIPPETS[tab()].code}</code></pre>
        <div class="dim welcome-hint">{SNIPPETS[tab()].hint}</div>
      </div>
      <div class="dim">
        Or drop local CSV/JSONL/TensorBoard/<code>.wandb</code> files anywhere on this page (parsed in browser, never uploaded).
        {' '}<a href="https://modgrad.com/docs">Read the docs</a>.
      </div>
    </div>
  );
}
