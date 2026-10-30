TITLE = "wandb.Html, wandb.Audio(np), wandb.Video(np), wandb.Object3D, wandb.Molecule/Plotly references"
NEEDS = ["numpy", "soundfile", "moviepy"]


def main():
    import numpy as np

    import modgrad as wandb

    wandb.init(project="compat", name="media")
    wandb.log({"html": wandb.Html("<b>hi</b>"), "audio": wandb.Audio(np.zeros(1600), sample_rate=16000),
               "video": wandb.Video(np.zeros((2, 3, 8, 8), dtype="uint8"), fps=4, format="gif")})
    wandb.finish()


def check(ctx):
    r = ctx.run("compat", "media")
    blob = (" ".join(r.event_texts()) + str(r.keys()) + str(r.files)) if r else ""
    return [(k, k in blob, "") for k in ("html", "audio", "video")]
