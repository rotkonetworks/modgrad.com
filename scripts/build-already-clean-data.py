"""Build the data behind /research/already-clean (src/research/already-clean.md).

Reads the SDK's recorded results and per-seed exports and writes small JSON files to
src/research/already-clean/data/. Every number a figure draws comes from here; nothing is
re-trained or re-scored. Inputs (relative to the SDK checkout, default /steam/rotko/modgrad):

  benchmarks/t_growth/results.jsonl            T-growth, one line per seed (committed in the SDK)
  benchmarks/t_growth2/results.jsonl           T-growth2, one line per seed (committed)
  benchmarks/t_growth/seed0/neurons.jsonl      T-growth seed 0 inspect export (git-ignored)
  benchmarks/t_growth2/seed0/neurons.jsonl     T-growth2 seed 0 inspect export (git-ignored)
  benchmarks/t_growth2/seed0/positions.jsonl   exemplar id -> FEN side file (git-ignored)
  benchmarks/t_growth2/seed0/rows.jsonl        per-neuron p values written by analyze.py (git-ignored)
  benchmarks/t_offramp/results.jsonl           T-offramp, one line per (pool, order) (committed)
  crates/modgrad-tasks/results/maze_cmp.jsonl  M-cmp and M-cmp2 raw lines (git-ignored)
  crates/modgrad-tasks/src/bin/maze_cmp.rs     S2_WALK constant: S2's recorded walk-solve (committed)

The git-ignored inputs are pinned by sha256 in provenance.json.

    python3 -I scripts/build-already-clean-data.py [SDK_DIR]
"""
import hashlib
import json
import os
import re
import subprocess
import sys

SDK = sys.argv[1] if len(sys.argv) > 1 else os.environ.get("MODGRAD_SDK_DIR", "/steam/rotko/modgrad")
HERE = os.path.dirname(os.path.abspath(__file__))
OUT = os.path.join(HERE, "..", "src", "research", "already-clean", "data")
INPUTS = []


def path(rel):
    p = os.path.join(SDK, rel)
    INPUTS.append(rel)
    return p


def jsonl(rel):
    with open(path(rel)) as f:
        return [json.loads(l) for l in f if l.strip()]


def r(x, n=4):
    return round(float(x), n)


def write(name, obj):
    with open(os.path.join(OUT, name), "w") as f:
        json.dump(obj, f, separators=(",", ":"))
        f.write("\n")


PHASE_W = {"n": 1, "b": 1, "r": 2, "q": 4}


def phase(fen):
    """Non-pawn material (N=B=1, R=2, Q=4), both sides, clamped to 24: T-growth2's phase measure."""
    return min(24, sum(PHASE_W.get(c.lower(), 0) for c in fen.split()[0] if c.isalpha()))


def seed_of(line, i):
    return int(line.get("seed", i)) if "seed" in line else int(re.sub(r"\D", "", line["input"].split("/")[0]) or i)


# ---------------------------------------------------------------------------------------------
# Figure 2: T-growth and T-growth2 pass rate against the rule, per seed, and own vs control.
# ---------------------------------------------------------------------------------------------
def tgrowth():
    runs = []
    for run, rel, primary, secondary, sec_label in [
        ("T-growth", "benchmarks/t_growth/results.jsonl", "primary_geom_pos", "secondary_exact_pos", "exact move"),
        ("T-growth2", "benchmarks/t_growth2/results.jsonl", "primary_jaccard_pos", "secondary_phase_pos", "game phase"),
    ]:
        seeds = []
        for i, d in enumerate(jsonl(rel)):
            p, s = d[primary], d[secondary]
            seeds.append({
                "seed": seed_of(d, i),
                "pass": p["pass"], "eligible": p["eligible"], "pass_frac": r(p["pass_frac"]),
                "verdict": p["verdict"],
                "own": r(p["own_mean"]), "ctrl": r(p["ctrl_mean"]),
                "sec_pass": s["pass"], "sec_frac": r(s["pass_frac"]),
                "per_transition": [r(t["pass_frac"]) for t in d["primary_by_transition"]],
                "new_members": [t["new_members"] for t in p["per_transition"]],
            })
        runs.append({"run": run, "primary": primary, "secondary": sec_label,
                     "steps": [int(c.split("_")[1]) for c in d["checkpoints"]], "seeds": seeds,
                     "eval_match": d.get("eval_match")})
    # the rule, from docs/design/grown-not-designed.md §3: YES >= 80% pass, NO <= 50%; pass at p < 0.05
    return {"yes": 0.8, "no": 0.5, "alpha": 0.05, "draws": 200, "runs": runs}


# ---------------------------------------------------------------------------------------------
# Figure 3: the z sink share over checkpoints (D7), every seed of both runs; plus the
# (gate, value) sign split, pooled, for seed 0 of both runs.
# ---------------------------------------------------------------------------------------------
def regimes(rel):
    by = {}
    per_neuron_last = []
    with open(path(rel)) as f:
        for l in f:
            d = json.loads(l)
            if d["kind"] != "neuron" or d.get("regimes") is None:
                continue
            by.setdefault(d["checkpoint"], [0, 0, 0, 0])
            for k in range(4):
                by[d["checkpoint"]][k] += d["regimes"][k]
            per_neuron_last.append((d["checkpoint"], d["regimes"]))
    last = sorted(by)[-1]
    shares = sorted(rg[3] / max(1, sum(rg)) for c, rg in per_neuron_last if c == last)
    q = lambda f: r(shares[min(len(shares) - 1, int(f * len(shares)))])
    return {
        "steps": [int(c.split("_")[1]) for c in sorted(by)],
        # order [g+v+, g+v-, g-v+, g-v-]; share of all (input, neuron) readings
        "pooled": [[r(x / sum(v)) for x in v] for _, v in sorted(by.items())],
        "dneg_last_per_neuron": {"min": r(shares[0]), "p10": q(0.1), "median": q(0.5), "p90": q(0.9), "max": r(shares[-1]),
                                 "n_zero": sum(1 for s in shares if s == 0.0), "n": len(shares)},
    }


def sink():
    runs = []
    for run, rel in [("T-growth", "benchmarks/t_growth/results.jsonl"), ("T-growth2", "benchmarks/t_growth2/results.jsonl")]:
        seeds = []
        for i, d in enumerate(jsonl(rel)):
            seeds.append({"seed": seed_of(d, i),
                          "points": [{"step": int(z["checkpoint"].split("_")[1]), "coord": z["coord"], "share": r(z["share"])}
                                     for z in d["z_sink"]],
                          "sink_rows": [{"neuron": s["neuron"], "p": r(s["p"]), "pass": s["pass"], "measure": s["measure"]}
                                        for s in d["sink_rows"]],
                          "sink_phase": d.get("sink_phase"), "all_phase": d.get("all_positions_phase_mean")})
        runs.append({"run": run, "seeds": seeds})
    return {"runs": runs,
            "regimes": {"T-growth seed 0": regimes("benchmarks/t_growth/seed0/neurons.jsonl"),
                        "T-growth2 seed 0": regimes("benchmarks/t_growth2/seed0/neurons.jsonl")}}


# ---------------------------------------------------------------------------------------------
# Figure 1: growth strip, T-growth2 seed 0 (the only run with a positions side file).
# Selection rule, fixed in this script before looking at any board:
#   (a) the run's z sink at the last checkpoint;
#   (b) the non-sink neuron with the lowest primary (Jaccard) p, ties -> larger own - ctrl, then lower id;
#   (c) the neuron at the median primary p (sorted by p, then id; the element at index n // 2).
# For each: its top 4 positions by value at each of the 8 checkpoints, whether each was in the
# previous checkpoint's top 64, the number of new top-64 members per transition, and the mean
# phase of the top 64.
# ---------------------------------------------------------------------------------------------
def growth(top=4):
    base = "benchmarks/t_growth2/seed0/"
    fen = {}
    with open(path(base + "positions.jsonl")) as f:
        for l in f:
            d = json.loads(l)
            fen[d["id"]] = d
    rows = [d for d in jsonl(base + "rows.jsonl") if d["measure"] == "primary_jaccard_pos"]
    recs = {}
    with open(path(base + "neurons.jsonl")) as f:
        for l in f:
            d = json.loads(l)
            if d["kind"] == "neuron":
                recs.setdefault(d["neuron"], {})[d["checkpoint"]] = d
    res = jsonl("benchmarks/t_growth2/results.jsonl")[0]
    sink_n = res["z_sink"][-1]["coord"]
    rest = [d for d in rows if d["neuron"] != sink_n]
    best = min(rest, key=lambda d: (d["p"], -(d["own"] - d["ctrl_mean"]), d["neuron"]))
    by_p = sorted(rows, key=lambda d: (d["p"], d["neuron"]))
    med = by_p[len(by_p) // 2]
    picks = [("the sink", sink_n), ("lowest p", best["neuron"]), ("median p", med["neuron"])]
    row_of = {d["neuron"]: d for d in rows}
    cks = res["checkpoints"]
    out = []
    for role, n in picks:
        prev = None
        cps = []
        for c in cks:
            pos = sorted(recs[n][c]["pos"], key=lambda e: -e["value"])
            ids = [e["id"] for e in pos]
            for e in pos:
                assert fen[e["id"]]["label"] == e["label"], "exemplar id does not resolve to its label"
            cps.append({
                "step": int(c.split("_")[1]),
                "top": [{"fen": fen[e["id"]]["fen"], "uci": fen[e["id"]]["uci"], "value": r(e["value"], 3),
                         "new": prev is not None and e["id"] not in prev} for e in pos[:top]],
                "new_in_64": None if prev is None else len(set(ids) - prev),
                "phase_mean": r(sum(phase(fen[i]["fen"]) for i in ids) / len(ids), 2),
            })
            prev = set(ids)
        rw = row_of[n]
        out.append({"role": role, "neuron": n, "p": r(rw["p"]), "pass": rw["pass"], "own": r(rw["own"]),
                    "ctrl": r(rw["ctrl_mean"]), "new_total": rw["new"], "checkpoints": cps})
    all_phase = res.get("all_positions_phase_mean")
    return {"run": "T-growth2 seed 0", "top": top, "all_phase": all_phase, "neurons": out}


# ---------------------------------------------------------------------------------------------
# Figure 4: mazes. M-cmp (position table) and M-cmp2 (shared encoder) from maze_cmp.jsonl;
# S2 from the S2_WALK constant in maze_cmp.rs (S2's recorded report, not re-run).
# ---------------------------------------------------------------------------------------------
def maze():
    lines = jsonl("crates/modgrad-tasks/results/maze_cmp.jsonl")
    sets = ["11s", "17s", "25a", "33a"]
    arms = {}
    for d in lines:
        if d.get("pilot"):
            continue
        arm = "M-cmp2" if d.get("encoder") == "shared" else "M-cmp"
        a = arms.setdefault(arm, {"params": d["params"], "seeds": {}})
        a["seeds"][d["seed"]] = {s: r(d["evals"][s]["walk_solve"], 2) for s in sets}
    src = open(path("crates/modgrad-tasks/src/bin/maze_cmp.rs")).read()
    block = re.search(r"const S2_WALK[^=]*=\s*\[(.*?)\];", src, re.S).group(1)
    s2 = {m.group(1): [float(x) for x in m.group(3).split(",")]
          for m in re.finditer(r'\("(\w+)",\s*([\d.]+),\s*\[([\d.,\s]+)\]\)', block)}
    s2_mean = {m.group(1): float(m.group(2))
               for m in re.finditer(r'\("(\w+)",\s*([\d.]+),\s*\[([\d.,\s]+)\]\)', block)}
    s2_params = int(re.search(r"const S2_PARAMS: usize = ([\d_]+);", src).group(1).replace("_", ""))
    out = {"sets": sets, "labels": ["11×11", "17×17", "25×25", "33×33"], "arms": []}
    for name, desc in [("M-cmp", "flat core, position table"), ("M-cmp2", "flat core, shared local encoder")]:
        a = arms[name]
        per = [a["seeds"][k] for k in sorted(a["seeds"])]
        out["arms"].append({"name": name, "desc": desc, "params": a["params"],
                            "mean": [r(sum(p[s] for p in per) / len(per), 1) for s in sets],
                            "seeds": [[p[s] for p in per] for s in sets]})
    out["arms"].append({"name": "S2", "desc": "spatial CTM (recorded)", "params": s2_params,
                        "mean": [s2_mean[s] for s in sets], "seeds": [s2[s] for s in sets]})
    out["bar_11"] = r(99.4 - 10, 1)  # M-cmp2 rule: within 10 points of S2 at 11x11
    return out


def offramp():
    out = []
    for d in jsonl("benchmarks/t_offramp/results.jsonl"):
        out.append({"pool": d["pool"], "order": d["order"], "enrichment": r(d["enrichment"], 2),
                    "ci95": [r(x, 2) for x in d["ci95"]], "own": r(d["own_mean"], 2), "ctrl": r(d["ctrl_mean"], 2),
                    "random_units": r(d["random_units_mean"], 2), "capped": d["capped"], "verdict": d["verdict"],
                    "k16_K1": d["sweep_last_abs"]["k16_K1"]})
    return {"rule": {"yes": 3.0, "no": 1.5}, "rows": out}


def main():
    os.makedirs(OUT, exist_ok=True)
    write("tgrowth.json", tgrowth())
    write("sink.json", sink())
    write("growth.json", growth())
    write("maze.json", maze())
    write("offramp.json", offramp())
    def sha(rel):
        with open(os.path.join(SDK, rel), "rb") as f:
            return hashlib.sha256(f.read()).hexdigest()
    tracked = set(subprocess.run(["git", "-C", SDK, "ls-files", *sorted(set(INPUTS))], capture_output=True, text=True).stdout.split())
    commit = subprocess.run(["git", "-C", SDK, "rev-parse", "HEAD"], capture_output=True, text=True).stdout.strip()
    write("provenance.json", {
        "sdk_commit": commit,
        "script": "scripts/build-already-clean-data.py",
        "inputs": [{"path": p, "sha256": sha(p), "in_git": p in tracked} for p in sorted(set(INPUTS))],
    })
    for f in sorted(os.listdir(OUT)):
        print(f, os.path.getsize(os.path.join(OUT, f)), "B")


if __name__ == "__main__":
    main()
