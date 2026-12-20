"""``asyncio`` over the same client: every call runs in a worker thread."""

from __future__ import annotations

import asyncio
import functools
from typing import Any, AsyncIterator

from .client import Stafet


class AsyncStafet:
    """The methods of ``Stafet`` as coroutines, except ``follow``, which is an async
    iterator, and ``work``, which is already a loop of its own: run it with
    ``asyncio.to_thread``. Claims and task handles it returns are the sync ones."""

    def __init__(self, *args: Any, **kw: Any) -> None:
        self.sync = Stafet(*args, **kw)

    @classmethod
    def from_env(cls, *a: Any, **kw: Any) -> "AsyncStafet":
        self = cls.__new__(cls)
        self.sync = Stafet.from_env(*a, **kw)
        return self

    def follow(self, **kw: Any) -> "AsyncFollower":
        return AsyncFollower(self.sync.follow(**kw))

    def __getattr__(self, name: str) -> Any:
        fn = getattr(self.sync, name)
        if not callable(fn) or name in ("task", "work"):
            return fn

        @functools.wraps(fn)
        async def call(*a: Any, **kw: Any) -> Any:
            return await asyncio.to_thread(fn, *a, **kw)

        return call


class AsyncFollower:
    def __init__(self, inner: Any) -> None:
        self._inner = inner
        self._it = iter(inner)

    @property
    def cursor(self) -> str | None:
        return self._inner.cursor

    def __aiter__(self) -> AsyncIterator[dict]:
        return self

    async def __anext__(self) -> dict:
        ev = await asyncio.to_thread(next, self._it, None)
        if ev is None:
            raise StopAsyncIteration
        return ev
