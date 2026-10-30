---
name: modgrad
description: Add modgrad training-metrics logging to a repo and show the user a live dashboard. Use when the user asks to track, log, monitor, chart or debug a training run (loss curves, evals, LR, rewards) with modgrad, or to "send metrics to modgrad" / {base}.
---

# Add modgrad logging to this repo

Server: {base}. Quickstart (plain text, always current): `curl -s {base}/llms.txt`.
Full API reference: `curl -s {base}/api/v1`. Done means: the user's training ran once
through modgrad, the run has rows, it is finished, and you gave the user its URL.

## 1. Credentials

- If `.modgrad.json` exists here or in a parent, or `MODGRAD_TOKEN` is set, reuse it.
- Else, with the CLI (`modgrad --version` works): `modgrad init --server {base}`
  (writes `.modgrad.json` with a token and gitignores it).
- Else: `curl -sX POST {base}/api/v1/projects -d '{"name": "<repo-name>"}'` and keep
  `project`, `token`, `board` from the reply. Export `MODGRAD_URL={base}` and
  `MODGRAD_TOKEN=<token>` for the commands you run. Never write the token into a
  tracked file.

## 2. Find the training entry point and how it reports

Look for `train*.py`, `scripts/`, `Makefile`/`justfile` targets, `pyproject` scripts,
`torchrun`/`accelerate launch` commands in the README. Read the loop before changing
anything; never rewrite the user's training code.

| what you find | door | change |
|---|---|---|
| `import wandb` | code | `perl -pi -e 's/^import wandb$/import modgrad as wandb/' <file>` after `pip install "git+https://github.com/rotkonetworks/modgrad.com#subdirectory=clients/python"`; or use pipe/wrap instead |
| HF `Trainer` | wrap or pipe | none: its printed dicts `{'loss': 0.4, ...}` are parsed |
| Lightning, Keras, plain loop that prints `step N loss X` | wrap or pipe | none |
| loop that prints nothing useful | code or pipe | add one line per logging step: `print(f"step {step} loss={loss:.6f} lr={lr:.3e}", flush=True)` |
| non-Python (Rust, C++, JAX via shell) | pipe, or code with curl | none, or one POST per step |

Doors:
- wrap (CLI installed): `modgrad run --name <run> -- python train.py`
- pipe (no install): `curl -fsSo modgrad_pipe.py {base}/pipe.py`, then
  `python -u train.py 2>&1 | python3 modgrad_pipe.py <run>`; it echoes output,
  streams every 5 s and finishes the run at EOF. Use `python -u`.
- code: `POST {base}/api/v1/runs/<run>/log` with `{"step": 10, "loss": 0.52}` and
  `Authorization: Bearer $MODGRAD_TOKEN`; send `{"finish": true}` (or POST
  `.../finish`) at the end. Wrap every send in try/except: logging must never crash
  training. Only rank 0 logs in distributed runs.

Run names: 1-3 `/`-separated parts of `[A-Za-z0-9_.-]`. With a project token a
name without `/` goes into the token's project. Name seeds `<config>_s1`, `_s2`.

## 3. Run it once, short

Run a short version (few steps, small data) through the chosen door. If the user's
job is long, start it and check while it runs instead of waiting for the end.

## 4. Verify

- `curl -s "{base}/api/index?project=<project>"`: the run is listed with a
  `last_step`, and `finished: true` once done.
- `curl -s "{base}/api/v1/runs/<project>/<run>/history?keys=loss"`: has values.
- No rows: the script printed nothing parseable (check the reply's `unparsed_sample`
  from the pipe/text door) or Python buffered its output (use `-u`).
- `%` and other units are stripped (`"7.5%"` -> 7.5); text values are skipped and
  listed under `ignored` in the reply.

## 5. Tell the user

Give the board URL (`board` from step 1, or `{base}/#run=<project>%2F<run>`), the
exact command to rerun, and where the token lives. The board URL is unguessable but
not private: anyone with it can read.
