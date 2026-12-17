"""What a failed call carries: the server's code, message and hint."""

from __future__ import annotations

from typing import Any


class StafetError(Exception):
    """An error answer, or a call that got no answer (status 0, code
    ``unreachable``). Branch on ``code``."""

    def __init__(
        self,
        status: int,
        code: str,
        message: str,
        hint: str | None = None,
        data: Any = None,
        retry_after: float | None = None,
    ) -> None:
        super().__init__(message)
        self.status = status
        self.code = code
        self.message = message
        self.hint = hint
        self.data = data
        self.retry_after = retry_after

    @property
    def transient(self) -> bool:
        """Worth trying again later: no answer, ``busy``, or a server fault."""
        return (self.status == 0 and self.code == "unreachable") or retryable(self.status)

    def __str__(self) -> str:
        s = f"{self.code}: {self.message}"
        return f"{s} ({self.hint})" if self.hint else s


def retryable(status: int) -> bool:
    return status in (429, 500, 502, 503, 504)

