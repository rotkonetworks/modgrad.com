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
  that job). Output: the app's user (`modgrad-app`, static uid 989) may talk to loopback and answer
  connections clients opened, and nothing else (a new outbound connection from it is dropped). JMAP
  mail needs one commented line there, with the mail host's address.
* nginx 1.22 (Debian) on 80/443, `app.modgrad.com.nginx` (= `deploy/app/nginx/app.modgrad.com.conf`, upstream
  127.0.0.1:8790, certbot's TLS lines, HSTS 1 year, no subdomains). Let's Encrypt via certbot (nginx
  plugin), registered without an email; renewal by `certbot.timer`.
* `modgrad-app.service`: the app as one binary under a hardened unit (static user `modgrad-app`, no capabilities,
  ProtectSystem=strict, syscall filter, MemoryDenyWriteExecute, MemoryMax 6G, TasksMax 512).
  `systemd-analyze security`: **1.2 OK** (measured under DynamicUser; re-measure after the move to the static
  user, review r20). State in `/var/lib/modgrad` (back this up: accounts, sessions,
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

## Sign in with Hugging Face / GitHub (slice 1 of `docs/design/obs-external-identity.md`; off until you do this)

Two processes, so the app keeps no outbound network and no client secret: `modgrad-app` (nothing new on
the wire) and **`modgrad-idp-broker`**, which alone may reach the providers (nftables: uid 990, TCP 443)
and alone holds the client secrets. They talk over `/run/modgrad-idp-broker/sock`; each checks the other's
uid (`SO_PEERCRED`). A provider whose secret is missing is simply not offered (no button, its routes 404).
Nothing here is applied by the repo: the files are `modgrad-idp-broker.service`, `modgrad-app.service`
(now with `--idp-broker-socket`) and `nftables.conf` (the uid-990 output rules).

### What you run, once the OAuth apps exist

1. Register the apps (do not enable "email" or any other scope; the server asks `openid profile` on Hugging
   Face and nothing on GitHub). Callback URLs, exactly:
   * Hugging Face (huggingface.co/settings/applications/new): `https://app.modgrad.com/auth/ext/hf/callback`
   * GitHub (OAuth App, not a GitHub App): `https://app.modgrad.com/auth/ext/github/callback`
2. Build both binaries as for the app (same zig glibc-2.36 wrappers): the broker is
   `cargo build --release -p modgrad-obs-server --bin modgrad-idp-broker`. Copy it to `/opt/modgrad/bin/`
   with the app, and check sha256.
3. In CT 7470, once:
   ```
   useradd --system --uid 990 --no-create-home --shell /usr/sbin/nologin modgrad-idp-broker
   install -d -m 0700 /etc/modgrad/idp
   umask 077
   printf %s '<hf client id>'      > /etc/modgrad/idp/hf-client-id
   printf %s '<hf client secret>'  > /etc/modgrad/idp/hf-client-secret
   printf %s '<github client id>'  > /etc/modgrad/idp/github-client-id
   printf %s '<github client secret>' > /etc/modgrad/idp/github-client-secret
   chown -R root:root /etc/modgrad/idp
   ```
   (Only one provider? Create its two files, and delete the other provider's `LoadCredential` lines and
   flags from the broker unit.)
4. **First, the app must already run as uid 989**: do "Moving the live CT off DynamicUser" (below) before this
   step, or the `systemctl restart modgrad-app` at its end starts the new unit (`User=modgrad-app`) into a user
   that does not exist, or into the failed mount rename described there (review r25, R25-03).
   `ps -o uid= -C modgrad-server` must print 989.

   Check the resolvers (review r21, R21-04): the broker resolves `huggingface.co` and `github.com`
   itself, and `nftables.conf` lets uid 990 reach port 53 only at the addresses in its set
   (`1.1.1.1, 9.9.9.9`, what CT 7470's `/etc/resolv.conf` named on 2026-11-01). **They must equal the
   `nameserver` lines of `/etc/resolv.conf` in the CT**; if they differ, edit the two `dport 53` lines
   before pushing the file (an IPv6 resolver needs `ip6 daddr` twins). With the wrong set, the buttons
   still appear and every external sign-in ends in `ext_failed`. Proxmox rewrites the CT's
   `/etc/resolv.conf` at every start from the CT's `nameserver:` option (from the host's resolv.conf when
   it is unset), so **the CT's `nameserver:` option must name the same addresses** as the nftables set;
   otherwise a change of the host's resolvers breaks sign-in at the next CT restart (review r22, R22-05).
   CT 7470 has `nameserver: 1.1.1.1 9.9.9.9` (checked 2026-11-01; set it with `pct set 7470 --nameserver
   "1.1.1.1 9.9.9.9"` if not). `hosts:` in the CT's `/etc/nsswitch.conf` must be `files dns`: an mDNS
   module (`mdns4_minimal`) would send multicast DNS, which the rules drop and count, so the step-5 counter
   would read non-zero for no fault (CT 7470: `files dns`, no libnss-mdns).
   ```
   pct config 7470 | grep '^nameserver'                      # nameserver: 1.1.1.1 9.9.9.9
   pct exec 7470 -- grep '^nameserver' /etc/resolv.conf     # 1.1.1.1 and 9.9.9.9
   pct exec 7470 -- grep '^hosts:' /etc/nsswitch.conf       # hosts: files dns
   pct exec 7470 -- systemctl is-active systemd-resolved    # inactive (no loopback stub)
   ```
   Then install the units and the firewall, and start the broker before restarting the app:
   ```
   pct push 7470 deploy/app/lxc/modgrad-idp-broker.service /etc/systemd/system/modgrad-idp-broker.service
   pct push 7470 deploy/app/lxc/modgrad-app.service        /etc/systemd/system/modgrad-app.service
   pct push 7470 deploy/app/lxc/nftables.conf              /etc/nftables.conf
   # in the CT:
   systemctl daemon-reload
   nft -c -f /etc/nftables.conf && systemctl restart nftables
   systemctl enable --now modgrad-idp-broker
   systemctl restart modgrad-app
   ```
5. Check: `systemctl status modgrad-idp-broker`; `systemd-analyze security modgrad-idp-broker`;
   `curl -s https://app.modgrad.com/api/v1/auth/methods` lists `"external":[{"id":"hf",…},{"id":"github",…}]`;
   `nft list chain inet filter output` shows the uid-990 lines; then one real sign-in in a browser, and
   after it the counter on `meta skuid 990 ct state new counter drop` must still read 0 (anything else is a
   resolver or a port the rules do not allow: see step 4). Slice 2 (the review round) comes before telling anyone.

Notes: the broker serves uid 989, the app's static user, and refuses every other process unread; a
connection has 2 s to send its request before it is closed, and only then waits for one of the 16 workers,
among at most 64 waiting (past that it is answered `busy`), all within the 25 s call deadline; a request
whose client hung up while it waited is dropped without calling the provider; when `accept` fails (no file
descriptors) the broker waits 100 ms before the next (review r21, R21-03). A broker that is down reads as "no external providers" for
10 seconds at a time, and the buttons appear when it answers. The flow's state is in the app's memory (like
passkey challenges), so an app restart drops sign-ins in flight.

### Enablement checklist: the first live sign-ins (review r24)

After step 5, before telling anyone (from docs/design/review-r24.md). Use one test account per provider, from
a normal browser, with `journalctl -u modgrad-idp-broker -u modgrad-app` open. Tick each one; a failure is a
stop, not a note.

1. **Redirect URI**: the authorize URL's `redirect_uri` equals, byte for byte, the one registered at each provider:
   `https://app.modgrad.com/auth/ext/hf/callback` and `…/github/callback`, with no trailing slash and the scheme
   and host from `--public-url`. A mismatch shows up as the provider's error page, not ours.
2. **Hugging Face**:
   * The ID token verifies (`iss`, `aud`, `nonce`, `exp`, and the signature against the live JWKS).
   * `preferred_username` is present, so the create-or-link screen shows the username beside the `sub`, not the
     `sub` alone.
   * The authorization response's `iss`, if HF sends one, matches the configured issuer (RFC 9207 check).
   * The broker's clock is in sync (`timedatectl`), so `exp` and `iat` do not fail.
3. **GitHub**: the stored subject is the numeric `id` from `GET /user`, not the login. In the store's `accounts`
   row, `External.subject` must be digits. No email scope is requested, and no token or email is in the store.
4. **Cookies over the real hops**:
   * `__Host-mg_ext` is set on `start` and sent back on the provider's top-level redirect to the callback
     (`SameSite=Lax` allows a top-level GET).
   * `__Host-mg_ext_pending` is set on the unknown-identity path and cleared after create or link.
   * In devtools, `Path=/` and `Secure`, with no `Domain`.
5. **Fetch metadata**:
   * "Sign in another way" and Confirm from the real SPA first `POST /api/v1/auth/ext/pending/continue`
     (200, `{token}`), then send `Sec-Fetch-Site: same-origin` on `start?pending=<token>`, and the return asks
     to add the login. `start?pending=1` typed in another tab of the app signs in without asking (R27-01).
   * The same `start` URL pasted into the address bar while signed in is refused (r21).
6. **Ticket hygiene**:
   * After the callback, the address bar shows no `n=`.
   * `POST /api/v1/auth/ext/pending/claim` answers 200 once. A reload of the create-or-link screen says the
     sign-in was interrupted and offers no Create (R24-01 landed).
   * "Sign in another way" → a provider, stop on its page (do not sign in), then Back: the page says the sign-in
     was interrupted and offers no Create (R25-01). The app's page answers with `Cache-Control: no-store`.
   * On the create-or-link screen, click a header view tab (Board), then "sign in": the page says the sign-in was
     interrupted and offers no Create (R26-01). The screen shows "This … login was used … in this browser".
   * nginx's access log for the callback holds only the request line, with no `Location` and no fragment.
7. **Egress**: the broker reaches only `huggingface.co` and `api.github.com` / `github.com` on 443. The app's UID
   still has no egress (nft counters). Socket peer check: the app logs nothing about a wrong peer uid.
8. **Negative checks on live**:
   * A callback URL replayed in a new tab shows nothing.
   * Cancel ends the waiting login.
   * Signing out ends it.
   * A second account's sign-in in another tab ends it: then, **without reloading the first tab** (a reload ends
     the login by itself, so it proves nothing), press Create (or Add) there. It must fail ("this sign-in expired",
     or 404) and add nothing (review r25, R25-03).
   * Leave the create-or-link screen untouched for more than 3 minutes, then press Create: it says the login was
     used more than 3 minutes ago and to start the sign-in again, and adds nothing (review r26, the act window).
9. **Refresh**: a day later, `/me` sends `Set-Cookie: mg_session=<same value>` once, and the next `/me` sends none.

## The app's user (review r20, R20-03)

The app ran as a DynamicUser (any uid in 61184-65519), so the broker served, and nftables matched, that
whole range, which other DynamicUser services share. It now runs as a static system user, `modgrad-app`,
uid **989** (the broker is 990): the broker's `--app-uids 989` and the three `meta skuid 989` lines in
`nftables.conf` name exactly it. On a new host, before the first start:

```
getent passwd 989 || getent group 989     # must print nothing; else pick a free uid and change it in
                                          # modgrad-app.service (comment), modgrad-idp-broker.service, nftables.conf
useradd --system --uid 989 --user-group --no-create-home --shell /usr/sbin/nologin modgrad-app
```

### Moving the live CT off DynamicUser (once)

Under DynamicUser, `StateDirectory=modgrad` lives in `/var/lib/private/modgrad` (on CT 7470 its own ZFS
mount) with `/var/lib/modgrad` a symlink to it. With a static `User=`, systemd moves a directory left
behind by DynamicUser back to `/var/lib/modgrad` by renaming it; a rename of a mount point fails, and the
unit with it. So the data volume is mounted at `/var/lib/modgrad` itself before the new unit starts:

```
# in the CT (pct enter 7470)
getent passwd 989 || getent group 989     # nothing
useradd --system --uid 989 --user-group --no-create-home --shell /usr/sbin/nologin modgrad-app
findmnt /var/lib/private/modgrad          # note the source (which volume)
systemctl stop modgrad-app
# on bkk07, before anything touches the only copy of the data (review r21, R21-05; backups have no
# target yet): the volume is mp0, ZFS dataset bkk07pool/subvol-7470-disk-1
pct config 7470 | grep '^mp0'             # bkk07pool:subvol-7470-disk-1,mp=/var/lib/private/modgrad,…
zfs snapshot bkk07pool/subvol-7470-disk-1@pre-uid989
zfs list -t snapshot bkk07pool/subvol-7470-disk-1
# in the CT again
chown -R modgrad-app:modgrad-app /var/lib/private/modgrad && chmod 0700 /var/lib/private/modgrad
test -L /var/lib/modgrad && rm /var/lib/modgrad     # the symlink only
install -d -m 0700 -o modgrad-app -g modgrad-app /var/lib/modgrad
systemctl disable modgrad-app             # not started at boot before the mount moves
# on bkk07: the same volume and options, new mount path
pct config 7470 | grep '^mp'              # mp0, mp= /var/lib/private/modgrad (as noted above)
pct set 7470 -mp0 bkk07pool:subvol-7470-disk-1,mp=/var/lib/modgrad[,<the other options it had>]
# push the new units and firewall (deploy/app/lxc/), then
pct reboot 7470
# in the CT again
findmnt /var/lib/modgrad && stat -c '%U %a' /var/lib/modgrad     # the volume; modgrad-app 700
nft list chain inet filter output | grep 'skuid 989'             # the three lines
systemctl daemon-reload && systemctl enable --now modgrad-app && systemctl restart modgrad-idp-broker
ps -o uid,cmd -C modgrad-server                                  # 989
rmdir /var/lib/private/modgrad            # the empty mount point left behind
```

Then: an existing session still works (the state came along), `/api/v1/auth/methods` lists the providers, one
external sign-in in a browser. If the volume is not a `pct` mount point, mount it at `/var/lib/modgrad` by
whatever mounts it now; the rest is the same. Once it has run for a while, `zfs destroy
bkk07pool/subvol-7470-disk-1@pre-uid989` on bkk07.

To go back: stop and disable the app; `pct set 7470 -mp0 bkk07pool:subvol-7470-disk-1,mp=/var/lib/private/modgrad[,…]`;
the old units (`DynamicUser=yes` without `User=`/`Group=`; the broker's `--app-uids 61184-65519`) and the old
`nftables.conf`; reboot the CT; then, in it, **`rmdir /var/lib/modgrad`** (empty once the volume is mounted
back) before `systemctl enable --now modgrad-app`. Under DynamicUser, systemd keeps `StateDirectory=` in
`/var/lib/private/modgrad` and makes `/var/lib/modgrad` a symlink to it (systemd.exec(5), `StateDirectory=`
with `DynamicUser=`); a real directory there cannot be replaced by that symlink, and the unit fails to
start. The files keep owner 989 until then; systemd hands them to the dynamic uid on the first start
(it chowns a state directory whose owner is not the unit's user). If the data itself was harmed:
`zfs rollback bkk07pool/subvol-7470-disk-1@pre-uid989` with the CT stopped.
