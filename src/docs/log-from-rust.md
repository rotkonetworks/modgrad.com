---
title: Log to modgrad from Rust
section: Rust SDK
order: 140
description: How a Rust training program sends its metrics to app.modgrad.com today (print lines and pipe them, or post JSON rows), and what is in progress: a native logger and per-neuron summaries for the neuron view.
---

# Log to modgrad from Rust

The SDK has no logging client of its own yet; a native Rust logger is planned. A
Rust training program can still log to [app.modgrad.com](https://app.modgrad.com)
today in two ways that need nothing from the SDK. You need a project token first:
see the [quickstart](/docs/quickstart).

## Print lines, pipe them

The server reads metrics out of ordinary log lines. Print the step on every metric
line:

```rust
eprintln!("step {step}: loss={loss:.4} lr={lr:e}");
```

Then pipe the program's output into a run, over SSH with nothing to install:

```bash
cargo run --release -p my-trainer 2>&1 | ssh ssh.modgrad.com run my-run
```

or with the app's `pipe.py` and a token (it also records the exit code):

```bash
curl -s https://app.modgrad.com/pipe.py -o modgrad_pipe.py
export MODGRAD_TOKEN=<token>
python3 modgrad_pipe.py my-run -- cargo run --release -p my-trainer
```

The SDK's own `minictm` example prints lines of this shape on stderr
every 200 steps (`step   200: loss=2.310 avg50=2.400 acc=11/32`): the parser takes the
step, `loss` and the other values, and reads a fraction like `11/32` as `acc` and
`acc_total`.
The line formats it understands are listed under
[log raw text](/docs/http-api#log-raw-text).

## Post JSON rows

For exact keys and nested names, write one JSON object per line (NDJSON) and post
it. With `serde_json`:

```rust
use serde_json::json;
use std::io::Write;

let mut out = std::fs::File::create("rows.ndjson")?;
for (step, loss) in losses.iter().enumerate() {
    writeln!(out, "{}", json!({"step": step, "train": {"loss": loss}}))?;
}
```

```bash
curl -X POST https://app.modgrad.com/api/v1/runs/my-run/log \
  -H "Authorization: Bearer $MODGRAD_TOKEN" --data-binary @rows.ndjson
```

Use `--data-binary`, not `-d`: `-d` strips the newlines that separate the rows. One
body takes up to 4,096 rows. Nested objects become `train/loss`. Any HTTP client
works the same way from inside the program; see the [HTTP API](/docs/http-api).

## In progress: neuron summaries

The app's planned neuron view (follow one unit through training: its strongest
inputs up and down, how its activations are spread, which read-outs use it) is
built from summaries the training process computes itself. On our development
branch, not yet released:

- **Health metrics** per recorded state, cheap enough to log at every log step as
  ordinary metrics named `neurons/<state>/<metric>`: the share of the signal carried
  by the single largest unit (`sink_share`), the fraction of dead units
  (`dead_frac`) and, for bounded states, saturated ones (`sat_frac`), the effective
  rank (`erank`, `erank_frac`), `rms`, and quantiles of the per-unit mean and
  standard deviation.
- **Per-neuron inspection** of a checkpoint (top inputs at both poles, a histogram
  of the activation, the read-out pairs that use the neuron) and a compact binary
  format for it, shared with the app.

The app does not take these yet. Once both sides are released, this page will show
how to send them.
