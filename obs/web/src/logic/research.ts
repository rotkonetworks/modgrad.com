// Research ledger (scripts/research_ledger.py in the modgrad repo): every pre-registered
// experiment's RESULT block, its verdicts, the PRE-REGISTERED block it answers, the commit
// that added it, and the result before it in the same bench file (its parent). Tracks are
// curated leaderboards over those results.

export type Verdict = 'yes' | 'no' | 'mixed' | 'partial' | 'void' | 'note';
export const VERDICTS: Verdict[] = ['yes', 'no', 'mixed', 'partial', 'void', 'note'];

export interface Claim { claim: string; verdict: Verdict }
export interface Commit { hash: string; date: string; subject: string }
export interface Entry {
  id: string; file: string; line: number; program: string; date: string | null;
  verdict: Verdict; claims: Claim[]; headline: string; text: string;
  prereg: { line: number; text: string } | null; parent: string | null; commit: Commit | null;
}
export interface TrackRecord { entry: string; label: string; value: number; seeds: number; reference?: boolean }
export interface Track {
  id: string; title: string; metric: string; unit: string; higher_better: boolean;
  spec: string; void?: boolean; records: TrackRecord[];
}
export interface Ledger {
  generated: string; repo_head: string;
  programs: { id: string; title: string }[];
  entries: Entry[]; tracks: Track[];
}

/** The run that carries a project's ledger, and the file in it. Stored as a run file, the ledger
 *  is read under the project's own rules: a private project's research needs its owner's session
 *  or a token, a public one is open (scripts/research_ledger.py --push uploads it). */
export const LEDGER_RUN = 'research';

/** a URL on this origin, or null: a link must not make the page show another site's file as this
 *  site's research (review r4a) */
export function sameOrigin(u: string | null): string | null {
  if (!u) return null;
  try { const x = new URL(u, location.href); return x.origin === location.origin ? x.pathname + x.search : null; } catch { return null; }
}
export const LEDGER_FILE = 'research.json';

/** where the ledger is read from: `?research=<url>`, else the open project's research run, else
 *  research.json next to the page (a static export) */
export function ledgerURL(project: string | null, search = location.search): string {
  const explicit = sameOrigin(new URLSearchParams(search).get('research'));
  if (explicit) return explicit;
  if (project) return `api/v1/runs/${encodeURIComponent(project)}/${LEDGER_RUN}/files/${LEDGER_FILE}`;
  return LEDGER_FILE;
}

export function parseLedger(v: unknown): Ledger {
  const d = v as Ledger;
  if (!d || !Array.isArray(d.entries) || !Array.isArray(d.programs)) throw new Error('not a research ledger (no entries / programs)');
  return { ...d, tracks: Array.isArray(d.tracks) ? d.tracks : [] };
}

/** a track's records best first; reference rows (ceilings, floors) keep their place by value */
export function ranked(t: Track): TrackRecord[] {
  return [...t.records].sort((a, b) => (t.higher_better ? b.value - a.value : a.value - b.value));
}

/** the best non-reference record, or undefined */
export function best(t: Track): TrackRecord | undefined {
  return ranked(t).find((r) => !r.reference);
}

/** the results as threads: each thread is one bench file's results in file order */
export function threads(entries: Entry[]): { file: string; items: Entry[] }[] {
  const by = new Map<string, Entry[]>();
  for (const e of entries) { const l = by.get(e.file); if (l) l.push(e); else by.set(e.file, [e]); }
  const out = [...by].map(([file, items]) => ({ file, items: items.sort((a, b) => a.line - b.line) }));
  // the most recently active thread first (by its latest result's date)
  const last = (t: { items: Entry[] }) => t.items.reduce((m, e) => ((e.date || '') > m ? e.date || '' : m), '');
  return out.sort((a, b) => last(b).localeCompare(last(a)) || a.file.localeCompare(b.file));
}

export function children(entries: Entry[], id: string): Entry[] {
  return entries.filter((e) => e.parent === id);
}

export function counts(entries: Entry[]): Record<Verdict, number> {
  const c = Object.fromEntries(VERDICTS.map((v) => [v, 0])) as Record<Verdict, number>;
  for (const e of entries) c[e.verdict] = (c[e.verdict] || 0) + 1;
  return c;
}

export function matches(e: Entry, q: string): boolean {
  if (!q) return true;
  const s = q.toLowerCase();
  return e.id.toLowerCase().includes(s) || e.text.toLowerCase().includes(s) || e.file.toLowerCase().includes(s);
}

export const stem = (file: string) => file.split('/').pop()!.replace(/\.rs$/, '');
