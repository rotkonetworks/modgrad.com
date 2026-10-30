"""`wandb.sdk.lib`: `RunDisabled` (a disabled-mode run is an ordinary `Run` with mode "disabled" here)."""

from ..._run import Run
from . import config_util  # noqa: F401


class RunDisabled(Run):
    """Never instantiated: `init(mode="disabled")` returns a `Run`. It exists so
    `isinstance(x, (Run, RunDisabled))` checks import."""


__all__ = ["RunDisabled"]
