#!/usr/bin/env python3
"""modgrad pipe: stream a training script's output into a modgrad run.

    python -u train.py 2>&1 | python3 modgrad_pipe.py <run> [--every SECONDS]

Echoes every line to stdout unchanged, POSTs new lines to
$MODGRAD_URL/api/v1/runs/<run>/text every few seconds (the server parses
metric lines such as "step 10 loss 0.52"), and finishes the run at EOF.
Environment: MODGRAD_URL (default {base}), MODGRAD_TOKEN (a project token
from POST /api/v1/projects). Stdlib only. Logging never stops training:
a failed send is reported on stderr and its lines are retried with the next.
Note: a line without a step takes the last step seen in the same batch, so
print the step on each metric line ("step 10 val_loss 0.4").
"""
import json, os, sys, threading, time, urllib.parse, urllib.request

URL = os.environ.get("MODGRAD_URL", "{base}").rstrip("/")
TOKEN = os.environ.get("MODGRAD_TOKEN", "")
MAX_BATCH = 1 << 20  # bytes per POST (the server takes up to 2 MiB)


def main():
    args = sys.argv[1:]
    every = 5.0
    if "--every" in args:
        i = args.index("--every")
        try:
            every = max(0.5, float(args[i + 1]))
        except (IndexError, ValueError):
            sys.exit("modgrad: --every takes seconds, e.g. --every 5")
        del args[i:i + 2]
    if len(args) != 1:
        sys.exit(__doc__)
    run = args[0]
    path = "/".join(urllib.parse.quote(p, safe="") for p in run.split("/"))
    buf, lock, done = [], threading.Lock(), threading.Event()

    def read():
        out = sys.stdout.buffer
        for line in sys.stdin.buffer:
            out.write(line)
            out.flush()
            with lock:
                buf.append(line)
        done.set()

    def post(data, finish):
        q = "?finish=1" if finish else ""
        req = urllib.request.Request(f"{URL}/api/v1/runs/{path}/text{q}", data=data, method="POST")
        req.add_header("Content-Type", "text/plain; charset=utf-8")
        if TOKEN:
            req.add_header("Authorization", f"Bearer {TOKEN}")
        with urllib.request.urlopen(req, timeout=15) as r:
            return json.load(r)

    threading.Thread(target=read, daemon=True).start()
    pending, failures, first = [], 0, True  # pending: lines the server has not accepted yet
    while True:
        eof = done.wait(every)
        with lock:
            pending += buf
            buf.clear()
        while len(pending) > 200_000:  # server down for long: keep the newest lines
            del pending[:len(pending) - 200_000]
        while pending or eof:
            n, size = 0, 0
            while n < len(pending) and (n == 0 or size + len(pending[n]) <= MAX_BATCH):
                size += len(pending[n])
                n += 1
            last = eof and n == len(pending)
            try:
                r = post(b"".join(pending[:n]), last)
            except Exception as e:
                code = getattr(e, "code", None)
                if code and 400 <= code < 500 and code not in (408, 429):  # will not fix itself
                    try:
                        why = json.load(e).get("message", "")
                    except Exception:
                        why = ""
                    print(f"modgrad: the server refused the lines (HTTP {code}); not sending more. {why}", file=sys.stderr, flush=True)
                    done.wait()  # keep echoing the output until it ends
                    return
                failures += 1  # server down or busy: keep the lines, try again
                print(f"modgrad: send failed ({e}); will retry", file=sys.stderr, flush=True)
                if eof and failures >= 5:
                    print(f"modgrad: giving up; {len(pending)} lines not sent, run not finished", file=sys.stderr, flush=True)
                    return
                if eof:
                    time.sleep(2)
                    continue
                break
            failures = 0
            del pending[:n]
            if first:
                print(f"modgrad: run {r.get('run')} -> {r.get('dashboard')}", file=sys.stderr, flush=True)
                first = False
            if last:
                print("modgrad: run finished", file=sys.stderr, flush=True)
                return


if __name__ == "__main__":
    main()
