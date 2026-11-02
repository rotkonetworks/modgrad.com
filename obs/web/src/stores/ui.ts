// Transient UI: toasts, one menu/popover at a time, the command palette, the current tab.
import { createSignal, type JSX } from 'solid-js';
import { lsGet, lsSet } from '@/lib/storage';
import { hash } from '@/lib/hash';

export interface Toast { text: string; undo: boolean; id: number }
const [toastSig, setToast] = createSignal<Toast | null>(null);
export const toast = toastSig;
let toastTimer: ReturnType<typeof setTimeout> | undefined, toastSeq = 0;
export function showToast(text: string, undo = false): void {
  setToast({ text, undo, id: ++toastSeq });
  clearTimeout(toastTimer); toastTimer = setTimeout(() => setToast(null), 6000);
}
export const hideToast = (): void => { setToast(null); };

export interface MenuItem { label: string; title?: string; run: () => void }
export interface Pop { x: number; y: number; anchor: Element; kind: 'menu' | 'pop'; items?: MenuItem[]; render?: () => JSX.Element; label: string }
const [popSig, setPop] = createSignal<Pop | null>(null);
export const pop = popSig;
function place(anchor: Element): { x: number; y: number } {
  const r = anchor.getBoundingClientRect();
  return { x: Math.max(4, Math.min(r.left, innerWidth - 430)), y: Math.min(r.bottom + 2, innerHeight - 80) };
}
export function openMenu(anchor: Element, items: MenuItem[], label = 'menu'): void { setPop({ ...place(anchor), anchor, kind: 'menu', items, label }); }
export function openPopover(anchor: Element, render: () => JSX.Element, label = 'settings'): void { setPop({ ...place(anchor), anchor, kind: 'pop', render, label }); }
export const closePop = (): void => { setPop(null); };

const [paletteOpen, setPaletteOpen] = createSignal(false);
export { paletteOpen, setPaletteOpen };

export type Tab = 'board' | 'samples' | 'evals' | 'cross' | 'arrays' | 'chase' | 'research' | 'runs';
export const TABS: [Tab, string][] = [['board', 'Board'], ['samples', 'Samples'], ['evals', 'Evals'], ['cross', 'Across runs'], ['arrays', 'Arrays / 3D'], ['chase', 'Chase replay'], ['research', 'Research'], ['runs', 'Runs']];

// the series/runs rail: open on wide screens, collapsed on phones; the viewer's choice is remembered
const railSaved = lsGet('obs-rail');
const [railOpen, setRail] = createSignal(railSaved === '1' || railSaved === '0' ? railSaved === '1' : innerWidth > 860);
export { railOpen };
export function setRailOpen(v: boolean): void { setRail(v); lsSet('obs-rail', v ? '1' : '0'); }

// view mode: the board as a dashboard (no editing chrome); `#…&mode=view` opens a board this way
// for whoever follows the link, and the viewer's own choice is remembered
const modeSaved = lsGet('obs-viewonly');
const [viewOnly, setViewOnlySig] = createSignal(new URLSearchParams(location.hash.replace(/^#/, '')).get('mode') === 'view' || modeSaved === '1');
export { viewOnly };
export function setViewOnly(v: boolean): void { setViewOnlySig(v); lsSet('obs-viewonly', v ? '1' : '0'); }

// a project (or run) board opens simple: the project header, a runs table and one chart per metric,
// read-only; "advanced" brings back the builder (rail, toolbar, inspector, panel controls). The
// viewer's choice is remembered in this browser. Other pages (the store root, a shared board) are as before.
const [advanced, setAdvancedSig] = createSignal(lsGet('obs-advanced') === '1');
export { advanced };
export function setAdvanced(v: boolean): void { setAdvancedSig(v); lsSet('obs-advanced', v ? '1' : '0'); }
/** the project a run/project board shows (a run board's is its first segment) */
export const boardProject = (): string | null => { const t = hash(); return t.project || (t.run ? t.run.split('/')[0] : null); };
export const simpleMode = (): boolean => !advanced() && !!boardProject();
