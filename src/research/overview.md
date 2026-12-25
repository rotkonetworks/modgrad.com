---
title: Overview
section: Research
order: 10
description: What modgrad's research is: Continuous Thought Machines in Rust, memory that a small recurrent model can use, and pre-registered tests whose verdicts we publish as recorded.
---

# Research

modgrad started as research on **Continuous Thought Machines** (CTMs), Sakana AI's
recurrent architecture
([Darlow et al., arXiv 2505.05522](https://arxiv.org/abs/2505.05522)) that thinks
over internal ticks instead of stacked layers. We ported it to Rust and build on it.
We watch the runs on [app.modgrad.com](/docs/quickstart); the code is the
[Rust SDK](/docs/sdk).

## The question

Can a small recurrent model think longer on a hard input, and keep and use
memories of what it has seen, measurably?

- **Ticks**: do more ticks give better answers than one, on tasks a shallow circuit
  cannot just fit?
- **Memory**: identity, time and place. Given a cue (a chess position, a fact), can
  the model recall where it came from, and does a learned memory beat simple
  baselines at the same storage budget?

## How we test

Each test is written down before it runs: the question, the arms, the metric, the
number that decides YES or NO, and our prediction. It runs on 1 to 4 seeds (usually
3) with held-out data, and the verdict is recorded as it came out: YES, NO,
INCONCLUSIVE, VOID when a sanity check fails, or a test's own label such as DECENT.
Most recent verdicts are NO, and we publish those too.

## Status

- **Mazes.** A CTM that reads the maze as a pixel lattice (27.5k parameters)
  walk-solves 99.4% of held-out 11×11 mazes and 96.6% of 17×17 mazes, trained on
  11×11 only. It predicts a per-square path mask, an easier task than the CTM
  paper's route output, and a recurrent network that is not a CTM also solves
  11×11; the CTM's edge is on larger mazes. A CTM that reads the maze as a flat token sequence does not come close
  at the same size (2.7%; 53.5% with a shared local encoder).
- **One block or many.** A graph of CTM blocks did no better than one block at
  matched parameters, so new work uses one block.
- **Do more ticks help?** On mazes, yes: given more ticks at test time than it
  trained with, the 11×11 maze CTM solves more of the larger mazes (21×21: 72.9% at
  40 ticks, 96.3% at 160, the most we tested). Elsewhere mostly no: eight ticks did not beat one at
  behaviour cloning a chess teacher, and extra ticks rarely paid in the two-hop
  recall tests. A first test of memory laid out on a 2D sheet, so that a CTM could
  follow links cell by cell as it does on a maze, did not learn its training task,
  so it said nothing either way; a corrected test is pre-registered.
- **Memory.** On recalling chess games from positions, a learned contrastive key
  beats raw-board and random-code stores on distant cues (by +0.20 to +0.27 over a
  random-code store with the same anchors). A CTM as that key beats designed codes
  but not a plain MLP.
- **How networks grow.** Two tests of whether a neuron's new top inputs are close to
  its old ones both came out NO. A normalisation meant to remove the chess CTM's sink
  coordinate made it larger instead (NO): the sink is a real unit. The note
  [Is a recurrent network already clean?](/research/already-clean) puts these and the
  other tests of the same outside hypothesis side by side, with figures.
- **Continuous Memory Machines (CMM) & Felt Episodic Memory.** In our pre-registered synthetic reproduction
  (2026-11-04), `modgrad-ctm`'s CMM passed sort length-generalisation (`74.9%` vs
  `70.6%` for plain CTM at `n = 50`, 3 seeds) and failed associative recall as a
  comparative claim because plain CTM tied it (`99.93%` vs `99.95%`). In an
  exploratory real-time RL study in Warlok (`20–60 Hz`, 39 single-seed ablation arms,
  an 84-entrant Plackett-Luce ladder, and a frozen `SmolLM2-360M` bridge reading pure
  111 KB CMM state), explicit Matrix LTM + inter-round shop-phase dreaming beat
  mid-combat inner ticks, linear delta recurrences (`SimpleGDN`, `KDA`), and Per-Head
  Muon Split; see [CMM at 20–60 Hz (Warlok)](/research/warlok-cmm) or
  [play live against the top CMM in Warlok](https://warlok.xyz/?boss=cmm).
  In our pre-registered 3-seed [EM-0 felt episodic memory test](/research/em0-felt-episodic)
  (2026-12-20), archiving pure latent `Ctm<CmmMemory>` snapshots into
  `FeltEpisodicMemory` passed Q1–Q3 (`100%` exact felt recall vs `0%` FIFO,
  `+30.8 pp` over live CMM after 8 mixed distractors, `78.8%` counterfactual swap
  accuracy through frozen `SmolLM2-360M`), while inference-only consolidation showed
  no benefit (Q4).

Every number above, with its date and verdict: [results](/research/results).
