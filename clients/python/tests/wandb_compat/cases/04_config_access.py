TITLE = "wandb.config.x attribute access/assignment, update(), setdefaults, allow_val_change, as_dict"


def main():
    import modgrad as wandb

    wandb.init(project="compat", name="cfg", config={"lr": 0.1, "model": {"depth": 2}})
    lr = wandb.config.lr
    wandb.config.epochs = 3
    wandb.config["warmup"] = 10
    wandb.config.update({"lr": lr * 2}, allow_val_change=True)
    wandb.config.setdefaults({"epochs": 99, "seed": 0})
    d = dict(wandb.config)
    assert d["epochs"] == 3 and wandb.config.as_dict()["seed"] == 0
    assert "lr" in wandb.config and wandb.config.get("missing", 5) == 5
    assert wandb.config.model["depth"] == 2
    wandb.log({"x": 1})
    wandb.finish()


def check(ctx):
    r = ctx.run("compat", "cfg")
    c = r.config if r else {}
    return [("config stored", c.get("lr") == 0.2 and c.get("epochs") == 3 and c.get("warmup") == 10 and c.get("seed") == 0
             and c.get("model") == {"depth": 2}, str(c))]
