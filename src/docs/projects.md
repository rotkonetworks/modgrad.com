---
title: Projects and tokens
section: Track runs
order: 50
description: Anonymous projects, project and run tokens, signing in with a passkey, SSH key or zafu key, claiming an anonymous project, and private versus public projects.
---

# Projects and tokens

Runs live in projects. A token gives write access to one project.

## Anonymous projects

`POST https://app.modgrad.com/api/v1/projects` makes a project with no account.
Its name is `anon-<16 hex>` (or `anon-<name>-<16 hex>` if you send
`{"name": "..."}`). The random part keeps it unlisted: it is not in any public
list, and only people with the board link find it. Anyone with the link can watch
it.

An anonymous project is deleted after **30 days without new data**, unless you
claim it. Each write resets the clock. The [SSH pipe](/docs/ssh) gives every SSH key
its own anonymous project, under the same rule.

## Tokens

| token | prefix | can do |
|---|---|---|
| project token | `obsp_…` | create and write any run in its project; read the project when it is private |
| run token | `obsr_…` | write one run; returned once, when a run is created with `POST /api/v1/runs` |

Send either as `Authorization: Bearer <token>`. The wandb client sends
`WANDB_API_KEY` for you. Anonymous project tokens expire (the `expires_unix` in the
reply that created them).

Signed in, you can make more tokens for your projects, each with a label and an
optional expiry, and revoke them. A new token is shown once.

## Signing in

Open [app.modgrad.com](https://app.modgrad.com) and sign in with any of:

- a **passkey**;
- an **SSH key**: run `ssh ssh.modgrad.com login` and open the link it prints
  (valid 10 minutes);
- a **zafu** key (sign a challenge with an ed25519 key).

Email sign-in is off for now. One account can hold several of these: signed in,
adding a new one attaches it to your account. A credential that already belongs
to another account is refused.

## Claiming a project

Signed in, claim an anonymous project with its token: open the `claim` link from
the reply that created it. A claimed project is yours. It becomes private, and it
no longer expires.

## Private and public

Each project you own is private or public, and you can switch it.

- **Private**: only you (signed in) or a holder of one of its tokens can read it:
  the run list, histories, configs, summaries, events, samples, boards.
- **Public**: anyone can read it, and it is listed on your public profile if you
  set a profile handle.

Projects you create while signed in are private by default. Names are 3 to 40
characters of `a-z`, `0-9` and `-`.

## Your account

The account page shows your credentials, projects with their size, sessions,
tokens, and your storage use against your [limit](/docs/limits). You can remove a
credential (not the last one), end sessions, and delete the account with all its
sessions, tokens and project data.
