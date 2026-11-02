TITLE = "wandb.watch(model, log='all', log_freq=1) on a tiny CPU torch model"
NEEDS = ["torch"]


def main():
    import torch

    import modgrad as wandb

    torch.manual_seed(0)
    torch.set_num_threads(1)
    model = torch.nn.Sequential(torch.nn.Linear(4, 8), torch.nn.ReLU(), torch.nn.Linear(8, 1))
    opt = torch.optim.SGD(model.parameters(), lr=0.1)
    wandb.init(project="compat", name="watch")
    wandb.watch(model, log="all", log_freq=1)
    for _ in range(3):
        loss = model(torch.randn(16, 4)).pow(2).mean()
        opt.zero_grad()
        loss.backward()
        opt.step()
        wandb.log({"loss": loss.item()})
    wandb.unwatch(model)
    wandb.finish()


def check(ctx):
    r = ctx.run("compat", "watch")
    keys = r.keys() if r else set()
    return [("gradient stats", any("grad" in k for k in keys), str(sorted(keys))[:120]),
            ("parameter stats (log='all')", any(k.startswith("parameters/") or "param" in k and "grad" not in k for k in keys), "")]
