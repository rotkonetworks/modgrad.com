import { For, Show } from 'solid-js';
import {
  board, undo, undoTop, applyPreset, resetDefault, exportBoard, importBoard, inspector, setInspector, focusId, titleOf, settings, setSetting,
  shared, saveSharedAsMine, boardFilters, removeBoardFilter, setVar, addVar, removeVar,
} from '@/stores/board';
import { S, runsVersion } from '@/stores/runs';
import { varyingFields } from '@/logic/data';
import { openPopover, setPaletteOpen, railOpen, setRailOpen, viewOnly, setViewOnly, simpleMode } from '@/stores/ui';
import Panel, { CHIP_LABEL } from '@/components/Panel';
import Rail from '@/components/Rail';
import Inspector from '@/components/Inspector';
import SummaryPanel from '@/components/SummaryPanel';
import Anomalies, { anomaliesOpen, setAnomaliesOpen } from '@/components/Anomalies';
import { RunsTable } from '@/components/ProjectBar';

let fileInput!: HTMLInputElement;
export const openImport = (): void => fileInput?.click();

export function SettingsPop() {
  const row = (k: 'palette' | 'events' | 'spikes' | 'linkX', label: string, title: string) => (
    <label class="row" title={title}><input type="checkbox" checked={settings[k]} onChange={(e) => setSetting(k, e.currentTarget.checked)} /> {label}</label>
  );
  return (
    <>
      <h3>settings</h3>
      {row('palette', 'Ctrl+K command palette', 'the only global shortcut; off leaves Ctrl+K to the browser')}
      {row('linkX', 'link x zoom across panels', 'panels with the same x axis share their zoom; off = each panel zooms alone')}
      {row('events', 'event markers', "vertical markers from the runs' event logs (step axis)")}
      {row('spikes', 'loss-spike markers', 'upward spikes detected in wasm (> 6 robust sd above the trailing median)')}
    </>
  );
}

export function BoardToolbar() {
  return (
    <div class="btool">
      <Show when={!railOpen()}>
        <button type="button" title="show the series and runs rail" aria-label="show the series and runs rail" onClick={() => setRailOpen(true)}>series &gt;&gt;</button>
      </Show>
      <label title="replace the board with a preset (undoable)">preset <select aria-label="board presets" onChange={(e) => { const v = e.currentTarget.value; if (v) { applyPreset(v); e.currentTarget.value = ''; } }}>
        <option value="">...</option>
        <option value="auto">auto (naming conventions)</option>
        <option value="history">history (selected runs)</option>
        <option value="all">all metrics</option>
        <option value="blank">blank</option>
      </select></label>
      <button type="button" class="wideonly" title="rebuild the default board (auto, else history of the selected runs); undoable" aria-label="reset the board to default" onClick={resetDefault}>reset to default</button>
      <button type="button" disabled={!undoTop()} title={undoTop() ? `undo: ${undoTop()} (ctrl+z inside the board)` : 'nothing to undo'} aria-label={undoTop() ? `undo ${undoTop()}` : 'nothing to undo'} onClick={undo}>undo</button>
      <button type="button" class="wideonly" title="download this board as JSON" aria-label="export the board as JSON" onClick={exportBoard}>export</button>
      <button type="button" class="wideonly" title="load a board JSON file" aria-label="import a board JSON file" onClick={openImport}>import</button>
      <input ref={fileInput} type="file" accept=".json,application/json" style={{ display: 'none' }} aria-hidden="true" tabindex="-1"
        onChange={(e) => { const f = e.currentTarget.files && e.currentTarget.files[0]; if (f) importBoard(f); e.currentTarget.value = ''; }} />
      <button type="button" class="wideonly" title="command palette (Ctrl+K)" aria-label="open the command palette" onClick={() => setPaletteOpen(true)}>commands</button>
      <button type="button" class="wideonly" title="builder settings" aria-label="builder settings" onClick={(e) => openPopover(e.currentTarget, () => <SettingsPop />)}>settings</button>
      <button type="button" class="wideonly" classList={{ on: inspector() }} aria-pressed={inspector()} title="panel settings for the selected panel" aria-label="toggle the inspector" onClick={() => setInspector(!inspector())}>inspector</button>
      <button type="button" class="wideonly" classList={{ on: anomaliesOpen() }} aria-pressed={anomaliesOpen()} title="loss / grad-norm spikes and NaN/inf in the selected runs, with jump-to-step" aria-label="toggle the anomaly list" onClick={() => setAnomaliesOpen(!anomaliesOpen())}>anomalies</button>
      <span class="msg wideonly">{board.panels.length} panel{board.panels.length === 1 ? '' : 's'}</span>
      <button type="button" class="vmode" title="view mode: the board as a dashboard, without the editing controls (share it with &mode=view in the link)" aria-label="switch to view mode" onClick={() => { setInspector(false); setViewOnly(true); }}>view</button>
    </div>
  );
}

/** board variables: a config field each, narrowing every panel to one value (or all); usable in
 *  view mode too, which is what makes a shared board a dashboard */
export function VarsBar() {
  const fields = () => { runsVersion(); return varyingFields(S.runs); };
  const valuesOf = (f: string) => { runsVersion(); return [...new Set(S.runs.map((r) => (r.config || {})[f]).filter((v) => v !== undefined && v !== null).map(String))].sort((a, b) => (Number.isFinite(+a) && Number.isFinite(+b) ? +a - +b : a.localeCompare(b))); };
  const free = () => fields().filter((f) => !(board.vars || []).some((v) => v.field === f));
  const ro = () => viewOnly() || simpleMode();
  return (
    <Show when={(board.vars || []).length || (!ro() && free().length)}>
      <div class="bvars" role="group" aria-label="board variables">
        <For each={board.vars || []}>{(v) => (
          <label class="bvar" title={`show only runs whose config ${v.field} is this value, on every panel`}>{v.field}
            <select aria-label={`variable ${v.field}`} value={v.value ?? ''} onChange={(e) => setVar(v.field, e.currentTarget.value === '' ? null : e.currentTarget.value)}>
              <option value="" selected={v.value === null}>all</option>
              <For each={valuesOf(v.field)}>{(x) => <option value={x} selected={x === v.value}>{x}</option>}</For>
            </select>
            <Show when={!ro()}><button type="button" class="mini" title={`remove the variable ${v.field}`} aria-label={`remove variable ${v.field}`} onClick={() => removeVar(v.field)}>x</button></Show>
          </label>
        )}</For>
        <Show when={!ro() && free().length}>
          <select class="bvar-add" aria-label="add a board variable" title="add a variable: a config field every panel can be narrowed by" value="" onChange={(e) => { const f = e.currentTarget.value; e.currentTarget.value = ''; if (f) addVar(f); }}>
            <option value="">+ variable</option>
            <For each={free()}>{(f) => <option value={f}>{f}</option>}</For>
          </select>
        </Show>
      </div>
    </Show>
  );
}

/** the filter every panel's query carries, once (quiet), instead of a chip on every entry */
export function BoardFilterLine() {
  return (
    <Show when={boardFilters().length}>
      <div class="bfilt" role="note">
        <span title="every series on this board carries this filter in its query (shown here once instead of on each panel; the panel text editor shows it in full)">every panel:</span>
        <For each={boardFilters()}>{(t) => (
          <span class="bfilt-item">
            <code title={t}>{CHIP_LABEL({ kind: 'matcher', text: t, entry: null })}</code>
            <button type="button" class="mini" title={`remove "${t}" from every panel's query (undoable)`} aria-label={`remove filter ${t} from every panel`} onClick={() => removeBoardFilter(t)}>remove</button>
          </span>
        )}</For>
      </div>
    </Show>
  );
}

export function SharedBanner() {
  return (
    <Show when={shared()}>{(s) => (
      <div class="shared" role="status">
        <span>Shared board <b>{s().name}</b>{s().title !== s().name ? `: ${s().title}` : ''} (from {s().source}). Edits are kept on this page only.</span>
        <button type="button" title="keep this board as your board in this browser" aria-label="save this shared board as my board" onClick={saveSharedAsMine}>save as my board</button>
      </div>
    )}</Show>
  );
}

export default function BoardView() {
  // simple (a project board, advanced off): the runs table and the panels, read-only like view mode,
  // no rail, toolbar or inspector; the switch is in the project header (components/ProjectBar)
  const bare = () => viewOnly() || simpleMode();
  return (
    <div class="bview" classList={{ 'rail-off': !railOpen() || bare(), 'insp-on': inspector() && !bare(), viewonly: bare(), simple: simpleMode() }} data-board-scope>
      <Show when={railOpen() && !bare()}><Rail onCollapse={() => setRailOpen(false)} /></Show>
      <div class="bmain">
        <SharedBanner />
        <Show when={!simpleMode()}>
          <Show when={!viewOnly()} fallback={
            <div class="btool vbar"><button type="button" title="back to editing: panels, queries, the inspector" aria-label="switch to edit mode" onClick={() => setViewOnly(false)}>edit</button></div>
          }>
            <BoardToolbar />
            <BoardFilterLine />
          </Show>
        </Show>
        <Show when={simpleMode()}><RunsTable /></Show>
        <VarsBar />
        <Anomalies />
        <For each={board.summaries || []}>{(s) => <SummaryPanel spec={s} />}</For>
        <div class="bcanvas" data-canvas="board" aria-label="board">
          <For each={board.panels}>{(p) => (
            <Show when={focusId() !== p.id} fallback={<div class="bnew">"{titleOf(p)}" is open in the focus view</div>}>
              <Panel panel={p} />
            </Show>
          )}</For>
          <div class="bnew">{board.panels.length ? 'drop series here for a new panel' : 'Drag series from the list onto this area to make a panel (or use their + buttons); drop more onto a panel to overlay them. Presets above build a whole board.'}</div>
        </div>
      </div>
      <Show when={inspector() && !bare()}><Inspector /></Show>
    </div>
  );
}
