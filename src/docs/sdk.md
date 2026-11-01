---
title: Rust SDK
section: Rust SDK
order: 100
description: modgrad's Rust SDK is a Cargo workspace of crates for Continuous Thought Machines, compute backends and training. What is published, why it does not build from a clean clone yet, a first brain in twenty lines, which packages need ROCm, and the known issues in the published code.
---

# Rust SDK

The modgrad SDK is a Cargo workspace of Rust crates for building and training
Continuous Thought Machines (CTMs): recurrent networks that think over internal
ticks instead of stacked layers. It is a library, not a framework. You write the
training loop; optimizer state, traces and sync buffers are ordinary structs.
(The name is short for *modular gradient*.)

The source is on [GitHub](https://github.com/rotkonetworks/modgrad). The CTM is a
port of [Sakana AI's design](https://arxiv.org/abs/2505.05522); see
[the CTM](/docs/continuous-thought-machine).

Watch these runs in [the app](/docs/quickstart): any training binary that prints
`step N: loss X` lines can be piped into a run today; see
[log to modgrad from Rust](/docs/log-from-rust).

## What is published

These pages describe the `main` branch of the public repository, last updated
**2026-07-01**. Our development branch is about 600 commits ahead of it and is not
published yet. Where these pages mention something that is only on the development
branch, they say so. The [research results](/research/results) were produced on the
development branch.

## It does not build from a clean clone yet

The published `main` branch fails before it compiles anything. `modgrad-compute`
has a path dependency on `candle-kernels` in a `candle` checkout beside the
repository (`../../../candle/candle-kernels`), outside the repository itself.
Cargo loads optional path dependencies too, so on a clean clone `cargo metadata`
fails for the whole workspace, and a git dependency on the repository fails the
same way. Behind that, the `penumbra_arena` example has absolute path dependencies
that exist only on our machines, and the repository records a submodule
(`isis/benchmarks/fusion-blossom`) with no URL.

Publishing an SDK that builds from a clean clone is next. Until then this page
describes the published API; it does not give install or build commands, because
they would fail. The crates use the Rust 2024 edition.

## A first brain

The published code composes CTMs into a graph of regions. A preset, a training loop
you write, and a `NeuralComputer` to run it:

```rust
use modgrad_ctm::graph::{RegionalConfig, RegionalWeights, RegionalAdamW,
    RegionalGradients, regional_train_token, NeuralComputer};

// obs_dim, out_dims, ticks
let cfg = RegionalConfig::eight_region_small(128, 256, 16);

let mut w   = RegionalWeights::new(cfg);
let mut opt = RegionalAdamW::new(&w).with_lr(3e-4);

let mut grads = RegionalGradients::zeros(&w);
for (token, target) in your_data {
    let (loss, _pred) = regional_train_token(&w, &mut grads, token, target);
    opt.step(&mut w, &mut grads);
    grads.zero();
}

let mut nc = NeuralComputer::new(w);
let reply = nc.chat("hello", 100, 0.8);
```

`regional_train_token` runs one token forward and backward and adds to the
gradients; `opt.step` applies them. Other presets on `RegionalConfig` include
`four_region`, `eight_region`, `eight_region_medium`, `eight_region_large` and
`eight_region_billion`.

For a whole program in one file, `minictm` (`examples/minictm`) is the shortest
example. It trains on a text file and saves `minictm.bin`; run with `--chat` and
no `--data`, it loads that file and chats. It needs ROCm to build (below).

## Which packages need ROCm

The ROCm backend links the system HIP, hipBLAS and MIOpen libraries at build time,
so a package that turns it on does not build without ROCm installed. CUDA is
different: `cudarc` loads `libcuda.so` at run time, so CUDA support builds without
CUDA installed. In the published workspace:

| package | GPU backends on by default | builds without ROCm |
|---|---|---|
| the library crates (`modgrad-ctm`, `modgrad-compute`, `modgrad-training`, ...) | none (CPU) | yes |
| the root package `modgrad` (what a bare `cargo build` builds) | CUDA, loaded at run time | yes |
| `isis-runtime` | ROCm | only with `--no-default-features` |
| `isis` | ROCm, and CUDA (through `modgrad`) | no: it pulls in `isis-runtime` with its defaults |
| `minictm`, `modgrad-debugger`, `lm_validate`, `qwen_chat` | ROCm, through `isis-runtime` | no: they have no feature that turns it off |
| `multimodal_smoke`, `cortex_cerebellum_reader`, `eight_region_v2_brain_smoke`, `qwen_cerebellum_smoke`, and the six `blt_*` examples | ROCm, through `modgrad-compute` (asked for in their `Cargo.toml`) | no |
| the whole workspace (`--workspace`) | all of the above | no, not even with `--no-default-features` |

See [compute backends](/docs/compute-gpu).

## Known issues in the published code

Two bugs found after 2026-07-01 are fixed on the development branch, not on `main`:

- **Batched maze training dropped most gradients** (fixed 2026-07-03). The batch
  accumulator in the maze trainer copied only the major projections, so the synapse
  U-Net, the second NLM stage, start states, decays and exit gates were never
  trained; gradients were also summed over the batch without averaging, and the clip
  norm covered only some tensors.
- **Synchronization pairs were self-pairs** (fixed 2026-10-10). Pair indices came
  from the low bits of an LCG, so for power-of-two widths every region's left and
  right lists were the same permutation: the read-out saw squared activations, never
  synchronization between two neurons. Brains with the learned router also ignored
  their observation.

Results from the published code that depend on these paths, including the README's
21×21 maze table, predate the fixes.

## Where the work has moved

On the development branch, a pre-registered, parameter-matched test found a graph
of three blocks no better than one block (2026-10-10, see
[results](/research/results)), so new work uses a single CTM block rather than the
region graph. That block, the tooling around it and the per-neuron inspection
behind the app's planned neuron view are not published yet.

Next: [the Continuous Thought Machine →](/docs/continuous-thought-machine)
