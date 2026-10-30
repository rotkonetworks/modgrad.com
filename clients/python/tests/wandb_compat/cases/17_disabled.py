TITLE = "WANDB_MODE=disabled: every call is a no-op, nothing raises, nothing stored"
ENV = {"WANDB_MODE": "disabled"}


def main():
    import modgrad as wandb

    run = wandb.init(project="compat", name="disabled", config={"a": 1})
    wandb.config.b = 2
    assert wandb.config.a == 1
    wandb.log({"x": 1})
    run.summary["y"] = 2
    wandb.define_metric("x", summary="max")
    wandb.log({"t": wandb.Table(columns=["a"], data=[[1]])})
    print(run.id, run.name, run.dir, run.url)
    wandb.finish()


def check(ctx):
    return [("nothing stored", not any("disabled" in r.path for r in ctx.runs()), "")]
