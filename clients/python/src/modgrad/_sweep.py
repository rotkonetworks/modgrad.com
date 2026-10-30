"""`wandb.sweep` / `wandb.agent`, run in-process (no sweep server).

    sweep_id = modgrad.sweep({"method": "grid", "parameters": {"lr": {"values": [0.1, 0.01]}}}, project="p")
    modgrad.agent(sweep_id, function=train, count=10)

- **Methods.** `grid` (every combination of `values`/`value` parameters, in
  order) and `random`. `bayes` is run as `random`, with a warning.
- **Parameters.** `value`, `values` (with optional `probabilities`), `min`/`max`
  (uniform, or int_uniform when both are ints) and `distribution`: constant,
  categorical, uniform, int_uniform, q_uniform, log_uniform_values,
  q_log_uniform_values, log_uniform (bounds are exponents), normal, q_normal,
  log_normal. Nested `parameters` give nested dicts.
- **Runs.** Each trial calls `function()`; its `init()` merges the trial's
  parameters over the script's config (as in W&B) and records the sweep id in
  the run's meta (`sweep_id`, also `run.sweep_id`). A run the function leaves
  open is finished after it returns.
- **Scope.** The sweep lives in this process: agents in other processes or
  machines (`wandb agent <id>` from the CLI) cannot share it. `early_terminate`
  and the `metric` goal are recorded but not acted on. `count` defaults to the
  grid's size for grid, and is required for random.
"""

from __future__ import annotations

import itertools
import math
import random
import threading
from typing import Any, Callable, Dict, Iterator, List, Optional, Tuple

from ._run import Error
from ._types import warn_once

_sweeps: Dict[str, Dict[str, Any]] = {}
_ctx = threading.local()


def current() -> Tuple[Optional[str], Dict[str, Any], Optional[str]]:
    """(sweep id, parameters, project) of the trial this thread is running, if any."""
    return getattr(_ctx, "sweep_id", None), dict(getattr(_ctx, "params", None) or {}), getattr(_ctx, "project", None)


def sweep(sweep: Any, entity: Optional[str] = None, project: Optional[str] = None, prior_runs: Optional[List[str]] = None) -> str:
    """Register a sweep config (a dict, or a callable returning one) and return its id."""
    from .util import generate_id

    cfg = sweep() if callable(sweep) else dict(sweep)
    method = cfg.get("method", "random")
    if method not in ("grid", "random", "bayes"):
        raise Error(f"sweep method must be grid, random or bayes, got {method!r}")
    if not isinstance(cfg.get("parameters"), dict):
        raise Error("a sweep config needs a `parameters` dict")
    if method == "grid":
        _grid(cfg["parameters"])  # validate now, as W&B does
    sid = generate_id()
    _sweeps[sid] = {"config": cfg, "project": project or cfg.get("project"), "entity": entity or cfg.get("entity"), "grid_pos": 0}
    return sid


def _grid(params: Dict[str, Any], prefix: Tuple[str, ...] = ()) -> List[Tuple[Tuple[str, ...], List[Any]]]:
    axes: List[Tuple[Tuple[str, ...], List[Any]]] = []
    for name, spec in params.items():
        path = prefix + (name,)
        if not isinstance(spec, dict):
            raise Error(f"sweep parameter {'.'.join(path)}: expected a dict, got {spec!r}")
        if "parameters" in spec:
            axes.extend(_grid(spec["parameters"], path))
        elif "values" in spec:
            axes.append((path, list(spec["values"])))
        elif "value" in spec:
            axes.append((path, [spec["value"]]))
        else:
            raise Error(f"grid search needs `values` or `value` for every parameter; {'.'.join(path)} has {sorted(spec)}")
    return axes


def _sample(spec: Dict[str, Any], rng: random.Random) -> Any:
    if "parameters" in spec:
        return {k: _sample(v, rng) for k, v in spec["parameters"].items()}
    if "value" in spec:
        return spec["value"]
    if "values" in spec:
        vals = list(spec["values"])
        probs = spec.get("probabilities")
        return rng.choices(vals, weights=probs)[0] if probs else rng.choice(vals)
    dist = spec.get("distribution")
    lo, hi = spec.get("min"), spec.get("max")
    if dist is None:
        if lo is None or hi is None:
            raise Error(f"sweep parameter spec {spec} has no value, values, min/max or distribution")
        dist = "int_uniform" if isinstance(lo, int) and isinstance(hi, int) and not isinstance(lo, bool) else "uniform"
    q = spec.get("q", 1.0)
    mu, sigma = spec.get("mu", 0.0), spec.get("sigma", 1.0)
    if dist == "constant":
        return spec["value"]
    if dist == "categorical":
        return rng.choice(list(spec["values"]))
    if dist == "uniform":
        return rng.uniform(lo, hi)
    if dist == "int_uniform":
        return rng.randint(int(lo), int(hi))
    if dist == "q_uniform":
        return round(rng.uniform(lo, hi) / q) * q
    if dist == "log_uniform_values":
        return math.exp(rng.uniform(math.log(lo), math.log(hi)))
    if dist == "q_log_uniform_values":
        return round(math.exp(rng.uniform(math.log(lo), math.log(hi))) / q) * q
    if dist == "log_uniform":  # bounds are natural-log exponents
        return math.exp(rng.uniform(lo, hi))
    if dist == "normal":
        return rng.gauss(mu, sigma)
    if dist == "q_normal":
        return round(rng.gauss(mu, sigma) / q) * q
    if dist == "log_normal":
        return math.exp(rng.gauss(mu, sigma))
    raise Error(f"sweep distribution {dist!r} is not supported")


def _set(d: Dict[str, Any], path: Tuple[str, ...], v: Any) -> None:
    for k in path[:-1]:
        d = d.setdefault(k, {})
    d[path[-1]] = v


def _trials(s: Dict[str, Any]) -> Iterator[Dict[str, Any]]:
    cfg = s["config"]
    if cfg.get("method", "random") == "grid":
        axes = _grid(cfg["parameters"])
        combos = list(itertools.product(*[vals for _, vals in axes]))
        while s["grid_pos"] < len(combos):
            combo = combos[s["grid_pos"]]
            s["grid_pos"] += 1
            params: Dict[str, Any] = {}
            for (path, _), v in zip(axes, combo):
                _set(params, path, v)
            yield params
        return
    if cfg.get("method") == "bayes":
        warn_once("sweep-bayes", "sweep method bayes runs as random search here")
    rng = random.Random(cfg.get("seed"))
    while True:
        yield {k: _sample(v, rng) for k, v in cfg["parameters"].items()}


def agent(sweep_id: str, function: Optional[Callable[[], Any]] = None, entity: Optional[str] = None, project: Optional[str] = None,
          count: Optional[int] = None) -> None:
    """Run `function` once per trial of a sweep registered in this process."""
    import modgrad

    s = _sweeps.get(str(sweep_id).split("/")[-1])
    if s is None:
        raise Error(f"unknown sweep {sweep_id}: sweeps run in the process that created them (call modgrad.sweep() first)")
    if function is None:
        raise Error("agent() needs function=: running a sweep's `program` from the CLI is not supported")
    if count is None and s["config"].get("method", "random") != "grid":
        raise Error("agent(count=...) is required for random and bayes sweeps (they never run out of trials)")
    sid = str(sweep_id).split("/")[-1]
    n = 0
    for params in _trials(s):
        if count is not None and n >= count:
            break
        n += 1
        _ctx.sweep_id, _ctx.params, _ctx.project = sid, params, project or s["project"]
        try:
            function()
        finally:
            _ctx.sweep_id, _ctx.params, _ctx.project = None, None, None
            if modgrad.run is not None and modgrad.run.sweep_id == sid:
                modgrad.run.finish()


def controller(*a: Any, **k: Any) -> Any:
    raise Error("wandb.controller (a local sweep controller) is not supported; use modgrad.sweep + modgrad.agent")
