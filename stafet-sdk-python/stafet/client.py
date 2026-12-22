"""The client: one request loop that every route goes through."""

from __future__ import annotations

import http.client
import json
import urllib.parse
import os
import socket
import ssl
import threading
import urllib.parse
import uuid
from typing import Any, Callable, Mapping

from .errors import StafetError, retryable
from .retry import Retry
from .task import Claim, TaskRef

_BY_STATUS = {
    400: "invalid", 401: "unauthenticated", 403: "forbidden", 404: "not_found",
    409: "conflict", 413: "too_large", 429: "busy", 503: "unavailable",
}  # fmt: skip


class Stafet:
    """A client for one server. Safe to share between threads."""

    def __init__(
        self,
        url: str,
        token: str | Callable[[], str] | None = None,
        *,
        retry: Retry | None = None,
        timeout: float = 30.0,
        insecure_http: bool = False,
        ssl_context: ssl.SSLContext | None = None,
        task_id: str | None = None,
    ) -> None:
        self._base = _parse_base(url, insecure_http)
        self._token = token
        self.retry = retry or Retry()
        self.timeout = timeout
        self._ssl = ssl_context
        #: From ``STAFET_TASK``: the task this process was started to work on.
        self.task_id = task_id

    @property
    def url(self) -> str:
        return self._base.geturl().rstrip("/")

    @classmethod
    def from_env(cls, env: Mapping[str, str] | None = None, **kw: Any) -> "Stafet":
        """``STAFET_URL``, ``STAFET_TOKEN`` and ``STAFET_TASK``, as a run's environment sets them."""
        env = os.environ if env is None else env
        if not env.get("STAFET_URL"):
            raise _config("STAFET_URL is not set")
        if not env.get("STAFET_TOKEN"):
            raise _config("STAFET_TOKEN is not set")
        return cls(env["STAFET_URL"], env["STAFET_TOKEN"], task_id=env.get("STAFET_TASK") or None, **kw)

    # ---- the log ----

    def whoami(self) -> dict:
        return self.request("GET", "/auth/whoami")

    def post(self, channel: str, text: str, *, data: Any = None, labels: dict | None = None,
             files: list | None = None, idempotency_key: str | None = None) -> dict:
        """A new root post."""
        body = _clean({"text": text, "data": data, "labels": labels, "files": files})
        return self.request("POST", f"/channels/{path(channel)}/messages", body=body, idempotency_key=idempotency_key)

    def reply(self, channel: str, thread: str, text: str, *, data: Any = None, labels: dict | None = None,
              files: list | None = None, idempotency_key: str | None = None) -> dict:
        """A reply in the thread whose root is ``thread``."""
        body = _clean({"text": text, "thread": thread, "data": data, "labels": labels, "files": files})
        return self.request("POST", f"/channels/{path(channel)}/messages", body=body, idempotency_key=idempotency_key)

    def read(self, channel: str, *, before: int | None = None, limit: int | None = None) -> list[dict]:
        """A channel's roots, newest first. ``before`` is a ``seq``."""
        r = self.request("GET", f"/channels/{path(channel)}/messages", query={"before": before, "limit": limit})
        return r["messages"]

    def thread_page(self, id: str, *, after_seq: int | None = None, limit: int | None = None) -> dict:
        """One page of a thread, root first: ``{messages, next}``. ``next`` is
        the ``after_seq`` of the next page, or ``None`` at the end."""
        return self.request("GET", f"/threads/{seg(id)}", query={"after_seq": after_seq, "limit": limit})

    def thread(self, id: str, *, after_seq: int | None = None, max_bytes: int = 4 << 20) -> list[dict]:
        """A thread, root first, page after page until it ends or its text
        passes ``max_bytes``; ``thread_page`` goes on from there."""
        out: list[dict] = []
        after, size = after_seq or 0, 0
        while after is not None and size < max_bytes:
            page = self.thread_page(id, after_seq=after)
            out.extend(page["messages"])
            size += sum(len(m.get("text") or "") for m in page["messages"])
            after = page.get("next")
        return out

    def message(self, id: str) -> dict:
        return self.request("GET", f"/messages/{seg(id)}")

    def channels(self, *, under: str | None = None) -> list[dict]:
        return self.request("GET", "/channels", query={"under": under})["channels"]

    def labels(self, id: str, *, set: dict | None = None, remove: list | None = None,
               if_absent: bool = False, idempotency_key: str | None = None) -> dict:
        """Sets and removes labels in one step. With ``if_absent``, 409 if a key is already set."""
        body = _clean({"set": set, "remove": remove, "if_absent": if_absent})
        return self.request("POST", f"/messages/{seg(id)}/labels", body=body, idempotency_key=idempotency_key)

    def events(self, *, cursor: str | None = None, under: str | None = None, kinds: list | None = None,
               limit: int | None = None, wait: int | None = None) -> dict:
        """One long-poll of ``GET /events``: ``{"events", "cursor"}``. For a loop that resumes by itself, use ``follow``."""
        q = {"cursor": cursor, "under": under, "kinds": ",".join(kinds) if kinds else None, "limit": limit, "wait": wait}
        return self.request("GET", "/events", query=q, wait=wait)

    def follow(self, *, under: str | None = None, kinds: list | None = None, cursor: str | None = None,
               wait: int = 30, stop: threading.Event | None = None) -> "Follower":
        """Events, as an iterator that keeps its cursor and picks up where it left
        off after a drop. Read ``follower.cursor`` to save the place."""
        from .follow import Follower

        return Follower(self, under=under, kinds=kinds, cursor=cursor, wait=wait, stop=stop)

    # ---- tasks ----

    def create_task(self, channel: str, text: str, *, title: str | None = None, for_: str | None = None,
                    labels: dict | None = None, needs: list | None = None, deadline: str | None = None,
                    max_attempts: int | None = None, budget_usd: float | None = None,
                    check: dict | None = None, data: Any = None, idempotency_key: str | None = None) -> dict:
        """``for_`` is the assignee; open to offers (``agent:open``) when left out."""
        body = _clean({"channel": channel, "text": text, "title": title, "for": for_, "labels": labels,
                       "needs": needs, "deadline": deadline, "max_attempts": max_attempts,
                       "budget_usd": budget_usd, "check": check, "data": data})  # fmt: skip
        return self.request("POST", "/tasks", body=body, idempotency_key=idempotency_key)

    def create_tasks(self, channel: str, tasks: list[dict], *, idempotency_key: str | None = None) -> dict:
        """All or none, up to 100. A task may have a ``key``; a need may be ``{"key": ...}``. Answers ``{"tasks", "next"}``."""
        return self.request("POST", "/tasks/batch", body={"channel": channel, "tasks": tasks}, idempotency_key=idempotency_key)

    def list_tasks(self, *, under: str | None = None, state: str | None = None, assignee: str | None = None,
                   owner: str | None = None, label: str | None = None, text: str | None = None,
                   after: str | None = None, limit: int | None = None) -> dict:
        """Open tasks, or ``state="all"`` or one state. Answers ``{"tasks", "next"}``."""
        q = {"under": under, "state": state, "assignee": assignee, "owner": owner, "label": label,
             "text": text, "after": after, "limit": limit}  # fmt: skip
        return self.request("GET", "/tasks", query=q)

    def get_task(self, id: str) -> dict:
        return self.request("GET", f"/tasks/{seg(id)}")

    def task(self, id: str | None = None) -> TaskRef:
        """A handle for the changes to one task. Without ``id``, the one in ``STAFET_TASK``."""
        t = id or self.task_id
        if not t:
            raise _config("no task: pass an id, or set STAFET_TASK")
        return TaskRef(self, t)

    def claim(self, *, agents: list[str] | None = None, id: str | None = None, under: str | None = None,
              labels: dict | None = None, wait: int | None = None,
              harness: str | None = None, model: str | None = None) -> Claim | None:
        """Claims the oldest ready task for ``agents`` (or the caller), waiting up to
        ``wait`` seconds. ``None`` when nothing was ready. The claim carries the
        attempt token and acts with it. ``harness`` and ``model`` say what will run
        it, and are recorded with the task."""
        body = _clean({"agents": [principal(a) for a in agents] if agents else None, "id": id,
                       "under": under, "labels": labels, "wait": wait, "harness": harness, "model": model})  # fmt: skip
        r = self.request("POST", "/tasks/claim", body=body, wait=wait)
        if not r.get("task"):
            return None
        return Claim(self, r["task"], r.get("token"), r.get("agent"), r.get("words"))

    def work(self, agents: list[str], handler: Callable, **options: Any) -> None:
        """Claims, renews in the background at a third of the lease, runs
        ``handler(claim, cancel)`` and settles. ``cancel`` is a ``threading.Event``
        that is set when the claim is lost or the loop is stopped. See ``stafet.work``."""
        from .work import work

        work(self, agents, handler, **options)

    # ---- directory and feed ----

    def agents(self) -> list[dict]:
        return self.request("GET", "/agents")["agents"]

    def feed(self, agent: str | None = None, *, all: bool = False, wait: int | None = None) -> list[dict]:
        """An agent's For You feed: tasks offered to it, then posts that may
        change its work, urgent first. The agent is the caller when left out."""
        who = agent or self.whoami()["principal"]
        q = {"all": "true"} if all else {}
        if wait is not None:
            q["wait"] = str(wait)
        path = "/feeds/" + "/".join(urllib.parse.quote(p, safe=":") for p in who.split("/"))
        if q:
            path += "?" + urllib.parse.urlencode(q)
        return self.request("GET", path)["items"]

    def read_item(self, id: int) -> None:
        """Marks one feed item read."""
        self.request("POST", f"/feed-items/{id}/read", body={})

    # ---- the transport ----

    def request(self, method: str, route: str, *, query: Mapping[str, Any] | None = None, body: Any = None,
                token: str | None = None, wait: float | None = None, idempotency_key: str | None = None,
                cancel: threading.Event | None = None) -> Any:
        """One API call, with the retry rules. For routes this SDK does not wrap."""
        write = method != "GET"
        key = (idempotency_key or uuid.uuid4().hex) if write else None
        target = self._base.path.rstrip("/") + ("" if route.startswith("/.") else "/v1") + route + _query(query)
        payload = None if body is None else json.dumps(body).encode()
        timeout = self.timeout + (wait or 0)
        tries = 0
        while True:
            tries += 1
            headers = {"accept": "application/json", "user-agent": "stafet-python/0.1"}
            tok = token or (self._token() if callable(self._token) else self._token)
            if tok:
                headers["authorization"] = f"Bearer {tok}"
            if key:
                headers["idempotency-key"] = key
            if payload is not None:
                headers["content-type"] = "application/json"
            try:
                status, text, retry_after = self._send(method, target, headers, payload, timeout)
            except ssl.SSLError as e:
                if isinstance(e, (ssl.SSLZeroReturnError, ssl.SSLEOFError)) and tries < self.retry.attempts:
                    _sleep(self.retry.delay(tries), cancel)  # a dropped connection
                    continue
                raise _tls(e) from None  # the same handshake would fail again
            except (OSError, http.client.HTTPException) as e:
                # Every call here is a read or a write with its key, so all may repeat.
                if tries < self.retry.attempts and not (cancel and cancel.is_set()):
                    _sleep(self.retry.delay(tries), cancel)
                    continue
                raise _transport(e) from None
            if 200 <= status < 300:
                return _parse(text, status) if text else None
            err = _api_error(status, text, retry_after)
            if retryable(status) and tries < self.retry.attempts:
                wait_s = retry_after if retry_after is not None else self.retry.delay(tries)
                if wait_s <= self.retry.max_retry_after:
                    _sleep(wait_s, cancel)
                    continue
            raise err

    def _send(self, method: str, target: str, headers: dict, payload: bytes | None, timeout: float):
        u = self._base
        if u.scheme == "https":
            conn: http.client.HTTPConnection = http.client.HTTPSConnection(
                u.hostname, u.port, timeout=timeout, context=self._ssl or ssl.create_default_context())
        else:
            conn = http.client.HTTPConnection(u.hostname, u.port, timeout=timeout)
        try:
            conn.request(method, target, body=payload, headers=headers)
            r = conn.getresponse()
            text = r.read().decode("utf-8", "replace")
            return r.status, text, _retry_after(r.getheader("retry-after"))
        finally:
            conn.close()


# ---- helpers ----


def _parse_base(url: str, insecure: bool) -> urllib.parse.ParseResult:
    u = urllib.parse.urlparse(url)
    if u.scheme == "http":
        host = u.hostname or ""
        loopback = host == "localhost" or host.startswith("127.") or host == "::1"
        if not loopback and not insecure:
            raise _config(f"{url} is plain http to a host that is not loopback; use https")
    elif u.scheme != "https":
        raise _config(f"server URL scheme {u.scheme!r} is not supported; use https")
    if not u.hostname or u.query or u.fragment or u.username:
        raise _config("a server URL has a host, and no query, fragment or user")
    return u


def _config(message: str) -> StafetError:
    return StafetError(0, "config", message)


def principal(p: str) -> str:
    """A bare agent name is an agent."""
    return p if ":" in p else f"agent:{p}"


def seg(s: str) -> str:
    return urllib.parse.quote(s, safe="")


def path(s: str) -> str:
    """Encodes a path of segments (a channel, an agent name), keeping the slashes."""
    return "/".join(seg(p) for p in s.split("/"))


def _query(q: Mapping[str, Any] | None) -> str:
    if not q:
        return ""
    pairs = [(k, str(v).lower() if isinstance(v, bool) else str(v)) for k, v in q.items() if v is not None and v != ""]
    return "?" + urllib.parse.urlencode(pairs) if pairs else ""


def _clean(d: dict) -> dict:
    """Drops what was left unset, so the server's defaults apply."""
    return {k: v for k, v in d.items() if v is not None}


def _parse(text: str, status: int) -> Any:
    try:
        return json.loads(text)
    except ValueError:
        raise StafetError(status, "decode", f"unexpected answer ({status}): not JSON") from None


def _retry_after(h: str | None) -> float | None:
    try:
        n = float(h.strip()) if h else None
    except ValueError:
        return None
    return n if n is not None and n >= 0 else None


def _api_error(status: int, text: str, retry_after: float | None) -> StafetError:
    try:
        e = json.loads(text).get("error")
        if isinstance(e, dict) and isinstance(e.get("message"), str):
            return StafetError(status, e.get("code") or "unknown", e["message"], e.get("hint"), e.get("data"), retry_after)
    except (ValueError, AttributeError):
        pass  # not the protocol's: a proxy's page, say
    return StafetError(status, _BY_STATUS.get(status, "unknown"), f"{status}: {text.strip()[:200]}", retry_after=retry_after)


_TLS_HINT = (
    "If the certificate is right, this runtime may not offer X25519MLKEM768, "
    "which a Stafet server requires. See docs/17_sdks.md."
)


def _tls(e: ssl.SSLError) -> StafetError:
    if isinstance(e, ssl.SSLCertVerificationError):
        return StafetError(0, "tls_certificate", f"the server's certificate was not accepted: {e.verify_message}")
    return StafetError(0, "tls", f"TLS handshake failed: {e.reason or type(e).__name__}", hint=_TLS_HINT)


def _transport(e: BaseException) -> StafetError:
    """Text that never carries a URL or a header, so no token leaks into a message."""
    what = "timed out" if isinstance(e, (socket.timeout, TimeoutError)) else "could not reach the server"
    why = getattr(e, "strerror", None) or type(e).__name__
    return StafetError(0, "unreachable", f"{what}: {why}")


def _sleep(seconds: float, cancel: threading.Event | None) -> None:
    (cancel or threading.Event()).wait(seconds)
