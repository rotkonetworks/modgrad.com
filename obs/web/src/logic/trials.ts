// Trials (design docs/design/trials.md in the modgrad repo, schema 1): tasks with a fixed metric, attempts
// that claim to improve it, checks by others that decide. These are the shapes of the public API
// (GET api/v1/trials, GET api/v1/trials/<project>/<slug>) and pure helpers over them; no DOM.

export interface Metric { name: string; unit: string; higher_better: boolean }
export interface SealedFile { path: string; sha256: string }
export interface Package { repo: string; commit: string; path: string; surface: string[]; sealed: SealedFile[] }
export interface Budget { wall_seconds: number; max_params: number }
export interface Protocol { dev_seeds: number[]; hidden_seeds: number; min_effect: number; se_multiple: number }
export interface Baseline { dev_scores: number[]; rows_digest: string }
/** task.json */
export interface Task {
  trial_schema: number; kind: 'task'; slug: string; title: string; summary: string;
  metric: Metric; package: Package; budget: Budget; protocol: Protocol; baseline: Baseline;
  verifiers: string[]; created_unix: number;
}
/** attempt.json */
export interface Attempt {
  trial_schema: number; kind: 'attempt'; task: string; parent: string; title: string; rationale: string;
  predicted_gain: number; source: { repo: string; commit: string }; patch_sha256: string;
  dev: { scores: number[]; parent_scores: number[]; rows_digest: string }; created_unix: number;
}
export type Verdict = 'holds' | 'fails' | 'invalid' | 'not_reproduced';
/** check.json */
export interface Check {
  trial_schema: number; kind: 'check'; task: string; attempt: string;
  surface_ok: boolean; sealed_ok: boolean; budget_ok: boolean; dev_digest_match: boolean;
  hidden: { scores: number[]; parent_scores: number[] }; verdict: Verdict; notes: string; created_unix: number;
}
export type Status = 'accepted' | 'rejected' | 'disputed' | 'open';
/** a paired gain and its standard error, computed by the server (sign already flipped for lower-is-better) */
export interface GainSe { gain: number; se: number }

/** one row of GET api/v1/trials */
export interface TaskSummary {
  id: string; title: string; summary: string; metric: Metric; author: string | null;
  attempts: number; accepted: number; frontier_score: number | null; baseline_score: number | null; last_unix: number | null;
}
export interface TrialsList { tasks: TaskSummary[] }

export interface CheckRow { run: string; author: string | null; listed: boolean; check: Check; hidden: GainSe | null }
export interface AttemptRow { run: string; author: string | null; attempt: Attempt; dev: GainSe | null; checks: CheckRow[]; status: Status }
/** GET api/v1/trials/<project>/<slug> */
export interface TrialDetail { task: Task; author: string | null; attempts: AttemptRow[]; frontier: string[] }

// ------------------------------------------------------------------ formatting
const num = (v: number, d = 2) => (Number.isFinite(v) ? v.toFixed(d) : '-');
/** "+1.88 ± 0.07" (the sign is always shown); "-" when there is no gain yet */
export function fmtGain(gain: number | null | undefined, se: number | null | undefined): string {
  if (gain == null || !Number.isFinite(gain)) return '-';
  const g = (gain >= 0 ? '+' : '−') + num(Math.abs(gain));
  return se == null || !Number.isFinite(se) ? g : `${g} ± ${num(se)}`;
}
/** a score with its unit: "86.00 %" */
export function fmtScore(v: number | null | undefined, unit: string): string {
  return v == null || !Number.isFinite(v) ? '-' : unit ? `${num(v)} ${unit}` : num(v);
}
export const mean = (xs: number[]): number => (xs.length ? xs.reduce((a, b) => a + b, 0) / xs.length : NaN);

export const STATUS_LABEL: Record<Status, string> = { accepted: 'accepted', rejected: 'rejected', disputed: 'disputed', open: 'open' };
/** the status as shown; an accepted attempt that is not on the frontier lost the race for its parent */
export function statusLabel(s: Status | string, onFrontier = true): string {
  if (s === 'accepted' && !onFrontier) return 'accepted, superseded parent';
  return (STATUS_LABEL as Record<string, string>)[s] ?? String(s);
}
export const VERDICT_LABEL: Record<Verdict, string> = {
  holds: 'holds', fails: 'fails', invalid: 'invalid', not_reproduced: 'not reproduced',
};
export const verdictLabel = (v: Verdict | string): string => (VERDICT_LABEL as Record<string, string>)[v] ?? String(v);

const plain = (x: number) => (Number.isInteger(x) ? x.toFixed(1) : String(x));
/** the task's decision rule as a sentence */
export function ruleInWords(task: Task): string {
  const { min_effect, se_multiple } = task.protocol, { unit, higher_better } = task.metric;
  const eff = plain(min_effect) + (unit ? ` ${unit}` : '');
  const dir = higher_better ? 'gain over' : 'reduction from';
  const lower = higher_better ? '' : ' (lower is better, so a gain is a decrease)';
  return `An attempt holds if its ${dir} its parent on the hidden seeds is at least ${eff} and more than ${String(se_multiple)} standard errors${lower}.`;
}

// ------------------------------------------------------------------ frontier
/** the check that decided an attempt: the earliest `holds` check by a listed verifier */
export function decidingCheck(a: AttemptRow): CheckRow | null {
  let best: CheckRow | null = null;
  for (const c of a.checks) if (c.listed && c.check.verdict === 'holds' && (!best || c.check.created_unix < best.check.created_unix)) best = c;
  return best;
}
/** the check a row's hidden gain is read from: the deciding one, else the latest listed one, else null */
export function shownCheck(a: AttemptRow): CheckRow | null {
  const d = decidingCheck(a); if (d) return d;
  let last: CheckRow | null = null;
  for (const c of a.checks) if (c.listed && (!last || c.check.created_unix >= last.check.created_unix)) last = c;
  return last;
}
export interface FrontierPoint { label: string; score: number; run: string | null }
/** verified score along the accepted chain, baseline first (run null) */
export function frontierSeries(d: TrialDetail): FrontierPoint[] {
  const out: FrontierPoint[] = [{ label: 'baseline', score: mean(d.task.baseline.dev_scores), run: null }];
  const by = new Map(d.attempts.map((a) => [a.run, a] as const));
  for (const run of d.frontier) {
    const a = by.get(run); if (!a) continue;
    const c = decidingCheck(a); if (!c) continue;
    out.push({ label: a.attempt.title, score: mean(c.check.hidden.scores), run });
  }
  return out;
}

/** attempts in display order: the frontier in chain order, then the rest newest first */
export function sortedAttempts(d: TrialDetail): AttemptRow[] {
  const pos = new Map(d.frontier.map((r, i) => [r, i] as const));
  return [...d.attempts].sort((a, b) => {
    const pa = pos.get(a.run), pb = pos.get(b.run);
    if (pa != null && pb != null) return pa - pb;
    if (pa != null) return -1;
    if (pb != null) return 1;
    return b.attempt.created_unix - a.attempt.created_unix;
  });
}

// ------------------------------------------------------------------ "Try it"
export interface TryLine { text: string; comingSoon: boolean }
/** the lines of the Try it box. Shell-safe by construction only for values the server validated; the
 *  view shows them as text and never runs them, but a value with whitespace or shell syntax is quoted. */
const q = (s: string) => (/^[A-Za-z0-9_@%+=:,./-]+$/.test(s) ? s : `'${s.replace(/'/g, `'\\''`)}'`);
export function tryItCommands(task: Task): TryLine[] {
  const p = task.package;
  return [
    { text: `git clone ${q(p.repo)} modgrad-trial`, comingSoon: false },
    { text: `cd modgrad-trial && git checkout ${q(p.commit)}`, comingSoon: false },
    { text: `cd ${q(p.path)}`, comingSoon: false },
    { text: '# run the evaluator on the dev seeds', comingSoon: true },
    { text: '# submit: modgrad trial attempt …', comingSoon: true },
  ];
}

/** a commit shown short */
export const shortCommit = (c: string): string => c.slice(0, 8);
