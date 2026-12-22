"""The SDK against a real server."""

import asyncio
import ssl
import sys
import threading
import time
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from stafet import AsyncStafet, Stafet, StafetError  # noqa: E402
from tests.server import TestServer, uid  # noqa: E402

srv: TestServer


def setUpModule():
    global srv
    srv = TestServer()


def tearDownModule():
    srv.stop()


class Log(unittest.TestCase):
    def test_post_reply_read_thread_labels(self):
        ch = f"log-{uid()}"
        root = srv.admin.post(ch, "first", data={"k": 1}, labels={"a": "b"})
        self.assertEqual(root["thread"], root["id"])
        self.assertEqual(root["data"], {"k": 1})
        rep = srv.admin.reply(ch, root["id"], "second")
        self.assertEqual(rep["thread"], root["id"])
        self.assertEqual([m["text"] for m in srv.admin.thread(root["id"])], ["first", "second"])
        page = srv.admin.thread_page(root["id"], limit=1)
        self.assertEqual(([m["text"] for m in page["messages"]], page["next"]), (["first"], root["seq"]))
        page = srv.admin.thread_page(root["id"], after_seq=page["next"], limit=1)
        self.assertEqual(([m["text"] for m in page["messages"]], page["next"]), (["second"], None))
        self.assertEqual([m["text"] for m in srv.admin.read(ch)], ["first"])
        self.assertIn(ch, [c["channel"] for c in srv.admin.channels()])
        self.assertEqual(srv.admin.labels(root["id"], set={"b": "c"}, remove=["a"])["labels"], {"b": "c"})
        with self.assertRaises(StafetError) as cm:
            srv.admin.labels(root["id"], set={"b": "d"}, if_absent=True)
        self.assertEqual(cm.exception.code, "conflict")

    def test_an_error_carries_the_servers_code_message_and_hint(self):
        with self.assertRaises(StafetError) as cm:
            srv.admin.get_task("msg_01a2809ac4bc758b8a784df75bfa6a00")
        e = cm.exception
        self.assertEqual((e.code, e.status), ("not_found", 404))
        self.assertTrue(e.message)
        with self.assertRaises(StafetError) as cm:
            srv.admin.post("Bad Channel!", "x")
        self.assertEqual(cm.exception.code, "invalid")
        with self.assertRaises(StafetError) as cm:
            Stafet(srv.url, "nope").whoami()
        self.assertEqual(cm.exception.code, "unauthenticated")

    def test_the_same_idempotency_key_makes_one_post(self):
        ch = f"idem-{uid()}"
        a = srv.admin.post(ch, "once", idempotency_key="k-" + ch)
        b = srv.admin.post(ch, "once", idempotency_key="k-" + ch)
        self.assertEqual(a["id"], b["id"])
        self.assertEqual(len(srv.admin.read(ch)), 1)
        with self.assertRaises(StafetError) as cm:
            srv.admin.post(ch, "other", idempotency_key="k-" + ch)
        self.assertEqual(cm.exception.code, "idempotency_mismatch")


class Follow(unittest.TestCase):
    def test_each_event_once_and_resumes_from_its_cursor(self):
        ch = f"follow-{uid()}"
        stop = threading.Event()
        first = srv.admin.follow(under=ch, cursor="0", wait=1, stop=stop)
        srv.admin.post(ch, "one")
        srv.admin.post(ch, "two")
        for ev in first:
            break  # leave after one, as a process that is stopped would
        saved = first.cursor
        self.assertTrue(saved)
        srv.admin.post(ch, "three")
        texts = []
        for ev in srv.admin.follow(under=ch, cursor=saved, wait=1, stop=stop):
            texts.append(srv.admin.message(ev["subject"])["text"])
            if len(texts) == 2:
                break
        self.assertEqual(texts, ["two", "three"])

    def test_with_no_cursor_it_sees_what_is_written_after_it_starts(self):
        # The server's "end" is the oldest running transaction, so a post
        # from just before may come too; what must come is the later one.
        ch = f"end-{uid()}"
        stop = threading.Event()
        got = []

        def run():
            for ev in srv.admin.follow(under=ch, wait=1, stop=stop):
                if srv.admin.message(ev["subject"])["text"] == "after":
                    got.append("after")
                    return

        t = threading.Thread(target=run)
        t.start()
        time.sleep(0.3)
        srv.admin.post(ch, "after")
        t.join(10)
        stop.set()
        self.assertEqual(got, ["after"])

    def test_it_stops_quietly_when_stopped(self):
        stop = threading.Event()
        threading.Timer(0.2, stop.set).start()
        t0 = time.monotonic()
        self.assertEqual(list(srv.admin.follow(under=f"idle-{uid()}", wait=1, stop=stop)), [])
        self.assertLess(time.monotonic() - t0, 3)

    def test_async(self):
        async def go():
            a = AsyncStafet(srv.url, srv.admin_token)
            ch = f"aio-{uid()}"
            m = await a.post(ch, "hi")
            self.assertEqual((await a.thread(m["id"]))[0]["text"], "hi")
            f = a.follow(under=ch, cursor="0", wait=1)
            async for ev in f:
                self.assertEqual(ev["subject"], m["id"])
                break

        asyncio.run(go())


class Tasks(unittest.TestCase):
    def test_create_list_get_batch_with_needs_by_key(self):
        ch = f"tasks-{uid()}"
        ag = srv.agent(f"sdk/{uid()}")
        who = ag.whoami()["principal"]
        t = srv.admin.create_task(ch, "body", title="One", for_=who, labels={"x": "y"})
        self.assertEqual((t["state"], t["title"]), ("ready", "One"))
        self.assertEqual(srv.admin.get_task(t["id"])["id"], t["id"])
        self.assertEqual([x["id"] for x in srv.admin.list_tasks(under=ch)["tasks"]], [t["id"]])
        b = srv.admin.create_tasks(ch, [
            {"key": "a", "text": "A", "for": who},
            {"key": "b", "text": "B", "for": who, "needs": [{"key": "a"}, t["id"]]},
        ])  # fmt: skip
        self.assertEqual(len(b["tasks"]), 2)
        self.assertEqual([x["state"] for x in b["tasks"] if len(x["needs"]) == 2], ["waiting"])
        self.assertEqual(len(srv.admin.list_tasks(under=ch, state="waiting")["tasks"]), 1)
        with self.assertRaises(StafetError) as cm:
            srv.admin.create_tasks(ch, [{"key": "a", "text": "A", "needs": [{"key": "a"}]}])
        self.assertEqual(cm.exception.code, "invalid")

    def test_claim_waits_for_a_task_then_renew_reply_and_complete(self):
        ch, name = f"claim-{uid()}", f"sdk/{uid()}"
        ag = srv.agent(name)
        self.assertIsNone(ag.claim(wait=0))
        box = {}
        t = threading.Thread(target=lambda: box.update(c=ag.claim(agents=[name], wait=10, harness="loop", model="m-1")))  # a bare name is an agent
        t.start()
        time.sleep(0.3)
        t0 = time.monotonic()
        srv.admin.create_task(ch, "work", for_=f"agent:{name}")
        t.join(12)
        claim = box["c"]
        self.assertIsNotNone(claim)
        self.assertLess(time.monotonic() - t0, 3, "woken by the new task, not by timeout")
        self.assertEqual(claim.task["state"], "claimed")
        self.assertEqual(claim.words, "instructions")
        self.assertTrue(claim.renew(spent_usd=0.5, model="m-2")["lease_until"])
        claim.reply("step one")
        self.assertEqual([m["text"] for m in srv.admin.thread(claim.id)][1:], ["step one"])
        done = claim.complete("all done", data={"n": 2})
        self.assertEqual((done["state"], done["outcome"]["text"]), ("completed", "all done"))
        self.assertEqual(done["outcome"]["ran"], {"harness": "loop", "model": "m-2", "reported": True})
        self.assertTrue(claim.settled)
        with self.assertRaises(StafetError) as cm:
            claim.renew()
        self.assertEqual(cm.exception.code, "stale_claim")

    def test_fail_release_pass_block_unblock_assign_cancel_reopen(self):
        ch, name = f"moves-{uid()}", f"sdk/{uid()}"
        ag = srv.agent(name, 4)
        make = lambda: srv.admin.create_task(ch, "t", for_=f"agent:{name}")  # noqa: E731

        def take(id):
            c = ag.claim(id=id, wait=5)
            self.assertIsNotNone(c)
            return c

        t = make()
        self.assertEqual(take(t["id"]).fail("boom", retry=True, kind="error")["state"], "ready")
        rel = take(t["id"]).release("not now")
        self.assertEqual((rel["state"], rel["attempts"]), ("ready", 1))
        blocked = take(t["id"]).block("question", "which one?")
        self.assertEqual((blocked["state"], blocked["hold"]["text"]), ("blocked", "which one?"))
        self.assertEqual(srv.admin.task(t["id"]).unblock("this one")["state"], "ready")

        t = make()
        passed = take(t["id"]).pass_("not mine")
        self.assertEqual(
            (passed["assignee"], passed["state"], passed["hold"]["kind"], passed["tried"]),
            ("agent:open", "blocked", "returned", [f"agent:{name}"]),
        )

        t = make()
        srv.admin.request("PUT", f"/channels/{ch}/settings", body={"person": "user:admin"})
        self.assertEqual(srv.admin.task(t["id"]).assign("person", "needs a human")["assignee"], "user:admin")
        self.assertEqual(srv.admin.task(t["id"]).cancel("enough")["state"], "canceled")
        self.assertEqual(srv.admin.task(t["id"]).reopen("again")["state"], "ready")

    def test_from_env_acts_as_an_attempt(self):
        name = f"sdk/{uid()}"
        ag = srv.agent(name)
        t = srv.admin.create_task(f"env-{uid()}", "x", for_=f"agent:{name}")
        claim = ag.claim(wait=5)
        in_run = Stafet.from_env({"STAFET_URL": srv.url, "STAFET_TOKEN": claim.token, "STAFET_TASK": t["id"]})
        self.assertEqual(in_run.whoami()["attempt"]["task"], t["id"])
        in_run.task().reply("from the run")
        self.assertEqual(in_run.task().complete("ok")["state"], "completed")

    def test_agents_and_the_feed(self):
        name = f"sdk/{uid()}"
        ag = srv.agent(name)
        self.assertIn(f"agent:{name}", [a["name"] for a in srv.admin.agents()])
        self.assertEqual(ag.feed(), [])  # nothing offered or linked yet
        t = srv.admin.create_task(f"feed-{uid()}", "for you", for_=f"agent:{name}")
        items = srv.admin.feed(f"agent:{name}")
        self.assertEqual([(i["kind"], i["item"]) for i in items], [("offer", t["id"])])


class Tls(unittest.TestCase):
    """The server takes TLS 1.3 with X25519MLKEM768 only."""

    @classmethod
    def setUpClass(cls):
        cls.url, cls.cert = srv.start_tls()

    def test_a_runtime_that_offers_the_hybrid_exchange_connects(self):
        ctx = ssl.create_default_context(cafile=self.cert)
        self.assertEqual(Stafet(self.url, srv.admin_token, ssl_context=ctx).whoami()["principal"], "user:admin")

    def test_a_client_without_it_is_told_what_to_check(self):
        ctx = ssl.create_default_context(cafile=self.cert)
        ctx.set_ecdh_curve("X25519")  # what a runtime on an older OpenSSL offers
        with self.assertRaises(StafetError) as cm:
            Stafet(self.url, "t", ssl_context=ctx).whoami()
        self.assertEqual(cm.exception.code, "tls")
        self.assertIn("X25519MLKEM768", cm.exception.hint)
        self.assertFalse(cm.exception.transient)

    def test_an_untrusted_certificate_is_not_blamed_on_the_exchange(self):
        with self.assertRaises(StafetError) as cm:
            Stafet(self.url, "t").whoami()
        self.assertEqual(cm.exception.code, "tls_certificate")
        self.assertIsNone(cm.exception.hint)


class Work(unittest.TestCase):
    def test_completes_fails_with_a_retry_and_runs_two_at_once(self):
        ch, name = f"work-{uid()}", f"sdk/{uid()}"
        ag = srv.agent(name, 2)
        a = srv.admin.create_task(ch, "ok", title="a", for_=f"agent:{name}")
        b = srv.admin.create_task(ch, "bad", title="b", for_=f"agent:{name}", max_attempts=1)
        errors, lock, live, peak = [], threading.Lock(), [0], [0]

        def handler(claim, cancel):
            with lock:
                live[0] += 1
                peak[0] = max(peak[0], live[0])
            time.sleep(0.3)
            with lock:
                live[0] -= 1
            if claim.task["title"] == "b":
                raise RuntimeError("it broke")
            return "fine", {"id": claim.id}

        ag.work([name], handler, concurrency=2, limit=2, wait=2, on_error=lambda e, c: errors.append(e))
        self.assertEqual(peak[0], 2)
        ta = srv.admin.get_task(a["id"])
        self.assertEqual((ta["state"], ta["outcome"]["text"]), ("completed", "fine"))
        tb = srv.admin.get_task(b["id"])
        self.assertEqual(tb["state"], "blocked")  # attempts ran out
        self.assertIn("it broke", tb["hold"]["text"])
        self.assertEqual(len(errors), 1)

    def test_a_claim_lost_to_a_cancel_aborts_the_handler_and_settles_nothing(self):
        name = f"sdk/{uid()}"
        ag = srv.agent(name)
        t = srv.admin.create_task(f"lost-{uid()}", "x", for_=f"agent:{name}")
        seen, errors = [], []

        def handler(claim, cancel):
            srv.admin.task(claim.id).cancel("changed my mind")
            seen.append(cancel.wait(10))
            return "too late"

        ag.work([name], handler, limit=1, wait=2, renew_every=0.2, on_error=lambda e, c: errors.append(e))
        self.assertEqual(seen, [True])
        self.assertEqual(errors, [])
        after = srv.admin.get_task(t["id"])
        self.assertEqual((after["state"], after["outcome"]["text"]), ("canceled", "changed my mind"))

    def test_stopping_releases_the_claim(self):
        name = f"sdk/{uid()}"
        ag = srv.agent(name)
        t = srv.admin.create_task(f"stop-{uid()}", "x", for_=f"agent:{name}")
        stop = threading.Event()

        def handler(claim, cancel):
            stop.set()
            cancel.wait(10)
            raise RuntimeError("interrupted")

        ag.work([name], handler, wait=1, stop=stop)
        after = srv.admin.get_task(t["id"])
        self.assertEqual((after["state"], after["attempts"]), ("ready", 0), "a release does not count the attempt")


if __name__ == "__main__":
    unittest.main()
