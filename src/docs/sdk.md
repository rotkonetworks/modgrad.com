---
title: Rust SDK
section: Rust SDK
order: 100
description: modgrad's Rust SDK is a CPU-first Cargo workspace for Continuous Thought and Memory Machines, felt episodic memory, pause-time consolidation, and optional frozen-LLM bridges — built for robotics and real-time bots.
---

# Rust SDK

The modgrad SDK (*modular gradient*) is a CPU-first Cargo workspace of Rust crates
for building **real-time recurrent controllers, persistent memory, and embodied
agents** — from `20–60 Hz` game bots and drone/robot policies (`100–400 KB` `int8`
checkpoints) to browser WebAssembly. It is a library, not a framework: optimizer
state, traces, sync buffers, and episodic archives are ordinary Rust structs.

Source: [github.com/rotkonetworks/modgrad](https://github.com/rotkonetworks/modgrad).
To watch training runs live, see [log to modgrad from Rust](/docs/log-from-rust).

## Quickstart (pure CPU, zero GPU toolkits)

The entire workspace checks cleanly on CPU with no ROCm or CUDA toolkit installed:

```bash
cargo check --workspace
cargo run -p bot_controller --release
```

`examples/bot_controller` trains a `Ctm<CmmMemory>` (`d=48`, `35.8K` params) on a
partial-observability 2D cue-retention + hazard-evasion task in **0.67 s**
(`loss 2.1342 → 0.0851`, accuracy **`10.8% → 100.0%`**), runs pause-time reverse
consolidation + `FeltEpisodicMemory` (`4/4` felt recall vs `0/4` FIFO), and
benchmarks single-core CPU `Eager` inference (`d=96`, `124.1K` params, `~121 KB`
`int8`) at **`57.8 µs/step` (~17 kHz)**.

## A real-time bot/robot controller

```rust
use std::num::NonZeroU32;
use modgrad::compute::neuron::SimpleRng;
use modgrad::prelude::*;

let mut store = ParamStore::new();
let mut rng = SimpleRng::new(0);
let cfg = CtmCoreConfig {
    d_in: 16, d: 96, m_s: 6, nlm_hidden: 8, n_sync: 96, out_dims: 4, syn_depth: 4,
};
let mem_cfg = CmmConfig {
    m_l: 6, blocks: 1, heads: 4, residual: Residual::Gated,
    cadence: NonZeroU32::new(2).unwrap(), ..Default::default()
};
let brain = CmmCtm::<CmmMemory>::build_with(
    "bot", cfg, CoreOptions::cmm_v4(4), &mem_cfg, &mut store, &mut rng,
);
init_log_spaced_decay(&mut store, 0.35, 4.5);

// Zero-tape inference (CPU or browser WASM)
let mut ea = Eager;
let params = store.lift(&mut ea);
let mut state = brain.init(&mut ea, &params, 1, &Reset::Learned);
let mut salience = SalienceBuffer::new(8);

let obs = CmmCtm::<CmmMemory>::input(&mut ea, &[0.0f32; 16], 1, 16);
let action_logits = brain.step(&mut ea, &params, &mut state, &obs, 1);
salience.push(1.0, obs);

// Pause-time reverse-replay consolidation (0 µs active control overhead)
let replay = salience.drain_reverse_salient(4);
consolidate_reverse(&brain, &mut ea, &params, &mut state, &replay, 1);

// Archive pure latent state with separate appraisal affect
let tokens = state.extract_latent_tokens(0).into_iter()
    .map(|(role, tick, pos, vec)| ExperienceToken { role, tick, pos, vec })
    .collect();
let mut archive = FeltEpisodicMemory::new(Some(16), 0.3);
let policy = KeepHeadsAndLatestFelt::new(|zone: &u32| *zone as u64);
archive.record(0, 1, ExperienceSnapshot {
    enc_dim: 96, tokens, affect: Affect { valence: 0.9, arousal: 0.8, surprise: 0.5 },
}, &policy);
let _ = action_logits;
```

## Build & GPU features

All library crates, `modgrad-mouth`, `isis`, and the full workspace default to
**CPU**. GPU backends are strictly opt-in:

| command | backend | notes |
|---|---|---|
| `cargo check --workspace` | CPU | zero GPU toolkits or external checkouts required |
| `cargo test -p modgrad-ctm --lib -p modgrad-memory -p modgrad-mouth --lib -p modgrad-wasm --lib` | CPU | runs CTM/CMM, `FeltEpisodicMemory`, pure-CPU `modgrad-mouth` gradcheck, and WASM unit tests |
| `cargo build --release --features cuda` | NVIDIA CUDA | `cudarc` dynamic loading; external `candle-kernels` path dep removed |
| `cargo build --release --features rocm` | AMD ROCm | requires `/opt/rocm` (`libamdhip64`, `libhipblas`); enables resident HIP kernels and `em0_felt_cmm` |

See [compute backends](/docs/compute-gpu) for kernel and residency details.

## Where the work has moved

New work uses a **single ops-generic `Ctm<CmmMemory>` block** (`modgrad_ctm::cmm`)
plus an addressed **`FeltEpisodicMemory`** archive (`modgrad_memory::experience`),
with an optional frozen-LLM bridge (`modgrad-mouth`) off the real-time loop. A
legacy multi-region graph did no better than a single block at matched parameters
([results](/research/results#one-block-or-a-graph)).

Next: [Robotics and bots guide →](/docs/robotics-and-bots)
