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
claim it. Each write resets that clock, but not the token's: the token stops working
**30 days after it was made** (`expires_unix` in the reply), however often you
write. To keep logging past that, [claim the project](#claiming-a-project) and make
a new token. Today that works for a board started with *Start tracking*, from the
browser tab that started it, before its token expires.

The [SSH pipe](/docs/ssh) gives every SSH key its own project. It belongs to the key
and is kept, not deleted after 30 days.

## Tokens

| token | prefix | can do |
|---|---|---|
| project token | `obsp_…` | create and write any run in its project; read the project when it is private |
| run token | `obsr_…` | write one run; returned once, when a run is created with `POST /api/v1/runs` |

Send either as `Authorization: Bearer <token>`. The wandb client sends
`WANDB_API_KEY` for you. An anonymous project's token expires 30 days after it was
made (the `expires_unix` in the reply that created it), however often you write.
So does each token that `ssh ssh.modgrad.com token` prints; run it again for a new
one.

Signed in, you can make more tokens for your projects on the account page (or with
`POST /api/v1/me/tokens`), each with a label and an optional expiry, and revoke
them. A new token is shown once.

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

You claim an anonymous project on the account page of
[app.modgrad.com](https://app.modgrad.com). Today the page offers a **claim**
button only for boards started with *Start tracking* in the same browser tab: the
tab keeps the board's token, and the claim needs it while it is still live (30 days
from when it was made). So sign in (in any tab), then go back to the tab that
started the board, reload it, open the account page there and press **claim**.
Closing that tab loses the token.

Claiming a project you started from the command line (with `curl` or the wandb
package) is coming to the account page. Keep the `claim` URL from the reply that
created the project: its claim token does not expire while the project exists, though opening the URL today
only shows instructions and does not claim the project.

A claimed project is yours. It becomes private, and it is no longer deleted for
inactivity. An unclaimed project is deleted after 30 days without new data.

Claiming does not renew the old token: tokens issued while the project was
anonymous keep their 30-day expiry. Make a new token for the project (see
[tokens](#tokens)) and use that one from then on.

An SSH key's project is not claimed with a link: sign in with the key
(`ssh ssh.modgrad.com login`), and it is already yours.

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
