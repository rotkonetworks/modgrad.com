"""`wandb.Api`: the read side, over the server's read API or a local obs directory.

    api = modgrad.Api()                      # same server / data dir resolution as init()
    for run in api.runs("my-project"):       # or "entity/my-project"
        print(run.name, run.config["lr"], run.summary["loss"])
        df = run.history()                   # pandas DataFrame (list of dicts without pandas)

Paths follow W&B: `api.run("entity/project/run_id")` (the entity is ignored),
`api.run("project/run_id")`, or a modgrad run id with up to three segments.
Reads only: `run.update()`, `run.delete()` and file downloads are not implemented.
"""

from __future__ import annotations

import json
import math
import os
import time
import urllib.parse
from pathlib import Path
from typing import Any, Dict, Iterator, List, Optional, Sequence, Union

from . import _net, _project
from ._run import DEFAULT_URL, Error, _env, local_root


# ---------------------------------------------------------------- backends


class _Http:
    def __init__(self, server: str, token: Optional[str], timeout: float):
        self.server, self.token, self.timeout = server.rstrip("/"), token, timeout

    def _get(self, path: str) -> Any:
        status, body = _net.get(self.server, path, self.token, timeout=self.timeout)
        if status == 404:
            raise Error(f"not found: {self.server}{path}")
        if status != 200:
            raise Error(f"{self.server}{path}: HTTP {status}")
        return body

    def runs(self, project: Optional[str]) -> List[Dict[str, Any]]:
        idx = self._get("/api/index" + (f"?project={urllib.parse.quote(project)}" if project else ""))
        return list(idx.get("runs") or []) if isinstance(idx, dict) else []

    def config(self, run_id: str) -> Dict[str, Any]:
        return self._get(f"/api/v1/runs/{run_id}/config") or {}

    def summary(self, run_id: str) -> Dict[str, Any]:
        return self._get(f"/api/v1/runs/{run_id}/summary") or {}

    def history(self, run_id: str) -> Dict[str, Any]:
        return self._get(f"/api/v1/runs/{run_id}/history") or {}

    def url(self, run_id: str) -> str:
        return f"{self.server}/#run={urllib.parse.quote(run_id, safe='')}"


class _Disk:
    """A local obs directory (`<data>/runs/<project>/<id>/`), read as the server would."""

    def __init__(self, root: Path):
        self.root = root

    def _dir(self, run_id: str) -> Path:
        return self.root / "runs" / run_id

    def runs(self, project: Optional[str]) -> List[Dict[str, Any]]:
        base = self.root / "runs" / project if project else self.root / "runs"
        out = []
        for c in sorted(base.glob("**/config.json")) if base.is_dir() else []:
            d = c.parent
            rid = str(d.relative_to(self.root / "runs"))
            if rid.count("/") > 2 or any(p.name in ("files", "artifacts") for p in d.relative_to(self.root).parents):
                continue
            cfg = self.config(rid)
            sm = self.summary(rid)
            out.append({"id": rid, "config": cfg.get("config") or {}, "meta": cfg.get("meta") or {}, "summary": sm.get("summary") or {},
                        "finished": bool(sm.get("finished")), "project": rid.split("/")[0] if "/" in rid else None})
        return out

    def _json(self, p: Path) -> Dict[str, Any]:
        try:
            v = json.loads(p.read_text("utf-8"))
            return v if isinstance(v, dict) else {}
        except (OSError, ValueError):
            return {}

    def config(self, run_id: str) -> Dict[str, Any]:
        if not (self._dir(run_id) / "config.json").is_file():
            raise Error(f"not found: run {run_id} in {self.root / 'runs'}")
        return self._json(self._dir(run_id) / "config.json")

    def summary(self, run_id: str) -> Dict[str, Any]:
        return self._json(self._dir(run_id) / "summary.json")

    def history(self, run_id: str) -> Dict[str, Any]:
        rows: Dict[int, Dict[str, Any]] = {}
        ts: Dict[int, float] = {}
        try:
            lines = (self._dir(run_id) / "metrics.jsonl").read_text("utf-8").splitlines()
        except OSError:
            lines = []
        for line in lines:
            try:
                r = json.loads(line)
                s = int(r.pop("step"))
            except (ValueError, KeyError, TypeError, AttributeError):
                continue
            ts[s] = r.pop("t", ts.get(s))
            rows.setdefault(s, {}).update(r)
        steps = sorted(rows)
        keys = sorted({k for r in rows.values() for k in r})
        return {"steps": steps, "t": [ts.get(s) for s in steps], "columns": {k: [rows[s].get(k) for s in steps] for k in keys}}

    def url(self, run_id: str) -> Optional[str]:
        return None


# ---------------------------------------------------------------- objects


class _Summary(dict):
    """`run.summary`: a dict that also allows attribute access."""

    def __getattr__(self, k: str) -> Any:
        try:
            return self[k]
        except KeyError:
            raise AttributeError(k) from None

    @property
    def _json_dict(self) -> Dict[str, Any]:
        return dict(self)


class Run:
    """A stored run, as `wandb.apis.public.Run`."""

    def __init__(self, backend: Any, entry: Dict[str, Any], entity: Optional[str] = None):
        self._b = backend
        self._entry = entry
        self._cfg: Optional[Dict[str, Any]] = None
        self._summary: Optional[Dict[str, Any]] = None
        self._hist: Optional[Dict[str, Any]] = None
        full = str(entry["id"])
        self.storage_id = full
        self.project = entry.get("project") or (full.split("/")[0] if "/" in full else None)
        #: the run id inside its project (W&B's `run.id`)
        self.id = full[len(self.project) + 1:] if self.project and full.startswith(self.project + "/") else full
        self.entity = entity

    # metadata (config.json) is read lazily: the index has no display name, tags, ...
    def _config_file(self) -> Dict[str, Any]:
        if self._cfg is None:
            self._cfg = self._b.config(self.storage_id)
        return self._cfg

    @property
    def _extra(self) -> Dict[str, Any]:
        meta = self._config_file().get("meta") or {}
        return meta.get("extra") or {}

    @property
    def config(self) -> Dict[str, Any]:
        return dict(self._config_file().get("config") or self._entry.get("config") or {})

    @property
    def summary(self) -> _Summary:
        if self._summary is None:
            self._summary = self._b.summary(self.storage_id)
        return _Summary(self._summary.get("summary") or {})

    @property
    def name(self) -> str:
        return self._extra.get("display_name") or self.id

    display_name = name

    @property
    def path(self) -> List[str]:
        return [self.entity or "", self.project or "", self.id]

    @property
    def tags(self) -> List[str]:
        return list(self._extra.get("tags") or [])

    @property
    def group(self) -> Optional[str]:
        return self._extra.get("group")

    @property
    def notes(self) -> Optional[str]:
        return self._extra.get("notes")

    @property
    def job_type(self) -> Optional[str]:
        return self._extra.get("job_type")

    @property
    def sweep_id(self) -> Optional[str]:
        return self._extra.get("sweep_id")

    @property
    def state(self) -> str:
        """"finished", "crashed" (finished with a non-zero exit code) or "running"
        (not finished: still running, or killed)."""
        if self._summary is None:
            self._summary = self._b.summary(self.storage_id)
        if not self._summary.get("finished"):
            return "running"
        return "finished" if (self._summary.get("summary") or {}).get("exit_code", 0) == 0 else "crashed"

    @property
    def created_at(self) -> Optional[str]:
        t = (self._config_file().get("meta") or {}).get("start_unix")
        return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(t)) if isinstance(t, (int, float)) else None

    @property
    def url(self) -> Optional[str]:
        return self._b.url(self.storage_id)

    @property
    def lastHistoryStep(self) -> int:
        h = self._history()
        return h["steps"][-1] if h.get("steps") else -1

    def _history(self) -> Dict[str, Any]:
        if self._hist is None:
            self._hist = self._b.history(self.storage_id)
        return self._hist

    def _rows(self, keys: Optional[Sequence[str]], min_step: Optional[int] = None, max_step: Optional[int] = None) -> List[Dict[str, Any]]:
        h = self._history()
        cols = h.get("columns") or {}
        want = list(keys) if keys else sorted(cols)
        out = []
        for i, s in enumerate(h.get("steps") or []):
            if (min_step is not None and s < min_step) or (max_step is not None and s >= max_step):
                continue
            row: Dict[str, Any] = {"_step": s}
            t = (h.get("t") or [None] * (i + 1))[i]
            if t is not None:
                row["_runtime"] = t
            for k in want:
                v = cols.get(k, [None] * (i + 1))[i] if k in cols else None
                row[k] = math.nan if v is None else v
            # with keys, W&B returns only the rows where every key has a value
            if keys and any(isinstance(row[k], float) and math.isnan(row[k]) for k in want):
                continue
            out.append(row)
        return out

    def history(self, samples: int = 500, keys: Optional[Sequence[str]] = None, x_axis: str = "_step", pandas: bool = True, stream: str = "default") -> Any:
        """Up to `samples` rows, evenly spaced, as a pandas DataFrame (a list of
        dicts without pandas or with pandas=False). Missing values are NaN."""
        rows = self._rows(keys)
        if samples and len(rows) > samples:
            step = len(rows) / samples
            rows = [rows[int(i * step)] for i in range(samples)]
        if pandas:
            try:
                import pandas as pd

                return pd.DataFrame(rows)
            except ImportError:
                pass
        return rows

    def scan_history(self, keys: Optional[Sequence[str]] = None, page_size: int = 1000, min_step: Optional[int] = None, max_step: Optional[int] = None) -> Iterator[Dict[str, Any]]:
        """Every row (not sampled), as dicts."""
        return iter(self._rows(keys, min_step, max_step))

    def update(self) -> None:
        raise Error("Api run.update() is not supported: modgrad runs are changed by logging to them")

    def __repr__(self) -> str:
        return f"<Run {'/'.join(p for p in self.path if p)} ({self.state})>"


class Runs(list):
    """The result of `api.runs(...)`: a list of `Run`."""


class Project:
    def __init__(self, name: str, entity: Optional[str]):
        self.name, self.entity = name, entity

    def __repr__(self) -> str:
        return f"<Project {self.name}>"


# ---------------------------------------------------------------- Api


class Api:
    """`wandb.Api(overrides=None, timeout=None, api_key=None)`. The server and
    local data directory are found as `modgrad.init` finds them; `overrides`
    may set `base_url` (a server), `entity` and `project`. modgrad additions:
    `url=` and `data=` (read a local obs directory)."""

    def __init__(self, overrides: Optional[Dict[str, Any]] = None, timeout: Optional[float] = None, api_key: Optional[str] = None,
                 *, url: Optional[str] = None, data: Optional[str] = None, token: Optional[str] = None):
        o = dict(overrides or {})
        url = url or o.get("base_url")
        pf = _project.find()
        mode = (_env("MODGRAD_MODE", "WANDB_MODE") or "online").lower()
        root = local_root(url, data, pf, "offline" if mode in ("offline", "dryrun") else "online", _env("WANDB_DIR"))
        self.default_entity: Optional[str] = o.get("entity") or _env("WANDB_ENTITY")
        self.default_project: Optional[str] = o.get("project") or _env("MODGRAD_PROJECT", "WANDB_PROJECT")
        if root is not None:
            self._b: Any = _Disk(root)
        else:
            server = (url or _env("MODGRAD_URL", "OBS_URL") or pf.get("server") or DEFAULT_URL).rstrip("/")
            token = token or _env("MODGRAD_TOKEN", "OBS_TOKEN") or _project.token_for(pf, server)
            self._b = _Http(server, token, float(timeout or 20))

    @staticmethod
    def _project_of(path: Optional[str]) -> Optional[str]:
        """"entity/project" or "project" -> project."""
        if not path:
            return None
        return str(path).strip("/").split("/")[-1]

    def runs(self, path: Optional[str] = None, filters: Optional[Dict[str, Any]] = None, order: str = "-created_at", per_page: int = 50,
             include_sweeps: bool = True) -> Runs:
        """Runs of a project, newest first. `filters` supports W&B's simple
        equality form on `config.<key>`, `summary_metrics.<key>`, `display_name`,
        `tags` ({"$in": [...]}), `group`, `state` and `sweep`."""
        project = self._project_of(path) or self.default_project
        entries = self._b.runs(project)
        if project:
            entries = [e for e in entries if str(e.get("id", "")).startswith(project + "/")]
        runs = [Run(self._b, e, self.default_entity) for e in entries]
        if filters:
            runs = [r for r in runs if _matches(r, filters)]
        reverse = order.startswith("-")
        runs.sort(key=lambda r: (r._config_file().get("meta") or {}).get("start_unix") or 0, reverse=reverse)
        return Runs(runs)

    def run(self, path: str) -> Run:
        """`entity/project/run_id`, `project/run_id`, or a modgrad run id."""
        p = str(path).strip("/").replace("/runs/", "/")
        parts = p.split("/")
        candidates = [p]
        if len(parts) == 3:
            candidates.append("/".join(parts[1:]))  # entity/project/id
        if len(parts) == 1 and self.default_project:
            candidates.append(f"{self.default_project}/{p}")
        for c in candidates:
            try:
                cfg = self._b.config(c)
            except Error:
                continue
            r = Run(self._b, {"id": c, "config": cfg.get("config") or {}}, self.default_entity)
            r._cfg = cfg
            return r
        raise Error(f"run {path} not found")

    def projects(self, entity: Optional[str] = None, per_page: int = 200) -> List[Project]:
        names = sorted({str(e.get("id", "")).split("/")[0] for e in self._b.runs(None) if "/" in str(e.get("id", ""))})
        return [Project(n, entity or self.default_entity) for n in names]

    def project(self, name: str, entity: Optional[str] = None) -> Project:
        return Project(name, entity or self.default_entity)

    def sweep(self, path: str) -> Any:
        raise Error("Api.sweep() is not supported yet")

    def artifact(self, name: str, type: Optional[str] = None) -> Any:
        from ._artifact import lookup

        return lookup(name, type)


def _get_path(r: Run, key: str) -> Any:
    head, _, rest = key.partition(".")
    if head == "config":
        return r.config.get(rest)
    if head in ("summary_metrics", "summary"):
        return r.summary.get(rest)
    return {"display_name": r.name, "displayName": r.name, "group": r.group, "state": r.state, "tags": r.tags, "sweep": r.sweep_id,
            "jobType": r.job_type, "job_type": r.job_type}.get(key)


def _matches(r: Run, filters: Dict[str, Any]) -> bool:
    for k, want in filters.items():
        if k == "$and":
            if not all(_matches(r, f) for f in want):
                return False
            continue
        if k == "$or":
            if not any(_matches(r, f) for f in want):
                return False
            continue
        have = _get_path(r, k)
        if isinstance(want, dict):
            for op, v in want.items():
                ok = {"$eq": lambda: have == v, "$ne": lambda: have != v, "$gt": lambda: have is not None and have > v,
                      "$gte": lambda: have is not None and have >= v, "$lt": lambda: have is not None and have < v,
                      "$lte": lambda: have is not None and have <= v,
                      "$in": lambda: (any(x in have for x in v) if isinstance(have, list) else have in v),
                      "$nin": lambda: not (any(x in have for x in v) if isinstance(have, list) else have in v),
                      "$regex": lambda: have is not None and __import__("re").search(v, str(have)) is not None}.get(op)
                if ok is None:
                    raise Error(f"Api.runs filter operator {op} is not supported")
                if not ok():
                    return False
        elif (want not in have) if isinstance(have, list) else (have != want):
            return False
    return True


__all__ = ["Api", "Run", "Runs", "Project"]
