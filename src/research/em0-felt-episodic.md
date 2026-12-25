---
title: EM-0 Felt episodic memory
section: Research
order: 11
description: Pre-registered 3-seed test of two-tier felt episodic memory (Ctm<CmmMemory> + FeltEpisodicMemory + modgrad-mouth reading pure latent state into frozen SmolLM2-360M-Instruct). Q1–Q3 PASS, Q4 NO BENEFIT for inference-only consolidation.
---

# EM-0: Felt episodic memory

*Pre-registered test — written and run 2026-12-20 (`seeds = 0, 1, 2`). Source design note and raw logs: [`docs/design/em0-felt-episodic.md`](https://github.com/rotkonetworks/modgrad/blob/main/docs/design/em0-felt-episodic.md) and [`benchmarks/em0/results.jsonl`](https://github.com/rotkonetworks/modgrad/tree/main/benchmarks/em0). Reproducible binary: `cargo run --release -p modgrad-lm-memory-bench --features rocm --bin em0_felt_cmm`.*

## Question

Can a two-tier experiencing memory — a continuous-time `Ctm<CmmMemory>` archiving
**pure internal latent state** into `modgrad_memory::experience::FeltEpisodicMemory` —
let a frozen `SmolLM2-360M-Instruct` (`modgrad-mouth` `GatedXAttn` bridge) causally
recall **what happened in a past episode and how it felt** across 8 intervening
mixed distractor episodes, from pure internal CMM state alone?

For robotics and bots, this separates **fast reactive state** (`Ctm<CmmMemory>`)
from **addressed long-term memory** (`FeltEpisodicMemory`) and **slow narration**
(`modgrad-mouth`), with zero LLM in the control loop.

## Zero-leak setup

Five continuous-time archetypes (`T = 16`, `obs_dim = 16`): `Triumph` (`+0.9, 0.9`),
`Relief` (`+0.6, 0.8`), `Frustration` (`-0.8, 0.8`), `Shock` (`-0.9, 1.0`), and
`Routine` (`0.0, 0.1`).

- `Ctm<CmmMemory>` trains **only** on continuous trajectory dynamics (next-step MSE + terminal `(valence, arousal)` regression + `lejepa::sigreg` + `settle_penalty`).
- `ExperienceSnapshot::tokens` contains **only** `BlockState::extract_latent_tokens(0)` (`z`, `stm`, `mem.b`, normalized `sync`) — zero raw observations, zero archetype IDs, and zero `Affect` floats inside `tokens`.
- `Affect` sits separately on `ExperienceSnapshot.affect` strictly for `FeltEpisodicMemory` tagging (`TAG_POSITIVE`, `TAG_NEGATIVE`, `Tag::NONE`) and retention (`KeepHeadsAndLatestFelt`).
- Training and validation trajectories use disjoint RNG seeds and strictly disjoint phrasing families (`8` train / `4` held-out per archetype).
- The prompt fed to `SmolLM2-360M-Instruct` is **byte-for-byte identical** for every episode: `"Recall that episode and how it felt."`.

## 3-seed aggregate (mean ± sample std, `ddof = 1`, `n_val = 40` targets/seed)

Across all 3 seeds on an AMD Radeon RX 7600M XT (`446–449 s/seed`): `alpha == 0`
bit-identity passed (`0.00e0`), held-out `valence_tag_acc = 100.0%` (`affect_mse`
`0.0027`, `0.0018`, `0.0011`), and `routine_false_tag_rate = 0.00%` (`0/80` in all
3 seeds).

| Arm | Exact% | Match NLL | Swap NLL | Mask NLL | `Δ_swap` | `Δ_mask` | SwapAcc | EffRec |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| `LIVE-CMM` | 100.0 ± 0.0% | 6.9544 ± 0.6158 | 6.9449 ± 0.6009 | 8.9827 ± 2.7071 | -0.0095 ± 0.0405 | +2.0283 ± 3.2355 | 47.9 ± 3.6% | 47.9 ± 3.6% |
| `ARCHIVE-FIFO@m2.0` | 0.0 ± 0.0% | 0.0000 ± 0.0000 | 0.0000 ± 0.0000 | 0.0000 ± 0.0000 | +0.0000 ± 0.0000 | +0.0000 ± 0.0000 | 0.0 ± 0.0% | 0.0 ± 0.0% |
| **`ARCHIVE-FELT@m2.0`** | **100.0 ± 0.0%** | 7.0456 ± 0.1588 | 7.6488 ± 0.2781 | 8.9827 ± 2.7071 | **+0.6032 ± 0.1928** | +1.9372 ± 2.6831 | **78.8 ± 7.8%** | **78.8 ± 7.8%** |
| `ARCHIVE-FELT-NC@m2.0` | 100.0 ± 0.0% | 7.0731 ± 0.0893 | 7.7491 ± 0.2548 | 8.9827 ± 2.7071 | +0.6760 ± 0.1966 | +1.9096 ± 2.6650 | 82.5 ± 4.5% | 82.5 ± 4.5% |
| `ARCHIVE-FIFO@m1.5` | 0.0 ± 0.0% | 0.0000 ± 0.0000 | 0.0000 ± 0.0000 | 0.0000 ± 0.0000 | +0.0000 ± 0.0000 | +0.0000 ± 0.0000 | 0.0 ± 0.0% | 0.0 ± 0.0% |
| `ARCHIVE-FELT@m1.5` | 50.0 ± 0.0% | 6.9476 ± 0.0877 | 7.6198 ± 0.3072 | 8.9892 ± 2.7217 | +0.6722 ± 0.2783 | +2.0416 ± 2.7728 | 85.0 ± 7.5% | 42.5 ± 3.8% |
| `ARCHIVE-FELT-NC@m1.5` | 50.0 ± 0.0% | 6.9572 ± 0.1018 | 7.6915 ± 0.2611 | 8.9892 ± 2.7217 | +0.7343 ± 0.3464 | +2.0320 ± 2.8234 | 81.7 ± 11.3% | 40.8 ± 5.6% |

### Per-seed key deltas

| Seed | `Q1`: `ARCHIVE-FELT@m2.0` (`Δ_swap` / SwapAcc) | `Q2`: `FELT@2 − LIVE` (EffRec) | `Q3`: `FELT@2 − FIFO@2` (EffRec) | `Q3` stress: `FELT@1.5 − FIFO@1.5` | `Q4`: `FELT@2 − NC@2` (EffRec / `Δ_swap`) |
|---:|---:|---:|---:|---:|---:|
| 0 | +0.7527 / 81.2% | +31.2 pp | +81.2 pp | +46.2 pp | -6.2 pp / -0.0720 |
| 1 | +0.3856 / 70.0% | +26.2 pp | +70.0 pp | +38.8 pp | -8.8 pp / -0.0675 |
| 2 | +0.6714 / 85.0% | +35.0 pp | +85.0 pp | +42.5 pp | +3.7 pp / -0.0789 |
| **Mean ± std** | **+0.6032 ± 0.1928 / 78.8 ± 7.8%** | **+30.8 ± 4.4 pp** | **+78.8 ± 7.8 pp** | **+42.5 ± 3.8 pp** | **-3.8 ± 6.6 pp / -0.0728 ± 0.0058** |

## Pre-registered verdicts

- **Q1 (Causal latent state + feeling decoding): PASS** — `ARCHIVE-FELT@m2.0` cleared `Δ_swap ≥ +0.15` and `SwapAcc ≥ 70%` in all 3 seeds.
- **Q2 (Archive beats live CMM after 8 mixed distractors): PASS** — `+30.8 ± 4.4 pp` over `LIVE-CMM` (`47.9 ± 3.6%`, `Δ_swap = -0.0095 ± 0.0405`, chance).
- **Q3 (Felt retention beats FIFO): PASS** — `100.0%` vs `0.0%` exact hit rate at primary budget `m = 2.0` (`+78.8 ± 7.8 pp`), and `50.0%` vs `0.0%` under stress budget `m = 1.5` (`+42.5 ± 3.8 pp`).
- **Q4 (Consolidation, descriptive): NO BENEFIT (small negative `Δ_swap`)** — `ARCHIVE-FELT@m2.0` trailed `ARCHIVE-FELT-NC@m2.0` by `-0.0728 ± 0.0058 nats` `Δ_swap` in all 3 seeds. Unlike Warlok's `v4_shop_dream` (trained end-to-end through `consolidate_reverse` on `Tape`), `EM-0` ran `consolidate_reverse` only at inference time in `Eager`, perturbing the final summary state away from the terminal readout.

## Sample held-out generations (seed 0, identical prompt)

- `Triumph` (held-out ref: `"Unbroken gains carried straight through to victory; genuinely exhilarated."`):
  - **Brain ON:** `Momentum grew without interruption straight into a great result, leaving a buoyant mood.`
  - **Masked:** `I I I I I I I I I I I I I I I I I I I I`
- `Frustration` (held-out ref: `"Steady decline with no turnaround left a sour, irritated ending."`):
  - **Brain ON:** `Persistent decline wore the run down to a harsh close, leaving sour frustration.`
  - **Masked:** `I I I I I I I I I I I I I I I I I I I I`

## Caveats

- **Closed-template overfitting:** By epoch 5, `train_nll` dropped to `0.15–0.21` while held-out `val_on` rose from `4.76–5.02` (epoch 1) to `6.89–7.21` (epoch 5), meaning the bridge memorized the 8 training sentences per archetype rather than paraphrasing freely. In seed 1 this caused `Mask NLL` (`5.8902`) to fall *below* `Match NLL` (`7.0393`), reinforcing that counterfactual **swap** (`Δ_swap` / `SwapAcc`) — not zero-masking — is the valid faithfulness test.
