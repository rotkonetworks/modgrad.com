TITLE = "wandb.require, wandb.Settings(...), wandb.login(key=), wandb.errors.*, wandb.sdk / wandb.wandb_run imports"


def main():
    import os

    import modgrad as wandb

    # the key a user passes is their real one (here: the run's token, where the
    # harness sets one); a made-up key is only accepted where nothing checks it
    wandb.login(key=os.environ.get("WANDB_API_KEY") or "x" * 40, relogin=False)
    wandb.require("core")
    rid = "misc1234"
    from modgrad.sdk.lib import RunDisabled  # noqa: F401  (Lightning)
    from modgrad.wandb_run import Run  # noqa: F401  (Lightning)
    from modgrad.sdk.wandb_run import Run as Run2  # noqa: F401
    assert issubclass(wandb.errors.CommError, Exception) and issubclass(wandb.errors.UsageError, Exception)
    run = wandb.init(project="compat", id=rid, settings=wandb.Settings(console="off", x_disable_stats=True), save_code=True)
    assert isinstance(run, Run)
    wandb.log({"x": 1})
    wandb.finish()


def check(ctx):
    return [("run stored", any(r.path.endswith("misc1234") for r in ctx.runs("compat")), "")]
