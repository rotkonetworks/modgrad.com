TITLE = "wandb.Image(numpy HxWx3 uint8, caption=), a list of Images (Lightning's log_image), PIL image"


def main():
    import numpy as np
    from PIL import Image as PILImage

    import modgrad as wandb

    wandb.init(project="compat", name="image")
    img = (np.random.rand(16, 16, 3) * 255).astype("uint8")
    wandb.log({"sample": wandb.Image(img, caption="noise")})
    wandb.log({"batch": [wandb.Image(img), wandb.Image(img)]})
    wandb.log({"pil": wandb.Image(PILImage.fromarray(img))})
    wandb.finish()


NEEDS = ["numpy", "PIL"]


def check(ctx):
    r = ctx.run("compat", "image")
    keys = r.keys() if r else set()
    return [("numpy image stored", "sample" in keys, str(sorted(keys))),
            ("list of images stored", any(k.startswith("batch") for k in keys), ""),
            ("PIL image stored", "pil" in keys, "")]
