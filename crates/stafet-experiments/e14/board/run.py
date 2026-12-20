#!/usr/bin/env python3
"""E14 on Vercel's board: the same scenario as Stafet's, on `vb serve`.

    python3 run.py [--keep SECS] [--time-scale X] [--board-checkout DIR]

Makes a run folder under target/experiments/e14-board-<pid>/, starts `vb serve`
there from the board checkout, and in front of it a proxy that holds the
board's credential and hands each agent its own profile and access, as a
sandbox's network policy does (`sandboxPolicy()`): the agent's `BOARD_TOKEN`
is a key only this proxy knows, and the proxy sends the board the real token,
`x-board-profile`, and `x-board-can`. It writes `agents/<name>/env` for each
agent, copies acme-cart to `work/` (a git repository) and SPEC.md to the
orchestrator's folder, prints `ready`, and waits for a file `go`. Then it
posts the CI webhook's results and the noise, prints when each manager
change is due, grades every `grade_every_secs`, records the board's event
log to `events.jsonl`, and ends when `finished` exists and every task has
settled (or 60 s after `finished`), writing `result.json` and `done`. A file
`stop` ends it at any point. Standard library only. Never prints a token.
"""

import argparse
import datetime
import glob
import http.client
import json
import os
import re
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

HERE = Path(__file__).resolve().parent  # e14/board
E14 = HERE.parent
ROOT = HERE.parents[3]  # the stafet checkout
SCENARIO = json.loads((E14 / "scenario.json").read_text())
ACCEPTANCE = E14 / "acceptance" / "test_acceptance.py"

# The swarm's channels: the orchestrator makes them under this subtree, and
# workers claim from all of it.
SWARM = "acme-cart/"
# What each kind of caller may do, as `x-board-can`. Every agent reads the
# whole board (#ci and #ops included) and writes only in the swarm's subtree.
AGENT_CAN = f"*=read;{SWARM}=read,post,react,label"
POSTERS = {}  # name -> can, for the webhooks
POSTERS[SCENARIO["ci"]["author"]] = f"{SCENARIO['ci']['channel']}=post"
for n in SCENARIO["noise"]:
    POSTERS.setdefault(n["author"], "")
    POSTERS[n["author"]] = ";".join(
        sorted(set(filter(None, POSTERS[n["author"]].split(";") + [f"{n['channel']}=post"])))
    )

LOG_LOCK = threading.Lock()


def say(line):
    print(f"e14-board: {line}", flush=True)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def iso_secs(at):
    return datetime.datetime.fromisoformat(at.replace("Z", "+00:00")).timestamp()


# ---------------------------------------------------------------- the proxy

HOP = {"connection", "keep-alive", "proxy-connection", "transfer-encoding", "te", "trailer", "upgrade",
       "host", "content-length", "authorization", "x-board-profile", "x-board-can"}


def make_proxy(upstream_port, owner_token, keys, log_path, t0_ref):
    """A proxy on 127.0.0.1 that swaps an agent's key for the board's token, its profile, and its access."""

    class Handler(BaseHTTPRequestHandler):
        protocol_version = "HTTP/1.1"

        def log_message(self, *args):
            pass

        def _body(self):
            if self.headers.get("transfer-encoding", "").lower() == "chunked":
                out = b""
                while True:
                    size = int(self.rfile.readline().split(b";")[0].strip() or b"0", 16)
                    if size == 0:
                        while self.rfile.readline() not in (b"\r\n", b"\n", b""):
                            pass
                        return out
                    out += self.rfile.read(size)
                    self.rfile.readline()
            n = int(self.headers.get("content-length") or 0)
            return self.rfile.read(n) if n else b""

        def _any(self):
            body = self._body()
            auth = self.headers.get("authorization", "")
            key = auth[7:].strip() if auth.lower().startswith("bearer ") else None
            who = keys.get(key) if key else None
            path = self.path
            if key and who is None:
                return self._answer(401, {"error": {"code": "unauthorized", "message": "this key opens nothing here"}}, "?", path)
            headers = {k: v for k, v in self.headers.items() if k.lower() not in HOP}
            headers["host"] = f"127.0.0.1:{upstream_port}"
            headers["connection"] = "close"
            if body or self.command in ("POST", "PUT", "PATCH"):
                headers["content-length"] = str(len(body))
            if who:
                headers["authorization"] = f"Bearer {owner_token}"
                headers["x-board-profile"] = who["profile"]
                headers["x-board-can"] = who["can"]
            conn = http.client.HTTPConnection("127.0.0.1", upstream_port, timeout=600)
            try:
                conn.request(self.command, path, body=body or None, headers=headers)
                resp = conn.getresponse()
            except OSError as e:
                return self._answer(502, {"error": {"code": "bad_gateway", "message": str(e)}}, who and who["profile"], path)
            self._log(who and who["profile"], path, resp.status)
            self.send_response(resp.status)
            for k, v in resp.getheaders():
                if k.lower() not in HOP:
                    self.send_header(k, v)
            self.send_header("transfer-encoding", "chunked")
            self.send_header("connection", "close")
            self.end_headers()
            self.close_connection = True
            try:
                if self.command != "HEAD":
                    while True:
                        chunk = resp.read1(65536)
                        if not chunk:
                            break
                        self.wfile.write(b"%x\r\n%s\r\n" % (len(chunk), chunk))
                        self.wfile.flush()
                self.wfile.write(b"0\r\n\r\n")
                self.wfile.flush()
            except OSError:
                pass
            finally:
                conn.close()

        def _answer(self, status, doc, who, path):
            self._log(who, path, status)
            data = json.dumps(doc).encode()
            self.send_response(status)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(data)))
            self.send_header("connection", "close")
            self.end_headers()
            self.wfile.write(data)
            self.close_connection = True

        def _log(self, who, path, status):
            t0 = t0_ref[0]
            rec = {"t": round(time.time() - t0, 3) if t0 else None, "who": who, "method": self.command,
                   "path": path.split("?")[0], "status": status}
            with LOG_LOCK, open(log_path, "a") as f:
                f.write(json.dumps(rec) + "\n")

        do_GET = do_POST = do_PUT = do_PATCH = do_DELETE = do_HEAD = _any

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    server.daemon_threads = True
    threading.Thread(target=server.serve_forever, daemon=True).start()
    return server


# ---------------------------------------------------------------- the board

class Board:
    """The owner's view of the board, straight to `vb serve`: for posting as a webhook and reading everything."""

    def __init__(self, url, token, proxy_url):
        self.url, self.token, self.proxy_url = url, token, proxy_url

    def call(self, method, path, body=None, key=None, timeout=60):
        base = self.proxy_url if key else self.url
        req = urllib.request.Request(base + path, method=method,
                                     data=json.dumps(body).encode() if body is not None else None)
        req.add_header("authorization", f"Bearer {key or self.token}")
        if body is not None:
            req.add_header("content-type", "application/json")
        try:
            with urllib.request.urlopen(req, timeout=timeout) as r:
                return r.status, json.loads(r.read() or b"null")
        except urllib.error.HTTPError as e:
            try:
                return e.code, json.loads(e.read() or b"null")
            except ValueError:
                return e.code, None


class Recorder(threading.Thread):
    """Every event on the board, from the start, to events.jsonl, and folded into tasks and messages."""

    def __init__(self, board, path):
        super().__init__(daemon=True)
        self.board, self.path = board, path
        self.cursor = "0"
        self.stopping = False
        self.lock = threading.Lock()
        self.events = []
        self.messages = {}
        self.tasks = {}

    def run(self):
        with open(self.path, "a") as out:
            while not self.stopping:
                try:
                    status, doc = self.board.call("GET", f"/events?after={self.cursor}&wait=5&all=1", timeout=30)
                except OSError:
                    time.sleep(0.5)
                    continue
                if status != 200 or not doc:
                    time.sleep(0.5)
                    continue
                for ev in doc.get("events", []):
                    out.write(json.dumps(ev) + "\n")
                    with self.lock:
                        self.events.append(ev)
                        self.fold(ev)
                    self.cursor = ev["cursor"]
                out.flush()
                if doc.get("cursor"):
                    self.cursor = doc["cursor"]

    def fold(self, ev):
        p, msg, at = ev.get("payload") or {}, ev.get("message") or {}, iso_secs(ev["createdAt"])
        by = p.get("by") or {}
        actor = by.get("actor")
        kind = ev["type"]
        if kind == "message.posted":
            self.messages[msg["id"]] = {
                "id": msg["id"], "channel": p["channel"], "author": by.get("profile") or by.get("principal"),
                "actor": actor, "text": p["text"], "thread": p.get("re"), "reply_to": p.get("replyTo"),
                "labels": {k: v for k, v in (p.get("labels") or {}).items() if not k.startswith("board.")},
                "at": at, "edits": [], "deleted": None,
            }
        elif kind == "message.edited" and p.get("id") in self.messages:
            self.messages[p["id"]]["edits"].append({"text": p["text"], "by": actor, "at": at})
            self.messages[p["id"]]["text"] = p["text"]
        elif kind == "message.deleted" and p.get("id") in self.messages:
            self.messages[p["id"]]["deleted"] = at
        elif kind == "labels.changed" and p.get("id") in self.messages:
            m = self.messages[p["id"]]
            m["labels"].update({k: v for k, v in (p.get("set") or {}).items() if not k.startswith("board.")})
            for k in p.get("unset") or []:
                m["labels"].pop(k, None)
        if kind.startswith("task."):
            tid = p["id"]
            if kind == "task.created":
                root = self.messages.get(tid, {})
                text = msg.get("text", root.get("text", ""))
                self.tasks[tid] = {
                    "id": tid, "channel": msg.get("channel", root.get("channel")),
                    "title": text.split("\n", 1)[0][:200], "text": text,
                    "labels": {k: v for k, v in (msg.get("labels") or {}).items() if not k.startswith("board.")},
                    "needs": p.get("needs") or [], "for": p.get("for"), "by": actor, "created": at,
                    "claims": [], "completed": None, "failed": [], "canceled": [], "history": [], "state": None,
                }
            t = self.tasks.get(tid)
            if t is None:
                return
            t["history"].append({"type": kind[5:], "by": actor, "at": at,
                                 **{k: p[k] for k in ("epoch", "until", "result", "reason", "kind", "needs", "for") if k in p}})
            if kind == "task.claimed":
                t["claims"].append({"by": actor, "at": at, "epoch": p.get("epoch"), "until": p.get("until"), "ended": None})
            elif kind in ("task.released", "task.expired", "task.completed", "task.failed", "task.canceled", "task.blocked"):
                for c in t["claims"]:
                    if c["ended"] is None and (p.get("epoch") is None or c["epoch"] == p.get("epoch")):
                        c["ended"] = {"how": kind[5:], "at": at}
            if kind == "task.completed":
                t["completed"] = {"by": actor, "result": p.get("result"), "at": at}
            elif kind == "task.failed":
                t["failed"].append({"by": actor, "reason": p.get("reason"), "at": at})
            elif kind == "task.canceled":
                t["canceled"].append({"by": actor, "reason": p.get("reason"), "at": at})
            elif kind in ("task.needs_changed",):
                t["needs"] = p.get("needs") or []
            elif kind == "task.assigned":
                t["for"] = p.get("for")
        if msg.get("task") and msg["id"] in self.tasks:
            self.tasks[msg["id"]]["state"] = msg["task"]["state"]

    def snapshot(self):
        with self.lock:
            return json.loads(json.dumps({"tasks": self.tasks, "messages": self.messages}))


# ---------------------------------------------------------------- CI and grading

def copy_project(work, dest):
    shutil.rmtree(dest, ignore_errors=True)
    shutil.copytree(work, dest, ignore=shutil.ignore_patterns(".git", "__pycache__", "*.pyc"))


def run(cmd, cwd, timeout=180):
    env = dict(os.environ, PYTHONDONTWRITEBYTECODE="1")
    try:
        return subprocess.run(cmd, cwd=cwd, capture_output=True, text=True, timeout=timeout, env=env)
    except subprocess.TimeoutExpired:
        return None


def ci_result(work, scratch):
    """The project's own suite on a copy of work/, counted as e14_real's grade_now does: (ok, n, failing, head).

    n is the test lines `-v` printed (`test… ... `); a failing test is one whose line doesn't end
    ` ... ok` and isn't skipped, named as the line names it (`test_x (tests.test_m.C.test_x)`), sorted.
    """
    copy_project(work, scratch)
    r = run([sys.executable, "-m", "unittest", "discover", "-v", "-s", "tests"], scratch)
    if r is None:
        return False, 0, [], "the suite timed out after 180 s"
    # Paths as the agents know them: work/, not the copy CI ran on.
    out = r.stderr.replace(str(scratch), str(work))
    n, failing = 0, []
    for line in out.splitlines():
        if line.startswith("test") and " ... " in line:
            n += 1
            if not line.endswith(" ... ok") and "skipped" not in line:
                failing.append(line.split(" ... ")[0])
    failing.sort()
    lines = out.splitlines()
    first = next((i for i, l in enumerate(lines) if l.startswith("=====")), len(lines))
    head = "\n".join(lines[first:first + 15])
    return r.returncode == 0, n, failing, head


def grade_now(work, grade):
    """As e10_real's grade_now: the hidden tests on a copy of work/, and the project's own suite."""
    copy_project(work, grade)
    (grade / "tests").mkdir(exist_ok=True)
    shutil.copy(ACCEPTANCE, grade / "tests" / "test_acceptance.py")
    r = run([sys.executable, "-m", "unittest", "-v", "tests.test_acceptance"], grade)
    passed = total = 0
    if r is not None:
        for line in r.stderr.splitlines():
            if line.startswith("test_") and " ... " in line:
                total += 1
                if line.endswith(" ... ok"):
                    passed += 1
    (grade / "tests" / "test_acceptance.py").unlink()
    s = run([sys.executable, "-m", "unittest", "discover", "-s", "tests"], grade)
    d = run([sys.executable, "-m", "doctest", "README.md"], grade) if (grade / "README.md").exists() else None
    return passed, total, bool(s and s.returncode == 0), bool(d and d.returncode == 0)


# ---------------------------------------------------------------- setup

def render(template, **values):
    for k, v in values.items():
        template = template.replace("{{" + k + "}}", v)
    return template


def main():
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("--keep", type=float, default=0, help="seconds to keep the board up after done (until `stop`)")
    ap.add_argument("--time-scale", type=float, default=1.0,
                    help="multiply the scenario's manager and noise times (a dry run uses less than 1)")
    ap.add_argument("--board-checkout", default=os.environ.get("BOARD_CHECKOUT", str(ROOT.parent / "board")))
    args = ap.parse_args()

    cli = Path(args.board_checkout) / "packages" / "board" / "dist" / "cli.mjs"
    if not cli.exists():
        sys.exit(f"e14-board: no built board CLI at {cli}")
    node = shutil.which("node") or sys.exit("e14-board: node isn't on PATH")

    run_dir = ROOT / "target" / "experiments" / f"e14-board-{os.getpid()}"
    shutil.rmtree(run_dir, ignore_errors=True)
    for d in ("agents", "bin", "logs", "board"):
        (run_dir / d).mkdir(parents=True)
    serve_config = run_dir / "serve-config"
    serve_config.mkdir(mode=0o700)

    # The project, as a git repository the agents work in (as e10_real's work/).
    work = run_dir / "work"
    shutil.copytree(E14 / "acme-cart", work, ignore=shutil.ignore_patterns("__pycache__"))
    for g in (["init", "-q"], ["add", "-A"],
              ["-c", "user.name=e14", "-c", "user.email=e14@example.invalid", "commit", "-qm", "seed"]):
        subprocess.run(["git", *g], cwd=work, check=True, capture_output=True)

    # `vb` for agents: the board checkout's CLI, its claims in the agent's own folder.
    vb = run_dir / "bin" / "vb"
    vb.write_text(f'#!/bin/sh\n# The board checkout\'s CLI. Source your agents/<name>/env first.\n'
                  f'export XDG_CONFIG_HOME="${{VB_CONFIG:?source your agents/<name>/env first}}"\n'
                  f'exec "{node}" "{cli}" "$@"\n')
    vb.chmod(0o755)

    procs = []
    proxy = None
    recorder = None

    def cleanup():
        if recorder:
            recorder.stopping = True
        if proxy:
            proxy.shutdown()
            proxy.server_close()
        for p in procs:
            if p.poll() is None:
                p.send_signal(signal.SIGINT)
                try:
                    p.wait(10)
                except subprocess.TimeoutExpired:
                    p.kill()
                    p.wait()

    def on_term(signum, frame):
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, on_term)

    try:
        port = free_port()
        serve_log = open(run_dir / "logs" / "serve.log", "w")
        serve = subprocess.Popen(
            [node, str(cli), "serve", "--port", str(port), "--dir", str(run_dir / "board"), "--no-inspect", "--no-open"],
            cwd=run_dir, stdout=serve_log, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,
            env=dict(os.environ, XDG_CONFIG_HOME=str(serve_config)),
        )
        procs.append(serve)
        url = f"http://127.0.0.1:{port}/api/board"
        token = None
        for _ in range(200):
            for f in glob.glob(str(serve_config / "board" / "local" / "*.json")):
                saved = json.loads(Path(f).read_text())
                if saved.get("url") == url:
                    token = saved["token"]
            if token or serve.poll() is not None:
                break
            time.sleep(0.1)
        if not token:
            sys.exit(f"e14-board: vb serve didn't start; see {run_dir / 'logs' / 'serve.log'}")

        # Each agent's and webhook's key, which only the proxy knows; never printed.
        keys = {}
        t0_ref = [None]
        orch = SCENARIO["orchestrator"]
        workers = SCENARIO["workers"]
        agents = [orch, *workers]
        for a in agents:
            keys[secrets.token_urlsafe(24)] = {"profile": a["name"], "can": AGENT_CAN}
        poster_keys = {}
        for name, can in POSTERS.items():
            k = secrets.token_urlsafe(24)
            keys[k] = {"profile": name, "can": can}
            poster_keys[name] = k
        proxy = make_proxy(port, token, keys, run_dir / "logs" / "proxy.jsonl", t0_ref)
        proxy_url = f"http://127.0.0.1:{proxy.server_address[1]}/api/board"
        board = Board(url, token, proxy_url)
        recorder = Recorder(board, run_dir / "events.jsonl")
        recorder.start()

        templates = {"orchestrator": (HERE / "prompts" / "orchestrator.md").read_text(),
                     "worker": (HERE / "prompts" / "worker.md").read_text()}
        roster = "\n".join(f"- `{w['name']}`: {w['about']}" for w in workers)
        key_of = {v["profile"]: k for k, v in keys.items()}
        for a in agents:
            d = run_dir / "agents" / a["name"]
            (d / "config").mkdir(parents=True, mode=0o700)
            (d / "env").write_text(
                f"export BOARD_URL={proxy_url}\n"
                f"export BOARD_TOKEN={key_of[a['name']]}\n"
                f"export BOARD_PROFILE={a['name']}\n"
                f"unset BOARD_NAME BOARD_AVATAR\n"
                f"export VB_CONFIG={d / 'config'}\n"
                f"export E14_RUN={run_dir}\n"
                f"export PATH={run_dir / 'bin'}:$PATH\n")
            (d / "env").chmod(0o600)
            kind = "orchestrator" if a is orch else "worker"
            if a is orch:
                shutil.copy(E14 / "SPEC.md", d / "SPEC.md")
            (d / "prompt.md").write_text(render(templates[kind], RUN=str(run_dir), NAME=a["name"],
                                                ABOUT=a["about"], WORKERS=roster))

        (run_dir / "ready").write_text(proxy_url)
        say(f"ready; run folder {run_dir}")
        say(f"each agent: source {run_dir}/agents/<name>/env, brief in agents/<name>/prompt.md")
        say(f"waiting for {run_dir / 'go'}")
        while not (run_dir / "go").exists():
            if (run_dir / "stop").exists():
                say("stopped before go")
                return
            time.sleep(0.25)
        t0 = (run_dir / "go").stat().st_mtime
        t0_ref[0] = t0
        go_iso = datetime.datetime.fromtimestamp(t0, datetime.timezone.utc).isoformat()
        say(f"go at {go_iso}")

        def now():
            return time.time() - t0

        scale = args.time_scale
        manager = sorted(({**m, "at": m["at"] * scale} for m in SCENARIO["manager"]), key=lambda m: m["at"])
        noise = sorted(({**n, "at": n["at"] * scale} for n in SCENARIO["noise"]), key=lambda n: n["at"])
        manager_due, noise_posted, ci_posts, grades = [], [], [], []
        ci = SCENARIO["ci"]
        last_ci_key = None
        next_ci = next_grade = 0.0
        reason = None
        finished_at = None

        def post_as(name, channel, text):
            status, doc = board.call("POST", "/messages", {"channel": channel, "text": text}, key=poster_keys[name])
            mid = (doc or {}).get("message", {}).get("id") if status == 201 else None
            if mid is None:
                say(f"{name} couldn't post in {channel}: {status} {json.dumps(doc)[:200]}")
            return mid

        while True:
            t = now()
            while manager and manager[0]["at"] <= t:
                m = manager.pop(0)
                manager_due.append({"key": m["key"], "due": m["at"], "printed": round(t, 2)})
                say(f"t={t:.0f}s manager change {m['key']} is due: send the orchestrator's session this:\n\n{m['text']}\n")
            while noise and noise[0]["at"] <= t:
                n = noise.pop(0)
                noise_posted.append({"at": round(now(), 2), "author": n["author"], "channel": n["channel"],
                                     "id": post_as(n["author"], n["channel"], n["text"])})
            if t >= next_ci:
                next_ci = t + ci["every_secs"]
                ok, n, names, head = ci_result(work, run_dir / "ci")
                # As Stafet's: a new post when pass/fail or the failing tests change.
                key = (ok, tuple(names))
                if key != last_ci_key:
                    last_ci_key = key
                    # One line, as Stafet's webhook post is its title; the output stays in result.json.
                    text = (ci["pass"].replace("{n}", str(n)) if ok else
                            ci["fail"].replace("{failed}", str(max(len(names), 1))).replace("{n}", str(n))
                            .replace("{names}", ", ".join(names)))
                    ci_posts.append({"at": round(now(), 2), "ok": ok, "n": n, "failing": names, "text": text,
                                     "output": head, "id": post_as(ci["author"], ci["channel"], text)})
                    say(f"t={now():.0f}s ci: {'green' if ok else 'red'}, {n} tests, {len(names)} failing")
            if t >= next_grade:
                next_grade = t + SCENARIO["grade_every_secs"]
                passed, total, suite, doctest = grade_now(work, run_dir / "grade")
                grades.append({"t": round(t, 2), "passed": passed, "total": total, "suite": suite, "doctest": doctest})
            snap = recorder.snapshot()
            tasks = snap["tasks"]
            if finished_at is None and (run_dir / "finished").exists():
                finished_at = (run_dir / "finished").stat().st_mtime - t0
                say(f"t={t:.0f}s finished (at {finished_at:.0f}s)")
            status = {
                "elapsed": round(t, 2), "finished": finished_at,
                "tasks": [{"id": k, "title": v["title"], "state": v["state"], "for": v["for"],
                           "holder": next((c["by"] for c in reversed(v["claims"]) if c["ended"] is None), None),
                           "needs": v["needs"]} for k, v in tasks.items()],
                "messages": len(snap["messages"]), "ci": ci_posts, "noise": noise_posted,
                "manager": manager_due, "grades": grades,
            }
            (run_dir / "status.json").write_text(json.dumps(status, indent=2))
            settled = all(v["state"] in ("completed", "failed", "canceled") for v in tasks.values())
            if (run_dir / "stop").exists():
                reason = "stopped"
            elif finished_at is not None and not manager and not noise and settled:
                reason = "finished, every task settled"
            elif finished_at is not None and t > finished_at + 60:
                reason = "finished, 60 s passed"
            if reason:
                break
            time.sleep(1)

        say(f"t={now():.0f}s ending: {reason}")
        # One more grade, and the log up to now.
        passed, total, suite, doctest = grade_now(work, run_dir / "grade")
        grades.append({"t": round(now(), 2), "passed": passed, "total": total, "suite": suite, "doctest": doctest})
        time.sleep(1.5)
        snap = recorder.snapshot()

        def rel(x):
            return None if x is None else round(x - t0, 3)

        def rel_all(o):
            if isinstance(o, dict):
                return {k: (rel(v) if k in ("at", "created") and isinstance(v, (int, float)) else
                            rel(v) if k == "deleted" and isinstance(v, (int, float)) else rel_all(v))
                        for k, v in o.items()}
            if isinstance(o, list):
                return [rel_all(v) for v in o]
            return o

        result = {
            "about": SCENARIO["about"], "board": "vb serve", "go": go_iso, "time_scale": scale,
            "ended": round(now(), 2), "reason": reason, "finished": finished_at,
            "access": {"agents": AGENT_CAN, **{k: v for k, v in POSTERS.items()}},
            "tasks": rel_all(sorted(snap["tasks"].values(), key=lambda v: int(v["id"]))),
            "messages": rel_all(sorted(snap["messages"].values(), key=lambda v: int(v["id"]))),
            "ci": ci_posts, "noise": noise_posted, "manager": manager_due, "grades": grades,
            "events": len(recorder.events),
        }
        (run_dir / "result.json").write_text(json.dumps(result, indent=2))
        (run_dir / "done").write_text("")
        last = grades[-1]
        say(f"wrote {run_dir / 'result.json'}: {len(result['tasks'])} tasks, {len(result['messages'])} messages, "
            f"{result['events']} events; acceptance {last['passed']}/{last['total']}, suite "
            f"{'passes' if last['suite'] else 'fails'}, doctest {'passes' if last['doctest'] else 'fails'}")
        if args.keep > 0:
            say(f"keeping the board up {args.keep:.0f} s (touch {run_dir / 'stop'} to end)")
            until = time.time() + args.keep
            while time.time() < until and not (run_dir / "stop").exists():
                time.sleep(1)
    except KeyboardInterrupt:
        say("interrupted")
    finally:
        cleanup()
        say("stopped the board")


if __name__ == "__main__":
    main()
