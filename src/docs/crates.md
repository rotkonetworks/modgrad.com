---
title: Crates
section: Rust SDK
order: 120
description: The crates in the cleaned modgrad workspace, grouped into the core robotics/bot stack and optional LLM-mouth and research crates.
---

# Crates

The workspace checks cleanly on CPU (`cargo check --workspace`) with zero GPU
toolkits required. Lower layers don't depend on higher ones, so you can depend on
only the crates you need.

## Core robotics & bot stack

| crate | contents |
|---|---|
| **modgrad-ctm** | `cmm` (`Ctm<CmmMemory>`, `CoreOptions::cmm_v4`, `SalienceBuffer`, `consolidate_reverse`, `settle_penalty`, `lejepa::sigreg`, `DeltaMemory`, `AttnRes`, `SiTU-GLU`), classic CTM, spatial maze CTM, and legacy graph composition |
| **modgrad-autograd** | `Ops` trait with zero-overhead `Eager` inference (CPU/WASM) and `Tape` reverse-mode autodiff (training) |
| **modgrad-memory** | `experience` (`FeltEpisodicMemory`, `ExperienceSnapshot`, `Affect`, `KeepHeadsAndLatestFelt`, retroactive appraisal), `chains`, `episode`, `entity`, `topic`, `gated_delta`, `ngram_hints`, `slot_index` |
| **modgrad-training** | `AdamW`, `Adam`, `SGD`, warmup/cosine schedules, `rl_weights` (`TailRL` / uniform PPO), `cem`, `hl_gauss`, `mixture`, `weighted_mle`, checkpointing |
| **modgrad-compute** | `Linear`, tensor ops, batched dispatch, GPU-resident buffers (`GpuVec`) |
| **modgrad-device** | CPU, CUDA, ROCm, KFD and Vulkan backends; see [compute backends](/docs/compute-gpu) |
| **modgrad-persist** | wincode / JSON / bincode save and load, `f32` / `f16` / `i8` quantization |
| **modgrad-wasm** | WebAssembly bindings for browser deployment (runs the [maze demo](/demos/maze)) |
| **modgrad-traits** | core traits: `Brain`, `LossFn`, `Encoder`, `Vjp`, `TokenInput` |

## Optional LLM mouth & research crates

| crate | contents |
|---|---|
| **modgrad-mouth** | `GatedXAttn` Flamingo/Queen bridge letting a frozen LLM (`SmolLM2` / `SmolLM3`) read pure `ExpertMemory` / `ExperienceSnapshot` tokens — **runs in pure CPU f32 by default**, resident HIP/BLT with `--features rocm` |
| **modgrad-transformer** | transformer blocks, attention, RoPE, KV cache, `GptModel`, `GptModelResident` |
| **modgrad-io** | telemetry streaming, safetensors / ONNX / GGUF loaders, Hugging Face tokenizer wrapper |
| **modgrad-blt** | byte-latent transformer ([Pagnoni et al. 2024](https://arxiv.org/abs/2412.09871)): entropy patcher, local encoder/decoder, cross-attention |
| **modgrad-lm-memory** | language-model memory harness (`modgrad-lm-memory-bench` includes `em0_felt_cmm` behind `--features rocm`) |
| **modgrad-codec** | VQ-VAE, FSQ, audio codec, SNAC, byte n-gram hashing, legacy visual encoders |
| **modgrad-data** | multimodal tokenization and lazy streaming |
| **modgrad-ffn** | SwiGLU MLP language prior + `FrozenCerebellum` trait |
| **modgrad-sheaf** | sheaf-ADMM generalizing maze solver with autodiff |
| **modgrad-serve** | local inference server (REST, Anthropic Messages API, MCP) |
| **modgrad-substrate** | host observability: CPU frequency, throttle counters, thermal sensors |
| **modgrad-chess** | chess encoding and recall helpers (powers the [Magnus demo](/demos/magnus)) |
| **modgrad-c27-wasm** | browser build of trained C27 pointer-chase models |

## Runtime and key examples

**isis** is an optional 8-region multimodal runtime built on the SDK. It now
defaults to **CPU** (`rocm` is opt-in) and is not needed to use the SDK.

```bash
cargo run -p bot_controller --release     # pure-CPU robotics/bot training, felt memory & latency bench
cargo run -p mazes --release              # spatial maze CTM training & tick-scaling eval (S2)
cargo run -p parity --release             # adaptive exit & tick-depth benchmark
cargo run -p minictm --release            # minimal CTM text trainer
```

Other active examples include `maze_viz`, `dream_bench`, `bench_brain_crossover`,
`brain_qwen_nll`, `lm_validate`, `qwen_chat`, `qwen_load_smoke`, `smollm3_parity`,
`mouth_smoke`, `ocr_smoke`, `bezier_fit`, and the `--features rocm` gated `blt_*`
and `multimodal_smoke` checks.

Next: [compute backends →](/docs/compute-gpu)
