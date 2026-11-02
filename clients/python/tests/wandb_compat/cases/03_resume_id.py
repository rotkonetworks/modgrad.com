REAL_WANDB = "offline runs cannot resume"
TITLE = "init(id=...), finish, then init(id=..., resume='allow') continues the step count; run.resumed"


def main():
    import modgrad as wandb

    run = wandb.init(project="compat", id="resume-me", config={"lr": 1})
    for i in range(3):
        wandb.log({"loss": 3 - i})
    wandb.finish()
    run = wandb.init(project="compat", id="resume-me", resume="allow")
    assert run.resumed, "run.resumed should be True"
    assert run.starting_step == 3, run.starting_step
    for i in range(2):
        wandb.log({"loss": 0.5 - i * 0.1})
    wandb.finish()


def check(ctx):
    rs = [r for r in ctx.runs("compat") if "resume-me" in r.path]
    if len(rs) != 1:
        return [("one run for the id", False, str(rs))]
    s = [st for st, _ in rs[0].series("loss")]
    return [("one run for the id", True, ""), ("steps continue 0..4", s == [0, 1, 2, 3, 4], str(s)),
            ("config kept", rs[0].config.get("lr") == 1, str(rs[0].config))]
