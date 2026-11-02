"""`wandb.sdk.lib.config_util.ConfigError` (HF's WandbCallback catches it)."""

from ..._run import Error


class ConfigError(Error):
    pass


__all__ = ["ConfigError"]
