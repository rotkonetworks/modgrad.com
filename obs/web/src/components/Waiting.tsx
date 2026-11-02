import { For, Show } from 'solid-js';
import { S } from '@/stores/runs';
import { waitingFor, recallToken } from '@/stores/live';
import { hash } from '@/lib/hash';
import { serverURL } from '@/lib/base';
import { CopyLine } from '@/components/PortalBits';
import { claimable, claimAndSignIn, expiresText } from '@/components/KeepBanner';
import { accountId, claimProject, claimTokenFor } from '@/stores/account';
import { showToast } from '@/stores/ui';

/** a run/project board with no data yet: how to send some (server mode). An unchanged wandb script
 *  first (the W&B door, crate modgrad-obs-server::wandb), then the other ways, folded */
export default function Waiting() {
  return (
    <Show when={waitingFor()}>{(what) => {
      const t = hash();
      const origin = serverURL();
      const project = t.project || (t.run ? t.run.split('/')[0] : null);
      const token = project ? recallToken(project) : null;
      const dev = !!S.index?.dev && !token; // a dev server takes tokenless writes (not through the W&B door)
      const tok = token || '<token>';
      const run = t.run || 'my-run';
      const env = dev ? '' : `MODGRAD_TOKEN=${tok} `;
      // WANDB_PROJECT: wandb names a project after the repo or folder when the script names none, and the
      // server refuses a name that is not the token's project; WANDB_RUN_ID: a run board waits for that run
      const runTail = t.run && t.run.split('/').length === 2 ? t.run.split('/')[1] : null;
      const wandb = [`export WANDB_BASE_URL=${origin}`, `export WANDB_API_KEY=${tok}`, ...(project ? [`export WANDB_PROJECT=${project}`] : []), ...(runTail ? [`export WANDB_RUN_ID=${runTail}`] : []), 'python train.py'].join('\n');
      // same ways, same order and wording as the quickstart (GET /llms.txt)
      const blocks: [string, string, string][] = [
        ['Ask your coding agent', 'the prompt for your coding agent', `Add modgrad logging to this repo. Read ${origin}/llms.txt first (or install the skill: ${origin}/skill.md). Server: ${origin}${dev ? '' : '  Token: ' + tok}  Run: ${run}`],
        ['Wrap your training command (curl + python3, nothing to install)', 'the modgrad_pipe.py commands', `curl -fsSo modgrad_pipe.py ${origin}/pipe.py\n${env}python3 modgrad_pipe.py ${run} -- python -u train.py`],
        ['With the modgrad CLI', 'the modgrad CLI command', `modgrad run --server ${origin}${dev ? '' : ' --token ' + tok} --name ${run} -- python train.py`],
        ['Send rows from code, then finish the run', 'the curl commands', `curl -X POST ${origin}/api/v1/runs/${run}/log${dev ? '' : ` -H "Authorization: Bearer ${tok}"`} -d '{"step": 1, "loss": 0.5}'\ncurl -X POST ${origin}/api/v1/runs/${run}/finish${dev ? '' : ` -H "Authorization: Bearer ${tok}"`}`],
      ];
      const board = origin + '/#' + (t.project ? 'project=' + t.project : 'run=' + t.run);
      return (
        <div class="live-wait" role="status">
          <div><b>Listening</b> for {what()}. Graphs appear here when the first row arrives.</div>
          <div>Want to see what a board looks like first? <a href="#view=explore">Look at a public board</a>.</div>
          <h3 class="wsub">Using wandb?</h3>
          <div>Run your wandb script unchanged with these settings:</div>
          <CopyLine text={wandb} what="the wandb settings" />
          <div class="dim">Leave the project name out of wandb.init(){project ? <> (or use project="{project}")</> : null}: this token writes to {project ? 'this project' : "its project"} only, and another name is refused.</div>
          <details class="wother">
            <summary>Other ways: your coding agent, modgrad_pipe.py, the modgrad CLI, curl</summary>
            <For each={blocks}>{([label, what, text]) => (<><div><b>{label}</b></div><CopyLine text={text} what={what} /></>)}</For>
          </details>
          <div class="wboard"><b>This board</b> (anyone with the link can read it):</div>
          <CopyLine text={board} what="the board link" />
          <Show when={claimable()}>{(p) => (
            <Show when={accountId()} fallback={
              <div>Claim this project by <a href="#view=login" onClick={(e) => { e.preventDefault(); claimAndSignIn(p()); }}>signing in</a>; unclaimed, it {expiresText(p())}.</div>
            }>
              {/* signed in, and this tab holds its token: claim it at once */}
              <div>Unclaimed, it {expiresText(p())}. <a href="#view=account" onClick={(e) => {
                e.preventDefault();
                const t = claimTokenFor(p());
                if (t) claimProject(p(), t).then(() => showToast(`${p()} is now yours and no longer expires`), (er) => showToast('could not claim ' + p() + ': ' + ((er as Error).message || er)));
              }}>Claim it</a> for your account.</div>
            </Show>
          )}</Show>
          <div class="dim">{token ? 'This token writes to this board; keep it to yourself.' : dev ? 'Dev server: writes need no token (the wandb settings still need one: open #new for a project and its token).' : 'Use the token that came with this board (POST /api/v1/projects issues one).'} The CLI: cargo install --locked --git https://github.com/rotkonetworks/modgrad.com modgrad-obs. Quickstart: <a href={`${origin}/docs`}>docs</a>.</div>
        </div>
      );
    }}</Show>
  );
}
