#!/usr/bin/env python3
"""Build /demos/neurons ("What a chess neuron sees") from the T-growth2 seed-0 run.

  scripts/build-neurons-data.sh   (runs `episodes inspect --dump`, then this)
  python3 -I scripts/build-neurons-data.py RUN_DIR DUMP_DIR OUT_DIR SDK_COMMIT

RUN_DIR  benchmarks/t_growth2/seed0 in the SDK: bc.json, bc.log, neurons.jsonl (the
         per-neuron export at 8 checkpoints), positions.jsonl (exemplar id -> board)
DUMP_DIR `episodes inspect --dump` output: every held-out position's 128 neuron values
         at the last tick, z_<checkpoint>.f32, [positions x 128], in positions.jsonl order

What it does. The feature list was chosen after an exploratory look at which features the
neurons correlate with; the rest (curation, near-miss rule, 0.75 bar) was then fixed here
before any near-miss result was computed. Not a pre-registered test:
1. Features of a position, from its board (FEN) and the teacher's next move (the move
   the model is trained to imitate; the model sees the board and the legal moves, not
   which one was played). FEATURES below, each with the line the card shows.
2. For every neuron at the final checkpoint, the feature whose AUROC (activation vs the
   feature's presence over all held-out positions) is farthest from 0.5. Its sign gives
   the headline's direction ("higher" / "lower").
3. Curation: neurons by that distance, at most 2 per feature, 10 of them; then the sink
   neuron (largest sink share) and the neuron with the most double-negative gate/value
   regime inputs, whatever their AUROC. 12 in all (fewer if they coincide).
4. Near-miss check: a near miss is the same game one ply away where the feature flips.
   Over every such (fits, near-miss) pair, the share where the neuron is on the headline's
   side (higher, or lower). PASS if >= 0.75. Three pairs are shown, drawn with a fixed
   seed, not picked by value.
5. Per neuron and checkpoint: top/bottom 4 positions, the raw histogram, sink share, gate
   regime counts, and the headline feature's AUROC (to show the tuning forming).
"""
import array, json, random, re, sys
from pathlib import Path

RUN, DUMP, OUT, COMMIT = Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), sys.argv[4]
D = 128
TOP = 4
PASS = 0.75
CURATED = 10
PER_FEATURE = 2

pos = [json.loads(l) for l in open(RUN / "positions.jsonl")]
N = len(pos)
lines = [json.loads(l) for l in open(RUN / "neurons.jsonl")]
ckpts = [l["checkpoint"] for l in lines if l["kind"] == "checkpoint"]
cklines = {l["checkpoint"]: l for l in lines if l["kind"] == "checkpoint"}
rec = {(l["checkpoint"], l["neuron"]): l for l in lines if l["kind"] == "neuron"}
final = ckpts[-1]

def z(ck):
    a = array.array("f")
    a.frombytes((DUMP / f"z_{ck}.f32").read_bytes())
    assert len(a) == N * D, (ck, len(a))
    return a

Z = {ck: z(ck) for ck in ckpts}

# the dump and the export must agree: each neuron's max at each checkpoint
for ck in ckpts:
    for n in range(D):
        top = rec[(ck, n)]["pos"][0]["value"]
        mx = max(Z[ck][i * D + n] for i in range(N))
        assert abs(top - mx) < 1e-5, (ck, n, top, mx)

# games: positions.jsonl lists each game's plies in order (step restarts at 1)
game = []
g = -1
for p in pos:
    if p["step"] == 1 or not game:
        g += 1
    game.append(g)

def board(fen):
    b = {}
    for ri, row in enumerate(fen.split()[0].split("/")):
        f = 0
        for ch in row:
            if ch.isdigit():
                f += int(ch)
            else:
                b[(f, 7 - ri)] = ch
                f += 1
    return b

def sq(s):
    return (ord(s[0]) - 97, int(s[1]) - 1)

VAL = {"q": 9, "r": 5, "b": 3, "n": 3, "p": 1}
NAMES = {"p": "pawn", "n": "knight", "b": "bishop", "r": "rook", "q": "queen", "k": "king"}

def facts(p):
    b = board(p["fen"])
    u = p["uci"]
    fr, to = sq(u[:2]), sq(u[2:4])
    pc = b.get(fr, "?").lower()
    mat = sum(VAL.get(c.lower(), 0) for c in b.values())
    return {"b": b, "pc": pc, "cap": to in b, "castle": pc == "k" and abs(fr[0] - to[0]) == 2,
            "mat": mat, "move": p["fullmove"], "side": p["fen"].split()[1], "queens": sum(c.lower() == "q" for c in b.values())}

F = [facts(p) for p in pos]
# (id, line the card shows when the neuron is HIGHER on it, predicate)
FEATURES = [
    ("opening", "the first 8 moves of the game", lambda f: f["move"] <= 8),
    ("late", "late positions: 30 points of material or less on the board", lambda f: f["mat"] <= 30),
    ("capture", "positions where the teacher's next move is a capture", lambda f: f["cap"]),
    ("castle", "positions where the teacher castles next", lambda f: f["castle"]),
    ("black", "Black to move", lambda f: f["side"] == "b"),
    ("no_queens", "positions with no queens left", lambda f: f["queens"] == 0),
] + [
    (f"moves_{r}", f"positions where the teacher's next move is a {NAMES[r]} move", (lambda r: lambda f: f["pc"] == r)(r))
    for r in "pnbrqk"
]
LAB = {fid: [1 if pred(f) else 0 for f in F] for fid, _, pred in FEATURES}
LAB = {k: v for k, v in LAB.items() if 0.02 * N <= sum(v) <= 0.98 * N}
LINE = {fid: line for fid, line, _ in FEATURES}

def auroc(vals, lab):
    order = sorted(range(N), key=lambda i: vals[i])
    r = [0.0] * N
    i = 0
    while i < N:  # average ranks over ties
        j = i
        while j + 1 < N and vals[order[j + 1]] == vals[order[i]]:
            j += 1
        for k in range(i, j + 1):
            r[order[k]] = (i + j) / 2 + 1
        i = j + 1
    P = sum(lab)
    Q = N - P
    return (sum(r[i] for i in range(N) if lab[i]) - P * (P + 1) / 2) / (P * Q)

def col(ck, n):
    a = Z[ck]
    return [a[i * D + n] for i in range(N)]

best = {}
for n in range(D):
    v = col(final, n)
    s = sorted(((auroc(v, l), k) for k, l in LAB.items()), key=lambda x: -abs(x[0] - 0.5))
    best[n] = (s[0][1], s[0][0])

order = sorted(range(D), key=lambda n: -abs(best[n][1] - 0.5))
picked, per = [], {}
for n in order:
    fid = best[n][0]
    if per.get(fid, 0) >= PER_FEATURE:
        continue
    picked.append((n, "tuned"))
    per[fid] = per.get(fid, 0) + 1
    if len(picked) == CURATED:
        break
sink = max(range(D), key=lambda n: rec[(final, n)]["sink_share"])
dneg = max(range(D), key=lambda n: (rec[(final, n)]["regimes"] or [0, 0, 0, 0])[3])
for n, why in [(sink, "sink"), (dneg, "double-negative")]:
    if n not in [p[0] for p in picked]:
        picked.append((n, why))

rng = random.Random(0)
shown_pos = set()
cards = []
for n, why in picked:
    fid, au = best[n]
    lab = LAB[fid]
    v = col(final, n)
    higher = au >= 0.5
    pairs = []
    for i in range(N - 1):
        if game[i] == game[i + 1] and lab[i] != lab[i + 1]:
            fit, miss = (i, i + 1) if lab[i] else (i + 1, i)
            pairs.append((fit, miss))
    wins = sum((v[a] > v[b]) if higher else (v[a] < v[b]) for a, b in pairs)
    share = wins / len(pairs) if pairs else None
    shown = rng.sample(pairs, min(3, len(pairs)))
    growth = []
    for ck in ckpts:
        r = rec[(ck, n)]
        top = [{"i": str(p["id"]), "v": p["value"]} for p in r["pos"][:TOP]]
        bot = [{"i": str(p["id"]), "v": p["value"]} for p in r["neg"][:TOP]]
        growth.append({
            "ck": ck, "step": int(ck.split("_")[1]), "top": top, "bot": bot, "hist": r["hist"],
            "sink": r["sink_share"], "regimes": r["regimes"], "auroc": auroc(col(ck, n), lab),
        })
        shown_pos.update(int(p["i"]) for p in top + bot)
    for a, b in shown:
        shown_pos.update([pos[a]["id"], pos[b]["id"]])
    cards.append({
        "neuron": n, "why": why, "feature": fid,
        "headline": ("Higher in " if higher else "Lower in ") + LINE[fid],
        "auroc": au, "direction": "higher" if higher else "lower",
        "near_miss": {
            "pairs": len(pairs), "on_side": share, "pass": share is not None and share >= PASS,
            "shown": [{"fit": str(pos[a]["id"]), "fit_v": v[a], "miss": str(pos[b]["id"]), "miss_v": v[b]} for a, b in shown],
        },
        "growth": growth,
    })

byid = {p["id"]: p for p in pos}
positions = {str(i): {"fen": byid[i]["fen"].split()[0], "move": byid[i]["uci"], "side": byid[i]["side"], "fullmove": byid[i]["fullmove"]} for i in shown_pos}
bc = json.loads((RUN / "bc.json").read_text())
match = {}
for line in (RUN / "bc.log").read_text().splitlines():
    m = re.search(r"checkpoint step (\d+) eval_match@8 ([0-9.]+)", line)
    if m:
        match[int(m.group(1))] = float(m.group(2))

OUT.mkdir(parents=True, exist_ok=True)
data = {"positions": positions, "cards": cards}
(OUT / "neurons.json").write_text(json.dumps(data, separators=(",", ":")))
measured = {
    "script": "scripts/build-neurons-data.py",
    "run": "benchmarks/t_growth2/seed0 (SDK)",
    "neurons": D, "positions": N, "checkpoints": [int(c.split("_")[1]) for c in ckpts],
    "eval_match_by_checkpoint": match,
    "final_match": bc["match_by_tick"][-1], "match_chance": bc["match_chance"],
    "pass_threshold": PASS,
    "selection": ("Seed 0 (the first of the run's three seeds), final checkpoint. The feature list, the curation rule "
                  "(best-AUROC feature per neuron, at most 2 neurons per feature, top 10, plus the sink and the most "
                  "double-negative neuron) and the near-miss rule (same game, one ply apart, pass at 0.75) were written "
                  "into this script after an exploratory look at which features the neurons' values correlate with, "
                  "and before any near-miss result was computed. Nothing was changed after."),
    "cards": [{"neuron": c["neuron"], "why": c["why"], "headline": c["headline"], "auroc": round(c["auroc"], 4),
               "near_miss_pairs": c["near_miss"]["pairs"], "near_miss_on_side": c["near_miss"]["on_side"],
               "pass": c["near_miss"]["pass"]} for c in cards],
    "sdk_commit": COMMIT,
}
(OUT / "measured.json").write_text(json.dumps(measured, indent=2) + "\n")
print(json.dumps(measured, indent=2))
