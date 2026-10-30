TITLE = "define_metric(step_metric=, summary='min'/'max', glob) and the summary it implies"


def main():
    import modgrad as wandb

    wandb.init(project="compat", name="defmetric")
    wandb.define_metric("epoch")
    wandb.define_metric("val/*", step_metric="epoch")
    wandb.define_metric("val/loss", summary="min")
    wandb.define_metric("val/acc", summary="max")
    for epoch, (loss, acc) in enumerate([(0.9, 0.5), (0.3, 0.8), (0.6, 0.7)]):
        wandb.log({"epoch": epoch, "val/loss": loss, "val/acc": acc})
    wandb.finish()


def check(ctx):
    r = ctx.run("compat", "defmetric")
    s = r.summary if r else {}
    # wandb 0.31 offline (measured): summary {'val/loss': {'min': 0.3}, 'val/acc': {'max': 0.8}, 'epoch': 2}
    return [
        ("summary='min'", s.get("val/loss") == {"min": 0.3}, str({k: v for k, v in s.items() if k.startswith("val")})),
        ("summary='max'", s.get("val/acc") == {"max": 0.8}, ""),
        ("step_metric recorded", "epoch" in str(r.config) + str(r.extra) + str(r.event_texts()) if r else False, "nowhere in config/meta/events"),
    ]
