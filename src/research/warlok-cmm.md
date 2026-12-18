---
title: CMM at 20–60 Hz (Warlok)
section: Research
order: 12
description: Exploratory RL findings from running modgrad's Continuous Memory Machine at 20–60 Hz in Warlok: 39 ablation arms (including negative GLM-5 and Kimi K3 results), shop-phase dreaming, an 84-entrant Plackett-Luce ladder, and a frozen SmolLM2-360M bridge reading pure CMM state.
---

# Continuous Memory Machines at 20–60 Hz

*Exploratory RL study (not pre-registered). modgrad + Warlok, 2026-12-17. **Play live in your browser against our strongest CMM (`v4_cmm/gen07`, 418 KB WASM): [warlok.xyz/?boss=cmm](https://warlok.xyz/?boss=cmm).***

In our pre-registered synthetic reproduction of *Continuous Memory Machines* ([Regan et al., arXiv 2610.07907](https://arxiv.org/abs/2610.07907)) on 2026-11-04, `modgrad-ctm`'s CMM passed sort length-generalisation (`74.9 ± 1.7%` vs `70.6 ± 3.1%` for a plain CTM at `n = 50`, 3 seeds) and failed associative recall as a comparative claim — not because the CMM failed (`99.95%` bit accuracy, matching the paper), but because our plain CTM also solved it (`99.93%`).

To test whether explicit persistent Matrix Long-Term Memory pays off in a harder, non-stationary setting, we ran the same Rust CMM core inside **`warlok-sim`**, a deterministic 240 Hz real-time combat arena (`20–60 Hz` bot control, 3-round matches with an inter-round tech shop, sub-second cast/deflect/fake-cast windows, and `111–418 KB` quantized `.wlcm8` checkpoints running in browser WebAssembly).

**What this is, and what it is not.** Unlike the pre-registered tests in [results](/research/results), this work was exploratory: no bars or predictions were committed before running. Each ablation arm in Suites 1–3 ran on **one training seed (`2026_5555`)** and was evaluated over 192 held-out FFA rounds against `3× Big160-v2` (binomial SE ≈ `±2.9%` around `20%` WR). Small pairwise gaps are within noise; large separations are strong directional signals that still need ≥3-seed replication before locking SDK defaults. All raw CSVs and ladder reports live in [`benchmarks/warlok_cmm/`](https://github.com/rotkonetworks/modgrad/tree/main/benchmarks/warlok_cmm) and [`docs/research/warlok-cmm.md`](https://github.com/rotkonetworks/modgrad/blob/main/docs/research/warlok-cmm.md).

## Four main findings

1. **Shop-phase dreaming beats mid-combat ticking, and removing `TailRL` from signed PPO gave an 11–18× lift.** Across 39 controlled single-seed arms (`13 + 18 + 8`), removing `TailRL` importance weights from zero-mean signed PPO GAE jumped `vsBig160-v2` from `0.52% → 5.73%` (`1.04% → 18.75%` `vsV1`). Running dormant CMM reverse-replay consolidation during the inter-round **shop phase** (`v4_shop_dream`) ranked `#1` overall (`23.44%` vs `Big160-v2`, `67.71%` vs `V1`, `45.83%` vs `Hard`) with **zero combat latency cost**, while running 4 internal CTM ticks mid-combat (`v4_k4`) ran `4.3×` slower and scored `15.62%`.
2. **Negative results: 2026 frontier LLM mechanisms did not beat our 314K CMM + AdamW baseline under CPU PPO.** Porting GLM-5 (`SimpleGDN`, Per-Head Muon Split, QK-Norm) and Kimi K3 (`KDA`, `SiTU-GLU`, `AttnRes`, Gated Attention) into `modgrad` (all passing finite-difference gradchecks) showed explicit slot-based Matrix LTM (`23.44%`) outperforming linear delta recurrences (`KDA 9.90%`, `SimpleGDN 6.25%`) by >2×, and AdamW beating Per-Head Muon Split (`23.44%` vs `5.21%`) at `4.6×` faster wall-clock speed. Two Kimi K3 add-ons that won a 4-iter local check lost by ~2× once PPO ran to 16 iters.
3. **Zero-guardrail self-play, 60 Hz rabbits, and fixing disconnected-anchor Elo inflation.** Removing aim-lock, dodge macros, build scripts, and parry reward bribes let raw-control `v3`/`v4` CMMs sweep ranks 1–20 of an 84-entrant, 6,600-round Plackett-Luce tournament. Earlier ladders inflated top ratings by `~+380` MMR because the bottom anchor (`HumanBot-400`) won `0.0%` of rounds; bridging with 12 organic 60 Hz from-scratch "Rabbit" checkpoints restored real win rates (`7.1%–9.6%`) at the anchor.
4. **A frozen 360M LLM can read a 111 KB CMM brain without raw observations.** After catching and removing an event-tag leak in v1, a `4.34M`-param `GatedXAttn` bridge (`modgrad-mouth`) feeding only 16 internal CMM state vectors into frozen `SmolLM2-360M-Instruct` cut held-out perplexity by `21.9×` (`val NLL 3.7206 → 0.6333`, `ΔNLL = +3.0873 nats`). Counterfactual brain-swaps on byte-for-byte identical prompts separated `~2.88 nats` of domain conditioning from **`+0.181 nats` (`75.7%` pairwise accuracy)** of causal moment decoding — and exposed latent basis drift across 5 RSI generations (`57.5%` zero-shot).

## Architecture and bridge layout

```text
128-d Arena Obs @ 20-60 Hz
  └─> Ctm<CmmMemory> (d=96..160, 6-8x STM, 6-8x persistent Matrix LTM, N_sync=128..192)
        ├─> Factored Policy + V(s)  (111-418 KB int8 .wlcm8 in WASM / native)
        └─> 16 MemTokens x 96-d (z, 6x STM, 6x LTM, 2x Sync, Policy/V; zero raw obs)
              └─> 4x GatedXAttn (4.34M params, tanh(alpha) init at 0, layers 24/26/28/30)
                    └─> Frozen SmolLM2-360M-Instruct (dim=960, 32 layers)
```

## Suite 1 — Core CMM / CTM and regularizer ablations (13 arms)

All arms ran on `bkk07` (96 Zen 4 cores) under identical budget: `d = 128`, `5` boot + `16` PPO iterations × `24` 3-round episodes, seed `2026_5555`, `192` held-out rounds vs `3× Big160-v2`.

| Rank | Arm | Params | µs/step | Boot CE | `vsBig160-v2` | R1→R3 Δ | `vsV1` | `vsHard` | Mechanism tested |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---|
| 1 | `cmm_twostage` | 212K | 693.6 | 0.634 | **6.25%** | +1.6% | 20.83% | 16.67% | `Nlm::TwoStage(8)` + `Pairing::Distinct` + `InitState::Learned` |
| 2 | `graph_2blk` | 197K | 526.6 | 0.691 | **5.73%** | -1.6% | **29.17%** | **21.88%** | 2-block routed `Graph` (fast reflex + `CmmMemory` LTM) |
| 3 | `no_tailrl` | 193K | 687.6 | 0.731 | **5.73%** | -4.7% | 18.75% | 12.50% | Uniform PPO (removed `TailRL` from signed GAE) |
| 4 | `cmm_cad1` | 193K | 1228.7 | 0.672 | 3.65% | +0.0% | 15.62% | 6.25% | Every-tick LTM update (`cadence = 1`) |
| 5 | `cmm_unet4` | 267K | 616.1 | **0.616** | 3.12% | **+3.1%** | 13.54% | 5.21% | `SynapseUNET` (`syn_depth = 4`, bottleneck `d→16→d`) |
| 6 | `no_jepa` | 193K | 612.9 | 0.731 | 3.12% | **-6.2%** | 9.38% | 5.21% | Dropped 200 ms forward JEPA predictor |
| 7 | `ctm_nomem` | 90K | 86.3 | 0.683 | 3.12% | +0.0% | 3.12% | 2.08% | `Ctm<NoMemory>` baseline |
| 8 | `no_sigreg` | 193K | 594.4 | 0.653 | 2.08% | -3.1% | 5.21% | 0.00% | Dropped `lejepa::sigreg` |
| 9 | `cmm_ml16` | 195K | 543.4 | 0.667 | 0.52% | +1.6% | 3.12% | 4.17% | 16 LTM slots (slot dilution on 16-iter runs) |
| 10 | `ctm_nomem_unet4` | 165K | **79.1** | 0.639 | 0.52% | +0.0% | 3.12% | 6.25% | 2×2 control: `SynapseUNET` without `CmmMemory` |
| 11 | `cmm_blk2_plain` | 291K | 1264.1 | 0.637 | 0.52% | -1.6% | 2.08% | 0.00% | 2-block CMM with `Residual::Plain` |
| 12 | `baseline_cmm` | 193K | 625.2 | 0.731 | 0.52% | +0.0% | 1.04% | 2.08% | `SuperGluLn + Ordered + Zeros + syn=1 + TailRL` |
| 13 | `no_settle` | 193K | 664.3 | 0.731 | **0.00%** | +0.0% | 3.12% | 1.04% | Dropped `settle_penalty` |

Two structural effects stand out: `TailRL` (`1/q(τ)` weighting) was formulated for positive-only weighted MLE and broke signed zero-mean PPO advantages; and `SynapseUNET` only paid off when paired with `CmmMemory` (`13.54%` vs `3.12%` `vsV1` for `ctm_nomem_unet4`).

## Suite 2 — Shop-phase dreaming, depth × inner ticks, and compression (18 arms)

Stacking the Suite 1 winners (`no_tailrl`, `TwoStage(8)`, `Distinct`, `Learned`, `SIGReg`, `JEPA`, `settle_penalty`) across 18 arms (16 initial frontier arms + 2 appended: `v4_shop_dream` and `v4_hier_div6_k2_fast2`):

| Rank | Arm | Params | µs/step | Train s | Boot CE | `vsBig160-v2` | R1→R3 Δ | `vsV1` | `vsHard` | K/rd | Takeaway |
|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| **1** | **`v4_shop_dream`** | 314.0K | 738.4 | 433.5 | 0.552 | **23.44%** | -1.6% | **67.71%** | **45.83%** | **0.615** | Inter-round shop consolidation (`0 µs` combat overhead) |
| 2 | `v4_syn6` | 314.0K | 676.2 | 435.9 | 0.552 | **19.79%** | **+7.8%** | 62.50% | 42.71% | 0.594 | Optimal U-Net depth (`d=128`, `syn_depth=6`) |
| 3 | `v4_d160_syn8` | 494.5K | 1004.3 | 548.6 | **0.532** | 18.75% | -15.6% | 52.08% | 40.62% | 0.505 | Strongest R1 (`29.7%`), 2× heavier |
| 4 | **`v4_d96`** | **182.1K** | **509.7** | 408.5 | 0.598 | **18.23%** | -1.6% | 43.75% | 28.12% | 0.464 | Beats `v4_d160` at 44% of weights (`188 KB` `.wlcm8`) |
| 5 | `v4_d160` | 413.4K | 827.1 | 489.5 | 0.562 | 16.67% | +6.3% | 45.83% | 34.38% | 0.474 | Wider `d=160` (`syn_depth=4`) |
| 6 | `v4_k2` | 286.8K | 1294.0 | 608.5 | 0.573 | 15.62% | -1.6% | 32.29% | 32.29% | 0.531 | 2 inner CTM ticks/step (2× slower) |
| 7 | `v4_k4` | 286.8K | 2947.4 | 947.4 | 0.549 | 15.62% | -18.8% | 54.17% | 38.54% | 0.474 | 4 inner CTM ticks/step (`4.3×` slower, R1 overfit) |
| 8 | `v4_k2_cad1` | 286.8K | 2258.0 | 832.3 | 0.538 | 14.58% | -10.9% | 43.75% | 32.29% | 0.391 | Every-tick LTM + `k=2` |
| 9 | `v4_syn4` | 286.8K | 679.8 | 438.6 | 0.571 | 14.06% | +0.0% | 44.79% | 28.12% | 0.552 | `d=128`, `syn_depth=4` |
| 10 | `v4_hier_div8_k4` | 428.1K | 704.5 | 473.6 | 0.569 | 13.54% | **+7.8%** | 41.67% | 21.88% | 0.370 | Slow-brain (`div=8`, `k=4`), strong R1→R3 |
| 11 | `v4_d96_k2` | 182.1K | 1022.4 | 490.7 | 0.561 | 11.98% | -4.7% | 44.79% | 28.12% | 0.427 | `k=2` hurts `d=96` (`18.23% → 11.98%`) |
| 12 | `v4_syn8` | 340.4K | 757.0 | 475.8 | 0.572 | 11.46% | -6.2% | 36.46% | 33.33% | 0.401 | Over-compressed at `d=128` |
| 13–17 | `v4_hier_div6*`, `v4_graph_k2`, `v4_d96_syn6`, `v4_syn1` | 198–428K | 514–1362 | 388–617 | 0.536–0.618 | 8.85–11.46% | -7.8 to +3.1% | 31–47% | 26–34% | 0.36–0.51 | Shallow `syn=1` (`8.85%`) loses >2× vs `syn=6` |
| 18 | `v4_d160_syn6` | 454.4K | 769.9 | 512.9 | 0.547 | 4.69% | -1.6% | 44.79% | 29.17% | 0.370 | Single-seed PPO dip (shows seed variance at 454K) |

Extra internal ticks did not pay mid-combat (`k=2` and `k=4` were slower and weaker than `k=1` + `syn_depth=6`), echoing our earlier chess and two-hop findings. Running reverse-replay consolidation ticks during the inter-round shop pause (`v4_shop_dream`) instead updated Matrix LTM while observing opponent shop purchases, at zero combat latency cost.

## Suite 3 — GLM-5 and Kimi K3 mechanisms in 300K-param PPO (8 arms + control)

| Arm | Origin | Params | µs/step | Train s | Boot CE | `vsBig160-v2` | `vsV1` | `vsHard` | K/rd | Takeaway |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| **`v4_shop_dream`** *(control)* | CMM + AdamW | 314.0K | 738.4 | **433.5** | **0.552** | **23.44%** | **67.71%** | **45.83%** | **0.615** | Explicit Matrix LTM + AdamW |
| `v5_cmm_situ` | Kimi K3 `SiTU-GLU` | 330.4K | 724.6 | 872.8 | 0.595 | 12.50% | 39.58% | 28.12% | 0.370 | Led at 4 iters, trailed at 16 |
| `v5_delta_kda` | Kimi K3 `KDA` | 315.2K | 445.1 | 617.4 | 0.592 | 9.90% | 38.54% | 26.04% | 0.406 | `+58%` over `SimpleGDN`, still < half of Matrix LTM |
| `v5_cmm_attnres` | Kimi K3 `AttnRes` | 314.7K | 414.0 | 940.2 | 0.582 | 8.85% | 40.62% | 25.00% | 0.292 | Strong R1 (`15.6%`) for `+768` params |
| `v5_cmm_gate` | Kimi K3 Gated Attn | 330.4K | 551.5 | 892.7 | 0.589 | 8.85% | 33.33% | 21.88% | 0.365 | Helps boot CE, noisier under PPO |
| `v5_qknorm` | QK-Norm in CMM | 314.0K | 635.2 | 816.2 | 0.563 | 8.85% | 41.67% | 28.12% | 0.318 | Erases learned sink/LTM salience |
| `v5_delta_gdn` | GLM-5 `SimpleGDN` | 282.8K | **390.5** | 611.3 | 0.579 | 6.25% | 36.46% | 17.71% | 0.281 | Fast linear recurrence, weak multi-round recall |
| `v5_kda_muon` | KDA + Muon Split | 315.2K | 555.6 | 1828.6 | 0.570 | 5.73% | 28.12% | 28.12% | 0.286 | Muon hurt KDA (`9.9% → 5.7%`) at 3× time |
| `v5_muon_split` | GLM-5 Muon Split | 314.0K | 595.5 | 2013.7 | 0.572 | 5.21% | 34.38% | 25.00% | 0.286 | `4.5×` lower WR than AdamW, `4.6×` slower |

**Short-horizon inversion warning:** In a 4-iter local check (`ablations_local_k3_4iter.csv`), `v5_cmm_situ` (`31.25%` `vsV1`, `20.83%` `vsHard`) and `v5_cmm_attnres` (`6.25%` `vsBig160-v2`) beat `v4_shop_dream` (`3.12%` `vsBig160-v2`, `12.50%` `vsV1`) by `2–2.5×`, only to lose by ~2× at 16 iterations.

## Zero-guardrail ladder and 60 Hz rabbits (84 entrants, 6,600 rounds)

Removing aim-lock, dodge macros, hardcoded builds, and parry reward shaping let raw-control `v3`/`v4` CMMs sweep the top of the ladder. Adding 12 organic checkpoints from a from-scratch 60 Hz Rabbit (`--cadence 1 --pure-outcome --boot-iters 0`, which also broke the 30 Hz `Steel+Rig` `98.9%` build monoculture) bridged the skill gap to `HumanBot-400` so the anchor won `7.1%` of rounds instead of `0.0%`:

| Rank | Model | Arch | Size | Hz | True MMR | WR% | K/rd | Parries/rd |
|---:|---|---|---:|---:|---:|---:|---:|---:|
| 1 | `v4_cmm/gen07_elo2718` | `CMMv4 d=160 u4` | 418 KB | 30 | **1329** | 49.5% | 1.20 | 15.51 |
| 2 | `v5_syn6/gen00_elo2384` | `CMMv4 d=128 u6` | 324 KB | 30 | **1306** | 49.0% | 1.10 | 13.59 |
| 6 | `v5_d96_eff/gen00_elo2411` | `CMMv4 d=96 u4` | **188 KB** | 30 | **1276** | 42.8% | 1.04 | 15.63 |
| 13 | `v5_shop_dream/gen00_elo2448` | `CMMv4 d=128 u6` | 324 KB | 30 | **1259** | 40.0% | 0.99 | 15.29 |
| 31 | `big160_3k/gen01_elo2213` *(best guardrailed)* | `CMM d=160 m=8/8` | 263 KB | 20 | **1196** | 30.0% | 1.04 | 12.65 |
| 58 | `HardBot-0.85` | Scripted | 0 KB | 60 | **957** | 19.5% | 0.76 | 1.28 |
| 66 | `V1-Apex` | `MLP-64` | 11 KB | 30 | **840** | 15.2% | 0.63 | 0.08 |
| 71 | `v6_rabbit_60hz/gen07_elo2886` | `CMMv4 d=96 u4` | 188 KB | 60 | **527** | 10.1% | 0.21 | 1.95 |
| 75 | `HumanBot-400` *(anchor)* | `v1-Human` | 11 KB | 30 | **400** | 7.1% | 0.22 | 0.05 |

The top five zero-guardrail champions (`v4_cmm/gen07` through `gen02`, `418 KB` `.wlcm8` in WebAssembly) are live to play against directly in the browser at [warlok.xyz/?boss=cmm](https://warlok.xyz/?boss=cmm).

## Reading a silent CMM brain from a frozen 360M LLM (`modgrad-mouth`)

We attached four `GatedXAttn` blocks (`4.34M` trainable params, `17.35 MB`, Flamingo `tanh(α)` initialized at `α = 0` so step 0 is bit-identical to the frozen LM while `∂L/∂α ≠ 0`) before layers `[24, 26, 28, 30]` of frozen `SmolLM2-360M-Instruct` on an AMD RX 7600M XT. Directional finite-difference checks on-device matched analytical GPU gradients within `3.7×10⁻⁶ .. 5.5×10⁻⁴` relative error.

**Leak caught in v1.** Our first bridge reached `ΔNLL = +3.117 nats`, but auditing `WarlokBrain::capture()` revealed a shortcut: token 15 included a one-hot event tag (`2.0`) and 40 slices of raw `obs`. We deleted both. In `v2 --pure-brain`, the 16 `96-d` tokens carry only internal CMM state (`z`, `6× STM`, `6× Matrix LTM`, `2× sync`, scaled policy/`V(s)`/`ΔV`), and prompts for Banter/Coach/Balance are byte-for-byte identical across events.

On `510` train / `90` held-out validation moments across 46 matches, epoch 6 reached `val_ON = 0.6333` (`ppl 1.88`) vs `val_MASK = 3.7206` (`ppl 41.29`, **`ΔNLL = +3.0873 nats`**, `21.9×` perplexity reduction). To separate domain conditioning from moment-specific causal decoding, we ran counterfactual brain-swaps (`kind_j ≠ kind_i`, non-zero):

| Evaluation target | Matched NLL (`ppl`) | Swapped NLL (`ppl`) | Zero-Masked NLL (`ppl`) | `Δ_swap` (`ppl` ratio) | `Δ_mask` (`ppl` ratio) | Pairwise swap acc |
|---|---:|---:|---:|---:|---:|---:|
| Same CMM, unseen matches (360 pairs) | **0.6333** (`1.88`) | 0.8220 (`2.28`) | 3.7206 (`41.29`) | `+0.1887` (`1.21×`) | `+3.0873` (`21.92×`) | **75.6%** (`272/360`) |
| Same CMM, identical prompts (304 pairs) | **0.7026** (`2.02`) | 0.8836 (`2.42`) | 3.7657 (`43.19`) | `+0.1810` (`1.20×`) | `+3.0631` (`21.39×`) | **75.7%** (`230/304`) |
| Zero-shot `2237 LavaDemon` (+5 RSI gens, 360 pairs) | **1.7834** (`5.95`) | 2.0918 (`8.10`) | 3.5985 (`36.54`) | `+0.3084` (`1.36×`) | `+1.8150` (`6.14×`) | **57.5%** (`207/360`) |

Most of `Δ_mask` (`~2.88 nats`) is bridge-driven domain conditioning, while **`+0.181 nats` (`75.7%` pairwise accuracy, >9σ above 50%)** is causal state decoding. Five self-play generations later, zero-shot transfer still beats zero-masking by `6.14×`, but NLL rises from `0.63 → 1.78` because self-play rotates the CMM's internal basis.

## Open limitations

- **Multi-seed ablation confirmation:** Every arm in Suites 1–3 is 1 training seed; row 18 (`v4_d160_syn6`, `4.69%`) shows single-seed PPO variance directly. Key contrasts (`v4_shop_dream` vs `v4_syn6` vs `v5_delta_kda` vs `v5_muon_split`) need ≥3 seeds.
- **Template diversity in `warlok_mouth` v2:** `600` moments across `~3–4` phrasing families per event kind prove latent state decoding, not open-ended speech.
- **Supervised vs RL defaults:** Paper-faithful `SuperGluLn + Ordered + Zeros` matched the CMM paper on supervised recall/sort, while `TwoStage + Distinct + Learned` led Suite 1 PPO; we have not yet isolated why.
