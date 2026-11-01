---
title: Overview
section: Research
order: 10
description: What modgrad's research is: Continuous Thought Machines in Rust, memory that a small recurrent model can use, and pre-registered tests whose verdicts we publish as recorded. Current status, as of 2026-11-01.
---

# Research

modgrad started as research on **Continuous Thought Machines** (CTMs), the
recurrent architecture from Sakana AI
([Darlow et al., arXiv 2505.05522](https://arxiv.org/abs/2505.05522)) that thinks
over internal ticks instead of stacked layers. The CTM is their design; we ported it
to Rust and build on it. The [Rust SDK](/docs/sdk) is the code, and
[app.modgrad.com](/docs/quickstart) is where we watch the runs.

## The question

Can a small recurrent model think for longer on a hard input, and keep and use
memories of what it has seen, in a way that a measurement can confirm? We work on
two fronts:

- **Ticks**: does running the CTM for more ticks buy better answers than one tick,
  on tasks where a shallow circuit cannot just fit the targets?
- **Memory**: identity, time and place. Given a cue (a chess position, a fact), can
  the model recall where it came from, and does a learned memory beat simple
  baselines at the same storage budget?

## How we test

Each test is written down before its code runs: the question, the arms, the
metric, the number that decides YES or NO, and our own prediction. Then it runs,
on 1 to 4 seeds (most often 3), with held-out data disjoint from training, and the
verdict is recorded as it came out: usually YES, NO, INCONCLUSIVE, or VOID when a
sanity check fails; a few tests use their own pre-registered labels, such as DECENT
or VALID.
Most of our recent verdicts are NO, and we publish those too.

## Status (2026-11-01)

- **Mazes.** A CTM that reads the maze as a pixel lattice (27.5k parameters)
  walk-solves 99.4% of held-out 11×11 mazes and 96.6% of 17×17 mazes, trained on
  11×11 only. A CTM that reads the maze as a flat token sequence does not come close
  at the same size (2.7%; 53.5% with a shared local encoder).
- **One block or many.** A graph of CTM blocks did no better than one block at
  matched parameters, so new work uses one block.
- **Do more ticks help?** Not yet shown. Eight ticks did not beat one tick at
  behaviour cloning a chess teacher, and in a series of two-hop recall tests the
  extra ticks did not pay.
- **Memory.** On recalling chess games from positions, a learned contrastive key
  beats raw-board and random-code stores on distant cues (by +0.20 to +0.27 over a
  random-code store with the same anchors); a CTM used as that key is
  better than designed codes but worse than a plain MLP.
- **How networks grow.** Two tests of whether a neuron's new top inputs are close to
  its old ones during training both came out NO.

Every number above, with its date and verdict: [results](/research/results).

## What is published

The SDK on GitHub is the public `main` branch from 2026-07-01. The experiments in the
results log ran on our development branch, which is not published yet; see
[the SDK overview](/docs/sdk#what-is-published).
