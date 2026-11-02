TITLE = "wandb.Histogram(np array), Histogram(np_histogram=), raw numpy array and torch tensor"


def main():
    import numpy as np

    import modgrad as wandb

    wandb.init(project="compat", name="hist")
    w = np.random.randn(1000)
    wandb.log({"w": wandb.Histogram(w), "w_np": wandb.Histogram(np_histogram=np.histogram(w, bins=10)), "raw": w})
    wandb.finish()


NEEDS = ["numpy"]


def check(ctx):
    r = ctx.run("compat", "hist")
    kinds = {a["key"]: a["kind"] for a in r.arrays} if r else {}
    return [("Histogram", kinds.get("w") == "histogram", str(kinds)), ("np_histogram", kinds.get("w_np") == "histogram", ""),
            ("raw array -> histogram", kinds.get("raw") == "histogram", "")]
