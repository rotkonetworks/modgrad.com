"""A `wandb` distribution in `importlib.metadata` when the real wandb is not
installed (see `modgrad._alias_wandb`): Lightning's WandbLogger checks
`wandb>=0.12.10` by metadata before it imports `wandb`."""

from __future__ import annotations

import importlib.metadata as md
import sys
from pathlib import Path
from typing import Any, Iterator

#: the W&B release whose API surface this client follows
WANDB_VERSION = "0.19.0"


class _Dist(md.Distribution):
    def read_text(self, filename: str) -> Any:
        if filename == "METADATA":
            return f"Metadata-Version: 2.1\nName: wandb\nVersion: {WANDB_VERSION}\nSummary: modgrad (import modgrad as wandb)\n"
        return None

    def locate_file(self, path: Any) -> Path:
        return Path(__file__).parent / str(path)


class _Finder:
    @staticmethod
    def find_spec(*a: Any, **k: Any) -> None:
        return None

    @staticmethod
    def find_distributions(context: Any = md.DistributionFinder.Context()) -> Iterator[md.Distribution]:
        if getattr(context, "name", None) in ("wandb",):
            yield _Dist()


def install_metadata() -> None:
    try:
        md.distribution("wandb")
        return  # the real package is installed
    except md.PackageNotFoundError:
        pass
    if not any(isinstance(f, type) and f is _Finder for f in sys.meta_path):
        sys.meta_path.append(_Finder)  # type: ignore[arg-type]
