---
title: Limits and pricing
section: Track runs
order: 60
description: What is free on app.modgrad.com: 1 GB of storage per account, 200 MB per anonymous project, 100 runs per project, and the per-request limits.
---

# Limits and pricing

app.modgrad.com is in early beta. It is free to use within these limits. Paid plans
for bigger runs and longer history are planned, not available yet.

## Storage

| who | limit |
|---|---|
| an account | **1 GB** in total, summed over all its projects |
| an anonymous project | **200 MB**; deleted after 30 days without new data unless claimed, and its token expires 30 days after it was made |
| an SSH key not yet used to sign in on the web | **200 MB** over its project; the project is kept |
| any project | **100 runs** |

Usage is the size of the project's data on disk. A write that would cross a limit
is refused with HTTP 413 and `"code": "quota_exceeded"`. Finishing a run, and its
summary, config and metadata, are never refused, so a run that hits the limit can
still end cleanly.

## Per request

| what | limit |
|---|---|
| one log body | 4,096 rows, 65,536 values, 32 levels of nesting, 2 MiB |
| one raw-text line | parsed for metrics up to 8 KiB |
| one file | 64 MiB |
| files of one run | 1 GiB |

The wandb client sends batches well under these. A body over a limit is refused
with HTTP 413.

## Retention

Claimed and account-owned projects, and SSH keys' projects, are kept until you
delete them. Anonymous projects are deleted 30 days after their last write; see
[projects](/docs/projects#anonymous-projects).

Training in Rust? [The Rust SDK →](/docs/sdk)
