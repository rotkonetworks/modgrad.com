TITLE = "summary: last value of logged scalars, explicit override wins, nested dict update, numpy value"
NEEDS = ["numpy"]


def main():
    import numpy as np

    import modgrad as wandb

    run = wandb.init(project="compat", name="summary")
    for i in range(3):
        wandb.log({"loss": 1.0 / (i + 1), "step_i": i})
    run.summary["loss"] = 0.01
    run.summary.update({"eval": {"acc": np.float32(0.75)}})
    wandb.finish()


def check(ctx):
    r = ctx.run("compat", "summary")
    s = r.summary if r else {}
    return [("explicit override wins", s.get("loss") == 0.01, str(s)),
            ("int scalars get a summary", s.get("step_i") == 2, ""),
            ("nested + numpy", s.get("eval", {}).get("acc") == 0.75 or s.get("eval/acc") == 0.75, "")]
