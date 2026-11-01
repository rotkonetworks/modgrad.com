#!/bin/sh
# Run modgrad-server on its own host as https://app.modgrad.com (no /app prefix): the app container and the
# nginx in front of it (nginx/app.modgrad.com.conf). NOT used by any workflow; read README.md first.
#
#   APP_IMAGE=localhost/modgrad-app:<tag> deploy/app/run.sh
#
# The image is the one deploy/obs/Containerfile builds. TLS terminates in front of the nginx
# (APP_HTTP_BIND below); the SSH door is plain TCP, published separately (see README.md).
set -eu
HERE="$(cd "$(dirname "$0")" && pwd)"

: "${APP_IMAGE:?APP_IMAGE: the modgrad-app image (podman build -f deploy/obs/Containerfile -t modgrad-app .)}"
APP_PUBLIC_URL="${APP_PUBLIC_URL:-https://app.modgrad.com}"   # origin and prefix; no path = own origin
NETWORK="${NETWORK:-modgrad-app-net}"
VOLUME="${VOLUME:-modgrad-app-data}"        # accounts, sessions, tokens, runs, boards, SSH host key: back it up
APP_HTTP_BIND="${APP_HTTP_BIND:-127.0.0.1:8080}"   # nginx: where the TLS terminator connects
APP_SSH_BIND="${APP_SSH_BIND:-0.0.0.0:22}"         # the SSH door, published straight to the world (DNS-only name)
SSH_HOST="${SSH_HOST:-ssh.modgrad.com}"            # what the sign-in page prints: `ssh ssh.modgrad.com login`

# Memory limit of the app container (--memory and --memory-swap, so it never swaps). How to size it:
#   floor    the idle resident size of modgrad-server plus the run index it holds in memory (grows with
#            the number of runs and metric keys); read it from `podman stats modgrad-app` after a day
#            of real use, not from a guess;
#   headroom what a request may hold is bounded in the server, not by how many clients arrive
#            (review r15): run files stream to and from disk in 128 KiB pieces (a 64 MiB upload or
#            download holds one piece; at most 4 uploads over 1 MiB run at once, 2 per client, the rest
#            wait 2 s and get 503), so file traffic adds almost nothing; the bodies that are still
#            buffered (W&B file_stream 16 MiB, graphql 4 MiB, the 2 MiB default) count at most 4 over 1 MiB
#            at once; every JSON body is parsed under limits that abort the parse (4,096 rows, 65,536
#            values and about 12 MiB of tree for the native routes; a board 16 MiB, graphql 32 MiB,
#            sign-in and account bodies 64 KiB) and under a process-wide parse budget of 128 MiB that
#            a parse reserves from in proportion to its body (more wait 2 s and get 503), checked after
#            the credential, not before (review r16); BIG_PARSE (2 at a time) still bounds W&B bodies
#            over 1 MiB; reads build under a 256 MiB budget and their unsent bytes under 96 MiB; MCP
#            tool calls (8 at once, each holds a whole answer);
#   rule     MEM = observed idle + 256 MiB (read budget) + 96 MiB (unsent bytes) + 4 x 16 MiB + 128 MiB
#            (parse budget) + slack; the budgets are ceilings that do not all fill at once, and the
#            measured peaks of the load tests (<= ~320 MB with every budget exercised,
#            docs/design/review-r15.md; <= ~200 MB for the r16 body floods, review-r16.md) sit well
#            inside; round up.
# The current host runs 700m. Too low means the kernel OOM-kills the server mid-request (the restart
# policy brings it back; open streams drop); too high only wastes the host. Raise it with the quota
# (--quota-account-mb is disk, not memory).
MEM="${MEM:-700m}"

# JMAP sign-in mail: the secrets go in by name, not on the command line (export them first)
: "${MODGRAD_JMAP_URL:?}" "${MODGRAD_JMAP_USER:?}" "${MODGRAD_JMAP_PASS:?}"

podman network exists "$NETWORK" || podman network create "$NETWORK"
podman volume exists "$VOLUME" || podman volume create "$VOLUME"
podman rm -f modgrad-app modgrad-app-nginx 2>/dev/null || true

# --pids-limit bounds forks and threads (the server, its tokio pool, 8 MCP analyses, ssh sessions);
# --cap-drop ALL: nothing needs a capability, the image runs as uid 10001 and listens on 2222/8790
# (the host-side port 22 mapping needs none either: podman binds it, rootful, or the host allows
# net.ipv4.ip_unprivileged_port_start); no-new-privileges: no setuid escalation inside.
podman run -d \
  --name modgrad-app \
  --network "$NETWORK" \
  -p "$APP_SSH_BIND":2222 \
  -v "$VOLUME":/data \
  -e MODGRAD_JMAP_URL -e MODGRAD_JMAP_USER -e MODGRAD_JMAP_PASS \
  --memory "$MEM" --memory-swap "$MEM" --pids-limit 512 \
  --cap-drop ALL --security-opt no-new-privileges \
  --restart unless-stopped \
  "$APP_IMAGE" \
  --public-url "$APP_PUBLIC_URL" \
  --mail jmap \
  --ssh 0.0.0.0:2222 --ssh-host "$SSH_HOST" \
  --mcp \
  --quota-account-mb 1024 --quota-any-account --quota-anon-mb 200 --quota-runs-per-project 100 \
  --anon-retention-days 30 --retention-dry-run \
  --trust-proxy 10.0.0.0/8,172.16.0.0/12,192.168.0.0/16,fc00::/7

# nginx resolves modgrad-app when it starts: refuse to go on if the app did not come up
sleep 3
[ "$(podman inspect -f '{{.State.Running}}' modgrad-app 2>/dev/null)" = "true" ] || { podman logs modgrad-app; echo "modgrad-app failed to start" >&2; exit 1; }

podman run -d \
  --name modgrad-app-nginx \
  --network "$NETWORK" \
  -p "$APP_HTTP_BIND":80 \
  -v "$HERE/nginx/app.modgrad.com.conf":/etc/nginx/conf.d/default.conf:ro,Z \
  --memory 128m --memory-swap 128m --pids-limit 64 \
  --cap-drop ALL --cap-add CHOWN --cap-add SETUID --cap-add SETGID --cap-add NET_BIND_SERVICE --cap-add DAC_OVERRIDE \
  --security-opt no-new-privileges \
  --restart unless-stopped \
  docker.io/library/nginx:alpine
