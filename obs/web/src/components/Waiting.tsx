import { For, Show } from 'solid-js';
import { S } from '@/stores/runs';
import { waitingFor, recallToken } from '@/stores/live';
import { hash } from '@/lib/hash';
import { serverURL } from '@/lib/base';

/** a run/project board with no data yet: how to send some (server mode) */
export default function Waiting() {
  return (
    <Show when={waitingFor()}>{(what) => {
      const t = hash();
      const origin = serverURL();
      const token = t.project ? recallToken(t.project) : null;
      const dev = !!S.index?.dev && !token; // a dev server takes tokenless writes
      const tok = token || '<token>';
      const run = t.run || 'my-run';
      const env = dev ? '' : `MODGRAD_TOKEN=${tok} `;
      // same three ways, same order and wording as the quickstart (GET /llms.txt)
      const blocks: [string, string][] = [
        ['Ask your coding agent', `Add modgrad logging to this repo. Read ${origin}/llms.txt first (or install the skill: ${origin}/skill.md). Server: ${origin}${dev ? '' : '  Token: ' + tok}  Run: ${run}`],
        ['Or wrap your training command (modgrad CLI)', `modgrad run --server ${origin}${dev ? '' : ' --token ' + tok} --name ${run} -- python train.py`],
        ['Or pipe its output (curl + python3, nothing to install)', `curl -fsSo modgrad_pipe.py ${origin}/pipe.py\npython -u train.py 2>&1 | ${env}python3 modgrad_pipe.py ${run}`],
        ['Or send rows from code, then finish the run', `curl -X POST ${origin}/api/v1/runs/${run}/log${dev ? '' : ` -H "Authorization: Bearer ${tok}"`} -d '{"step": 1, "loss": 0.5}'\ncurl -X POST ${origin}/api/v1/runs/${run}/finish${dev ? '' : ` -H "Authorization: Bearer ${tok}"`}`],
      ];
      return (
        <div class="live-wait" role="status">
          <div><b>Listening</b> for {what()}. Graphs appear here when the first row arrives.</div>
          <For each={blocks}>{([label, text]) => (<><div><b>{label}</b></div><pre>{text}</pre></>)}</For>
          <div class="dim">{token ? 'This token writes to this board; keep it to yourself. Anyone with this page URL can read the board.' : dev ? 'Dev server: writes need no token.' : 'Use the token that came with this board (POST /api/v1/projects issues one).'} The CLI: cargo install --locked --git https://github.com/rotkonetworks/modgrad.com modgrad-obs. Quickstart: <a href={`${origin}/docs`}>docs</a>.</div>
        </div>
      );
    }}</Show>
  );
}
