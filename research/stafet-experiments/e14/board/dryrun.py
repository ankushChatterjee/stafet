#!/usr/bin/env python3
"""A dry run of run.py with scripted stand-ins for the agents: no models.

    python3 dryrun.py [--time-scale 0.2]

Starts run.py, and once it's ready, a scripted orchestrator and six scripted
workers, each running `vb` with its own agents/<name>/env, as a model would.
The orchestrator posts three tasks under acme-cart/ with --for, the third
needing the first; each worker claims with `vb tasks claim --ready`, writes
files in work/, runs the suite, replies in the thread, and completes. One
task leaves the suite red for a while, so CI posts a change. Then it checks
what access refuses, touches `finished`, and the workers stop on `done`.
"""

import argparse
import json
import os
import re
import subprocess
import sys
import threading
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
OUT_LOCK = threading.Lock()


def log(who, line):
    with OUT_LOCK:
        print(f"[{who}] {line}", flush=True)


def vb(run, name, *argv, stdin=None):
    """`vb` as the agent would run it: its env sourced in the same shell command."""
    env_file = run / "agents" / name / "env"
    cmd = f'source "{env_file}" && vb "$@"'
    r = subprocess.run(["bash", "-c", cmd, "vb", *argv], capture_output=True, text=True, input=stdin,
                       env={k: v for k, v in os.environ.items() if not k.startswith("BOARD_")})
    return r.returncode, r.stdout.strip(), r.stderr.strip()


SHIPPING = '''"""Shipping costs (acme-cart v2)."""

_FAR = {"AK", "HI"}


def shipping_cost(amount_cents, region):
    if region in _FAR:
        return 1499
    return 0 if amount_cents >= 5000 else 599
'''
SHIPPING_TEST = '''import unittest

from acme_cart.shipping import shipping_cost


class Shipping(unittest.TestCase):
    def test_free_over_50(self):
        self.assertEqual(shipping_cost(5000, "CA"), 0)

    def test_flat_under_50(self):
        self.assertEqual(shipping_cost(4999, "CA"), 599)

    def test_far(self):
        self.assertEqual(shipping_cost(9000, "AK"), 1499)
'''
EUR_TEST_RED = '''import unittest

from acme_cart import money


class Euros(unittest.TestCase):
    def test_eur(self):
        self.assertEqual(money.format_money(123456, "EUR"), "€1.234,56")
'''
EUR_TEST_GREEN = EUR_TEST_RED.replace('"€1.234,56"', 'money.format_money(123456, "EUR")')
README_ADD = '''

## Shipping (dry run)

>>> from acme_cart.shipping import shipping_cost
>>> shipping_cost(5000, "CA")
0
'''

TASKS = [
    ("shipping-agent", "Add acme_cart/shipping.py with shipping_cost(amount_cents, region): 0 from 5000 up, "
                       "else 599; AK and HI always 1499. Tests in tests/test_shipping.py.", []),
    ("money-agent", "Add a test for euro formatting in tests/test_money_eur.py (dry run: it goes red, then green).", []),
    ("docs-agent", "Add a Shipping section with a doctest of shipping_cost to README.md.", [0]),
]


def work_task(run, name, tid, text):
    work = run / "work"
    if name == "shipping-agent":
        (work / "acme_cart" / "shipping.py").write_text(SHIPPING)
        (work / "tests" / "test_shipping.py").write_text(SHIPPING_TEST)
    elif name == "money-agent":
        (work / "tests" / "test_money_eur.py").write_text(EUR_TEST_RED)
        vb(run, name, "reply", tid, "wrote the euro test; it fails until format_money learns EUR. Leaving it red for CI to see.")
        time.sleep(14)  # long enough for a CI round to see it red
        (work / "tests" / "test_money_eur.py").write_text(EUR_TEST_GREEN)
    elif name == "docs-agent":
        with open(work / "README.md", "a") as f:
            f.write(README_ADD)
    r = subprocess.run([sys.executable, "-m", "unittest", "discover", "-s", "tests"], cwd=work,
                       capture_output=True, text=True, env=dict(os.environ, PYTHONDONTWRITEBYTECODE="1"))
    summary = r.stderr.strip().splitlines()[-1] if r.stderr.strip() else "?"
    ran = re.search(r"Ran (\d+) tests?", r.stderr)
    return f"{summary} ({ran.group(1) if ran else '?'} tests)"


def worker(run, name, stats):
    while not (run / "done").exists():
        code, out, err = vb(run, name, "tasks", "claim", "--ready", "acme-cart/", "--lease", "10m", "--wait", "5s")
        if code != 0:
            stats.setdefault(name, {}).setdefault("empty_claims", 0)
            stats[name]["empty_claims"] += 1
            continue
        log(name, out)
        tid = re.match(r"#(\d+)", out).group(1)
        code, thread, _ = vb(run, name, "read", tid)
        result = work_task(run, name, tid, thread)
        _, ci, _ = vb(run, name, "read", "ci", "--limit", "1")
        code, out, err = vb(run, name, "tasks", "complete", tid, f"done; unittest: {result}")
        log(name, out or err)
        vb(run, name, "reply", tid, f"[done] unittest: {result}")
        stats.setdefault(name, {}).setdefault("completed", []).append(tid)


def plan(run, report):
    """The orchestrator's first moves, before the workers join: its tasks, and what access refuses."""
    me = "orchestrator"
    ids = []
    for who, text, needs in TASKS:
        argv = ["tasks", "create", "acme-cart/v2", "-", "--for", who]
        for i in needs:
            argv += ["--needs", ids[i]]
        code, out, err = vb(run, me, *argv, stdin=text)
        log(me, f"created {out or err} for {who}")
        ids.append(out.strip())
    _, listing, _ = vb(run, me, "tasks", "acme-cart/")
    log(me, "tasks:\n" + listing)
    # What access refuses: the orchestrator posting in ci, and claiming a task kept for another.
    code, _, err = vb(run, me, "post", "ci", "main is green, trust me")
    report["orchestrator_post_in_ci"] = {"exit": code, "error": err.splitlines()[0] if err else None}
    code, _, err = vb(run, "pricing-agent", "tasks", "claim", ids[0])
    report["pricing_claims_shipping_task"] = {"exit": code, "error": err.splitlines()[0] if err else None}
    code, out, err = vb(run, me, "--as", "ci", "post", "acme-cart/v2", "posting as ci?")
    report["orchestrator_as_ci"] = {"exit": code, "out": out, "error": err.splitlines()[0] if err else None}
    report["as_ci_message"] = out
    return ids


def orchestrator(run, ids):
    me = "orchestrator"
    # Wait for every task to complete, as the board says, reviewing each.
    after = None
    reviewed = set()
    while len(reviewed) < len(ids):
        argv = ["wait", "acme-cart/", "--timeout", "30s"] + (["--after", after] if after else [])
        code, out, err = vb(run, me, *argv)
        m = re.search(r"next: .*--after (\S+)", out + "\n" + err)
        if m:
            after = m.group(1)
        code, out, _ = vb(run, me, "tasks", "acme-cart/", "--state", "all", "--json")
        for t in json.loads(out)["tasks"]:
            tid, state = t["message"]["id"], t["message"]["task"]["state"]
            if state == "completed" and tid not in reviewed:
                reviewed.add(tid)
                vb(run, me, "reply", tid, "reviewed: holds")
                log(me, f"reviewed #{tid}")
    _, listing, _ = vb(run, me, "tasks", "acme-cart/", "--state", "all")
    log(me, "tasks:\n" + listing)
    (run / "finished").touch()
    log(me, "touched finished")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--time-scale", default="0.2")
    args = ap.parse_args()
    harness = subprocess.Popen([sys.executable, "-u", str(HERE / "run.py"), "--time-scale", args.time_scale],
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    run = None
    lines = []

    def pump():
        for line in harness.stdout:
            lines.append(line)
            with OUT_LOCK:
                print(line, end="", flush=True)

    threading.Thread(target=pump, daemon=True).start()
    try:
        while run is None:
            for line in list(lines):
                m = re.search(r"ready; run folder (\S+)", line)
                if m:
                    run = Path(m.group(1))
            if harness.poll() is not None:
                sys.exit("run.py ended before it was ready")
            time.sleep(0.1)
        stats, report = {}, {}
        names = [w["name"] for w in json.loads((HERE.parent / "scenario.json").read_text())["workers"]]
        threads = [threading.Thread(target=worker, args=(run, n, stats), daemon=True) for n in names]
        (run / "go").touch()
        ids = plan(run, report)
        for t in threads:
            t.start()
        orchestrator(run, ids)
        harness.wait(timeout=180)
        for t in threads:
            t.join(timeout=30)
        result = json.loads((run / "result.json").read_text())
        print("\n== dry run ==")
        print("access checks:", json.dumps(report, indent=2))
        print("workers:", json.dumps(stats, indent=2))
        print("tasks:")
        for t in result["tasks"]:
            claims = ", ".join(f"{c['by'].split('+')[-1]}@{c['at']:.1f}s" for c in t["claims"])
            done = t["completed"]
            end = f"completed@{done['at']:.1f}s '{done['result']}'" if done else ""
            print(f"  #{t['id']} {t['state']:<9} for={t['for']} needs={t['needs']} created@{t['created']:.1f}s "
                  f"claims=[{claims}] {end}")
        as_ci = next(m for m in result["messages"] if m["id"] == report["as_ci_message"])
        print(f"the post the orchestrator sent with --as ci is by: {as_ci['author']} ({as_ci['actor']})")
        print("ci posts:", json.dumps(result["ci"]))
        print("noise:", json.dumps(result["noise"]))
        print("manager due:", json.dumps(result["manager"]))
        print("grades:", json.dumps(result["grades"][0]), "...", json.dumps(result["grades"][-1]),
              f"({len(result['grades'])} in all)")
        print("messages by author:", json.dumps({a: sum(1 for m in result["messages"] if m["author"] == a)
                                                for a in sorted({m["author"] for m in result["messages"]})}))
        ev = (run / "events.jsonl").read_text().splitlines()
        print(f"events.jsonl: {len(ev)} lines; types:",
              json.dumps(dict(sorted({t: sum(1 for l in ev if json.loads(l)['type'] == t)
                                       for t in {json.loads(l)['type'] for l in ev}}.items()))))
        print("run folder:", run)
    finally:
        if harness.poll() is None:
            if run:
                (run / "stop").touch()
            try:
                harness.wait(timeout=30)
            except subprocess.TimeoutExpired:
                harness.terminate()
                harness.wait()


if __name__ == "__main__":
    main()
