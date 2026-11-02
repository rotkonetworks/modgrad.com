REAL_WANDB = "use_artifact needs a W&B server"
TITLE = "wandb.Artifact add_file/add_dir + log_artifact + use_artifact(...).download()"


def main():
    import os

    import modgrad as wandb

    with open("model.pt", "wb") as f:
        f.write(b"\x00" * 128)
    os.makedirs("data", exist_ok=True)
    open("data/train.txt", "w").write("hello\n")
    run = wandb.init(project="compat", name="artifact-producer")
    art = wandb.Artifact("my-model", type="model", metadata={"epoch": 3})
    art.add_file("model.pt")
    art.add_dir("data")
    run.log_artifact(art, aliases=["latest", "best"])
    wandb.finish()
    run = wandb.init(project="compat", name="artifact-consumer")
    a = run.use_artifact("my-model:latest")
    path = a.download()
    assert os.path.exists(os.path.join(path, "model.pt")), os.listdir(path)
    wandb.finish()


def check(ctx):
    r = ctx.run("compat", "artifact-producer")
    blob = (" ".join(r.event_texts()) + str(r.files) + str(r.config)) if r else ""
    c = ctx.run("compat", "artifact-consumer")
    return [("artifact recorded on producer", "my-model" in blob, ""),
            # the file must be where the obs data lives: the server's root online, MODGRAD_DATA locally
            ("file content stored with the obs data", any(p.name == "model.pt" for p in ctx.root.rglob("model.pt")),
             "not under the obs root" + ("; client-side copies: " + str([str(p.relative_to(ctx.case_dir)) for p in ctx.case_dir.rglob("v*/files/model.pt")])
                                         if ctx.case_dir != ctx.root else "")),
            ("use_artifact recorded on consumer", c is not None and "my-model" in " ".join(c.event_texts()), "")]
