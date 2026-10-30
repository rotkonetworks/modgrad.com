"""`wandb.errors`: the exception names scripts catch."""

from __future__ import annotations

from ._run import Error


class CommError(Error):
    """A request to the server failed."""


class UsageError(Error):
    """The API was used incorrectly."""


class AuthenticationError(CommError):
    """The server refused the token."""


class UnsupportedError(UsageError):
    """Not supported by modgrad."""


__all__ = ["Error", "CommError", "UsageError", "AuthenticationError", "UnsupportedError"]
