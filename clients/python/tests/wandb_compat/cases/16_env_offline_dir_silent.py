TITLE = "WANDB_MODE=offline + WANDB_DIR=<dir> + WANDB_SILENT=true: written under WANDB_DIR, nothing printed"
ENV = {"WANDB_MODE": "offline", "WANDB_DIR": "{case}/wandb-dir", "WANDB_SILENT": "true", "MODGRAD_URL": None, "MODGRAD_DATA": None}


def main():
    import os

    import modgrad as wandb

    os.makedirs(os.environ["WANDB_DIR"], exist_ok=True)
    run = wandb.init(project="compat", name="offline-dir")
    wandb.log({"loss": 1.0})
    wandb.finish()


def check(ctx):
    under = ctx.runs(where=ctx.case_dir / "wandb-dir")
    # the real SDK (wandb-online mode) writes its own offline format there: wandb/offline-run-*/run-*.wandb
    sdk = list((ctx.case_dir / "wandb-dir").rglob("offline-run-*/run-*.wandb")) if ctx.mode == "wandb-online" else []
    return [("run under WANDB_DIR", any("offline-dir" in r.path for r in under) or bool(sdk), "found: " + str([str(r.dir.relative_to(ctx.case_dir)) for r in ctx.runs(where=ctx.case_dir)])),
            ("WANDB_SILENT: no stderr", ctx.stderr.strip() == "", ctx.stderr.strip()[:80])]
