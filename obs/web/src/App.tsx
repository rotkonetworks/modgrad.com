import { createEffect, createSignal, For, Match, on, onMount, Show, Switch } from 'solid-js';
import { A, initWasm } from '@/lib/wasm';
import { initTheme } from '@/lib/theme';
import { hash, onHashChange, targetKey, type HashState } from '@/lib/hash';
import { S, loadIndex, reloadIndex, indexURL, setSelection, errors, err, dismissErrors, upsertRuns, countRun, refreshProjects } from '@/stores/runs';
import { readerStats, readSeries } from '@/logic/runReader';
import { prepareLive, attachLive, reconnectLive, waitingFor } from '@/stores/live';
import { restoreDropped } from '@/stores/drop';
import {
  initBoard, focusId, settings, undo, findPanel, deletePanel, selPanel, setSelPanel, setStage, addTo, addToNew, toggleFollow, toggleEditing,
  openFocus, closeFocus, applyPreset, exportBoard, setInspector, setBoard, M,
} from '@/stores/board';
import { setPaletteOpen, paletteOpen, showToast, boardProject, simpleMode } from '@/stores/ui';
import { metricCounts, fieldsOf } from '@/logic/data';
import { parse } from '@/logic/board';
import type { Action } from '@/logic/commands';
import { setHash } from '@/lib/hash';
import { wireDnd } from '@/board/dnd';
import Header, { currentTab } from '@/components/Header';
import { DropZone, DropReport } from '@/components/Drop';
import Waiting from '@/components/Waiting';
import Welcome from '@/components/Welcome';
import { Popover, ToastView, Palette } from '@/components/Overlays';
import { pickedEntries, pickedCount } from '@/components/SeriesBrowser';
import BoardView, { openImport } from '@/views/BoardView';
import FocusView from '@/views/FocusView';
import CrossView from '@/views/CrossView';
import ArraysView from '@/views/ArraysView';
import RunsView from '@/views/RunsView';
import ChaseView from '@/views/ChaseView';
import ResearchView from '@/views/ResearchView';
import SamplesView from '@/views/SamplesView';
import EvalsView from '@/views/EvalsView';
import { anomaliesOpen, setAnomaliesOpen } from '@/components/Anomalies';
import { endExtOnLeavingPortal, initAccount, portalView } from '@/stores/account';
import KeepBanner from '@/components/KeepBanner';
import ProjectBar from '@/components/ProjectBar';
import LoginView from '@/views/LoginView';
import AccountView from '@/views/AccountView';
import ProfileView from '@/views/ProfileView';
import ClaimView from '@/views/ClaimView';
import ExploreView from '@/views/ExploreView';
import TrialsView from '@/views/TrialsView';
import TrialView from '@/views/TrialView';

/** palette actions: the same operations as the chips, menus and inspector */
function runAction(a: Action): void {
  const p = findPanel(focusId()) || findPanel(selPanel());
  const needP = () => { if (!p) { showToast('select a panel first'); return false; } return true; };
  switch (a.type) {
    case 'stage': if (needP()) setStage(p!, a.kind, a.text); break;
    case 'add': if (p) addTo(p, a.entries, a.entries); else addToNew(a.entries, a.entries); break;
    case 'new': {
      if (a.q) { const r = parse(a.q); if (!r.ok) { showToast(`query error: ${r.error}`); break; } addToNew(r.canonical); }
      else if (pickedCount()) addToNew(pickedEntries(), `${pickedCount()} series`);
      else showToast('pick series in the list first, or type "new panel <query>"');
      break;
    }
    case 'follow': if (needP()) toggleFollow(p!); break;
    case 'editText': if (needP()) toggleEditing(p!.id, true); break;
    case 'inspect': if (needP()) { setSelPanel(p!.id); setInspector(true); } break;
    case 'expand': if (needP()) openFocus(p!.id); break;
    case 'back': closeFocus(); break;
    case 'undo': undo(); break;
    case 'preset': applyPreset(a.name); break;
    case 'export': exportBoard(); break;
    case 'import': openImport(); break;
    case 'view': setHash({ view: a.name === 'board' ? null : a.name, panel: null }); break;
    case 'anomalies': setAnomaliesOpen(!anomaliesOpen()); if (anomaliesOpen()) setHash({ view: null, panel: null }); break;
  }
}

function keys(): void {
  // Ctrl/Cmd+K palette (opt-out), Ctrl/Cmd+Z inside the board, Delete on a focused panel. No single-letter keys.
  document.addEventListener('keydown', (ev) => {
    const a = document.activeElement as HTMLElement | null;
    const typing = !!a && (a.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(a.tagName));
    if ((ev.ctrlKey || ev.metaKey) && !ev.shiftKey && !ev.altKey && ev.key.toLowerCase() === 'k' && settings.palette) { setPaletteOpen(!paletteOpen()); ev.preventDefault(); return; }
    const inBoard = !!a && !!a.closest && !!a.closest('[data-board-scope]');
    if (!inBoard || typing) return;
    if ((ev.ctrlKey || ev.metaKey) && !ev.shiftKey && ev.key.toLowerCase() === 'z') { undo(); ev.preventDefault(); return; }
    if (ev.key === 'Delete' && !ev.ctrlKey && !ev.metaKey) { const pe = a!.closest<HTMLElement>('.bpanel'); const p = pe && findPanel(pe.dataset.pid); if (p) { deletePanel(p); ev.preventDefault(); } }
  });
}

export default function App() {
  const [ready, setReady] = createSignal(false);
  // the data side (wasm, index, board, live) starts with the first non-portal view: the sign-in and
  // account pages work without it, and without the wasm build
  let started = false;
  const startData = async () => {
    started = true;
    try { await initWasm(); } catch (e) { err('could not load the analysis wasm (' + e + '). Build it with scripts/build_obs_wasm.sh, then rebuild obs/web.'); return; }
    await prepareLive();
    const t = hash();
    await loadIndex(indexURL(t.project, t.run));
    if (t.run) { const id = t.run; setSelection((s) => { s.clear(); if (S.byId.has(id)) s.add(id); }); }
    await initBoard();
    wireDnd();
    restoreDropped();
    if (S.api) attachLive();
    void refreshProjects();
    // small API for other modules and tests
    const w = window as unknown as Record<string, unknown>;
    w.obsAddRuns = upsertRuns;
    w.OBS = { S, A, upsertRuns, readerStats, readSeries, countRun, builder: { board: () => M.board, setBoard, addPanel: (q: string) => addToNew(q), openFocus, closeFocus, runAction } };
    setReady(true);
  };
  const switchTarget = async (next: HashState) => {
    if (next.isNew) await prepareLive();
    const cur = hash();
    await reloadIndex(indexURL(cur.project, cur.run));
    setSelection((s) => {
      s.clear();
      if (cur.run) { if (S.byId.has(cur.run)) s.add(cur.run); }
      else { for (const r of S.runs) if (!r.config.synthetic) s.add(r.id); }
    });
    await initBoard();
    if (S.api) reconnectLive();
    void refreshProjects();
  };
  onMount(() => {
    initTheme();
    keys();
    void initAccount();
    // leaving the sign-in or account page for another view ends a login waiting in this tab (review r26)
    endExtOnLeavingPortal();
    // Zero-reload target switching (project / run / board) for BOTH link clicks (setHash) and Back/Forward (popstate).
    onHashChange((_prev, next) => { if (started && next.isNew) void switchTarget(next); });
    createEffect(on(() => targetKey(hash()), (key, prev) => {
      if (started && prev !== undefined && key !== prev) void switchTarget(hash());
    }));
    createEffect(on(portalView, (v) => { if (!v && !started) void startData(); }));
  });
  const ctx = () => ({ metrics: [...metricCounts(S.runs).keys()].sort(), fields: fieldsOf(S.runs) });
  return (
    <>
      <Header />
      <Show when={errors().length}>
        <div class="errs" role="alert">
          <For each={errors()}>{(e) => <div class="err">{e}</div>}</For>
          <button type="button" title="hide these messages" aria-label="dismiss errors" onClick={dismissErrors}>dismiss</button>
        </div>
      </Show>
      {/* a project board: its header (name, link, keep it, advanced), not while the waiting panel says the
          same; elsewhere the keep banner */}
      <Show when={!portalView()}>
        <Show when={boardProject()} fallback={<KeepBanner />}><Show when={!waitingFor()}><ProjectBar /></Show></Show>
      </Show>
      <DropReport />
      <Waiting />
      <main>
        <Switch>
          {/* the simple view of a project with nothing yet: the waiting panel is the page */}
          <Match when={!portalView() && simpleMode() && waitingFor()}>{null}</Match>
          <Match when={portalView() === 'login'}><LoginView /></Match>
          <Match when={portalView() === 'account'}><AccountView /></Match>
          <Match when={portalView() === 'profile'}><ProfileView /></Match>
          <Match when={portalView() === 'claim'}><ClaimView /></Match>
          <Match when={portalView() === 'explore'}><ExploreView /></Match>
          <Match when={portalView() === 'trials'}><TrialsView /></Match>
          <Match when={portalView() === 'trial'}><TrialView /></Match>
          <Match when={!ready()}><div class="note">loading…</div></Match>
          {/* nothing to show yet (no board in the URL, no public runs): the ways in, not an empty dashboard */}
          <Match when={!boardProject() && !waitingFor() && S.runs.length === 0}><Welcome /></Match>
          <Match when={currentTab() === 'board'}><BoardView /></Match>
          <Match when={currentTab() === 'samples'}><SamplesView /></Match>
          <Match when={currentTab() === 'evals'}><EvalsView /></Match>
          <Match when={currentTab() === 'cross'}><CrossView /></Match>
          <Match when={currentTab() === 'arrays'}><ArraysView /></Match>
          <Match when={currentTab() === 'chase'}><ChaseView /></Match>
          <Match when={currentTab() === 'research'}><ResearchView /></Match>
          <Match when={currentTab() === 'runs'}><RunsView /></Match>
        </Switch>
      </main>
      <Show when={ready() && !portalView() && focusId()}><FocusView /></Show>
      <Popover />
      <ToastView />
      <Palette ctx={ctx} run={runAction} />
      <DropZone />
    </>
  );
}
