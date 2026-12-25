---
title: Results
section: Research
order: 20
description: A dated log of the pre-registered tests behind modgrad's claims, newest first, with the verdict each test recorded (YES, NO, INCONCLUSIVE, VOID, or a test's own label), the deciding numbers, and what each one does and does not show.
---

# Results

Newest first. These are the tests behind this site's claims, not every experiment we
have run; more work (memory riders, recall, probes) is recorded in the SDK's research
ledger. Each test here was pre-registered (question, metric, the bar for YES and our
prediction, written down before it ran) unless its entry says otherwise, and has its
verdict as recorded. Code lives in [rotkonetworks/modgrad](https://github.com/rotkonetworks/modgrad).

## Summary

| date | test | question | verdict |
|---|---|---|---|
| 2026-12-20 | [EM-0](/research/em0-felt-episodic) | Two-tier felt episodic memory (`Ctm<CmmMemory>` + `FeltEpisodicMemory` + `modgrad-mouth`, 3 seeds) | **PASS** (Q1–Q3), **NO BENEFIT** (Q4) |
| 2026-12-17 | [Warlok CMM](/research/warlok-cmm) | *(exploratory, not pre-registered)* CMM at 20–60 Hz RL: 39 ablations, GLM-5/Kimi K3, 84-entrant ladder, frozen-LM bridge | **EXPLORATORY** (1-seed arms) |
| 2026-11-04 | CMM-repro | Does `modgrad-ctm`'s CMM reproduce the CMM paper on sort length-generalisation and recall? | **NOT REPRODUCED** (sort **PASS**, recall **FAIL**) |
| 2026-11-02 | T-sink | Is the chess CTM's sink coordinate an artifact a normalisation removes? | **NO** |
| 2026-11-02 | SM | Do ticks pay in memory laid out on a 2D sheet? | **INCONCLUSIVE** (untested: no arm learned the training task) |
| 2026-11-01 | M3d | Is the CTM as good a memory key as an MLP? | **NO** (claim 1) |
| 2026-11-01 | T-offramp | Do new facts land on units that already know the entity? | **INCONCLUSIVE** |
| 2026-11-01 | T-growth2 | Do neurons grow toward related inputs? (longer run) | **NO** |
| 2026-11-01 | T-growth | Do neurons grow toward related inputs? | **NO** |
| 2026-11-01 | M3c | Does a learned key recall games from distant positions? | **YES** |
| 2026-11-01 | M-cmp2 | Does a flat CTM with a shared encoder match the spatial CTM on mazes? | **NO** |
| 2026-10-31 | M-cmp | Does the flat-token CTM match the spatial CTM on mazes? | **NO** |
| 2026-10-31 | M3b | Does any memory beat raw boards at a fixed byte budget? | **NO** |
| 2026-10-31 | M3a | Are the chess-recall baselines sound? | **VALID** |
| 2026-10-31 | E2 | Do more ticks help behaviour cloning? | **NO** |
| 2026-10-31 | E1 | Does the brain's memory improve a language model's answers over BM25? | **VOID** |
| 2026-10-31 | G1 | Do n-gram hints help a small GPT? | G1a **NO**, G1b **YES** |
| 2026-10-21 to 10-30 | C-series | Do extra ticks pay on two-hop recall? | mostly **NO** |
| 2026-10-10 | S2 (spatial maze CTM) | Does a spatial CTM reach a decent maze level? | **DECENT** (the bar's level) |
| 2026-10-10 | Graph vs block | Does a graph of CTM blocks beat one block? | **no difference** |

## Continuous Memory Machines

**EM-0, two-tier felt episodic memory (2026-12-20): PASS (Q1–Q3), NO BENEFIT (Q4).**
Pre-registered 3-seed test (`seeds = 0, 1, 2`, AMD RX 7600M XT) of `Ctm<CmmMemory>` archiving pure latent `ExperienceSnapshot`s (zero raw obs, zero labels inside `tokens`) into `FeltEpisodicMemory`, decoded through `modgrad-mouth` (`GatedXAttn`) by frozen `SmolLM2-360M-Instruct` over byte-for-byte identical prompts. **Q1 PASS:** `ARCHIVE-FELT@m2.0` `Δ_swap = +0.6032 ± 0.1928 nats`, counterfactual swap accuracy **78.8 ± 7.8%**. **Q2 PASS:** **+30.8 ± 4.4 pp** over `LIVE-CMM` (`47.9 ± 3.6%`) after 8 mixed distractors. **Q3 PASS:** **100.0%** vs **0.0%** FIFO at `m = 2.0` (`+78.8 ± 7.8 pp`), and **50.0%** vs **0.0%** at stress budget `m = 1.5` (`+42.5 ± 3.8 pp`). **Q4 (descriptive): NO BENEFIT** — inference-only `consolidate_reverse` trailed `ARCHIVE-FELT-NC@m2.0` (`82.5 ± 4.5%`) by `-0.0728 ± 0.0058 nats` `Δ_swap`. Full tables and closed-template overfitting caveats: [EM-0 Felt episodic memory](/research/em0-felt-episodic).

**CMM-repro, synthetic paper reproduction (2026-11-04): NOT REPRODUCED (sort-lg PASS, recall FAIL).**
Pre-registered reproduction of Regan et al. (arXiv 2610.07907), 3 seeds each, matched parameter budgets (`60K` sort-lg, `500K` recall).
- *Sort length-generalisation (`n = 50`, secondary):* **PASS.** CMM reached **74.9 ± 1.7%** bit accuracy vs plain CTM **70.6 ± 3.1%** (+4.3 points, ahead in all 3 seeds) and `CTM-Ext.` **59.2 ± 1.1%** (bar: CMM ≥ 65% and +2 points over best comparator).
- *Associative recall (primary):* **FAIL.** CMM matched the paper's bit accuracy (**99.95%**, mean BCE `2.65e-3`), but plain CTM also solved it (**99.93%**, mean BCE `2.61e-3`, ratio `1.02` vs bar `≤ 0.1`), and `CTM-Ext.` reached `99.99%` (`5.35e-4`). The gap vanished on the baseline side, not the CMM side. Source: `docs/design/cmm-repro.md`.

**Warlok CMM, 20–60 Hz real-time RL & frozen-LM bridge (2026-12-17): EXPLORATORY (not pre-registered).**
Exploratory evaluation of `modgrad-ctm`'s CMM core in `warlok-sim` across 39 single-seed 16-iter PPO ablation arms (`13 + 18 + 8`, 192 held-out rounds per arm), a connected 84-entrant 6,600-round Plackett-Luce tournament, and a `modgrad-mouth` `GatedXAttn` bridge to frozen `SmolLM2-360M-Instruct`. Removing `TailRL` from signed PPO GAE gave an 11–18× lift; inter-round shop-phase consolidation (`v4_shop_dream`, `23.44%` vs `Big160-v2`, `0 µs` combat overhead) beat mid-combat ticking (`k=4`, `15.62%`), GLM-5 `SimpleGDN` (`6.25%`) and Per-Head Muon Split (`5.21%`), and Kimi K3 `KDA` (`9.90%`), `SiTU-GLU` (`12.50%`), `AttnRes` (`8.85%`), and Gated Attention (`8.85%`). Feeding only 16 internal CMM state vectors into frozen `SmolLM2-360M` yielded `ΔNLL = +3.0873 nats` (`21.9×` ppl drop) and `75.7%` counterfactual brain-swap accuracy on identical prompts (dropping to `57.5%` zero-shot 5 self-play generations later). Full tables, caveats, and raw CSV links: [CMM at 20–60 Hz (Warlok)](/research/warlok-cmm) (live browser match vs top CMM: [warlok.xyz/?boss=cmm](https://warlok.xyz/?boss=cmm)).

## Mazes

**S2, spatial maze CTM (2026-10-10): DECENT.** A CTM on the pixel lattice (one block,
weights shared per pixel, 27.5k parameters), trained only on 10,000 11×11 mazes,
predicts the path mask; the route is walked from the start on the mask alone and
checked by the maze rules. This is an easier formulation than the CTM paper's maze
task: a per-square path mask learned from a label on every square, not a route
written out as moves. Bar: walk-solve at the registered budget of 4 ticks per side
≥ 90% at 11×11 and ≥ 70% at 17×17. Result over 3 seeds: **99.4 ± 0.8% (11×11),
96.6 ± 1.5% (17×17)**. On mazes of any distance at 4 ticks per side, 25×25 88.8% and
33×33 76.6%; at 160 ticks, the most we tested, 93.4% and 81.4%.
The pre-registered comparator, a DeepThinking-style recurrent network that is not a
CTM (`maze_dt`), also solves 11×11: 100.0% exact mask at 4 ticks per side (17×17
99.7%). On the larger mazes it marks the exact path in 66.6% of 25×25 and 37.2% of
33×33, against S2's 71.4% and 49.6% (3-seed means, exact mask; sources: the S2
pre-registration and `docs/design/maze-flat-vs-spatial.md`). The CTM's edge is on
sizes it did not train on.
On mazes larger than the training size, solve rate rises with ticks past the 40 it
trained with. Up to 17×17 it levels off at about 4 to 5 ticks per side length
(13×13: 98.7% from 52 to 160 ticks; 15×15: 98.4% at 80, 98.3% at 160); from 21×21 up
it is still rising at 160 ticks, the most tested (21×21: 72.9% at 40, 96.3% at 160).
At 11×11 it is flat (99.5% at 40, 99.4% from 44 to 160).

**M-cmp, flat-token CTM (2026-10-31): NO.** The same mazes and parameter count
(28,120 vs 27,522), but the CTM reads a flat token sequence with a learned position
table and predicts one move at a time. Walk-solve: **2.7% (11×11), 0.3% (17×17)**,
against a bar of S2 minus 5 points. 62% of its parameters were the position table,
and it was far from converged at S2's step count. The NO is for this recipe at this
budget.

**M-cmp2, shared local encoder (2026-11-01): NO.** The flat-token design again, but
with a convolutional encoder shared across positions and no position table (27,252
parameters, with the freed budget moved into a core twice as wide). Walk-solve:
**53.5% (11×11), 34.6% (17×17)**; the bar was 89.4 at 11×11. Removing the table and
widening the core together gained +51 points at 11×11; this test does not separate
the two. A single flat core still does not match a CTM spread over the lattice:
87.5% per-move accuracy compounds over a walk.

## One block or a graph

**Graph vs block (2026-10-10): no difference.** Pre-registration and result in one
commit. A task with two streams (parity of
fixed bits and recall of a delayed symbol), a graph of 3 CTM blocks against one
block with at least its parameters, 3 seeds. Version 1: graph 96.5 ± 4.5, block
99.8 ± 0.3. Version 2 (harder): graph 23.4 ± 2.9, block 20.5 ± 7.0. Decision: the
single block is the model; a graph is used only if it wins a new pre-registered
comparison. The SDK README's 21×21 maze result favouring an 8-region graph predates
the fixes for two training bugs; see [known issues](/docs/sdk#known-issues-in-the-published-code).

## Ticks

**SM, spatial memory (2026-11-02): INCONCLUSIVE, and the idea is untested.** Can
ticks pay in memory if the memory has geography? Each episode writes 24 facts onto a
2D sheet so that linked facts sit side by side, and a spatial CTM follows a chain of
links cell by cell, as the maze CTM spreads along a path. Bar: beat a flat reader by
10 points at 3 hops (never trained) in every seed, and gain 5 points from 6 to 24
ticks. Result: +7.2, +7.4 and +9.4 points over the flat reader (but the flat reader
scored below what the chain-end flag alone gives; against that floor the spatial reader
is only about +5), and fewer points with
more ticks (−10.7, −5.0, −1.1), so INCONCLUSIVE by the rule. But no arm learned the
1-2 hop training task (training accuracy 0.22 to 0.40), so the hypothesis was not
tested, and more ticks lowered accuracy in every spatial arm. Two changes to the
link predictor (its learning rate and the form of its score) were made after a
failed sanity run and before the real one; they are recorded with the result.
The design departed from the maze recipe it was meant to copy: it read only the
last tick, and it made the model count hop pulses. A corrected test (SM2) is
pre-registered and on hold until our reproductions of the Continuous Thought Machine and Continuous Memory Machine papers pass.

**E2, more ticks in behaviour cloning (2026-10-31): NO.** A CTM learns chess moves
from a greedy one-ply teacher, 3 seeds. Read at tick 8 it matches the teacher more
often than the same model read at tick 1 (+0.079), but against a model trained for
one tick, 8 ticks match only slightly more often (+0.018) and do not play better
against a random player (−0.018; the bar was +0.03). Ticks 1 to 7 of the 8-tick
model were never trained, which makes the first comparison unfair.

**C-series, two-hop recall (2026-10-21 to 2026-10-30): mostly NO.** Can a reader
that ticks chase a two-hop question through stored lines: find the first line,
follow its name to the second? The extra ticks rarely paid. Examples: C25b, the ticking chain 19.6 vs a one-tick reader 19.2;
C26, ticks did not improve a language model's answers (22.3 vs 21.9, BM25 21.1);
C31, the last of the series, found neither a two-layer transformer reader (66.8)
nor the ticking chain (67.3) beat one CTM tick on the trained store (71.1). Where
chaining did work (C27f, 98.0 at 4 ticks, 4 of 4 seeds), it relied on a hard rule:
snapping to the top line's name and masking lines already visited.

## Memory: recalling chess games (the M3 "Carlsen test")

Given a position, recall the game: white, black, date, event, the next move, the
result. Data: Lichess games from 2013-01. Cues are the exact stored position, a
`near` position 1 to 4 plies away, a `far` position 15 to 30 plies away (from M3c),
a `novel` position from an unstored game, or a `shuffled` one.

**M3a, baselines (2026-10-31): VALID.** The baselines pass their checks. A
nearest-board search over the stored anchor positions (about 12 per game)
identifies white from a `near` cue 0.987 of the time at 1,000 games and 0.945 at
100,000: raw square-by-square similarity is a strong baseline.

**M3b, fixed byte budget (2026-10-31): NO.** At 32 or 128 bytes per game, no
compressed memory (random 64-bit sketches, k-winners-take-all episodic codes,
hashed chunks) beat simply keeping a few raw boards per game, at any of the four
(store size, budget) cells. Hashed chunks were worst (0.16 to 0.31 identity on
`near` cues).

**M3c, a learned key (2026-11-01): YES.** A small MLP trained contrastively to map
positions of the same game to nearby 64-bit codes beats the raw-board store on
`far` cues by **+0.32 to +0.49** identity accuracy at every cell, and loses nothing
on `near` cues. At 32 bytes per game, far-cue identity is 0.866 (10,000 stored
games) and 0.745 (100,000) for the learned key, 0.595 and 0.484 for random 64-bit
codes with the same anchors, and 0.379 and 0.278 for raw boards (chance 0.125).
Part of the far-cue margin comes from storage layout: the learned key keeps codes for
more anchors per game (4 or 16) than the raw store keeps boards (1 or 4), and a
random-code store with the same anchors gains +0.12 to +0.22 on its own; the effect
of training alone is +0.20 to +0.27, still above the 0.05 bar at every cell. A
second training seed, run after the verdict, gives the same result (seeds
within 0.023).
Strong players recall real positions far better than shuffled ones; the learned key
separates real from shuffled positions no better than raw boards do.

**M3d, the CTM as the key (2026-11-01): NO on the main claim.** The same training,
with a CTM (4 ticks, 200,144 parameters) in place of the MLP (426,560). It beats the
raw-board store and the random sketches on `far` cues, but is **0.075 to 0.122 below
the MLP** (the bar was within 0.05). Its tick-4 code beats its tick-1 code by +0.31
to +0.41 (claim 2, recorded YES with this caveat), but the code head was trained on tick 4 only, so that does not show that
thinking helps. One training seed.

## Memory in a language model

**E1, memory to answers (2026-10-31): VOID.** Does the brain's memory of notes
give a frozen language model better answers to two-hop questions than BM25
retrieval? The run is void by its own sanity rule: given the gold lines, the model
scored 67.8% on multiple choice, under the required 70. Reported only descriptively:
brain 52.8 vs BM25 47.3 (+5.5, 3 of 4 seeds).

**G1, n-gram hints (2026-10-31, one seed each).** A 61M-parameter GPT trained on
CPU on 72M tokens. G1a, "the plain stack reaches validation loss 4.20": **NO**
(4.369). G1b, "hints from n-gram matches in a 4-billion-token index help": **YES**,
validation loss 4.154 with hints vs 4.369 without (bar −0.05), lower at every eval.

**T-offramp (2026-11-01): INCONCLUSIVE.** When 64 new facts about known entities are
written into the plastic weights of a language model, are the most-changed units the ones that
already respond to that entity? Enrichment over a random-fact control: **2.58×**
(95% CI 2.16 to 3.02); the bar was ≥ 3× for YES and < 1.5× for NO. Synthetic names
(a pre-registered secondary arm) gave the same 2.57×, so the effect may not depend on
prior knowledge; that arm is VOID under the primary rule (8 of 64 writes hit the step
cap) and is reported as the registered secondary.

## How networks grow

Three tests of claims from an outside hypothesis (N. Cammarata, *Neural Networks Are
Already Clean*, Goodfire 2026): two of whether a neuron grows outward from what it
already responds to, and one of whether the chess CTM's sink coordinate is an
artifact. The research note [Is a recurrent network already clean?](/research/already-clean)
reads these together with M-cmp2, M3c, M3d and T-offramp, with figures.

**T-sink (2026-11-02): NO.** In the chess CTM of T-growth2, one coordinate of the
state carries a large share of its squared activity. Is it an artifact that a
normalisation removes? The arm adds a parameter-free LayerNorm on the CTM state,
with the T-growth2 runs as the baseline. NO if the sink is at least as large as the
baseline's in 2 or more seeds, or above 30% in any. Result: the sink grew in all 3 seeds (**19.5 / 10.7 / 15.5% →
27.0 / 15.6 / 28.8%**); in seed 0 it is the same neuron, n23, still a game-phase
unit. Move match held, and rose slightly (+0.7 to +0.8 points); the share of neurons
passing the growth test did not change (±0.8 points).

**T-growth (2026-11-01): NO.** During chess behaviour cloning, for each of 128
neurons, are the new members of its top-64 inputs closer to its old ones than a
shuffled-neuron control? Bar: YES in ≥ 80% of neurons, NO at ≤ 50%. Result:
**50.0%** (seed 0), 50.0% and 46.9% on seeds 1 and 2. The direction is consistent
but small.

**T-growth2 (2026-11-01): NO.** The same with a longer run (48,000 steps) and a
board-based similarity: **40.6%**, then 37.5% and 38.3%. Under a game-phase measure,
62 to 68% of neurons pass, which the pre-registered rule does not count.
