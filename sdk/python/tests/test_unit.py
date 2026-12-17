"""The transport's rules, against a server that answers as scripted."""

import json
import socket
import sys
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from stafet import Retry, Stafet, StafetError  # noqa: E402

FAST = Retry(base=0.001, max_delay=0.002)


class Scripted:
    """Answers each request from a list: (status, body, headers) or "drop"."""

    def __init__(self, answers, routes=None):
        self.answers, self.seen, self.routes = list(answers), [], routes
        outer = self

        class H(BaseHTTPRequestHandler):
            def _do(self):
                n = int(self.headers.get("content-length") or 0)
                body = self.rfile.read(n) if n else b""
                outer.seen.append((self.command, self.path, {k.lower(): v for k, v in self.headers.items()}, body))
                a = outer.routes(self.path) if outer.routes else outer.answers.pop(0)
                if a == "drop":
                    self.connection.close()
                    return
                status, payload, headers = a
                raw = payload if isinstance(payload, bytes) else json.dumps(payload).encode()
                self.send_response(status)
                for k, v in {"content-type": "application/json", **headers}.items():
                    self.send_header(k, v)
                self.send_header("content-length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            do_GET = do_POST = do_PUT = do_DELETE = _do

            def log_message(self, *a):
                pass

        self.http = ThreadingHTTPServer(("127.0.0.1", 0), H)
        self.url = f"http://127.0.0.1:{self.http.server_address[1]}"
        threading.Thread(target=lambda: self.http.serve_forever(0.01), daemon=True).start()

    def close(self):
        self.http.shutdown()
        self.http.server_close()

    def client(self, **kw):
        return Stafet(self.url, "tok", retry=kw.pop("retry", FAST), **kw)


def err(code, message="x", **extra):
    return {"error": {"code": code, "message": message, **extra}}


class Transport(unittest.TestCase):
    def serve(self, answers, routes=None):
        s = Scripted(answers, routes)
        self.addCleanup(s.close)
        return s

    def test_a_retried_write_reuses_its_idempotency_key(self):
        s = self.serve([(503, err("internal"), {}), "drop", (201, {"id": "msg_1"}, {})])
        s.client().post("web", "hi")
        self.assertEqual(len(s.seen), 3)
        keys = {h["idempotency-key"] for _, _, h, _ in s.seen}
        self.assertEqual(len(keys), 1)
        self.assertTrue(keys.pop())

    def test_two_writes_get_two_keys_and_a_caller_may_give_one(self):
        s = self.serve([(201, {}, {})] * 3)
        c = s.client()
        c.post("a", "1")
        c.post("a", "2")
        c.post("a", "3", idempotency_key="mine")
        k = [h["idempotency-key"] for _, _, h, _ in s.seen]
        self.assertNotEqual(k[0], k[1])
        self.assertEqual(k[2], "mine")

    def test_reads_carry_no_key_and_400_is_not_retried(self):
        s = self.serve([(400, err("invalid", "no", hint="try this"), {})])
        with self.assertRaises(StafetError) as cm:
            s.client().get_task("msg_1")
        e = cm.exception
        self.assertEqual((e.code, e.message, e.hint, e.status), ("invalid", "no", "try this", 400))
        self.assertEqual(len(s.seen), 1)
        self.assertNotIn("idempotency-key", s.seen[0][2])

    def test_429_waits_for_retry_after_and_gives_up_past_the_longest(self):
        s = self.serve([(429, err("busy"), {"retry-after": "0"}), (200, {"agents": []}, {})])
        self.assertEqual(s.client().agents(), [])
        self.assertEqual(len(s.seen), 2)
        g = self.serve([(429, err("busy"), {"retry-after": "120"})])
        with self.assertRaises(StafetError) as cm:
            g.client().agents()
        self.assertEqual((cm.exception.code, cm.exception.retry_after, cm.exception.transient), ("busy", 120, True))
        self.assertEqual(len(g.seen), 1)

    def test_tries_stop_at_the_attempt_limit(self):
        s = self.serve([(500, err("internal"), {})] * 9)
        with self.assertRaises(StafetError) as cm:
            s.client(retry=Retry(attempts=3, base=0.001, max_delay=0.002)).agents()
        self.assertEqual(cm.exception.status, 500)
        self.assertEqual(len(s.seen), 3)

    def test_a_body_that_is_not_the_protocol_still_gives_a_code_and_message(self):
        s = self.serve([(404, b"nope", {"content-type": "text/plain"})])
        with self.assertRaises(StafetError) as cm:
            s.client().agents()
        self.assertEqual(cm.exception.code, "not_found")
        self.assertIn("nope", cm.exception.message)

    def test_an_unreachable_server_is_an_error_with_no_token_in_it(self):
        with socket.socket() as sk:
            sk.bind(("127.0.0.1", 0))
            port = sk.getsockname()[1]
        c = Stafet(f"http://127.0.0.1:{port}", "secret-token", retry=Retry(attempts=1))
        with self.assertRaises(StafetError) as cm:
            c.agents()
        self.assertEqual(cm.exception.code, "unreachable")
        self.assertNotIn("secret-token", str(cm.exception))
        self.assertTrue(cm.exception.transient)

    def test_plain_http_is_for_loopback_only(self):
        with self.assertRaisesRegex(StafetError, "plain http"):
            Stafet("http://board.example.com")
        with self.assertRaisesRegex(StafetError, "scheme"):
            Stafet("ftp://x")
        for ok in ("http://localhost:7171", "http://[::1]:7171", "https://board.example.com/stafet/"):
            Stafet(ok)
        Stafet("http://board.example.com", insecure_http=True)

    def test_from_env_reads_the_run_contract(self):
        s = Stafet.from_env({"STAFET_URL": "http://127.0.0.1:7171/", "STAFET_TOKEN": "t", "STAFET_TASK": "msg_9"})
        self.assertEqual((s.url, s.task_id, s.task().id), ("http://127.0.0.1:7171", "msg_9", "msg_9"))
        with self.assertRaisesRegex(StafetError, "STAFET_TOKEN"):
            Stafet.from_env({"STAFET_URL": "http://127.0.0.1:1"})

    def test_channel_paths_and_ids_are_encoded(self):
        s = self.serve([(200, {"messages": []}, {})] * 2)
        c = s.client()
        c.read("web/re views")
        c.thread("msg_1/../x")
        self.assertTrue(s.seen[0][1].startswith("/v1/channels/web/re%20views/messages"))
        self.assertTrue(s.seen[1][1].startswith("/v1/threads/msg_1%2F..%2Fx"))

    def test_work_renews_at_a_third_of_the_lease_and_stops_when_the_claim_is_lost(self):
        from datetime import datetime, timedelta, timezone

        since = datetime.now(timezone.utc)
        iso = lambda d: d.strftime("%Y-%m-%dT%H:%M:%S.%f") + "Z"  # noqa: E731
        task = {"id": "msg_1", "channel": "c", "state": "claimed",
                "holder": {"since": iso(since), "lease_until": iso(since + timedelta(seconds=1.5)), "epoch": 1}}  # fmt: skip
        renews, other = [], []
        t0 = time.monotonic()

        def routes(p):
            if p.endswith("/tasks/claim"):
                return 200, {"task": task, "token": "att", "agent": None}, {}
            if p.endswith("/renew"):
                renews.append(time.monotonic() - t0)
                if len(renews) < 3:
                    return 200, {"lease_until": None}, {}
                return 409, err("stale_claim", "over"), {}
            other.append(p)
            return 409, err("stale_claim", "over"), {}

        s = self.serve([], routes)
        aborted = []

        def handler(claim, cancel):
            cancel.wait(10)
            aborted.append(cancel.is_set())

        s.client().work(["x"], handler, limit=1, wait=0)
        self.assertEqual(aborted, [True])
        self.assertEqual(len(renews), 3)
        self.assertEqual([p for p in other if "/renew" not in p], [])
        self.assertTrue(0.4 <= renews[0] < 0.8, renews)
        self.assertTrue(1.3 <= renews[2] < 2.0, renews)


if __name__ == "__main__":
    unittest.main()
