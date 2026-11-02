# User scripts in panels (Plush)

Status 2026-10-31: assessment, nothing built.

## Want

Let users transform series at view time beyond the query language's stages (custom smoothing,
derived metrics, small analyses), the way Grafana transformations or notebook cells do. Scripts
come from other people on shared boards, so they run only in the viewer's browser, in a Web
Worker, with a step budget, and see nothing but the series handed to them.

## Plush (github.com/maximecb/plush, Apache-2.0)

A small dynamically typed language and register-based VM by Maxime Chevalier-Boisvert: classes,
closures, arrays, dicts, byte arrays, a copying GC per actor, actor-based parallelism, fast
interpreter. Read at commit depth 1 on 2026-10-31 (v0.6.27, ~20k lines of Rust).

What it would take to run it as an embedded, sandboxed engine compiled to wasm32:

| gap | in the code | work |
|---|---|---|
| no library target | `src/main.rs` declares every module; no `lib.rs` | add `lib.rs`, keep the CLI as a bin |
| graphics, audio | `window.rs`, `audio.rs` on `sdl2` (a hard dependency) | make SDL an optional feature |
| networking | `net.rs`: blocking TCP host functions | feature-gate; never in the sandbox |
| file access | `lexer.rs` reads sources and imports with `std::fs` | sources passed in as strings |
| allocator | `alloc.rs` reserves address space with `mmap`/`mprotect` (`VirtualAlloc` on Windows) | a wasm path on a growable buffer |
| actors | `vm.rs` spawns OS threads | single-actor mode on wasm32-unknown-unknown |
| no fuel | the VM loop has no instruction or step budget | a counter in the dispatch loop, checked every N instructions |
| host API | host functions are a fixed table | a narrow table for us: series in, series out |

Estimate: several days for a working fork, plus keeping it current with a project that moves
fast and calls itself a work in progress. Best done **upstream** (a `wasm` feature, a library
target and a fuel limit are useful to Plush itself), so the first step is to ask the author.

## Meanwhile

The query language already covers most transforms (formulas `d = a - b`, ema, norm, baseline,
aggregation, x mapping). Gaps worth closing there first: rolling windows (min/max/mean over k
steps), differences and rates, clamps, and per-series constants. Scripts come after, for what a
declarative stage cannot say.
