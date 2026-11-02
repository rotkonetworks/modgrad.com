---
title: Is a recurrent network already clean?
section: Research
order: 15
description: Pre-registered tests of a working hypothesis. We took the claims of "Neural Networks Are Already Clean" (Cammarata, Goodfire 2026) to small recurrent models and wrote down the bar before each run. One test passed, one is inconclusive, five came out NO.
---

# Is a recurrent network already clean?

*Pre-registered tests of a working hypothesis. modgrad, 2026-11-02.*

Nick Cammarata's essay [*Neural Networks Are Already Clean*](https://already-clean.goodfire.com/)
(Goodfire, 2026) argues that most of what looks messy inside a neural network is
ordinary generalization seen through weak tools, not features packed into the same
neurons by superposition. The essay calls itself a working hypothesis and puts its
confidence at about 85%. It is worth reading in full; we do not summarize its
evidence here.

We build Continuous Thought Machines (CTMs), a recurrent architecture that thinks over
internal ticks. If the essay is right, it changes how we should build and read them. So
we wrote its claims down as our own design rules, and for each rule that could be
wrong we pre-registered a test: the question, the measure, the bar for YES and for
NO, and our prediction, all committed before the run. This page reports what came
out, as recorded.

**In short.** Seven tests. One passed: a memory key learned for its readers beats
designed ones (M3c). One is inconclusive: new facts land on units that already respond
to the entity, but a made-up name does the same (T-offramp). Five came out NO. One of
those moved 51 points in the essay's direction but missed its bar: a shared encoder,
with the freed budget spent on a wider core, mostly repairs a broken maze model (M-cmp2).
A normalisation change meant to remove the chess CTM's sink coordinate made it larger
in every seed (T-sink): this normalisation does not remove it, so the sink looks like a unit the network uses.
The CTM as a memory key fell short of a plain MLP (M3d). And in two training runs, neurons did not measurably grow outward from
what they already respond to (T-growth, T-growth2); what locality we found follows the
phase of the game.

**What this is not.** Every test here is on small models, most of them young: chess
CTMs with 128 neurons, maze models of about 27,000 parameters, memory encoders under
half a million, and one 360M language model. The essay's
evidence comes from vision models from 92k parameters up to DINOv2, and from large
language models, all trained on large data. A NO here says our measure did not
find the effect at our scale. It does not refute the essay.

## The claims we took on

We distilled the essay into seven claims. Four of them led to tests here:

| claim (our paraphrase) | test | verdict |
|---|---|---|
| Architecture and tools decide what looks messy | M-cmp2, T-sink | **NO** (right direction), **NO** |
| Useful groupings are grown for the readers that use them | M3c | **YES** |
| …and a CTM can be the thing that grows them | M3d | **NO** |
| A neuron grows outward from what it already does (recursive generalization) | T-growth, T-growth2 | **NO**, **NO** |
| Rare facts ride existing circuits, as small off-ramps | T-offramp | **INCONCLUSIVE** |

Three we did not test on their own: circuit racing (what already fires broadly
captures the error first), neurons as gates (the negative pole matters), and reading
the network's own units before any dictionary. The last two are built into our
instrument: every neuron export carries its top negative inputs as well as its
positive ones, at every checkpoint. The same export runs the hygiene checks reported
at the end.

## Architecture decides what looks messy

**Test: M-cmp2.** In M-cmp, a flat-token CTM read a maze through a position table and
walk-solved 2.7% of held-out 11×11 mazes. Our spatial maze CTM (S2), a CTM spread
over the pixel lattice with the same parameter count, solved 99.4%. (S2 marks the path
square by square, an easier setup than the CTM paper's route written out as moves, and a
DeepThinking-style recurrent network that is not a CTM also solves 11×11; S2's edge is
on larger mazes. See [results](/research/results#mazes).) 62% of the flat
model's parameters were the position table. Under the essay's architecture claim (our
claim 6), that table is the problem: nothing it learns at one cell can be reused at
another. M-cmp2 kept the flat-token design, replaced the table with a small
convolutional encoder shared across positions, and spent the freed budget on a wider
core (d_model 32 → 64): 27,252 parameters against S2's 27,522, on S2's exact mazes. **Bar:** within 10 points of S2
at 11×11 (≥ 89.4%). **Prediction:** NO, about 20% YES.

**Result: NO.** 53.5% at 11×11, 34.6% at 17×17 (3 seeds).

```figure maze
**Figure 1.** Walk-solve on held-out mazes, mean of 3 seeds, dots are single seeds.
S2 trained on 11×11 only; the larger sizes test transfer. Dashed: the M-cmp2 bar at
11×11. S2's numbers are its recorded result, not re-run, at its registered budget of
4 ticks per side (44 to 132); at 160 ticks, the most tested, it reaches 93.4 (25×25) and
81.4 (33×33). The 25×25 and 33×33 sets are mazes of any distance. Data:
`maze_cmp.jsonl` and the `S2_WALK` constant in `maze_cmp.rs`.
```

| walk-solve % | M-cmp (table) | M-cmp2 (shared) | S2 (spatial, 4 ticks per side) |
|---|---|---|---|
| 11×11 | 2.7 | 53.5 | 99.4 |
| 17×17 | 0.3 | 34.6 | 96.6 |
| 25×25 | 0.0 | 7.1 | 88.8 |
| 33×33 | 0.0 | 3.6 | 76.6 |

Removing the table and widening the core with the freed budget gained +51 points at
the same parameter budget, and the larger mazes now partly transfer; this test does not
separate the two changes. That is the essay's direction. It is
not the essay's size: one small core still has to carry a whole route, and its 87.5%
per-move accuracy compounds over a walk. The NO is for this encoder at this
budget.

The same claim has a second test, of the opposite kind: T-sink asked whether a
normalisation change removes the chess CTM's sink coordinate. It did not; see
[Microscope hygiene](#microscope-hygiene).

## Keys are grown, not designed

**Test: M3c.** A chess memory gets one position and must name the game it came from
(who played white and black, among 8 candidates; chance 0.125). Each game is stored
in 32 or 128 bytes. In the earlier M3b test, random codes and hand-built chunks lost
to keeping a few raw boards. M3c trains a small MLP contrastively, so positions of the
same game map to nearby 64-bit codes, and cues it with positions 15 to 30 plies
(half-moves) away from the boards the raw-board store keeps. **Bar:** beat the raw-board store by ≥ 0.05 on those far cues
in all four cells (two budgets, 10,000 and 100,000 games), losing ≤ 0.05 on near
cues. **Prediction:** about 30% YES.

**Result: YES.** At 32 bytes per game, far-cue identity is 0.866 (10,000 games) and
0.745 (100,000) for the learned key, 0.595 and 0.484 for random 64-bit codes with the
same anchors, and 0.379 and 0.278 for raw boards. The registered margin over raw
boards is +0.32 to +0.49.

Three caveats, all in the record:

- **Part of the margin is storage layout, not learning.** The learned key keeps codes
  for more anchors per game (4 or 16) than the raw-board store keeps boards (1 or 4). Random codes with the same anchors
  gain +0.12 to +0.22 on their own. The effect of training alone is **+0.20 to +0.27**,
  still above the bar in every cell. That is the number to credit.
- **It does not see what strong players see.** Strong players recall real positions
  far better than shuffled ones; the learned key separates real from shuffled positions
  no better than raw boards do.
- **One training seed decided it.** A second seed, run after the verdict, agrees
  within 0.023.

**Test: M3d.** Can the CTM itself be that key? Same training, a 4-tick CTM in place of
the MLP. One departure from the pre-registration, recorded with the result: the
registered input embedding could not say where a piece is, so the CTM reads a
per-(square, piece) embedding instead. **Bar:** within 0.05 of the MLP on far cues.
**Result: NO.** The CTM key beats raw boards and random codes, but is 0.075 to 0.122
below the MLP. Its tick-4 code beats its tick-1 code by a wide margin (claim 2,
recorded YES), but the code head was trained on tick 4 only, so that does not show
that thinking helps.

## Do neurons grow outward?

This is the essay's central mechanism: a neuron starts with a broad idea and grows
branches toward related inputs, and that growth is what we have been calling
polysemanticity. The most direct test is to watch it happen. We exported every neuron's
top 64 inputs at 8 checkpoints during chess training (behaviour cloning of a greedy
teacher, 128 neurons, the same held-out positions at every checkpoint).

**Test: T-growth.** For each neuron, are the *new* members of its top 64 at the next
checkpoint closer to its existing set than to another neuron's set? A neuron passes if
its own score beats 200 shuffled-neuron draws at p < 0.05 (so the smallest p is about
0.005). The similarity had to come from outside the network, and the only label in
the export was the teacher's move, so we compared move geometry. **Bar:** YES if ≥ 80%
of neurons pass, NO if ≤ 50%. **Prediction:** YES.

**Result: NO, on the line.** 64 of 128 neurons pass (50.0%) on seed 0; 64 and 60 on
seeds 1 and 2. Re-scoring seed 0 with other control draws, which is not part of the verdict, gives
63, 63 and 61, so the NO does not hinge on the draw. The direction is consistent: in about 90% of neurons the new
members sit closer to the neuron's own set than to the average other set. The size is
small: 0.504 against 0.478, where any two moves score about 0.47.

Two limits were plain. The model was young (9.5% move match), and move geometry cannot
see a neuron whose idea is about the board. So we pre-registered a second test.

**Test: T-growth2.** The same question on a model trained 12 times longer (17.3% move
match), with a similarity on the board itself: the overlap of the two positions'
piece-square sets, as the network reads them. **Prediction:** YES 35%, INCONCLUSIVE
35%, NO 20%, VOID 10%. We also wrote down the risk: whole-board overlap follows how
much material is left, so other neurons with the same broad phase preference make a
hard control.

**Result: NO.** 52 of 128 neurons pass (40.6%); 48 and 49 on the other seeds. On the
older model, move geometry passes 44 to 48% of neurons, as in T-growth, so the first
NO was not just youth.

```figure t-growth
**Figure 2.** Share of neurons whose new top inputs sit closer to their own set than a
shuffled-neuron control (p < 0.05), per run and seed. Bars: the pre-registered
measure. Rings: a secondary measure, reported but not in the verdict (exact move for
T-growth, game phase for T-growth2). Dashed: about 5% would pass by chance. Data:
`benchmarks/t_growth/results.jsonl`, `benchmarks/t_growth2/results.jsonl`.
```

What the two runs show together:

- **Locality follows game phase.** Scored by material phase instead of board overlap,
  62 to 68% of neurons pass. That is still short of the YES bar, and it was a secondary
  measure. What a neuron adds tends to share its material level, not its piece
  placement. That reads more like a stable preference for a phase of the game than
  like growth outward along new axes. Our pre-registration named this as the reading
  the test could not rule out.
- **Top sets turn over; they do not accrete.** Every neuron gains new members at every
  checkpoint. In T-growth about 40 of 64 are replaced every 500 steps. In T-growth2 it
  falls from 46 to 26 per 6,000 steps but never stops. Within a single transition, only
  6 to 23% of neurons pass.
- **Far above chance, far below the bar.** 38 to 50% of neurons pass where about 5%
  would by chance. There is weak locality. It is not the growth the hypothesis needs.

```figure growth
**Figure 3.** Three neurons of T-growth2 seed 0, picked by a rule in the data script:
the run's sink coordinate; of the 36 neurons tied at the smallest possible p (0.005),
the one with the largest own-minus-control gap; and the neuron at the median p. Boards are the top 4 positions by
activation; the teacher's move is shaded; **new** marks a board that was not in the
previous checkpoint's top 64. The strip gives new members per transition and the mean
material phase of the top 64. Data: `seed0/neurons.jsonl` and `positions.jsonl`.
```

The figure shows the problem with the test. The passing neuron shown (n39, one of the 36 tied at the smallest p) has a
top 64 made almost entirely of positions with all pieces still on the board (mean
phase 23.7 to 24.0 of 24). Opening positions overlap heavily with each other, so its
new members score high against its own set. That is a pass, but for a phase unit, not
a growing branch. The median neuron (n10) fails; its mean phase drifts from 23.4 to
13.2 over training.

## Rare facts as off-ramps

**Test: T-offramp.** This one runs on a 360M language model (SmolLM2-360M), not a CTM,
because it uses our plastic-weight memory. We wrote 64 new facts about famous people
("Albert Einstein's cat is called Mochi") into the model's MLP weights. For each fact,
are the 64 most-changed units the ones that already respond to that person? The control
is the same kind of fact written about someone else. **Bar:** YES at ≥ 3× enrichment
over the control, NO below 1.5×. **Prediction:** about 2×, INCONCLUSIVE.

**Result: INCONCLUSIVE.** 2.58× (95% CI 2.16 to 3.02) on the deciding order, 2.97× on
the second; the third came out at 3.08× but is VOID, because too many writes hit the
step cap. The control sits at the random-unit rate, so the excess is specific to the
entity. It sharpens at the top: units whose single strongest entity is the fact's
person are 6.7 to 7.7× over-represented among the 16 most-changed units (6.7 and 7.7× on the two valid
orders).

Then the surprise. A pre-registered secondary arm used made-up names the model had
never seen as names ("Pemar", "Zosel"). It gave the same 2.57×, though under the primary rule that arm is VOID (8 of 64
writes hit the step cap); we report it as the registered secondary. So what this test
measures is the write landing on neurons that respond to the *name's tokens*. That is
the off-ramp mechanism (our claim 4) at the level of tokens. It is not evidence that a fact about a
known person joins what the model already knows about that person. Separating the two
needs probes without the name in them, such as "the physicist who proposed
relativity". That test is not run yet.

## Microscope hygiene

The essay warns that tools make networks look messy: one coordinate that carries most
of the signal can distort every map, and gated units have a sign regime that muddies
exemplars. We built both checks into the neuron export, as the essay recommends.

**Sink coordinate.** In both chess runs, one coordinate of the CTM's state carries a
large share of the squared activity across all positions. In T-growth seed 0 it is
neuron 23, at 35 to 60% of the total. In T-growth2 seed 0 it is again neuron 23,
falling from 44% to 19% over the longer training. Seeds 1 and 2 have different sinks, weaker than seed 0's by the end of training
(T-growth seed 2's n122 starts at 62% and falls to about 26%). These are two separate trainings of the same recipe family, not one
trajectory.

```figure sink
**Figure 4.** Share of the CTM state's squared activity carried by its largest single
coordinate, per checkpoint and seed. Left: T-growth (4,000 steps). Right: T-growth2
(48,000 steps). Hover a point for the coordinate's id. Data: `z_sink` in each run's
`results.jsonl`.
```

The sinks are not noise. The main sink of each T-growth2 seed, the run with boards in
its export, is a game-phase unit (seed 1's last sink, n75, drifts from endgames toward
the average): seed 0's neuron 23 prefers positions with most
material on the board (mean phase 19 to 22, against 12.5 over all positions), and seed
2's sink prefers endgames (about 8). In T-growth, which has no boards in its export,
neuron 23's top inputs drift to the opening over training. So the check has to be read,
not just applied: dropping the sink from every view as an artifact would hide a real
unit.

We then tested it (T-sink, pre-registered): a parameter-free LayerNorm on the CTM
state, which makes one dominant coordinate costly, *raised* the sink in all three
seeds (19.5 / 10.7 / 15.5% → 27.0 / 15.6 / 28.8%). In seed 0 it is still neuron 23
and still a phase unit; move match rose slightly (+0.7 to +0.8 points); the share of
neurons passing the growth test did not move (within ±0.8 points). For this unit, the claim
that architecture decides what looks messy is not supported by this one change.

**Gate sign regimes.** Each neuron's neuron-level model ends in a gate, `v · sigmoid(g)`. We split each
neuron's readings by the sign of the gate's input and of the value. The essay's
double-negative regime is a SwiGLU effect: there the gate's activation can be negative,
so negative times negative flips the output positive. Our sigmoid gate is always
positive, so in our model (g < 0, v < 0) means a mostly closed gate on a negative value.
The output keeps its sign. It is the same check, but not the same phenomenon. Pooled
over neurons and positions, that regime holds 21.3% of readings at the end of T-growth
and 18.9% at the end of T-growth2 (seed 0), close to the quarter you would expect from signs
alone. Per neuron it ranges from 0 to 100%: about a quarter of neurons never enter it,
and one in ten spend over 60% of their inputs there. We report it. We have not shown it
changes any reading. (These shares were computed for this page from the exports, by the
script below. They are not part of a pre-registered result.)

## What we would need to test the claims properly

- **A well-trained model.** Our chess CTMs match a greedy teacher's move 9.5 to 17.3%
  of the time. The essay's evidence is from vision models up to DINOv2 and large language models,
  all trained on large data. Growth may only look outward once the coarse structure has settled.
- **A control that matches phase.** Draw control neurons with the same phase preference,
  so that a pass means more than "this neuron likes openings".
- **Probes without the name** for off-ramps, and one head per tick before claiming that
  ticks help a key.
- **More than one task**, and a SwiGLU model if we want to test the double-negative
  regime as the essay describes it.
- **The essay's own method,** reading neurons one by one with near-miss tests, beside
  our automatic measures. Our export now makes that possible at every checkpoint.

Until then our design rules keep the essay as a prior we act on: shared encoders,
learned keys, writes that must land locally, and neurons read before any dictionary.
Superposition stays on our list as the last explanation, not the first.

## Sources and data

Each test's pre-registration and result are in the SDK's design notes:
`docs/design/grown-not-designed.md` (M-cmp2, T-growth, T-growth2, T-offramp, T-sink),
`docs/design/carlsen-test.md` §11 to §14 (M3c, M3d) and
`docs/design/maze-flat-vs-spatial.md` (M-cmp). The dated summary is on the
[results](/research/results) page. The code is not published yet.

The figures are drawn from small JSON files that a data script
(`scripts/build-already-clean-data.py`, not yet published) writes from the SDK's
recorded results and per-seed neuron exports. It re-scores no test; it computes only
the gate-sign shares and Figure 3's phase means. A provenance file records the SDK
commit and the sha256 of every input, including the exports that are not in git.

## Prior work

- N. Cammarata. [*Neural Networks Are Already Clean*](https://already-clean.goodfire.com/). Goodfire, 2026.
- C. Olah, N. Cammarata, L. Schubert, G. Goh, M. Petrov, S. Carter. [*Zoom In: An Introduction to Circuits*](https://distill.pub/2020/circuits/zoom-in/). Distill, 2020.
- N. Elhage, T. Hume, C. Olsson, et al. [*Toy Models of Superposition*](https://transformer-circuits.pub/2022/toy_model/index.html). Transformer Circuits Thread, 2022.
- M. Pezeshki, S.-O. Kaba, Y. Bengio, A. Courville, D. Precup, G. Lajoie. [*Gradient Starvation: A Learning Proclivity in Neural Networks*](https://arxiv.org/abs/2011.09468). NeurIPS, 2021.
- L. Darlow et al. [*Continuous Thought Machines*](https://arxiv.org/abs/2505.05522). arXiv 2505.05522, 2025.

## Cite this

```
@misc{modgrad2026alreadyclean,
  title  = {Is a recurrent network already clean? Pre-registered tests of a working hypothesis},
  author = {{modgrad}},
  year   = {2026},
  month  = nov,
  note   = {Research note},
  url    = {https://modgrad.com/research/already-clean}
}
```
