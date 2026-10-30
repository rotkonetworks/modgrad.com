TITLE = "init(project,name,group,tags,notes,config=argparse) + log(step=,commit=False) + summary + finish"


def main():
    import argparse

    import modgrad as wandb

    p = argparse.ArgumentParser()
    p.add_argument("--lr", type=float, default=3e-4)
    p.add_argument("--batch-size", type=int, default=32)
    args = p.parse_args([])
    wandb.init(project="compat", name="basic", group="grp-a", tags=["baseline", "small"], notes="first try", job_type="train", config=args)
    for step in range(5):
        wandb.log({"train/loss": 1.0 / (step + 1)}, step=step, commit=False)
        wandb.log({"train/acc": step / 10}, step=step)
    wandb.run.summary["best_acc"] = 0.4
    wandb.summary.update({"final_loss": 0.2})
    wandb.finish()


def check(ctx):
    r = ctx.run("compat", "basic")
    if r is None:
        return [("run stored", False, "no run under compat/")]
    h = r.history()
    return [
        ("config from argparse", r.config.get("lr") == 3e-4 and r.config.get("batch_size") == 32, str(r.config)),
        ("steps 0..4", sorted(h) == [0, 1, 2, 3, 4], str(sorted(h))),
        ("commit=False merged into one step", all("train/loss" in x and "train/acc" in x for x in h.values()), ""),
        ("display name", r.extra.get("display_name") == "basic", str(r.extra.get("display_name"))),
        ("group/tags/notes/job_type", r.extra.get("group") == "grp-a" and r.extra.get("tags") == ["baseline", "small"]
         and r.extra.get("notes") == "first try" and r.extra.get("job_type") == "train", ""),
        ("summary set explicitly", r.summary.get("best_acc") == 0.4 and r.summary.get("final_loss") == 0.2, str(r.summary)),
        ("finished", r.finished, ""),
    ]
