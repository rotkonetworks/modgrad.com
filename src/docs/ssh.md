---
title: SSH pipe
section: Track runs
order: 30
description: Stream a training script's output into a run with ssh and nothing to install. Your SSH key is your identity; the same key always logs to the same project.
---

# SSH pipe

If you have `ssh`, you can log a run:

```bash
python train.py 2>&1 | ssh ssh.modgrad.com
```

- Your output is echoed back unchanged, so you still see it.
- The run's dashboard link is printed first, on stderr.
- Metric lines become rows, parsed as on the [`/text` endpoint](/docs/http-api#log-raw-text):
  `step 1250: loss 3.48 acc 7.5%`, `iter 100 | loss=2.31`, tqdm postfixes and so
  on. Print the step on every metric line.
- When the script ends (end of input), the run is finished with exit code 0. A
  dropped connection leaves it unfinished.

## Your key is your identity

There is no signup and no password. Any key type is accepted. The key's
fingerprint maps to a project, made on your first connect, and the same key always
lands in the same project. The project belongs to the key: it is not deleted for
inactivity, and it is public to anyone with its link. Until you sign in on the web
with the key (`ssh ssh.modgrad.com login`), it has the anonymous allowance of
200 MB; after that, your account's 1 GB (see [limits](/docs/limits)).

## Commands

Each connection runs one fixed command, never a shell:

| command | what it does |
|---|---|
| `ssh ssh.modgrad.com` (with input piped in) | stream into a new run with an automatic name |
| `ssh ssh.modgrad.com run <name>` | the same, into the run `<project>/<name>` |
| `ssh ssh.modgrad.com token` | print a new project token for this key's project, for the [HTTP API](/docs/http-api) or wandb; it expires after 30 days, so run it again for a new one |
| `ssh ssh.modgrad.com runs` | list this key's runs |
| `ssh ssh.modgrad.com tail <run>` | latest values of a run |
| `ssh ssh.modgrad.com login` | a one-time link, valid 10 minutes |
| `ssh ssh.modgrad.com help` | usage |

## Signing in with your key

`ssh ssh.modgrad.com login` prints a link. Open it in a browser and it either signs
the browser in with this key, or, if the browser is already signed in, adds the key
to that account. A key you paste into your account on the web gets only `login`
and `help` until such a link confirms it.

## Using the token with wandb

First get a token:

```bash
ssh ssh.modgrad.com token
```

It prints the token on stdout, and on stderr a line
`modgrad: project token for <project> (expires in 30 days; ...)` that names this
key's project. Put both into the environment:

```bash
export WANDB_BASE_URL=https://app.modgrad.com
export WANDB_API_KEY=<token>
export WANDB_PROJECT=<project>
python train.py
```

wandb needs `WANDB_PROJECT`: inside a git checkout it otherwise names the project
after the repository, and the token refuses that. The token is for this key's
project, so wandb runs land next to your piped ones.
