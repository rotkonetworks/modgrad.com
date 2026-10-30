TITLE = "with wandb.init() as run: run.log(...) ; exception inside -> exit_code 1"


def main():
    import modgrad as wandb

    with wandb.init(project="compat", name="ctx-ok") as run:
        for i in range(3):
            run.log({"x": i})
    try:
        with wandb.init(project="compat", name="ctx-err") as run:
            run.log({"x": 1})
            raise ValueError("boom")
    except ValueError:
        pass


def check(ctx):
    ok, err = ctx.run("compat", "ctx-ok"), ctx.run("compat", "ctx-err")
    return [
        ("run stored + finished", ok is not None and ok.finished and len(ok.history()) == 3, ""),
        ("exception -> exit_code 1", err is not None and err.finished and err.summary.get("exit_code") == 1, str(err and err.summary)),
    ]
