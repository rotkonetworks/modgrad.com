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
  unprivileged 2222); ICMP essentials. No global new-connection rate limit (review r17: one flood used
  the shared bucket up and dropped everyone's SYNs; SYN cookies and nginx's per-client `limit_conn` do
  that job). Output: the app's user (DynamicUser, uid 61184-65519) may talk to loopback and answer
  connections clients opened, and nothing else (a new outbound connection from it is dropped). JMAP
  mail needs one commented line there, with the mail host's address.
* nginx 1.22 (Debian) on 80/443, `app.modgrad.com.nginx` (= `deploy/app/nginx/app.modgrad.com.conf`, upstream
  127.0.0.1:8790, certbot's TLS lines, HSTS 1 year, no subdomains). Let's Encrypt via certbot (nginx
  plugin), registered without an email; renewal by `certbot.timer`.
* `modgrad-app.service`: the app as one binary under a hardened unit (DynamicUser, no capabilities,
  ProtectSystem=strict, syscall filter, MemoryDenyWriteExecute, MemoryMax 6G, TasksMax 512).
  `systemd-analyze security`: **1.2 OK**. State in `/var/lib/modgrad` (back this up: accounts, sessions,
  tokens, runs, boards, SSH host key).
* unattended-upgrades on (Debian security).

## Limits and the data volume (review r17)

* `--min-free-gb 4` (in the unit): below 4 GiB free on the data volume, new projects, runs, appends and
  uploads get 507 with `Retry-After: 300`; reads, sign-in and deletes work, so space can be freed.
  Retention (`--anon-retention-days 30`) now really deletes unclaimed anonymous projects that saw no
  write for 30 days (the dry-run flag is gone). Watch `df /var/lib/modgrad`; 507s in the nginx log mean
  the floor is hit.
* nginx spools a response that does not fit its buffers to `proxy_temp_path` (default
  `/var/lib/nginx/proxy`), at most 8 MiB per connection, and none for `/api/v1/runs/.../(files|raw)/...`
  (`proxy_max_temp_file_size 0`; the app's own send deadline frees a stalled reader). An upload is spooled to
  `client_body_temp_path` (default `/var/lib/nginx/body`) up to 65 MiB per request. Both live on the CT's
  root filesystem, which the app's floor does not watch; to bound them, mount small tmpfs on both
  (`tmpfs /var/lib/nginx/body tmpfs size=1g,uid=<www-data>,gid=<www-data> 0 0`, same for `proxy`), or set
  `proxy_temp_path`/`client_body_temp_path` to a directory on such a mount. Not done here: a full tmpfs
  makes nginx answer 500 for big uploads, which is the right failure.
* `--mail log` offers no email sign-in (`/auth/methods` says `email: false`, the route answers 501) and logs
  nothing of a message. Passkey, zafu and SSH-key sign-in work.
* Port 80: the dashboard gets a 308 to https; `/api`, `/graphql`, `/files`, `/mcp` and `/llms.txt` get 426
  "use https" and no redirect.

## Deploy a new build

The binary is cross-built for glibc 2.36 (zig `x86_64-linux-gnu.2.36` wrappers, `--features jmap`); the
web dist from `scripts/build_obs_wasm.sh` + `vite build`. Copy both through the host (`pct push`), check
sha256, `systemctl restart modgrad-app`.

## Open

* Mail: `--mail log` (no email sign-in at all) until JMAP credentials are set as `Environment=` in a drop-in
  and `--mail jmap` is used; then uncomment the one JMAP line in the nftables output chain.
* Backups of `/var/lib/modgrad`: target not chosen yet.
* IPv6 (AAAA), and the cut-over of `modgrad.com` (static) and `/app` → 308 to `app.modgrad.com`
  (`deploy/app/nginx/modgrad.com-cutover.conf`).
