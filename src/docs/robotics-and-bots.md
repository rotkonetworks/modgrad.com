---
title: Robotics and bots
section: Rust SDK
order: 105
description: Architecture guide for running modgrad's Continuous Memory Machines in 20–60 Hz robotics loops, embedded edge CPUs, and browser WebAssembly bots — with pause-time consolidation, felt episodic memory, and an optional frozen-LLM mouth.
---

# Robotics and bots

If you are building a robot controller, drone policy, edge sensor agent, or
real-time game bot, putting an LLM inside your 20–60 Hz control loop fails on
latency, power, and determinism. modgrad splits the agent into **fast control**
and **slow recall/narration**:

```text
Sensors / arena obs (20–60+ Hz)
  └─> Ctm<CmmMemory> (Eager, zero-tape, 100–400 KB int8)
        ├─> Continuous / discrete actions  (58 µs core · 510–738 µs full arena step)
        └─> SalienceBuffer (top-k high-impact moments)
              │
              ▼  [during idle / recharge / shop / inter-episode pauses]
        consolidate_reverse()  (0 µs active control overhead)
              │
              ▼  [end of episode / zone transition]
        FeltEpisodicMemory<K>  (pure latent snapshot + separate Affect tag)
              │
              ▼  [optional, async, off the control loop]
        modgrad-mouth (GatedXAttn) -> frozen SmolLM2-360M status / debrief
```

## Sizing & measured latency

Actual numbers from our two verified benchmarks (`warlok-sim` 128-d obs + full
actor/critic heads vs standalone `bot_controller` 8-d obs core on CPU):

| configuration | params | `int8` size | eager CPU latency | where measured |
|---|---:|---:|---:|---|
| `d=48, syn=4, m_s=4, m_l=6, d_in=8` | 35.8K | ~34 KB | fast training (0.67 s / 60 steps) | `examples/bot_controller` |
| `d=96, syn=4, m_s=6, m_l=6, d_in=8` | 124.1K | ~121 KB | **57.8 µs/step** (~17 kHz) | `examples/bot_controller` |
| `d=96, syn=4, d_in=128` + policy/V | 182.1K | **188 KB** | **509.7 µs/step** (~2 kHz) | [Warlok CMM](/research/warlok-cmm) (`v4_d96`) |
| `d=128, syn=6, d_in=128` + policy/V | 314.0K | **324 KB** | **738.4 µs/step** (~1.3 kHz) | [Warlok CMM](/research/warlok-cmm) (`v4_shop_dream`) |
| `d=160, syn=4, d_in=128` + policy/V | 413.4K | **418 KB** | **827.1 µs/step** (~1.2 kHz) | [Warlok CMM](/research/warlok-cmm) (`v4_d160`) |

All three `warlok` sizes leave ample headroom inside a **16.7 ms (60 Hz)** frame
budget on a single CPU core or browser WebAssembly.

## Empirically tested RL & control recipe

Across 39 single-seed PPO ablation arms in [Warlok CMM](/research/warlok-cmm)
(note: exploratory single-seed arms, still awaiting ≥3-seed confirmation before
being locked as universal defaults):

- **Core options:** `CoreOptions::cmm_v4(syn_depth)` (`InitState::Learned`,
  `Nlm::TwoStage`, `Pairing::Distinct`, `sync_rmsnorm: true`, uniform synapse
  biases), `Residual::Gated`, and `init_log_spaced_decay(&mut store, 0.35, 4.5)`.
- **Depth sweet spot:** `syn_depth = 4` at `d = 96` (`18.23%` vs `Big160-v2`);
  `syn_depth = 6` at `d = 128` (`19.79%`, and `23.44%` with shop dreaming).
- **Optimizer:** plain `AdamW` beat Per-Head Muon Split (`23.44%` vs `5.21%`) at
  `4.6×` faster wall-clock speed.
- **PPO weighting:** use uniform signed GAE — do **not** multiply zero-mean
  signed PPO advantages by `TailRL` importance weights (`0.52% → 5.73%`
  `vsBig160-v2`, `1.04% → 18.75%` `vsV1`).
- **Regularizers:** keep `settle_penalty`, `lejepa::sigreg`, and a short-horizon
  forward JEPA predictor; dropping any one hurt win rate sharply (`no_settle`:
  `0.00%`, `no_sigreg`: `0.00% vsHard`, `no_jepa`: `-6.2%` R1→R3).
- **Consolidation timing:** keep inner ticks at `k = 1` during active control and
  run `consolidate_reverse` on top-`k` `SalienceBuffer` entries during pauses
  (recharge, hover, inter-round shop, mission idle). Mid-combat `k = 4` ran `4.3×`
  slower and lost to pause-time consolidation (`15.62%` vs `23.44%`).
- **Long-term memory caveat:** for episodic recall across many intervening
  distractor episodes, don't rely on live CMM state alone — archive pure latent
  `ExperienceSnapshot`s in `FeltEpisodicMemory<K>` with `KeepHeadsAndLatestFelt`
  ([EM-0](/research/em0-felt-episodic): `100%` exact felt retention vs `0%` FIFO,
  `+30.8 pp` over live CMM after 8 mixed distractors). Keep `Affect` separate from
  `tokens` so any downstream LLM bridge cannot shortcut on a label tag.

## Edge & WebAssembly deployment

Because `Ctm<CmmMemory>` is generic over `modgrad_autograd::Ops`:
- Train with `Tape` (reverse-mode autodiff).
- Deploy the **exact same forward code** with `Eager` (zero allocation for tape
  nodes, CPU or `wasm32-unknown-unknown`).
- Quantize `ParamStore` to `int8` for `100–400 KB` deployment bundles (`modgrad-persist`).
- If you want natural-language telemetry or post-run debriefs off the control loop,
  attach `modgrad-mouth` (`GatedXAttn`) to a frozen small LM (`SmolLM2-360M` etc.).
  `modgrad-mouth` builds and passes directional finite-difference gradchecks on
  plain CPU by default (`--features rocm` enables the GPU path).

Next: [The Continuous Thought Machine →](/docs/continuous-thought-machine)
