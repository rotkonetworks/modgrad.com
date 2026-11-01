---
title: Limits and pricing
section: Track runs
order: 60
description: What is free on app.modgrad.com: 1 GB of storage per account, 200 MB per anonymous project, 100 runs per project, and the per-request limits.
---

# Limits and pricing

Free within these limits. Paid plans for bigger runs are coming.

## Storage

| who | limit |
|---|---|
| an account | **1 GB** over all its projects |
| an anonymous project | **200 MB** |
| an SSH key not yet used to sign in on the web | **200 MB** |
| any project | **100 runs** |

A write that would cross a limit gets HTTP 413 with `"code": "quota_exceeded"`.
Finishing a run, and its summary, config and metadata, are never refused, so a run
at the limit still ends cleanly.

## Per request

| what | limit |
|---|---|
| one log body | 4,096 rows, 65,536 values, 32 levels of nesting, 2 MiB |
| one raw-text line | parsed for metrics up to 8 KiB |
| one file | 64 MiB |
| files of one run | 1 GiB |

The wandb client stays well under these. A body over a limit gets HTTP 413.

## Retention

Claimed projects, account projects and SSH-key projects are kept until you delete
them. Unclaimed anonymous projects are deleted after 30 days without new data; see
[projects](/docs/projects#anonymous-projects).
