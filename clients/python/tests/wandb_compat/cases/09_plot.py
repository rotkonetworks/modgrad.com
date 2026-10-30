TITLE = "wandb.plot.line / scatter / bar / histogram / line_series / confusion_matrix"


def main():
    import modgrad as wandb

    wandb.init(project="compat", name="plot")
    data = [[x, x * x] for x in range(10)]
    table = wandb.Table(data=data, columns=["x", "y"])
    wandb.log({"line": wandb.plot.line(table, "x", "y", title="y = x^2")})
    wandb.log({"scatter": wandb.plot.scatter(table, "x", "y")})
    wandb.log({"bar": wandb.plot.bar(table, "x", "y")})
    wandb.log({"hist": wandb.plot.histogram(table, "y")})
    wandb.log({"series": wandb.plot.line_series(xs=list(range(5)), ys=[[1, 2, 3, 4, 5], [5, 4, 3, 2, 1]], keys=["up", "down"], title="s")})
    wandb.log({"cm": wandb.plot.confusion_matrix(y_true=[0, 1, 1, 0], preds=[0, 1, 0, 0], class_names=["a", "b"])})
    wandb.finish()


def check(ctx):
    r = ctx.run("compat", "plot")
    ev = " ".join(r.event_texts()) if r else ""
    return [(k, k in ev, "") for k in ("line", "scatter", "bar", "hist", "series", "cm")]
