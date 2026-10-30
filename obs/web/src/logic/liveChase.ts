// Live chase: a trained C27 brain run in the browser (crates/modgrad-c27-wasm in the modgrad
// repo, built into obs/pkg by its scripts/build_c27_wasm.sh). Load a `.brain` file (the bench's
// C27_SAVE), pick a test question (the same questions as the bench's test set and C27_DUMP) or edit
// one, and run the brain's realigned pointer loop for K ticks. No DOM here.
//
// The module is optional: it is found with import.meta.glob, so the dashboard builds without it
// and the live mode says how to build it.
import type { ChaseKind } from '@/logic/chase';

/** the wasm exports (JSON strings in and out) */
export interface C27 {
  load_brain(bytes: Uint8Array): string;
  question(i: number): string;
  chase(i: number, k: number): string;
  chase_edited(i: number, edit: string, k: number): string;
  label(id: number): string;
  vocab(): string;
}

const mods = import.meta.glob('@pkg/modgrad_c27_wasm.js');
let started: Promise<C27> | null = null;
export const c27Built = (): boolean => Object.keys(mods).length > 0;
export function loadC27(): Promise<C27> {
  if (!started) {
    started = (async () => {
      const load = Object.values(mods)[0];
      if (!load) throw new Error('the C27 wasm module is not in obs/pkg: build it with OUT_DIR=<obs>/pkg scripts/build_c27_wasm.sh (modgrad repo), then rebuild the dashboard');
      const m = (await load()) as C27 & { default: () => Promise<unknown> };
      await m.default();
      return m;
    })();
    started.catch(() => { started = null; });
  }
  return started;
}

/** load_brain's summary */
export interface BrainInfo {
  arm: string; seed: number; steps: number; n_test: number; kind: string; visited: boolean;
  params: number; lines: number; meta: Record<string, unknown>;
}
/** a question's tokens: qtok [qword, attr, attr], tok per line [name, attr, attr, filler] (vocabulary ids) */
export interface Tokens { qtok: number[]; tok: number[][] }
export interface Question extends Tokens { q: number; hop1: number; hop2: number }
/** one run of the loop (c27::ChaseRun plus the question's roles) */
export interface LiveRun extends Tokens {
  q: number; k: number; kind: string; edited?: boolean;
  hop1: number; hop2: number; t1: number; fed: number; fed_row: number; cos: number;
  visited: number[];
  /** [tick][line] */
  scores: number[][];
  /** [tick][row]: the question's 3 rows, then 4 per line */
  rows: number[][];
  tops: number[];
}

export interface Vocab { names: number; attrs: number; fillers: number; qwords: number }
export type TokKind = 'name' | 'attr' | 'filler' | 'qword';
export const LINE_KINDS: TokKind[] = ['name', 'attr', 'attr', 'filler'];
export const Q_KINDS: TokKind[] = ['qword', 'attr', 'attr'];
export function offset(v: Vocab, k: TokKind): number {
  return k === 'name' ? 0 : k === 'attr' ? v.names : k === 'filler' ? v.names + v.attrs : v.names + v.attrs + v.fillers;
}
export function count(v: Vocab, k: TokKind): number {
  return k === 'name' ? v.names : k === 'attr' ? v.attrs : k === 'filler' ? v.fillers : v.qwords;
}

export const sameTokens = (a: Tokens, b: Tokens): boolean => JSON.stringify([a.qtok, a.tok]) === JSON.stringify([b.qtok, b.tok]);
export const cloneTokens = (t: Tokens): Tokens => ({ qtok: [...t.qtok], tok: t.tok.map((l) => [...l]) });

/** swap the name rows of lines a and b */
export function swapNames(t: Tokens, a: number, b: number): Tokens {
  const n = cloneTokens(t);
  [n.tok[a][0], n.tok[b][0]] = [n.tok[b][0], n.tok[a][0]];
  return n;
}

/** a run as the replay view's one-question ChaseKind (ticks 1..k), so the same grid draws it */
export function asKind(r: LiveRun): ChaseKind {
  const nl = r.scores[0]?.length ?? 0;
  const scores = new Float32Array(r.k * nl);
  r.scores.forEach((s, t) => scores.set(s, t * nl));
  return { kind: `${r.kind} live${r.edited ? ', edited' : ''}`, nq: 1, nk: r.k, nl, scores, hops: Float32Array.from([r.hop1, r.hop2, r.fed]) };
}

/** run the loop: the test question as generated, or edited */
export function runLive(m: C27, q: number, k: number, orig: Tokens, cur: Tokens): LiveRun {
  const raw = sameTokens(orig, cur) ? m.chase(q, k) : m.chase_edited(q, JSON.stringify({ qtok: cur.qtok, tok: cur.tok }), k);
  return JSON.parse(raw) as LiveRun;
}
