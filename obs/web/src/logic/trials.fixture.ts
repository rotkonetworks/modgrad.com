// Sample data for the trials views, used ONLY when the URL hash has fixture=1 (logic/trialsData.ts imports
// this module dynamically, so it is not in the main bundle). Shapes per docs/design/trials.md; the hidden
// score vectors are the design appendix's.
import type { AttemptRow, Check, CheckRow, GainSe, TaskSummary, TrialDetail, TrialsList, Verdict } from '@/logic/trials';

/** paired gain and s.e. (higher is better; sample sd, n - 1) */
function paired(scores: number[], parent: number[]): GainSe {
  const d = scores.map((x, i) => x - parent[i]), n = d.length, m = d.reduce((a, b) => a + b, 0) / n;
  const sd = Math.sqrt(d.reduce((s, x) => s + (x - m) ** 2, 0) / (n - 1));
  return { gain: m, se: sd / Math.sqrt(n) };
}

const T0 = 1_794_000_000; // 2026-11-07
const TASK = 'rotko/ngram-order';
const HEX40 = (s: string) => s.repeat(40).slice(0, 40);
const HEX64 = (s: string) => s.repeat(64).slice(0, 64);
const DIGEST = (s: string) => 'sha256:' + HEX64(s);
const BASE = [83.1, 84.0, 83.5, 84.2, 83.9];
const PARENT_HIDDEN = [83.4, 83.8, 83.3, 84.5, 83.7];

const check = (n: number, attempt: string, scores: number[], parent: number[], verdict: Verdict, t: number, notes = '', flags: Partial<Check> = {}): Check => ({
  trial_schema: 1, kind: 'check', task: TASK, attempt,
  surface_ok: true, sealed_ok: true, budget_ok: true, dev_digest_match: true, ...flags,
  hidden: { scores, parent_scores: parent }, verdict, notes, created_unix: t + n,
});
const row = (run: string, author: string | null, listed: boolean, c: Check): CheckRow => ({ run, author, listed, check: c, hidden: paired(c.hidden.scores, c.hidden.parent_scores) });

const A1 = 'ada-lab/attempt.ngram-order.1', A2 = 'grace-h/attempt.ngram-order.1', A3 = 'ada-lab/attempt.ngram-order.2';
const A1_DEV = [85.0, 86.1, 85.4, 86.0, 85.9];
const A1_HID = [85.2, 85.9, 85.1, 86.3, 85.6];
const A3_DEV = [86.9, 87.6, 86.8, 88.0, 87.3];

const attempts: AttemptRow[] = [
  {
    run: A1, author: 'ada-lab', status: 'accepted', dev: paired(A1_DEV, BASE),
    attempt: {
      trial_schema: 1, kind: 'attempt', task: TASK, parent: 'baseline', title: 'Interpolate orders 3 to 5 with learned weights',
      rationale: 'Back off smoothly instead of switching order at a hard count threshold.', predicted_gain: 2.0,
      source: { repo: 'https://example.org/ada-lab/ngram-order.git', commit: HEX40('a1') }, patch_sha256: HEX64('a1b2'),
      dev: { scores: A1_DEV, parent_scores: BASE, rows_digest: DIGEST('c3') }, created_unix: T0 + 3600,
    },
    checks: [row('rotko-verify/check.ngram-order.1', 'rotko-verify', true, check(1, A1, A1_HID, PARENT_HIDDEN, 'holds', T0 + 7200))],
  },
  {
    run: A2, author: 'grace-h', status: 'rejected', dev: paired([83.9, 84.3, 83.7, 84.6, 84.0], BASE),
    attempt: {
      trial_schema: 1, kind: 'attempt', task: TASK, parent: 'baseline', title: 'Larger hash table',
      rationale: 'Fewer collisions should help rare contexts.', predicted_gain: 1.5,
      source: { repo: 'https://example.org/grace-h/ngram-order.git', commit: HEX40('b2') }, patch_sha256: HEX64('d4e5'),
      dev: { scores: [83.9, 84.3, 83.7, 84.6, 84.0], parent_scores: BASE, rows_digest: DIGEST('e5') }, created_unix: T0 + 5400,
    },
    checks: [row('rotko-verify/check.ngram-order.2', 'rotko-verify', true,
      check(2, A2, [84.0, 84.1, 83.2, 84.9, 83.5], PARENT_HIDDEN, 'fails', T0 + 9000, 'Gain 0.20 is below the 1.0 % minimum effect.'))],
  },
  {
    run: A3, author: null, status: 'open', dev: paired(A3_DEV, A1_DEV),
    attempt: {
      trial_schema: 1, kind: 'attempt', task: TASK, parent: A1, title: 'Add a recency cache on top of the interpolation',
      rationale: 'Recent tokens repeat; a small cache catches them.', predicted_gain: 1.2,
      source: { repo: 'http://example.org/anon/ngram-order.git', commit: HEX40('c3') }, patch_sha256: HEX64('f6a7'),
      dev: { scores: A3_DEV, parent_scores: A1_DEV, rows_digest: DIGEST('a7') }, created_unix: T0 + 20000,
    },
    checks: [row('anon-check/check.ngram-order.1', 'anon-check', false,
      check(3, A3, [86.3, 87.0, 86.2, 87.4, 86.7], A1_HID, 'holds', T0 + 26000, 'Replicated on my machine; not a listed verifier.'))],
  },
];

export const fixtureDetail: TrialDetail = {
  author: 'rotko',
  frontier: [A1],
  attempts,
  task: {
    trial_schema: 1, kind: 'task', slug: 'ngram-order', title: 'Order selection in a small n-gram language model',
    summary: 'Raise next-token accuracy of a byte-level n-gram model under a fixed training budget by changing one source file.',
    metric: { name: 'next-token accuracy', unit: '%', higher_better: true },
    package: {
      repo: 'https://example.org/rotko/trials.git', commit: HEX40('9f3a'), path: 'trials/ngram-order',
      surface: ['program/src/lib.rs'], sealed: [{ path: 'harness/src/lib.rs', sha256: HEX64('5d') }],
    },
    budget: { wall_seconds: 120, max_params: 2_000_000 },
    protocol: { dev_seeds: [1, 2, 3, 4, 5], hidden_seeds: 5, min_effect: 1.0, se_multiple: 2.0 },
    baseline: { dev_scores: BASE, rows_digest: DIGEST('7b') },
    verifiers: ['rotko-verify'], created_unix: T0,
  },
};

const task = fixtureDetail.task;
const base = BASE.reduce((a, b) => a + b, 0) / BASE.length;
const front = A1_HID.reduce((a, b) => a + b, 0) / A1_HID.length;
const summary: TaskSummary = {
  id: TASK, title: task.title, summary: task.summary, metric: task.metric, author: 'rotko',
  attempts: attempts.length, accepted: 1, frontier_score: front, baseline_score: base, last_unix: T0 + 26000,
};
const second: TaskSummary = {
  id: 'rotko/lr-schedule', title: 'Learning-rate schedule for a tiny transformer', summary: 'Lower the validation loss of a fixed 200k-parameter model by changing only the schedule. ' + 'A longer summary makes sure the list clamps it to a few lines instead of growing the row. '.repeat(3),
  metric: { name: 'validation loss', unit: 'nats', higher_better: false }, author: null,
  attempts: 0, accepted: 0, frontier_score: null, baseline_score: 2.41, last_unix: null,
};
export const fixtureList: TrialsList = { tasks: [summary, second] };
export const FIXTURE_TASK_ID = TASK;
