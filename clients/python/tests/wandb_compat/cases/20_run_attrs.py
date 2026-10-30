TITLE = "run attributes people read/write: name setter, tags/notes setters, start_time, resumed, settings, project_url, sweep_id, _label"


def main():
    import modgrad as wandb

    run = wandb.init(project="compat", name="attrs", tags=["a"])
    run.name = "attrs-renamed"
    run.tags = run.tags + ("b",)
    run.notes = "set later"
    print(run.id, run.name, run.project, run.entity, run.dir, run.path, run.step, run.url, run.offline)
    assert isinstance(run.start_time, float)
    assert run.resumed is False and run.starting_step == 0 and run.sweep_id is None
    print(run.settings.run_id, run.settings.project, run.project_url)
    run._label(code="my_framework")  # HF Trainer and Keras call this
    run.log({"x": 1})
    run.finish()


def check(ctx):
    r = ctx.run("compat", "attrs")
    e = r.extra if r else {}
    return [("renamed display name stored", e.get("display_name") == "attrs-renamed", str(e.get("display_name"))),
            ("tags/notes setters stored", e.get("tags") == ["a", "b"] and e.get("notes") == "set later", str((e.get("tags"), e.get("notes"))))]
