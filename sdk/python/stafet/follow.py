"""Following the log from a cursor."""

from __future__ import annotations

import threading
from typing import TYPE_CHECKING, Iterator

from .errors import StafetError
from .retry import Retry

if TYPE_CHECKING:
    from .client import Stafet


class Follower:
    """Long-polls ``GET /events`` and yields each event once. After a failure that
    is worth repeating it waits and reads again from the same cursor, so a drop
    loses nothing and repeats nothing. Anything else is raised. Ends when ``stop`` is set."""

    def __init__(self, client: "Stafet", *, under: str | None, kinds: list | None, cursor: str | None,
                 wait: int, stop: threading.Event | None) -> None:
        self._client = client
        self._query = {"under": under, "kinds": kinds, "wait": wait}
        #: Where the next read starts: the last event yielded, or the page's end. Save it to resume later.
        self.cursor = cursor
        self._stop = stop or threading.Event()
        self._backoff = Retry()

    def __iter__(self) -> Iterator[dict]:
        failures = 0
        while not self._stop.is_set():
            try:
                page = self._client.events(cursor=self.cursor, **self._query)
                failures = 0
            except StafetError as e:
                if self._stop.is_set():
                    return
                if not e.transient:
                    raise
                failures += 1
                self._stop.wait(self._backoff.delay(failures))
                continue
            for ev in page["events"]:
                self.cursor = ev["cursor"]
                yield ev
            self.cursor = page["cursor"]
