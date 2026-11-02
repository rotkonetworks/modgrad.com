TITLE = "wandb.Table(columns, data) + add_data, logged; dataframe table"


def main():
    import pandas as pd

    import modgrad as wandb

    wandb.init(project="compat", name="table")
    t = wandb.Table(columns=["prompt", "completion", "score"])
    t.add_data("2+2", "4", 1.0)
    t.add_data("3+3", "7", 0.0)
    wandb.log({"samples": t})
    wandb.log({"df": wandb.Table(dataframe=pd.DataFrame({"a": [1, 2], "b": ["x", "y"]}))})
    wandb.finish()


NEEDS = ["pandas"]


def check(ctx):
    r = ctx.run("compat", "table")
    ev = r.event_texts() if r else []
    return [("table stored", any(e.startswith("table samples") and "3+3" in e for e in ev), str(ev)[:100]),
            ("dataframe table stored", any(e.startswith("table df") for e in ev), "")]
