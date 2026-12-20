"""The worker loop: claim, renew in the background, run the handler, settle."""

from __future__ import annotations

import threading
from concurrent.futures import Future, ThreadPoolExecutor
from datetime import datetime
from typing import TYPE_CHECKING, Any, Callable

from .client import principal
from .errors import StafetError
from .retry import Retry
from .task import Claim

if TYPE_CHECKING:
    from .client import Stafet

#: A handler returns the result text, ``(text, data)``, or nothing, which means ``done``.
Handler = Callable[[Claim, threading.Event], Any]


def work(
    client: "Stafet",
    agents: list[str],
    handler: Handler,
    *,
    concurrency: int = 1,
    under: str | None = None,
    labels: dict | None = None,
    wait: int = 5,
    harness: str | None = None,
    model: str | None = None,
    stop: threading.Event | None = None,
    limit: int | None = None,
    retry_on_error: bool = True,
    renew_every: float | None = None,
    on_error: Callable[[BaseException, Claim | None], None] | None = None,
) -> None:
    """Claims tasks for ``agents`` and runs ``handler(claim, cancel)`` on each, in a
    thread. ``cancel`` is a ``threading.Event`` set when the claim is lost or the
    loop is stopped. A claim is renewed at a third of its lease (or every
    ``renew_every`` seconds). The handler's result completes the task; an
    exception fails it, with a retry unless ``retry_on_error`` is false, or
    releases it if the loop was stopped. Returns when ``stop`` is set (within
    ``wait`` seconds) or ``limit`` claims have been taken. ``harness`` and
    ``model`` are recorded with each task."""
    stop = stop or threading.Event()
    slots = threading.Semaphore(max(1, concurrency))
    backoff, failures, started = Retry(), 0, 0
    futures: list[Future] = []
    with ThreadPoolExecutor(max_workers=max(1, concurrency), thread_name_prefix="stafet-work") as pool:
        while not stop.is_set() and (limit is None or started < limit):
            if not slots.acquire(timeout=0.2):
                continue
            try:
                claim = client.claim(agents=[principal(a) for a in agents], under=under, labels=labels, wait=wait,
                                     harness=harness, model=model)
                failures = 0
            except StafetError as e:
                slots.release()
                if not e.transient:
                    raise
                if on_error:
                    on_error(e, None)
                failures += 1
                stop.wait(backoff.delay(failures))
                continue
            except BaseException:
                slots.release()
                raise
            if claim is None:
                slots.release()
                continue
            started += 1
            f = pool.submit(_run_one, claim, handler, stop, retry_on_error, renew_every, on_error)
            f.add_done_callback(lambda _f: slots.release())
            futures.append(f)
    for f in futures:
        f.result()


def _run_one(claim: Claim, handler: Handler, stop: threading.Event, retry_on_error: bool,
             renew_every: float | None, on_error: Callable | None) -> None:
    cancel = threading.Event()
    claim.cancel = cancel
    lost = threading.Event()
    done = threading.Event()

    # The lease is as long as the claim started with; renew at a third of it.
    # A person's claim has no lease and nothing to renew.
    h = claim.task.get("holder") or {}
    lease = 0.0
    if h.get("lease_until"):
        lease = (_ts(h["lease_until"]) - _ts(h["since"])).total_seconds()
    every = renew_every if renew_every is not None else lease / 3

    def renewer() -> None:
        while not done.wait(every):
            try:
                claim.renew()
            except StafetError as e:
                if e.code == "stale_claim":
                    lost.set()
                    cancel.set()
                    return
                if on_error:
                    on_error(e, claim)  # the next tick tries again

    if lease > 0 or renew_every:
        threading.Thread(target=renewer, name="stafet-renew", daemon=True).start()
    # A stopped loop asks the handlers to wind down.
    def watch() -> None:
        while not done.is_set():
            if stop.wait(0.1):
                cancel.set()
                return

    threading.Thread(target=watch, name="stafet-stop", daemon=True).start()
    try:
        try:
            out = handler(claim, cancel)
        except BaseException as e:  # noqa: BLE001 - a handler may raise anything
            if lost.is_set() or claim.settled:
                return
            if on_error:
                on_error(e, claim)
            if stop.is_set():
                claim.release("the worker stopped")
            else:
                claim.fail(str(e) or type(e).__name__, retry=retry_on_error, kind="error")
            return
        if lost.is_set() or claim.settled:
            return
        text, data = _result(out)
        claim.complete(text, data=data)
    except StafetError as e:
        # Losing the claim while settling is the normal end of a lost claim.
        if e.code != "stale_claim" and on_error:
            on_error(e, claim)
    finally:
        done.set()


def _result(out: Any) -> tuple[str, Any]:
    if out is None:
        return "done", None
    if isinstance(out, str):
        return out, None
    text, data = out
    return text, data


def _ts(s: str) -> datetime:
    # Fractional seconds may be 1 to 9 digits; datetime takes up to 6.
    head, _, tail = s.rstrip("Z").partition(".")
    return datetime.fromisoformat(f"{head}.{(tail + '000000')[:6]}" if tail else head)
