TITLE = "wandb.alert(level=AlertLevel.WARN), wandb.save('*.ckpt', policy='end'), run.log_code()"


def main():
    import modgrad as wandb

    with open("best.ckpt", "wb") as f:
        f.write(b"\x01" * 64)
    wandb.init(project="compat", name="alert-save")
    wandb.alert(title="loss spike", text="loss went up", level=wandb.AlertLevel.WARN)
    wandb.save("*.ckpt", policy="end")
    wandb.run.log_code(".")
    wandb.log({"x": 1})
    wandb.finish()


def check(ctx):
    r = ctx.run("compat", "alert-save")
    return [("alert event", r is not None and any("loss spike" in e for e in r.event_texts()), ""),
            ("saved file stored", r is not None and any(f.endswith("best.ckpt") for f in r.files), str(r.files if r else None))]
