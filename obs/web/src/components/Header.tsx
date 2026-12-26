import { For, Show, createMemo } from 'solid-js';
import { genMeta, S, reloadIndex, indexURL, runsVersion, catalogVersion, allProjects, refreshProjects } from '@/stores/runs';
import { liveStatus, isLive } from '@/stores/live';
import { localCount, ingest, forgetLocal } from '@/stores/drop';
import { themeMode, cycleTheme } from '@/lib/theme';
import { hash, hrefFor, setHash } from '@/lib/hash';
import { TABS, openMenu, openPopover, setPaletteOpen, simpleMode, boardProject, advanced, setAdvanced, type Tab, type MenuItem } from '@/stores/ui';
import { resetDefault, exportBoard, inspector, setInspector } from '@/stores/board';
import { openImport, SettingsPop } from '@/views/BoardView';
import { anomaliesOpen, setAnomaliesOpen } from '@/components/Anomalies';
import { accountId, accountLabel, available, goAccount, goExplore, goTrials, goLogin, portalView, signOut } from '@/stores/account';
import { kindsOf } from '@/logic/chase';
import { LEDGER_RUN } from '@/logic/research';
import type { Run } from '@/logic/types';

export const currentTab = (): Tab => { const v = hash().view; return (TABS.some(([t]) => t === v) ? v : 'board') as Tab; };

const NEEDS: Partial<Record<Tab, (runs: Run[]) => boolean>> = {
  samples: (rs) => rs.some((r) => (r.n_samples || 0) > 0),
  evals: (rs) => rs.some((r) => Object.keys(r.metrics).some((m) => m.startsWith('eval/'))),
  cross: (rs) => rs.filter((r) => Object.values(r.config || {}).some((v) => typeof v === 'number')).length >= 2,
  arrays: (rs) => rs.some((r) => Object.keys(r.arrays).length > 0),
  chase: (rs) => rs.some((r) => kindsOf(Object.keys(r.arrays)).length > 0),
  research: (rs) => {
    if (new URLSearchParams(location.search).has('research')) return true;
    const p = hash().project;
    return p ? rs.some((r) => r.id === p + '/' + LEDGER_RUN) : !S.api && rs.length > 0;
  },
};

export function shownTabs(): [Tab, string][] {
  runsVersion(); catalogVersion();
  const cur = currentTab();
  return TABS.filter(([t]) => t === cur || !NEEDS[t] || NEEDS[t]!(S.runs));
}

export default function Header() {
  let files!: HTMLInputElement, dir!: HTMLInputElement;
  const pick = (inp: HTMLInputElement) => { const list = [...(inp.files || [])].map((f) => ({ rel: f.webkitRelativePath || f.name, file: f })); inp.value = ''; ingest(list); };
  const more = (anchor: HTMLElement) => {
    const items: MenuItem[] = [
      { label: 'open log files…', title: 'parse log files in this browser (nothing is uploaded)', run: () => files.click() },
      { label: 'open a log folder…', title: 'a run directory, a TensorBoard logdir, ...', run: () => dir.click() },
      ...(localCount() ? [{ label: `forget local runs (${localCount()})`, run: forgetLocal }] : []),
      { label: 'reload the index and data', run: () => { void reloadIndex(indexURL(hash().project, hash().run)); void refreshProjects(); } },
      { label: `theme: ${themeMode()} (cycle)`, run: cycleTheme },
      ...(boardProject() ? [{ label: advanced() ? 'simple view' : 'advanced board tools', title: 'simple: one chart per metric, read-only; advanced: the board builder', run: () => setAdvanced(!advanced()) }] : []),
    ];
    if (currentTab() === 'board' && !simpleMode()) items.push(
      { label: 'board: reset to default', run: resetDefault },
      { label: 'board: export JSON', run: exportBoard },
      { label: 'board: import JSON…', run: openImport },
      { label: 'commands (Ctrl+K)', run: () => setPaletteOpen(true) },
      { label: 'builder settings', run: () => openPopover(anchor, () => <SettingsPop />) },
      { label: inspector() ? 'hide the inspector' : 'show the inspector', run: () => setInspector(!inspector()) },
      { label: anomaliesOpen() ? 'hide anomalies' : 'show anomalies (spikes, NaN)', run: () => setAnomaliesOpen(!anomaliesOpen()) },
    );
    openMenu(anchor, items, 'more actions');
  };

  const projects = createMemo(() => allProjects());
  const totalRuns = createMemo(() => projects().reduce((a, p) => a + p.count, 0) || (runsVersion(), S.runs.length));
  const activeRunId = createMemo(() => {
    runsVersion();
    const liveLocal = S.runs.find((r) => isLive(r.id));
    if (liveLocal) return liveLocal.id;
    const p = projects().find((x) => x.liveRunId);
    return p?.liveRunId || null;
  });
  const activeProject = () => hash().project || (hash().run && hash().run!.includes('/') ? hash().run!.split('/')[0] : null);
  const keepView = () => { const v = currentTab(); return v === 'board' ? null : v; };

  return (
    <>
      <header class="top" classList={{ simple: simpleMode() }}>
        <h1>
          <a href={hrefFor({ project: null, run: null, board: null, view: null, panel: null, user: null, trial: null })} class="brandlink"
            onClick={(e) => { e.preventDefault(); setHash({ project: null, run: null, board: null, view: null, panel: null, user: null, trial: null }, true); }}>modgrad</a>
        </h1>
        <Show when={!portalView()}><span class="meta wideonly">{genMeta()}</span></Show>
        <Show when={liveStatus()}><span class="meta live-status">{liveStatus()}</span></Show>
        <Show when={!portalView() && activeRunId()}>{(rid) => (
          <a href={hrefFor({ run: rid(), project: null, board: null, view: null, panel: null })} class="live-jump"
            title={'Jump to active training run ' + rid()}
            onClick={(e) => { e.preventDefault(); setHash({ run: rid(), project: null, board: null, view: null, panel: null }, true); }}>
            <span class="live-dot" aria-hidden="true" />
            <span>Training now: {rid()}</span>
          </a>
        )}</Show>
        <span class="sp" />
        <button type="button" class="narrowonly" title="more actions: open files, reload, theme, board tools" aria-label="more actions" aria-haspopup="menu" onClick={(e) => more(e.currentTarget)}>more</button>
        <span class="droptools wideonly">
          <span class="hint" title="CSV/TSV, JSONL, text logs, TensorBoard event files, W&B .wandb, modgrad-obs run folders. Parsed in your browser; nothing is uploaded.">drop logs anywhere, or</span>
          <button type="button" title="parse log files in this browser (nothing is uploaded)" aria-label="open log files" onClick={() => files.click()}>open files</button>
          <button type="button" title="open a folder (a run directory, a TensorBoard logdir, ...)" aria-label="open a log folder" onClick={() => dir.click()}>open folder</button>
          <Show when={localCount()}>
            <button type="button" title="remove the local runs from this page and from this browser's storage" aria-label="forget local runs" onClick={forgetLocal}>forget local runs ({localCount()})</button>
          </Show>
          <input ref={files} type="file" multiple hidden aria-label="log files" onChange={() => pick(files)} />
          <input ref={dir} type="file" multiple hidden aria-label="log folder" {...{ webkitdirectory: '' }} onChange={() => pick(dir)} />
        </span>
        <button type="button" class="wideonly" title="re-fetch the index and data" aria-label="reload the index and data" onClick={() => { void reloadIndex(indexURL(hash().project, hash().run)); void refreshProjects(); }}>reload</button>
        <button type="button" class="wideonly" title="cycle theme: auto / light / dark" aria-label={'theme: ' + themeMode() + ', click to cycle'} onClick={cycleTheme}>theme: {themeMode()}</button>
        <Show when={available()}>
          <a href={hrefFor({ isNew: true, project: null, run: null, board: null, view: null, panel: null, user: null, trial: null })} class="newboardlink"
            title="Start a fresh zero-signup tracking board with a ready-to-paste WANDB token"
            onClick={(e) => { e.preventDefault(); setHash({ isNew: true, project: null, run: null, board: null, view: null, panel: null, user: null, trial: null }, true); }}>+ New board</a>
          <a href={hrefFor({ view: 'explore', project: null, run: null, board: null, panel: null, user: null, trial: null })} classList={{ explorelink: true, on: portalView() === 'explore' }} aria-current={portalView() === 'explore' ? 'page' : undefined}
            title="Public boards: live training runs shared by the community" onClick={(e) => { e.preventDefault(); goExplore(); }}>Explore</a>
          <a href={hrefFor({ view: 'trials', project: null, run: null, board: null, panel: null, user: null, trial: null })} classList={{ explorelink: true, on: portalView() === 'trials' || portalView() === 'trial' }} aria-current={portalView() === 'trials' || portalView() === 'trial' ? 'page' : undefined}
            title="Trials: tasks anyone can try to improve, checked by others" onClick={(e) => { e.preventDefault(); goTrials(); }}>Trials</a>
        </Show>
        <AccountButton />
        <nav class="tabs" aria-label="views">
          <For each={shownTabs()}>{([t, label]) => (
            <a href={hrefFor({ view: t === 'board' ? null : t, panel: null })} classList={{ on: !portalView() && currentTab() === t }} aria-current={!portalView() && currentTab() === t ? 'page' : undefined}
              onClick={(e) => { e.preventDefault(); setHash({ view: t === 'board' ? null : t, panel: null }, true); }}>{label}</a>
          )}</For>
        </nav>
      </header>
      <Show when={!portalView() && projects().length > 0}>
        <nav class="projnav" aria-label="projects">
          <a href={hrefFor({ project: null, run: null, board: null, view: keepView(), panel: null })}
            classList={{ projpill: true, on: !hash().project && !hash().run && !hash().board }}
            onClick={(e) => { e.preventDefault(); setHash({ project: null, run: null, board: null, view: keepView(), panel: null }, true); }}>
            All <span class="cnt">{totalRuns()}</span>
          </a>
          <For each={projects()}>{(p) => (
            <a href={hrefFor({ project: p.name, run: null, board: null, view: keepView(), panel: null })}
              classList={{ projpill: true, on: activeProject() === p.name && !hash().run, live: p.live > 0 }}
              title={`${p.name}: ${p.count} run${p.count === 1 ? '' : 's'}${p.live > 0 ? `, ${p.live} active` : ''}`}
              onClick={(e) => { e.preventDefault(); setHash({ project: p.name, run: null, board: null, view: keepView(), panel: null }, true); }}>
              <Show when={p.live > 0}><span class="live-dot" aria-hidden="true" /></Show>
              <span>{p.name}</span>
              <span class="cnt">{p.count}</span>
            </a>
          )}</For>
          <Show when={hash().run}>{(rid) => (
            <span class="crumb">/ <b class="mono">{rid()}</b></span>
          )}</Show>
        </nav>
      </Show>
    </>
  );
}

/** "sign in", or the account menu; nothing when the server has no accounts (static mode) */
function AccountButton() {
  const short = (id: string) => (id.length > 12 ? id.slice(0, 10) + '…' : id);
  const menu = (anchor: HTMLElement) => openMenu(anchor, [
    { label: 'account and credentials', title: 'credentials, projects, API tokens, sessions', run: goAccount },
    { label: 'sign out', title: 'end this session', run: () => void signOut() },
  ], 'account');
  return (
    <Show when={available()}>
      <Show when={accountId()} fallback={
        <button type="button" classList={{ acctbtn: true, on: portalView() === 'login' }} title="sign in with email, passkey, zafu or an SSH key" aria-label="sign in" onClick={goLogin}>sign in</button>
      }>{(id) => (
        <button type="button" classList={{ acctbtn: true, on: portalView() === 'account' }} title={'signed in as ' + id() + ': account page, sign out'} aria-label="account menu" aria-haspopup="menu" onClick={(e) => menu(e.currentTarget)}>
          <span class="mono">{accountLabel() ?? short(id())}</span>
        </button>
      )}</Show>
    </Show>
  );
}
