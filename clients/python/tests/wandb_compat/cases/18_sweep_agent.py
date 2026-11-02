TITLE = "wandb.sweep(grid config) + wandb.agent(sweep_id, function=train, count=3); train reads wandb.config"
REAL_WANDB = "needs a W&B server"


def main():
    import modgrad as wandb

    sweep_config = {"method": "grid", "metric": {"name": "loss", "goal": "minimize"},
                    "parameters": {"lr": {"values": [0.1, 0.01, 0.001]}, "bs": {"value": 16}}}

    def train():
        with wandb.init() as run:
            lr = wandb.config.lr
            assert wandb.config.bs == 16
            for i in range(3):
                wandb.log({"loss": lr * (3 - i)})

    sweep_id = wandb.sweep(sweep_config, project="compat-sweep")
    wandb.agent(sweep_id, function=train, count=3)


def check(ctx):
    rs = ctx.runs("compat-sweep")
    lrs = sorted(r.config.get("lr") for r in rs if r.config.get("lr") is not None)
    return [("3 runs with the grid's lr values", lrs == [0.001, 0.01, 0.1], str(lrs)),
            ("runs share the sweep id", len({r.extra.get("sweep_id") or r.extra.get("group") for r in rs}) == 1 and rs and (rs[0].extra.get("sweep_id") or rs[0].extra.get("group")), "")]
