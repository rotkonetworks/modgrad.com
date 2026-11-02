TITLE = "WANDB_PROJECT / WANDB_NAME / WANDB_RUN_GROUP / WANDB_TAGS / WANDB_NOTES / WANDB_JOB_TYPE / WANDB_RUN_ID / WANDB_ENTITY"
ENV = {"WANDB_PROJECT": "compat-env", "WANDB_NAME": "env-run", "WANDB_RUN_GROUP": "g-env", "WANDB_TAGS": "t1,t2",
       "WANDB_NOTES": "from env", "WANDB_JOB_TYPE": "eval", "WANDB_RUN_ID": "envid123", "WANDB_ENTITY": "my-team"}


def main():
    import modgrad as wandb

    run = wandb.init()
    assert run.project == "compat-env", run.project
    assert run.id == "envid123", run.id
    assert run.name == "env-run", run.name
    assert run.group == "g-env" and list(run.tags) == ["t1", "t2"], (run.group, run.tags)
    assert run.entity == "my-team", run.entity
    wandb.log({"x": 1})
    wandb.finish()


def check(ctx):
    r = ctx.run("compat-env", "envid123")
    e = r.extra if r else {}
    return [("project + run id", r is not None, str([x.path for x in ctx.runs()])),
            ("name/group/tags/notes/job_type", e.get("display_name") == "env-run" and e.get("group") == "g-env" and e.get("tags") == ["t1", "t2"]
             and e.get("notes") == "from env" and e.get("job_type") == "eval", str(e)[:150]),
            ("entity", e.get("entity") == "my-team", "")]
