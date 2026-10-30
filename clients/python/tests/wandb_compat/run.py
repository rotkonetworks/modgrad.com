"""W&B drop-in conformance suite: scripts written the way people use `wandb`, run
with `import modgrad as wandb`, checked against what modgrad-obs actually stored.

    python tests/wandb_compat/run.py                      # online + local + real-wandb columns
    python tests/wandb_compat/run.py --modes online --only 05,07
    python tests/wandb_compat/run.py --out tests/wandb_compat/RESULTS.md

Each `cases/NN_name.py` defines:
    TITLE        one line for the table
    main()       the user script (`import modgrad as wandb` inside)
    check(ctx)   -> [(feature, ok: bool, note)], reading what the run stored
    ENV          optional env vars ("{case}" = the case's working directory)
    NEEDS        optional modules; the case is SKIP when one is missing
    MODES        optional subset of ("online", "local") the case applies to
    REAL_WANDB   optional reason string: the real-SDK column is skipped (e.g. it needs a W&B server)

Statuses: PASS; SILENT-DROP (main() ran, but the check found data missing); FAIL
(main() raised); SKIP. A case's status is its worst feature.

Modes:
    online   a `modgrad-server --dev` started here on a free port (never 8790/8791);
             checked on its --root, which holds the same run directories as local mode
    local    MODGRAD_DATA=<root>: the client writes run directories itself
    wandb    the real `wandb` SDK (WANDB_MODE=offline) runs main(), with
             sys.modules["modgrad"] = wandb. Only says whether the script itself is
             valid wandb code; nothing is checked and nothing leaves the machine.
    wandb-online
             the real, unmodified `wandb` SDK (WANDB_MODE=online) against a
             modgrad-server started here WITHOUT --dev: WANDB_BASE_URL=<that server>,
             WANDB_API_KEY=<an obsp_ token for the case's project>. Checked on the
             server's --root like online mode (runs are found by W&B display name
             too: the SDK picks random run ids). A case also fails "traffic stayed
             local" if any wandb log under its directory mentions wandb.ai.
             Not part of the default --modes (it needs `wandb` installed).
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import traceback
import urllib.request
from pathlib import Path
from typing import Any, Dict, List, Optional, Tuple

HERE = Path(__file__).resolve().parent
CASES = HERE / "cases"
SRC = HERE.parents[1] / "src"
REPO = HERE.parents[3]
RANK = {"PASS": 0, "SKIP": 0, "SILENT-DROP": 1, "FAIL": 2}


# ---------------------------------------------------------------- stored runs


class StoredRun:
    """One run directory as the server / local writer left it."""

    def __init__(self, d: Path, root: Path):
        self.dir = d
        self.path = str(d.relative_to(root / "runs")) if (root / "runs") in d.parents else d.name
        self.cfg_file = _json(d / "config.json") or {}
        self.config: Dict[str, Any] = self.cfg_file.get("config") or {}
        self.meta: Dict[str, Any] = self.cfg_file.get("meta") or {}
        self.extra: Dict[str, Any] = self.meta.get("extra") or {}
        sm = _json(d / "summary.json") or {}
        self.summary: Dict[str, Any] = sm.get("summary") or {}
        self.finished = bool(sm.get("finished"))
        self.rows = _jsonl(d / "metrics.jsonl")
        self.arrays = _jsonl(d / "arrays.jsonl")
        self.events = _jsonl(d / "events.jsonl")
        self.files = sorted(str(p.relative_to(d)) for p in d.rglob("*") if p.is_file())

    def history(self) -> Dict[int, Dict[str, Any]]:
        """Rows merged by step, last write wins (the server's read rule)."""
        out: Dict[int, Dict[str, Any]] = {}
        for r in self.rows:
            out.setdefault(r["step"], {}).update({k: v for k, v in r.items() if k not in ("step", "t")})
        return dict(sorted(out.items()))

    def series(self, key: str) -> List[Tuple[int, Any]]:
        return [(s, r[key]) for s, r in self.history().items() if key in r]

    def keys(self) -> set:
        return {k for r in self.rows for k in r if k not in ("step", "t")} | {a["key"] for a in self.arrays}

    def event_texts(self) -> List[str]:
        return [e.get("text", "") for e in self.events]

    def __repr__(self) -> str:
        return f"<StoredRun {self.path}>"


def _json(p: Path) -> Any:
    try:
        return json.loads(p.read_text("utf-8"))
    except (OSError, ValueError):
        return None


def _jsonl(p: Path) -> List[Dict[str, Any]]:
    out = []
    try:
        for line in p.read_text("utf-8").splitlines():
            try:
                out.append(json.loads(line))
            except ValueError:
                pass
    except OSError:
        pass
    return out


def find_runs(root: Path) -> List[StoredRun]:
    return [StoredRun(c.parent, root) for c in sorted(Path(root).rglob("config.json")) if (c.parent / "metrics.jsonl").exists()
            or (c.parent / "events.jsonl").exists()]


class Ctx:
    """What a case's check() sees."""

    def __init__(self, mode: str, root: Path, case_dir: Path, proc: subprocess.CompletedProcess, server: Optional[str]):
        self.mode, self.root, self.case_dir, self.server = mode, root, case_dir, server
        self.stdout, self.stderr, self.returncode = proc.stdout, proc.stderr, proc.returncode

    def runs(self, project: Optional[str] = None, where: Optional[Path] = None) -> List[StoredRun]:
        rs = find_runs(where or self.root)
        if project is not None:
            rs = [r for r in rs if r.path.startswith(project + "/")]
        return rs

    def run(self, project: Optional[str] = None, contains: str = "", where: Optional[Path] = None) -> Optional[StoredRun]:
        """The newest run whose path (or W&B display name) contains `contains`."""
        rs = [r for r in self.runs(project, where) if contains in r.path or contains in str(r.extra.get("display_name") or "")]
        rs.sort(key=lambda r: r.meta.get("start_unix") or 0)
        return rs[-1] if rs else None


# ---------------------------------------------------------------- server


def free_port() -> int:
    while True:
        s = socket.socket()
        s.bind(("127.0.0.1", 0))
        p = s.getsockname()[1]
        s.close()
        if p not in (8790, 8791, 8795):
            return p


class Server:
    """`dev`: tokenless writes (online mode). Otherwise a project token is
    minted for each of `projects` before the server starts (`self.tokens`)."""

    def __init__(self, root: Path, dev: bool = True, projects: Tuple[str, ...] = ()):
        bin_ = Path(os.environ.get("OBS_SERVER_BIN") or REPO / "target" / "release" / "modgrad-server")
        if not bin_.exists():
            bin_ = REPO / "target" / "debug" / "modgrad-server"
        self.port = free_port()
        self.url = f"http://127.0.0.1:{self.port}"
        self.root = root
        self.tokens: Dict[str, str] = {}
        for p in projects:
            out = subprocess.run([str(bin_), "token", "add", p, "--root", str(root), "--json"], capture_output=True, text=True, check=True).stdout
            self.tokens[p] = json.loads(out)["token"]
        self.log = open(root.parent / "server.log", "ab")
        # the W&B door logs the operations it does not serve
        env = dict(os.environ, RUST_LOG=os.environ.get("RUST_LOG", "modgrad_obs_server::wandb=info"))
        self.proc = subprocess.Popen(["nice", "-n", "19", str(bin_), "--root", str(root), "--listen", f"127.0.0.1:{self.port}", "--no-static"] + (["--dev"] if dev else []),
                                     stdout=self.log, stderr=subprocess.STDOUT, env=env)
        end = time.time() + 15
        while time.time() < end:
            try:
                urllib.request.urlopen(self.url + "/api/index", timeout=1).read()
                return
            except OSError:
                if self.proc.poll() is not None:
                    raise RuntimeError("modgrad-server exited; see " + str(root.parent / "server.log"))
                time.sleep(0.05)
        raise RuntimeError("modgrad-server did not come up")

    def stop(self) -> None:
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(5)
            except subprocess.TimeoutExpired:
                self.proc.kill()


# ---------------------------------------------------------------- running a case


def load_case(path: Path) -> Any:
    spec = importlib.util.spec_from_file_location("case_" + path.stem, path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)  # type: ignore[union-attr]
    return mod


def child(case_file: str, sdk: str) -> None:
    """Runs in the subprocess: import the SDK under test, then the case's main()."""
    if sdk == "wandb":
        import wandb

        sys.modules["modgrad"] = wandb
    sys.path.insert(0, str(CASES))
    load_case(Path(case_file)).main()


def case_project(mod: Any, path: Path) -> str:
    """The W&B project a case logs to: its ENV's WANDB_PROJECT, else the
    first `project="..."` in its source, else "compat"."""
    p = getattr(mod, "ENV", {}).get("WANDB_PROJECT")
    if p:
        return p
    m = re.search(r'project="([^"]+)"', path.read_text())
    return m.group(1) if m else "compat"


def case_projects() -> Tuple[str, ...]:
    return tuple(sorted({case_project(load_case(p), p) for p in CASES.glob("[0-9][0-9]_*.py")}))


def base_env(case_dir: Path, mode: str, root: Path, server: Optional[str], token: Optional[str] = None) -> Dict[str, str]:
    env = {k: v for k, v in os.environ.items() if not k.startswith(("WANDB_", "MODGRAD_", "OBS_"))}
    env["PYTHONPATH"] = os.pathsep.join([str(SRC), str(CASES)])
    env.update({
        "MODGRAD_DIR": str(case_dir / "spool"), "MODGRAD_CONFIG_DIR": str(case_dir / "cfg"),
        "MODGRAD_FINISH_TIMEOUT": "15", "MODGRAD_RETRY_MAX": "0.5",
        "HF_HUB_OFFLINE": "1", "TRANSFORMERS_OFFLINE": "1", "HF_DATASETS_OFFLINE": "1",
        "OMP_NUM_THREADS": "1", "MKL_NUM_THREADS": "1", "TOKENIZERS_PARALLELISM": "false",
        # the real SDK: never reach wandb.ai
        "WANDB_ERROR_REPORTING": "false", "WANDB_DISABLE_GIT": "true", "WANDB_CONSOLE": "off",
        "WANDB_API_KEY": "", "WANDB_BASE_URL": "http://127.0.0.1:9",
    })
    if mode == "online":
        env["MODGRAD_URL"] = server or ""
    elif mode == "local":
        env["MODGRAD_DATA"] = str(root)
    elif mode == "wandb":
        env["WANDB_MODE"] = "offline"
        env["WANDB_DIR"] = str(case_dir)
        env["WANDB_SILENT"] = "true"
    elif mode == "wandb-online":
        # the unmodified SDK, online, against our server only; its state stays in the case dir
        env.update({"WANDB_MODE": "online", "WANDB_BASE_URL": server or "http://127.0.0.1:9", "WANDB_API_KEY": token or "",
                    "WANDB_DIR": str(case_dir), "WANDB_CONFIG_DIR": str(case_dir / "wandb-config"), "WANDB_CACHE_DIR": str(case_dir / "wandb-cache"),
                    "WANDB_DATA_DIR": str(case_dir / "wandb-data"), "WANDB_ARTIFACT_DIR": str(case_dir / "wandb-artifacts"),
                    "NETRC": str(case_dir / "netrc"), "WANDB_SILENT": "true"})
    return env


def run_case(path: Path, mode: str, work: Path, root: Path, server: Optional[str], tokens: Optional[Dict[str, str]] = None) -> Tuple[str, str, List[Tuple[str, str, str]]]:
    mod = load_case(path)
    for need in getattr(mod, "NEEDS", ()):
        if importlib.util.find_spec(need) is None:
            return "SKIP", f"needs {need}", []
    if mode in ("online", "local") and mode not in getattr(mod, "MODES", ("online", "local")):
        return "SKIP", f"not applicable in {mode} mode", []
    if mode == "wandb" and isinstance(getattr(mod, "REAL_WANDB", None), str):
        return "SKIP", mod.REAL_WANDB, []
    case_dir = work / mode / path.stem
    case_dir.mkdir(parents=True, exist_ok=True)
    env = base_env(case_dir, mode, root, server, (tokens or {}).get(case_project(mod, path)))
    for k, v in getattr(mod, "ENV", {}).items():
        if v is None:
            env.pop(k, None)
        else:
            env[k] = str(v).replace("{case}", str(case_dir))
    if mode == "wandb":  # cases that set WANDB_MODE=online etc. must still stay offline
        env["WANDB_MODE"] = "disabled" if getattr(mod, "ENV", {}).get("WANDB_MODE") == "disabled" else "offline"
    cmd = ["nice", "-n", "19", sys.executable, str(Path(__file__).resolve()), "--child", str(path), "--sdk", "wandb" if mode in ("wandb", "wandb-online") else "modgrad"]
    t0 = time.time()
    try:
        proc = subprocess.run(cmd, cwd=case_dir, env=env, capture_output=True, text=True, timeout=600)
    except subprocess.TimeoutExpired as e:
        return "FAIL", f"timeout after {time.time() - t0:.0f}s", []
    (case_dir / "stdout.txt").write_text(proc.stdout)
    (case_dir / "stderr.txt").write_text(proc.stderr)
    if proc.returncode != 0:
        lines = [l for l in proc.stderr.strip().splitlines() if l.strip()]
        exc = next((l for l in reversed(lines) if not l.startswith((" ", "modgrad:"))), lines[-1] if lines else "")
        return "FAIL", exc.strip()[:160], []
    if mode == "wandb":
        return "PASS", "", []
    ctx = Ctx(mode, root, case_dir, proc, server)
    try:
        feats = [(f, "PASS" if ok else "SILENT-DROP", note) for f, ok, note in mod.check(ctx)]
    except Exception as e:  # noqa: BLE001 - a broken check is a harness bug, show it
        return "FAIL", "check() raised: " + "".join(traceback.format_exception_only(type(e), e)).strip()[:160], []
    if mode == "wandb-online":
        leaks = [str(p.relative_to(case_dir)) for p in case_dir.rglob("*.log") if "wandb.ai" in p.read_text("utf-8", "replace")]
        feats.append(("traffic stayed local", "FAIL" if leaks else "PASS", "wandb.ai in " + ", ".join(leaks[:3]) if leaks else ""))
    worst = max((s for _, s, _ in feats), key=RANK.get, default="PASS")
    note = "; ".join(f"{f}: {n}" if n else f for f, s, n in feats if s != "PASS")
    return worst, note, feats


# ---------------------------------------------------------------- main


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--child")
    ap.add_argument("--sdk", default="modgrad")
    ap.add_argument("--modes", default="online,local,wandb")
    ap.add_argument("--only", default="", help="comma-separated case number prefixes")
    ap.add_argument("--out", help="also write the markdown table here")
    ap.add_argument("--keep", action="store_true", help="keep the work directory")
    ap.add_argument("-v", "--verbose", action="store_true", help="list every feature")
    a = ap.parse_args()
    if a.child:
        child(a.child, a.sdk)
        return 0

    modes = [m for m in a.modes.split(",") if m]
    only = [x for x in a.only.split(",") if x]
    cases = [p for p in sorted(CASES.glob("[0-9][0-9]_*.py")) if not only or any(p.name.startswith(o) for o in only)]
    work = Path(tempfile.mkdtemp(prefix="wandb-compat-"))
    results: Dict[str, Dict[str, Tuple[str, str, list]]] = {p.stem: {} for p in cases}
    server = None
    try:
        for mode in modes:
            root = work / mode / "obs"
            root.mkdir(parents=True, exist_ok=True)
            if mode == "online":
                server = Server(root)
            elif mode == "wandb-online":
                server = Server(root, dev=False, projects=case_projects())
            for p in cases:
                st, note, feats = run_case(p, mode, work, root, server.url if server else None, server.tokens if server else None)
                results[p.stem][mode] = (st, note, feats)
                print(f"{mode:7s} {p.stem:28s} {st:11s} {note[:110]}", file=sys.stderr, flush=True)
            if server is not None:
                server.stop()
                server = None
    finally:
        if server is not None:
            server.stop()

    titles = {p.stem: getattr(load_case(p), "TITLE", "") for p in cases}
    out = ["| case | what | " + " | ".join(modes) + " | notes (modgrad) |", "|---|---|" + "---|" * len(modes) + "---|"]
    counts = {m: {} for m in modes}
    for name, by in results.items():
        notes = []
        for m in ("online", "local", "wandb-online"):
            if m in by and by[m][1] and by[m][0] not in ("PASS", "SKIP") and by[m][1] not in notes:
                notes.append((m + ": " if m == "wandb-online" else "") + by[m][1])
        if "wandb" in by and by["wandb"][0] == "FAIL":
            notes.append("real wandb: " + by["wandb"][1])
        cells = []
        for m in modes:
            st = by.get(m, ("-", "", []))[0]
            counts[m][st] = counts[m].get(st, 0) + 1
            cells.append(st)
        out.append(f"| {name} | {titles[name]} | " + " | ".join(cells) + " | " + " / ".join(notes).replace("|", "\\|")[:300] + " |")
    out.append("")
    for m in modes:
        out.append(f"- {m}: " + ", ".join(f"{k} {v}" for k, v in sorted(counts[m].items(), key=lambda kv: RANK.get(kv[0], 3))))
    if a.verbose:
        out.append("")
        for name, by in results.items():
            for m in ("online", "local", "wandb-online"):
                for f, s, n in by.get(m, ("", "", []))[2]:
                    out.append(f"    {name} [{m}] {s:11s} {f}" + (f" -- {n}" if n else ""))
    text = "\n".join(out)
    print(text)
    if a.out:
        Path(a.out).write_text(text + "\n")
    if a.keep:
        print(f"work directory: {work}", file=sys.stderr)
    else:
        shutil.rmtree(work, ignore_errors=True)
    return 0


if __name__ == "__main__":
    sys.exit(main())
