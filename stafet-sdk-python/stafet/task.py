"""The changes to one task, and a claim: a task this process holds."""

from __future__ import annotations

from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    import threading

    from .client import Stafet


class TaskRef:
    """The changes to one task. The server decides who may make each."""

    def __init__(self, client: "Stafet", id: str, token: str | None = None, channel: str | None = None) -> None:
        self._client = client
        self.id = id
        #: The attempt token: for the routes only the holder may use, and for a child's STAFET_TOKEN.
        self.token = token
        self._channel = channel

    def _act(self, action: str, body: dict | None = None) -> Any:
        from .client import _clean, seg

        return self._client.request("POST", f"/tasks/{seg(self.id)}/{action}", body=_clean(body or {}), token=self.token)

    def get(self) -> dict:
        return self._client.get_task(self.id)

    def thread(self, after_seq: int | None = None) -> list[dict]:
        """The task's thread, root first: its text, then its work log."""
        return self._client.thread(self.id, after_seq=after_seq)

    def reply(self, text: str, *, data: Any = None) -> dict:
        """A line in the work log."""
        from .client import _clean, path

        if self._channel is None:
            self._channel = self.get()["channel"]
        body = _clean({"text": text, "thread": self.id, "data": data})
        return self._client.request("POST", f"/channels/{path(self._channel)}/messages", body=body, token=self.token)

    def renew(self, *, spent_usd: float | None = None, progress: str | None = None,
              harness: str | None = None, model: str | None = None) -> dict:
        """Extends the lease: ``{"lease_until"}``. 409 ``stale_claim`` means stop: the claim is over.
        ``harness`` and ``model`` say what runs the attempt now, when that was not known or has changed."""
        return self._act("renew", {"spent_usd": spent_usd, "progress": progress, "harness": harness, "model": model})

    def complete(self, text: str, *, data: Any = None) -> dict:
        return self._act("complete", {"text": text, "data": data})

    def fail(self, text: str, *, retry: bool = False, kind: str | None = None) -> dict:
        """With ``retry``, back to ready until attempts run out, then blocked."""
        return self._act("fail", {"text": text, "retry": retry, "kind": kind})

    def release(self, reason: str | None = None) -> dict:
        """Back to ready; the attempt is not counted."""
        return self._act("release", {"reason": reason})

    def pass_(self, reason: str) -> dict:
        """Not this agent's: marked tried; a named task goes back to its author."""
        return self._act("pass", {"reason": reason})

    def block(self, kind: str, text: str) -> dict:
        """Waits for a person. ``kind`` is question, attempts, deadline, budget or approval."""
        return self._act("block", {"kind": kind, "text": text})

    def unblock(self, text: str | None = None) -> dict:
        return self._act("unblock", {"text": text})

    def assign(self, to: str, reason: str | None = None) -> dict:
        """``to`` is a principal, or ``"person"`` for the channel's person. Ends a live claim."""
        return self._act("assign", {"to": to, "reason": reason})

    def needs(self, ids: list[str]) -> dict:
        """Replaces what the task waits for."""
        return self._act("needs", {"needs": ids})

    def cancel(self, reason: str | None = None) -> dict:
        return self._act("cancel", {"reason": reason})

    def reopen(self, reason: str | None = None) -> dict:
        return self._act("reopen", {"reason": reason})


class Claim(TaskRef):
    """A task this process holds, and the attempt token that proves it."""

    def __init__(self, client: "Stafet", task: dict, token: str | None, agent: dict | None,
                 words: str | None = None) -> None:
        super().__init__(client, task["id"], token, task["channel"])
        self.task = task
        self.agent = agent
        #: ``instructions`` or ``data``: whether the task's text tells the agent
        #: what to do, or is only something to read. ``None`` for a person.
        self.words = words
        #: Set by ``work``: set when the claim is lost or the loop stops.
        self.cancel: "threading.Event | None" = None
        #: True once this process ended the claim itself.
        self.settled = False
        self.spent_usd: float | None = None
        self.progress: str | None = None

    def report(self, *, spent_usd: float | None = None, progress: str | None = None) -> None:
        """Total spent so far, and a line of progress, sent with the next renewals."""
        if spent_usd is not None:
            self.spent_usd = spent_usd
        if progress is not None:
            self.progress = progress

    def renew(self, *, spent_usd: float | None = None, progress: str | None = None,
              harness: str | None = None, model: str | None = None) -> dict:
        return super().renew(
            spent_usd=self.spent_usd if spent_usd is None else spent_usd,
            progress=self.progress if progress is None else progress,
            harness=harness,
            model=model,
        )

    def _ends(self, task: dict) -> dict:
        self.settled = True
        return task

    def complete(self, text: str, *, data: Any = None) -> dict:
        return self._ends(super().complete(text, data=data))

    def fail(self, text: str, *, retry: bool = False, kind: str | None = None) -> dict:
        return self._ends(super().fail(text, retry=retry, kind=kind))

    def release(self, reason: str | None = None) -> dict:
        return self._ends(super().release(reason))

    def pass_(self, reason: str) -> dict:
        return self._ends(super().pass_(reason))

    def block(self, kind: str, text: str) -> dict:
        return self._ends(super().block(kind, text))
