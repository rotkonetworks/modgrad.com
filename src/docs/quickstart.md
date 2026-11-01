---
title: Quickstart
section: Track runs
order: 10
description: Track a training run on app.modgrad.com with the unmodified wandb package. No account needed: one curl for a project token, three environment variables, run your script.
---

# Quickstart

[app.modgrad.com](https://app.modgrad.com) tracks training runs. It speaks the
W&B protocol, so the `wandb` package you already use logs to it; the only change is
the project name (below). You do not need an account to start.

## 1. Get a project

```bash
curl -s -X POST https://app.modgrad.com/api/v1/projects
```

The reply is JSON:

```json
{"project": "anon-…", "token": "obsp_…", "board": "<url>", "claim": "<url>", "expires_unix": …}
```

- `token` writes to this project. Keep it like a password.
- `board` is the project's dashboard. Anyone with the link can watch it.
- `claim` holds a claim token for this project, which does not expire while the
  project exists. Opening it only shows instructions; it does not claim anything.
  Claiming a project you started from the command line is coming to the account
  page (see
  [claiming a project](/docs/projects#claiming-a-project)).

To give the project a readable name, send one:
`curl -s -X POST https://app.modgrad.com/api/v1/projects -d '{"name": "coldstart"}'`
gives `anon-coldstart-<16 hex>`.

## 2. Run your wandb script

```bash
pip install wandb
export WANDB_BASE_URL=https://app.modgrad.com
export WANDB_API_KEY=<token>
export WANDB_PROJECT=<project>
python train.py
```

`<project>` is the `project` field of the reply (`anon-…`). Set it: inside a git
checkout wandb otherwise names the project after the repository, and the token
refuses it. Don't pass a different `project=` to `wandb.init()`, which overrides
`WANDB_PROJECT`. Each W&B run becomes the run `<project>/<run id>`.

## 3. Open the board

Open the `board` URL. Charts update while the script runs. A run shows as running
until `wandb.finish()` (or the end of the script).

## What the W&B door covers

The server answers the calls the `wandb` client makes to log a run: run creation
and resume, history, config, summary, finish, and file uploads; also `wandb.Api()`
reads, sweeps and `use_artifact` downloads. Media,
`wandb.save()` files and artifact files are stored as the run's files;
`wandb.Table` and `wandb.Image` also show up as a table event and an image.

The unmodified client is tested against the server with a suite of 25 cases,
among them the basic loop, context manager, resume by id, config access, `define_metric`,
tables, images, histograms, plots, artifacts, `wandb.watch`, the Hugging Face
Trainer, Lightning's `WandbLogger`, environment variables, offline and disabled
modes, several runs in one process and summary semantics. All 25 pass against the
server code behind app.modgrad.com (last run 2026-11-01, on the build before the live
one, which changed only error messages).

## Not using wandb?

- [HTTP API](/docs/http-api): log from curl or any language.
- [SSH pipe](/docs/ssh): `python train.py 2>&1 | ssh ssh.modgrad.com`, nothing
  to install.
- [MCP](/docs/mcp): let a coding agent read and summarize your runs.
- Training in Rust with the modgrad SDK? See
  [log to modgrad from Rust](/docs/log-from-rust).

Looking for the Rust SDK quickstart that used to be on this page? The SDK docs
start at [the Rust SDK](/docs/sdk).

Limits and what is free: [limits and pricing](/docs/limits).
