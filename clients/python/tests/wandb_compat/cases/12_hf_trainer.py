TITLE = "HF Trainer(report_to='wandb') with a tiny from-config model (script swapped the import only)"
NEEDS = ["torch", "transformers"]
ENV = {"WANDB_PROJECT": "compat", "WANDB_NAME": "hf-trainer", "WANDB_LOG_MODEL": "false"}


def main():
    import modgrad as wandb  # noqa: F401  (the user's only change)
    import torch
    from transformers import GPT2Config, GPT2LMHeadModel, Trainer, TrainingArguments

    torch.set_num_threads(1)
    torch.manual_seed(0)
    model = GPT2LMHeadModel(GPT2Config(n_layer=1, n_head=2, n_embd=16, vocab_size=64, n_positions=16))
    data = [{"input_ids": torch.randint(0, 64, (8,)), "labels": torch.randint(0, 64, (8,))} for _ in range(16)]
    args = TrainingArguments(output_dir="out", per_device_train_batch_size=4, max_steps=4, logging_steps=1, report_to="wandb",
                             save_strategy="no", use_cpu=True, dataloader_num_workers=0, disable_tqdm=True)
    Trainer(model=model, args=args, train_dataset=data).train()


def check(ctx):
    r = ctx.run("compat", "hf-trainer") or ctx.run("compat")
    keys = r.keys() if r else set()
    return [("train/loss logged to obs", "train/loss" in keys, str(sorted(keys))[:100] if r else "no run in obs"),
            ("TrainingArguments in config", r is not None and "learning_rate" in r.config, "")]
