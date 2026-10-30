TITLE = "Lightning Trainer(logger=WandbLogger(project=...)) (script swapped the import only)"
NEEDS = ["torch", "lightning"]


def main():
    import modgrad as wandb  # noqa: F401  (the user's only change)
    import lightning as L
    import torch
    from lightning.pytorch.loggers import WandbLogger

    torch.set_num_threads(1)

    class M(L.LightningModule):
        def __init__(self, lr=0.1):
            super().__init__()
            self.save_hyperparameters()
            self.l = torch.nn.Linear(4, 1)

        def training_step(self, batch, i):
            loss = self.l(batch[0]).pow(2).mean()
            self.log("train_loss", loss)
            return loss

        def configure_optimizers(self):
            return torch.optim.SGD(self.parameters(), lr=self.hparams.lr)

    ds = torch.utils.data.TensorDataset(torch.randn(32, 4))
    logger = WandbLogger(project="compat", name="lightning")
    L.Trainer(max_epochs=1, logger=logger, log_every_n_steps=1, enable_checkpointing=False, enable_progress_bar=False,
              enable_model_summary=False, accelerator="cpu").fit(M(), torch.utils.data.DataLoader(ds, batch_size=8))


def check(ctx):
    r = ctx.run("compat", "lightning") or ctx.run("compat")
    keys = r.keys() if r else set()
    return [("train_loss logged to obs", "train_loss" in keys, str(sorted(keys))[:100] if r else "no run in obs"),
            ("hparams in config", r is not None and r.config.get("lr") == 0.1, "")]
