# modgrad-app on its own host (https://app.modgrad.com)

Not wired into `.github/workflows/deploy.yaml`. Design, cut-over checklist and open decisions:
`docs/design/obs-origin.md`.

The image is the one `deploy/obs/Containerfile` builds (server, CLIs, dashboard). Two containers on one podman
network, started by `run.sh`:

| container | what | published |
|---|---|---|
| `modgrad-app` | `modgrad-server --public-url https://app.modgrad.com …` | SSH door only (`APP_SSH_BIND`, default `0.0.0.0:22` -> 2222) |
| `modgrad-app-nginx` | `nginx/app.modgrad.com.conf` | `APP_HTTP_BIND` (default `127.0.0.1:8080`), for the TLS terminator |

    podman build -f deploy/obs/Containerfile -t modgrad-app .          # from the repo root
    MODGRAD_JMAP_URL=… MODGRAD_JMAP_USER=… MODGRAD_JMAP_PASS=… APP_IMAGE=localhost/modgrad-app:latest deploy/app/run.sh

`run.sh` carries the flags: `--memory`/`--memory-swap` from `MEM` (the comment there says how to size it),
`--pids-limit`, `--cap-drop ALL`, `--security-opt no-new-privileges`, restart policy, and `--trust-proxy` for the
private networks nginx and the terminator sit on.

## Origin and prefix

Both come from `--public-url` alone. `https://app.modgrad.com` (no path) is a server that owns its origin:
links have no prefix, the session cookie is `mg_session=…; HttpOnly; SameSite=Lax; Path=/; Secure` (no `Domain`:
host-only), the WebAuthn rpId is `app.modgrad.com`, the zafu statement names `https://app.modgrad.com`. nginx
sends no `X-Forwarded-Prefix` (it blanks a client's), and with `--public-url` set the server reads no forwarded
header for these anyway.

## nginx

`nginx/app.modgrad.com.conf` is `deploy/nginx/modgrad.conf`'s `/app/` location moved to server level, with no
prefix and no `rewrite`: the real_ip chain (`set_real_ip_from` the private ranges, `X-Forwarded-For`), the
SSE location (`/api/v1/stream`, `/api/v1/runs/<id>/stream`: 1 h), 75 s everywhere else, `limit_conn` 64 per
client, `client_max_body_size 65m`, the same gzip types, `proxy_buffering off`, and the app's COOP/COEP/CORP/CSP
passed through untouched (no `add_header`, no `proxy_hide_header`). The raw request URI reaches the app, so
`proj%2Frun` run ids stay one path segment. It listens on 80 behind a TLS terminator (haproxy, Caddy, a load
balancer); if nginx terminates TLS itself, add `listen 443 ssl;` and the certificate lines and keep the rest.

Validate:

    podman run --rm --add-host modgrad-app:127.0.0.1 --add-host modgrad-api:127.0.0.1 \
      -v $PWD/deploy/app/nginx/app.modgrad.com.conf:/etc/nginx/conf.d/default.conf:ro \
      docker.io/library/nginx:alpine nginx -t

## The SSH door: `ssh.modgrad.com`

The SSH door (`python train.py 2>&1 | ssh ssh.modgrad.com`) is plain TCP, not HTTP: no HTTP proxy or CDN in
front of `app.modgrad.com` carries it. Give it its own name that is **DNS-only** (an unproxied A/AAAA record
pointing at the host; if the DNS provider proxies `app.modgrad.com`, `ssh.modgrad.com` must not be). Then:

- publish port 22 of the app host to the container's 2222 (`APP_SSH_BIND=0.0.0.0:22`; move the host's own sshd
  elsewhere, or use another public port and `SSH_HOST=ssh.modgrad.com:2222`);
- `--ssh-host ssh.modgrad.com` makes the sign-in page print `ssh ssh.modgrad.com login` (port 22 is omitted;
  `host:port` prints `-p <port>`). Without it the host is `app.modgrad.com`, which would only work if that name
  is also DNS-only;
- links the door prints still use `--public-url` (`https://app.modgrad.com/#run=…`);
- the host key `/data/ssh_host_ed25519` lives in the volume: migrating the data keeps it, so users' known_hosts
  stay valid. A new key makes every `ssh` client warn once.

## Backup

`/data` (the `modgrad-app-data` volume) is the whole state: accounts, sessions, tokens, runs, boards and the SSH
host key. Where it goes is an open decision (docs/design/obs-origin.md).
