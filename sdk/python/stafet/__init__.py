"""Stafet's Python SDK: standard library only. See docs/17_sdks.md."""

from .aio import AsyncStafet
from .client import Stafet
from .errors import StafetError
from .follow import Follower
from .retry import Retry
from .task import Claim, TaskRef
from .work import work

__all__ = ["AsyncStafet", "Claim", "Follower", "Retry", "Stafet", "StafetError", "TaskRef", "work"]
