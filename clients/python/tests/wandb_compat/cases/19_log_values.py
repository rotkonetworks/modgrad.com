TITLE = "log(): nested dicts, numpy/torch scalars, None/NaN, strings, '_step' key, wandb.log(commit=False) then wandb.log()"
NEEDS = ["numpy"]


def main():
    import numpy as np

    import modgrad as wandb

    wandb.init(project="compat", name="values")
    wandb.log({"train": {"loss": np.float32(0.5), "lr": np.float64(1e-3)}, "n": np.int64(7), "flag": True})
    wandb.log({"partial": 1.0}, commit=False)
    wandb.log({"rest": 2.0})
    wandb.log({"maybe": None, "nan": float("nan"), "note": "hello"})
    wandb.log({"y": 3.0}, step=10)
    wandb.log({"z": 4.0})
    wandb.finish()


def check(ctx):
    r = ctx.run("compat", "values")
    h = r.history() if r else {}
    return [("nested + numpy scalars", h.get(0, {}).get("train/loss") == 0.5 and h.get(0, {}).get("n") == 7, str(h.get(0))),
            ("commit=False merges with the next log", h.get(1, {}).get("partial") == 1.0 and h.get(1, {}).get("rest") == 2.0, str(h.get(1))),
            ("string -> event", r is not None and any("hello" in e for e in r.event_texts()), ""),
            ("explicit step then implicit", 10 in h and h.get(10, {}).get("z") == 4.0 or h.get(11, {}).get("z") == 4.0, str(sorted(h)))]
