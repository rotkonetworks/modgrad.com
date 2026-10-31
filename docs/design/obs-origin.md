# The app on its own origin

Status: code and config done, nothing deployed. The obs app (modgrad-server: dashboard, API, uploads, MCP,
SSH door) can be served from `https://app.modgrad.com` as well as from today's `https://modgrad.com/app`. The
static front end stays on the current small host.

## The two modes

The mode is `--public-url` and nothing else.

| | under a path (today) | own origin (new) |
|---|---|---|
| `--public-url` | `https://modgrad.com/app` | `https://app.modgrad.com` |
| proxy | nginx strips `/app` from the raw URI, sends `X-Forwarded-Prefix: /app` | nginx passes the raw URI, no prefix header |
| links (sign-in mail, `#login`/`#email=`, `#run=`, board, `--server`) | `https://modgrad.com/app/…` | `https://app.modgrad.com/…` |
| signed raw URLs | `https://modgrad.com/app/api/v1/runs/…/raw/…?exp=…` | `https://app.modgrad.com/api/v1/runs/…` |
| session cookie | `mg_session=…; HttpOnly; SameSite=Lax; Path=/app; Max-Age=…; Secure` | `mg_session=…; HttpOnly; SameSite=Lax; Path=/; Max-Age=…; Secure` |
| CSRF origin, zafu text | `https://modgrad.com` | `https://app.modgrad.com` |
| WebAuthn rpId | `modgrad.com` | `app.modgrad.com` |
| CSP | `'self'` only | same: it names no host |

Without `--public-url` (local, dev) the request's Host and `X-Forwarded-*` still decide, as before. With it, no
forwarded header moves the origin or the prefix (a test sends a spoofed `X-Forwarded-Host/-Prefix` and checks).
The web app needed no change: its `base` is `./`, its fetches, workers, wasm and `pkg-mt` are relative to the page
and the page is served by the server, so it works at `/` or at `/app/` as built.

## What was assumed, and what changed

Searched: `crates/modgrad-obs-server` (`base_url`, `origin()`, `rp_id`, mail links, `#login`/`#email=`, signed
URLs, the zafu statement, the CSP, cookies), `obs/web` (vite `base`, fetch bases, workers, wasm and `pkg-mt`
paths), `clients/python`, `llms.txt`, `v1_api.txt`, READMEs, `deploy/`, the workflow, the static site's nav.

Already configuration-driven, so unchanged: `AppState::base_url` (`--public-url`, else forwarded headers),
`portal::origin` and `rp_id` (host of the origin, port dropped), `secure()`, `set_cookie` (Path from the URL's
path; never `Domain`), the mail and `#email=` links, `files::signed_raw_url`, the zafu challenge
(`modgrad-login-v1\n<origin>\n…` and "Sign in to modgrad at <origin>"), the CSP (all `'self'`), vite (`base: './'`).
Python `DEFAULT_URL` stays `http://127.0.0.1:8790`: the client is not tied to a host.

Changed:

- `modgrad-server --ssh-host <host[:port]>`: the host (and public port, default 22) the sign-in page prints in
  `ssh … login`. Before, it was `--public-url`'s host and the listen port, which for `app.modgrad.com` would be
  `ssh -p 2222 app.modgrad.com login`, and the SSH door must not live under a proxied name. Validated (plain host
  name, no leading `-`).
- Docs of the two modes: `modgrad-server` header and `--help`, `v1_api.txt`, `obs/llms.txt`, Python README and
  `_run.py`, `deploy/obs/README.md`, `server/README.md`.
- The static site's header links (`src/data/site.ts`): `VITE_APP_URL` at build time (default `/app`).
- `deploy/app/` (new, unwired): `run.sh`, `README.md`, `nginx/app.modgrad.com.conf`, and
  `nginx/modgrad.com-cutover.conf` (the unapplied change to the current host).
- Tests: `origin_mode_under_a_prefix`, `origin_mode_on_its_own_origin` in `tests/portal.rs` (see below),
  `ssh_host_flag` in the binary.

## Passkeys and zafu are bound to the origin

The WebAuthn rpId is the host of `--public-url`: `app.modgrad.com` gives `app.modgrad.com` (the test asserts it for
both register and login options). A passkey registered under rpId `modgrad.com` is not usable at
`app.modgrad.com`, and zafu keys are per-site (ZID) keys signed over the origin: they do not carry over either.
That is expected. Email and SSH-key credentials carry over (with the data); passkeys and zafu keys must be
registered again. Before the end-to-end (E2E) work there is no stored-key data to orphan (`docs/design/obs-e2e.md` is a design;
no encrypted data is keyed to a passkey or zafu key yet), so nothing is lost by moving first. Registering passkeys under
`modgrad.com` (rpId the parent) so they would work on both was considered and rejected: it widens every passkey
to every `*.modgrad.com` host.

## Cookies

Today (`portal::set_cookie`): `mg_session=<43 chars>; HttpOnly; SameSite=Lax; Path=<path of --public-url or />;
Max-Age=<days>`, plus `Secure` when the public URL is https (without one, when the request came in over https).
There is no `Domain`, so the cookie is host-only: `app.modgrad.com`'s session is neither sent to nor settable
from `modgrad.com` or any sibling subdomain. Under the prefix, `Path=/app` also keeps it off the static site. On
the new origin it is `Path=/`. Logout clears it with the same attributes and `Max-Age=0`. The tests parse the
attributes (not substrings) in both modes: HttpOnly, SameSite=Lax, the Path, Secure iff https, no Domain.

## Tests

Server (`cargo test -p modgrad-obs-server`): `origin_mode` runs the same flow in both modes: sign-in mail
link, consume, cookie attributes, logout cookie, CSRF (an Origin with a path, another host, `http` for `https`
and a look-alike host are refused), token `use` line, run `dashboard` link, anonymous board link, passkey
register and login rpId, zafu statement and the signed text, the manifest route, a signed raw URL (starts with the
base, serves the bytes without a credential, refuses another stream, signed-out stays 401), and a request with
spoofed `Host`, `X-Forwarded-Host`, `-Proto`, `-Prefix` that must not move any link. The existing
`mounted_under_a_path_prefix` and `forwarded_prefix_without_a_public_url` stay as they were.

Browser (headless Chromium against a local server, `modgrad-server --public-url http://127.0.0.1:<port>` with no prefix, the
`obs/web` build, 61-row run posted in `--dev`): the dashboard loads at `/`; the run renders (chart, `OBS.readerStats()` says build `mt`,
8 threads, 61 rows read by the wasm run store); `crossOriginIsolated` is true; COEP `require-corp` and no failed
requests; `/login` and `/account` load the sign-in page; `api/v1/auth/methods` answers. The scripts are not in the
repo (a CDP script under the job's tmp).

nginx: all three configs pass `nginx -t`. The new site and the cut-over were also run against a scratch server:
`proj%2Frun` run ids and queries arrive intact, a forged `X-Forwarded-Prefix` changes nothing, COOP/COEP/CORP/CSP
come through once each (no duplicates), and `/app`, `/app/…?q` answer 301 (308 for POST) to
`https://app.modgrad.com/…` byte for byte.

## Cut-over checklist

1. **Host** for the app (see open decisions). Install podman; copy nothing from the current host yet.
2. **Staging first.** Build the image (`deploy/obs/Containerfile`), run `deploy/app/run.sh` with a staging URL
   (`APP_PUBLIC_URL=https://staging-app.modgrad.com`, a throwaway volume, `ssh-staging.modgrad.com`). Check: sign-in
   mail arrives with a staging link and opens; cookie is host-only and Secure; a run via `modgrad run` and via the
   SSH door; a live board (SSE stays up past 75 s); an upload of 64 MiB; a passkey and a zafu sign-in; the browser
   check above against it. Look at `podman stats` under load to set `MEM`.
3. **Data migration, if any.** `modgrad-app-data` on the current host (accounts, sessions, tokens, runs, boards,
   `ssh_host_ed25519`) is the whole state. If production data exists by then: stop the old app, `podman volume
   export modgrad-app-data | …import` on the new host, start. Tokens, emails and SSH keys carry over; **passkeys and
   zafu keys do not** (rpId/origin change) and web sessions are re-made on the new cookie. Keep the SSH host key so
   users get no known_hosts warning. If there is none (pre-E2E), start empty.
4. **TLS** for `app.modgrad.com` on the new host's terminator.
5. **DNS** (Cloudflare, not touched here): `app.modgrad.com` A/AAAA to the new host (proxied or not; if proxied,
   the SSE read timeout of that proxy must exceed the streams'); `ssh.modgrad.com` A/AAAA **DNS-only (grey cloud)**
   to the same host, port 22 forwarded to the door. Lower TTLs a day ahead. Mail: SPF/DKIM for the From address
   still applies (`noreply@app.modgrad.com` by default; set `--mail-from noreply@modgrad.com` to keep today's).
6. **Switch**: stop the app on the old host; apply `deploy/app/nginx/modgrad.com-cutover.conf` as
   `deploy/nginx/modgrad.conf` (this is the 301: `/app/*` to `https://app.modgrad.com/*`, 308 for non-GET) and
   remove the app container, volume and `/app/` checks from `.github/workflows/deploy.yaml`; build the site
   with `VITE_APP_URL=https://app.modgrad.com`. Re-test the three redirects and the nginx `-t`.
7. **Other consumers of the old URL**: the LLM proxy (`server/proxy.mjs`) calls modgrad-server's whoami at
   `MODGRAD_INTERNAL_URL` (default `http://modgrad-app:8790`): it is on the old host's podman network and the app
   no longer is, so point it at `https://app.modgrad.com` (or move it with the app); `llms.txt`
   and `onboard` text are served by the server and follow `--public-url`; the site's sitemap or external links.
8. **SDK users**: the Python default URL is localhost and does not change; whoever set
   `MODGRAD_URL=https://modgrad.com/app` (or a `.modgrad.json` `server`) must change it to
   `https://app.modgrad.com`. The 301/308 helps browsers only: clients drop `Authorization` when a redirect
   crosses hosts, so a stale URL fails with 401 rather than working quietly. Announce it; keep the redirect
   for as long as old links matter. Printed `use` lines and tokens' `--server` already show the new base once
   the server runs with it.
9. **After**: watch logs for sign-in failures; the old cookies (`Path=/app` on modgrad.com) just expire.

Rollback: the old nginx file and the app container are unchanged until step 6; keep the old volume until the new
host has run a week.

## Open decisions for the user

- **Host: VM or LXC.** The container flags (`--cap-drop ALL`, `no-new-privileges`, pids and memory limits) work
  in either. An LXC is lighter and shares the node's kernel; nested podman in an unprivileged LXC needs
  `nesting`/`keyctl` and fuse-overlayfs, and binding port 22 needs a sysctl or a forward from the node. A VM
  costs RAM overhead and is simpler for podman, QUIC/HTTP3 later (UDP) and for isolating a public SSH door.
  The SSH door accepts the internet's connections: that favours the VM.
- **Resources.** Starting point: the current app limit (700m memory, 512 pids) plus 128m for nginx; 2 vCPU (the
  server is I/O bound; MCP analyses and manifest pages are the CPU use); disk = the quotas (5 GiB per account,
  200 MB per anonymous project) times expected users, with room for the volume export. `MEM` must be sized from
  `podman stats` in staging (the formula is in `deploy/app/run.sh`); I have no measurement of the new host.
- **Backup target.** `/data` is the whole state, including the SSH host key and sessions. Options: a nightly
  `podman volume export` to object storage or the other Rotko hosts, restic to a remote, or a snapshot of the
  VM/LXC disk. Not chosen; nothing is scheduled. The accounts file and runs are append-friendly, so a file-level
  copy of a live volume can be torn: stop-or-snapshot.
- **TLS terminator** on the new host (haproxy like today, Caddy, or nginx itself) and whether Cloudflare proxies
  `app.modgrad.com` (then COOP/COEP responses and SSE go through it; test in staging).
- **From address** of sign-in mail: `noreply@app.modgrad.com` (default from `--public-url`) or the existing
  `noreply@modgrad.com`.
- **How long to keep the 301.**
