---
title: HTTP API
section: Track runs
order: 20
description: Log metrics, raw log text, text samples and files to app.modgrad.com with plain HTTP, and read them back. Bearer tokens, JSON bodies, live updates over Server-Sent Events.
---

# HTTP API

A small JSON API. Anything that can send an HTTP POST can log a run. The full
reference is served by the app itself at
[app.modgrad.com/api/v1](https://app.modgrad.com/api/v1), and a one-screen version
for coding agents at [app.modgrad.com/llms.txt](https://app.modgrad.com/llms.txt).

Below, `$MODGRAD_TOKEN` is a project token from `POST /api/v1/projects`
(see the [quickstart](/docs/quickstart)). Bodies are JSON whatever the
`Content-Type`, so plain `curl -d` works.

## Log metrics

```bash
curl -X POST https://app.modgrad.com/api/v1/runs/my-run/log \
  -H "Authorization: Bearer $MODGRAD_TOKEN" -d '{"step": 10, "loss": 0.52}'
```

The run is created on its first write. A run id without `/` is put in the token's
project: `my-run` becomes `<project>/my-run`.

A body is one of:

- one row: `{"step": 10, "loss": 0.52, "acc": "71.5%"}`
- many rows: a JSON array, or NDJSON (one object per line)
- an envelope: `{"rows": [...], "events": ["checkpoint saved"], "config": {"lr": 3e-4}, "summary": {"best_loss": 0.4}, "finish": true}`

Row rules:

- `step` is optional; a row without one goes one past the run's last step.
  W&B's `_step` is accepted too.
- Values are numbers or numeric strings (`"3.4"`, `"7.5%"`, `"1e-3"`). `null`,
  `"nan"` and `"inf"` are stored as gaps; `true`/`false` as 1/0. Units are
  dropped: `"7.5%"` is stored as 7.5.
- Nested objects are flattened with `/`: `{"train": {"loss": 1}}` is `train/loss`.
- `{"histogram": {"edges": [...], "counts": [...]}}` and
  `{"tensor": {"shape": [...], "data": [...]}}` are stored as arrays.
- Other text values are skipped and listed under `ignored` in the reply.

Re-sending a row is harmless: rows are appended, and reads merge by step, last write
wins per (step, key).

## Finish a run

```bash
curl -X POST https://app.modgrad.com/api/v1/runs/my-run/finish \
  -H "Authorization: Bearer $MODGRAD_TOKEN"
```

Until it is finished, a run shows as running. You can also finish with
`"finish": true` in a log envelope, or `?finish=1` on `/text`. An optional body is
merged into the summary, e.g. `{"exit_code": 0}`.

## Log raw text

`POST /api/v1/runs/<id>/text` takes a training script's stdout as it is. Each line
is parsed for metrics: `step 1250: loss 3.48 acc 7.5%`,
`iter 100 | loss=2.31 | lr 3e-4`, `[epoch 2/10] train_loss: 0.45`, tqdm postfixes,
`{'loss': 0.4}` dicts. Printed names become lower-case keys (`Train Loss` becomes
`train_loss`). `?events=unparsed` also keeps the lines without metrics as events.

To stream, post new whole lines every few seconds, and print the step on every
metric line. The app serves a small stdlib Python script that does this, at
[app.modgrad.com/pipe.py](https://app.modgrad.com/pipe.py):

```bash
curl -s https://app.modgrad.com/pipe.py -o modgrad_pipe.py
export MODGRAD_TOKEN=<token>
python3 modgrad_pipe.py my-run -- python -u train.py
```

It echoes every line, posts new lines every few seconds, records the command's exit
code in the run summary and finishes the run at the end. A failed send is reported
and retried; it never stops training.

The [SSH pipe](/docs/ssh) does the same with nothing to download.

## Text samples

`POST /api/v1/runs/<id>/samples` stores generations for SFT, RL or evals:

```json
{"step": 1200, "key": "eval/gsm8k", "prompt": "...", "completion": "...", "reward": 0.73}
```

Log the same prompts at every eval step and the dashboard shows how the completions
of one prompt change across steps.

## Files

`PUT /api/v1/runs/<id>/files/<path>` stores a file (a checkpoint, a config) with an
existing run; `GET` the same path downloads it. Plain relative names only.

## Read

Reads of a public project need no token; reads of a private one need the owner's
session or a token for the project.

| request | returns |
|---|---|
| `GET /api/index?project=<p>` | the run list |
| `GET /api/v1/runs/<id>/history?keys=a,b` | `{"steps", "t", "columns": {key: [...]}}` |
| `GET /api/v1/runs/<id>/config`, `/summary`, `/events` | those parts of the run |
| `GET /api/v1/runs/<id>/samples` | stored samples |
| `GET /api/v1/stream?project=<p>` | live updates (Server-Sent Events) for a project |
| `GET /api/v1/runs/<id>/stream` | live updates for one run |

## Names the dashboard understands

- `layers/<i>/<stat>` (e.g. `layers/0/grad_norm`) is drawn as a layer × step heatmap.
- `eval/<benchmark>/<metric>` (e.g. `eval/gsm8k/acc`) goes in the evals table.
- `loss`, `grad_norm`, `lr`, `tokens_seen`, `reward`, `kl`, `entropy` and
  `response_length` make up the default board.

## Errors

Every error is JSON `{"error", "example", "help", "message"}`: what was wrong, a
corrected request, and both as one paragraph. 400 is a bad body, 401 a missing,
unknown or expired token, 403 a token that does not cover this run, 413 a body or
storage limit (see [limits](/docs/limits)), 409 a run that has its own run token,
429 too many MCP calls at once, 507 the server is short of disk (retry later; the
reply has `Retry-After`), and 503 and 504 mean overloaded: retry.
