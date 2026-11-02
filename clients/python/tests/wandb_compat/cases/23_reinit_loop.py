TITLE = "several runs in one process: for seed in ...: wandb.init(reinit=True) ... run.finish()"


def main():
    import modgrad as wandb

    for seed in range(3):
        run = wandb.init(project="compat-multi", name=f"seed{seed}", config={"seed": seed}, reinit=True)
        run.log({"loss": seed})
        run.finish()


def check(ctx):
    seeds = sorted(r.config.get("seed") for r in ctx.runs("compat-multi"))
    return [("3 runs", seeds == [0, 1, 2], str(seeds))]
