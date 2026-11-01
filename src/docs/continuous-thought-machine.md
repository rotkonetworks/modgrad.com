---
title: The CTM
section: Rust SDK
order: 110
description: How a Continuous Thought Machine works in modgrad-ctm. The per-tick loop, U-Net synapse, neuron-level memory, synchronization read-out, learned early exit, the loss, backpropagation through time, and the region graph behind the /play brain.
---

# The Continuous Thought Machine

The Continuous Thought Machine (CTM) is a recurrent architecture from Sakana AI
([Darlow et al., arXiv 2505.05522](https://arxiv.org/abs/2505.05522)). Its depth
comes from **internal ticks**, not stacked layers: one pool of `d_model` neurons is
iterated `T` times before it answers. `modgrad-ctm` is a Rust port that follows the
reference `ContinuousThoughtMachine.forward()` and `SynapseUNET`, with gradients
through every tick.

## The tick loop

Each forward pass runs the same body `T` times. At tick `t` the model:

1. **Attends.** A query projected from the current activations runs multi-head
   attention over the (layer-normed) input tokens.
2. **Mixes.** The attention output, concatenated with the activations, goes through
   the **U-Net synapse** and gives every neuron its next pre-activation.
3. **Remembers.** Each neuron appends that pre-activation to a trace of its last `M`
   values, and a small per-neuron network maps the trace to its next activation.
4. **Synchronizes.** Pairs of neurons accumulate a decaying product of their
   activations over ticks. Two such vectors are kept: one for the output, one for
   the attention query.
5. **Predicts.** The output synchronization is projected to a prediction and a
   certainty for this tick.

More thinking costs more ticks, not more parameters.

## The U-Net synapse

The synapse (`SynapseUNet`) is not a single linear layer: it is a U-Net whose widths
narrow and widen again (a `linspace` bottleneck), with a skip connection at each
level.

## Neuron-level memory

Every neuron keeps its last `memory_length` pre-activations. With `deep_nlms`, a
two-stage per-neuron map `M → H → 2` with GLU gating turns that history into the
next activation; without it, a single `M → 2` map. A neuron's output depends on its
own recent trajectory, not only on the current input.

## Synchronization read-out

The output is not the raw activations. Neurons are paired by left and right index
lists, and for each pair the model accumulates

```
αᵢ ← decayᵢ · αᵢ + act[leftᵢ] · act[rightᵢ]
βᵢ ← decayᵢ · βᵢ + 1
syncᵢ = αᵢ / sqrt(βᵢ)
```

with a learned decay per pair. In the published code the pairs are drawn with a
generator whose low bits repeat, which makes them self-pairs for power-of-two
widths; see [known issues](/docs/sdk#known-issues-in-the-published-code).

## Adaptive early exit

`CtmConfig::exit_strategy` chooses when to stop:

| strategy | behavior |
|---|---|
| `None` | run all `T` ticks |
| `Certainty` | stop when an entropy-derived certainty passes a threshold |
| `AdaptiveGate` | a learned linear halt gate on the synchronization: each tick gives λ, and the loop stops when the cumulative exit probability passes a threshold |

The gate is regularized with a KL term. Depth then depends on the input instead of
being fixed, and λ can be read at every tick.

## Loss

The default `CtmLoss` does not use the last tick. It averages the loss at the
**lowest-loss tick** and at the **most-certain tick**, as in the paper.
`ThinkingLoss` adds a reward for improving across ticks; `ImaginationLoss` splits the
ticks into an ungraded first part and a graded second part. `LastTickCE` is plain
cross-entropy on the last tick.

## Data structures

| type | role |
|---|---|
| `CtmConfig` | ticks, `d_model`, `memory_length`, synapse depth, exit strategy |
| `CtmWeights` | every trainable parameter |
| `CtmState` | per-forward state: activations, traces, sync accumulators |
| `CtmCache` | per-tick intermediates kept for the backward pass |
| `CtmGradients` | gradients, mirroring `CtmWeights` |

`ctm_forward_with_attn_trace` also returns the attention weights for every tick and
head, `[ticks][heads][tokens]`.

## Backpropagation through time

Training unrolls all `T` ticks and computes gradients for every weight. The backward
pass is checked against finite differences in the test suite. Matmul, layer norm and
the other hot operations go through `modgrad-device`, so the same code runs on the
CPU or a [GPU backend](/docs/compute-gpu).

## The region graph and the /play brain

`modgrad_ctm::graph` wires several CTMs into a directed graph of regions
(`RegionalConfig`, `RegionalWeights`): each region is its own CTM, regions pass
activations over learned linear connections, and an optional router learns which
regions feed which on each tick. A global synchronization over all regions feeds one
read-out. The `eight_region_small` preset has four cortical regions of 32 neurons and
four smaller ones of 8, named input, attention, output, motor, cerebellum, basal
ganglia, insula and hippocampus. The names describe intended roles; no test shows the
regions take them on.

The brain on [/play](/play) is an `eight_region_small` brain (cortex width 32),
trained on 9×9 maze images and compiled to WebAssembly. It predicts a 20-step route
from the image. Measured during development on the demo's own engine and weights
(200 random 9×9 mazes, 2026-10-10; the script is not committed):

| | |
|---|---|
| first step right | 199 / 200 |
| steps matching the shortest route | 4.3 of 17.4 on average |
| route correct to the goal | 0 / 200 |

It gets the first steps right and drifts.

On our development branch, a pre-registered, parameter-matched test found no
advantage for a graph of blocks over one block, and new work uses one block. See
[results](/research/results).

Next: [the crates →](/docs/crates)
