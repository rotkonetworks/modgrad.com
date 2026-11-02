TITLE = "wandb.Api().runs('<project>'), api.run(path), run.history(), run.summary, run.config"
REAL_WANDB = "needs a W&B server"


def main():
    import modgrad as wandb

    run = wandb.init(project="compat-api", name="api-src", config={"lr": 0.5})
    for i in range(4):
        wandb.log({"loss": 1.0 / (i + 1)})
    wandb.finish()
    api = wandb.Api()
    runs = api.runs("compat-api")
    assert len(runs) >= 1, runs
    r = [x for x in runs if x.name == "api-src" or "api-src" in x.id][0]
    assert r.config["lr"] == 0.5, r.config
    assert abs(r.summary["loss"] - 0.25) < 1e-9, dict(r.summary)
    h = r.history()  # pandas DataFrame by default
    assert list(h["loss"]) == [1.0, 0.5, 1 / 3, 0.25], h
    assert list(h["_step"]) == [0, 1, 2, 3]
    rows = list(r.scan_history(keys=["loss"]))
    assert len(rows) == 4
    same = api.run(r.path if isinstance(r.path, str) else "/".join(r.path))
    assert same.id == r.id
    print("API-OK")


def check(ctx):
    return [("Api read side works", "API-OK" in ctx.stdout, "")]
