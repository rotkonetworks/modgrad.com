# app.modgrad.com on rotko infra (deployed 2026-11-01)

Live: `https://app.modgrad.com` (the obs app), SSH door `ssh ssh.modgrad.com`. The static site
`modgrad.com` and `modgrad.com/app` still run on the old host until the cut-over.

## Where

* bkk07, **CT 7470 `web-bkk07`**: unprivileged LXC, `nesting=1` (systemd sandboxing needs it), 8 cores,
  16 GB, `cpuunits 10` (validator and RPC guests win contention), 32 GB root on `bkk07pool`, no swap.
* Public IPv4 **160.22.180.54/32** on `vmbr2`, gw 10.155.100.7 (the quicnet model); announced by the host's
  `pve-guest-routes` (proto 77) to BIRD. No IPv6 yet (needs a host route on bkk07).
* DNS (Porkbun, modgrad.com zone): `A app` and `A ssh` → 160.22.180.54, TTL 600.

## What runs (and nothing else)

* No sshd, no MTA (purged). Manage with `pct enter 7470` from the host.
* `nftables.conf`: default-deny inbound; 80/443 and the SSH door (public 22 redirected to the app's
  unprivileged 2222); ICMP essentials.
* nginx 1.22 (Debian) on 80/443, `app.modgrad.com.nginx` (= `deploy/app/nginx/app.modgrad.com.conf`, upstream
  127.0.0.1:8790, certbot's TLS lines, HSTS 1 year, no subdomains). Let's Encrypt via certbot (nginx
  plugin), registered without an email; renewal by `certbot.timer`.
* `modgrad-app.service`: the app as one binary under a hardened unit (DynamicUser, no capabilities,
  ProtectSystem=strict, syscall filter, MemoryDenyWriteExecute, MemoryMax 6G, TasksMax 512).
  `systemd-analyze security`: **1.2 OK**. State in `/var/lib/modgrad` (back this up: accounts, sessions,
  tokens, runs, boards, SSH host key).
* unattended-upgrades on (Debian security).

## Deploy a new build

The binary is cross-built for glibc 2.36 (zig `x86_64-linux-gnu.2.36` wrappers, `--features jmap`); the
web dist from `scripts/build_obs_wasm.sh` + `vite build`. Copy both through the host (`pct push`), check
sha256, `systemctl restart modgrad-app`.

## Open

* Mail: `--mail log` (email sign-in links are only logged) until JMAP credentials are set as
  `Environment=` in a drop-in and `--mail jmap` is used.
* Backups of `/var/lib/modgrad`: target not chosen yet.
* IPv6 (AAAA), and the cut-over of `modgrad.com` (static) and `/app` → 308 to `app.modgrad.com`
  (`deploy/app/nginx/modgrad.com-cutover.conf`).
