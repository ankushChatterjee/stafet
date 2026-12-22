#!/usr/bin/env python3
"""E19's tables, from the raw results: mean and 95% interval over runs.

    python3 e19/summary.py [RESULTS_DIR]
"""

import json
import math
import re
import sys
from collections import defaultdict
from pathlib import Path

DIR = Path(sys.argv[1]) if len(sys.argv) > 1 else Path(__file__).parent / "results"
T = [12.706, 4.303, 3.182, 2.776, 2.571, 2.447, 2.365, 2.306, 2.262, 2.228,
     2.201, 2.179, 2.160, 2.145, 2.131, 2.120, 2.110, 2.101, 2.093, 2.086]


def ci(xs):
    xs = [x for x in xs if x is not None and not math.isnan(x)]
    n = len(xs)
    if n == 0:
        return (math.nan, math.nan, 0)
    m = sum(xs) / n
    if n == 1:
        return (m, math.nan, 1)
    sd = math.sqrt(sum((x - m) ** 2 for x in xs) / (n - 1))
    return (m, (T[n - 2] if n - 2 < len(T) else 1.96) * sd / math.sqrt(n), n)


def show(xs, scale=1.0, d=2):
    m, h, n = ci([None if x is None else x * scale for x in xs])
    return f"{m:,.{d}f} ± {h:,.{d}f} (n={n})" if n > 1 else f"{m:,.{d}f} (n={n})"


def load(pattern):
    out = []
    for f in sorted(DIR.glob("*.json")):
        m = re.fullmatch(pattern, f.name)
        if m:
            out.append((m.groups(), json.loads(f.read_text())))
    return out


def title(s):
    print(f"\n## {s}\n")


def claims():
    title("L1, L2: claims (ms; completions a second)")
    rows = defaultdict(list)
    for (who,), d in load(r"e3-claims-(main|new)-(?:near\d+-)?r\d+\.json"):
        for r in d["rates"]:
            rows[(r["rate"], who)] += r["each"]
    for (_,), d in load(r"e3-claims-(new-c2)\.json"):
        for r in d["rates"]:
            rows[(r["rate"], "new, two copies")] += r["each"]
    for (rate, who), v in sorted(rows.items()):
        print(f"{rate:>5} {who:<16} p50 {show([x['p50'] for x in v], 1e3)}  p99 {show([x['p99'] for x in v], 1e3)}"
              f"  done/s {show([x['per_s'] for x in v], 1, 1)}  errors {sum(x['errors'] for x in v)}")


def aged():
    title("100 a second on a fresh board, and again after 400 a second (ms)")
    rows = defaultdict(list)
    for (who,), d in load(r"e3-claims-(main|new)-aged-r\d+\.json"):
        for r in d["rates"]:
            if r["rate"] == 100:
                rows[(who, "before")].append(r["each"][0])
                # A sweep stops at saturation, so some have no second one.
                rows[(who, "after")] += r["each"][1:]
    for k, v in rows.items():
        print(*k, f"p50 {show([x['p50'] for x in v], 1e3)}  p99 {show([x['p99'] for x in v], 1e3)}")


def delay():
    title("L4: post to stream (ms)")
    rows = defaultdict(list)
    for (who,), d in load(r"e3-delay-(main|new)-r\d+\.json"):
        rows[who] += d["each"]
    for who, v in rows.items():
        print(f"{who:<5} p50 {show([x['p50'] for x in v], 1e3)}  p99 {show([x['p99'] for x in v], 1e3)}"
              f"  received {[x['received'] for x in v]}")


def paired(new, old):
    """Differences by run, for runs both have."""
    return [new[r] - old[r] for r in new if r in old]


def ops():
    title("M4: one request at a time, median ms")
    by = defaultdict(lambda: defaultdict(dict))
    for (who, run), d in load(r"e19-ops-(main|new)-(\d+)\.json"):
        for step, v in d["steps"].items():
            by[step][who][run] = v["p50"]
    for step, w in by.items():
        print(f"{step:<9} main {show(list(w['main'].values()), 1e3)}  new {show(list(w['new'].values()), 1e3)}"
              f"  difference {show(paired(w['new'], w['main']), 1e3)}")


def renew():
    title("R: renewals, 30 s lease")
    rows = defaultdict(list)
    for (who, n, _), d in load(r"e19-renew-(main|new)-(\d+)-(\d+)\.json"):
        rows[(int(n), who)].append(d)
    for (n, who), v in sorted(rows.items()):
        print(f"{n:>5} {who:<5} rate/s {show([x['renewals_per_s'] for x in v], 1, 1)}"
              f"  p50 {show([x['latency']['p50'] for x in v], 1e3)}  p99 {show([x['latency']['p99'] for x in v], 1e3)}"
              f"  server {show([x['server_cpu_pct'] for x in v], 1, 1)}%  pg {show([x['pg_cpu_pct'] for x in v], 1, 1)}%"
              f"  xacts/s {show([x['pg_xacts_per_s'] for x in v], 1, 0)}  refused {sum(x['refused'] for x in v)}")


def idle():
    title("L3: idle listeners")
    rows = defaultdict(list)
    for (who, kind, n, _), d in load(r"e3-idle-(main|new)-(claims|streams)-(\d+)(-r\d+)?\.json"):
        rows[(kind, int(n), who)].append(d)
    for k, v in sorted(rows.items()):
        print(k, f"server {show([x['server_cpu_pct'] for x in v], 1, 1)}%  {show([x['server_rss_mb'] for x in v], 1, 0)} MB"
              f"  pg {show([x['pg_cpu_pct'] for x in v], 1, 1)}%  xacts/s {show([x['pg_xacts_per_s'] for x in v], 1, 0)}"
              f"  conns {max(x['pg_connections_max'] for x in v)}  failures {sum(x['failures'] for x in v)}")


def overload():
    title("L5, L6")
    for (which,), d in load(r"e3-overload-(new|new-stall)\.json"):
        for x in d["each"]:
            print(which, json.dumps(x))
    rows = defaultdict(list)
    for (who, _), d in load(r"e3-big-(main|new)(-r\d+)?\.json"):
        rows[who + (" (alternated)" if _ else "")] += d["each"]
    for who, each in rows.items():
        d = {"each": each}
        print("big", who, "p50", show([x["p50"] for x in d["each"]], 1e3), "p99", show([x["p99"] for x in d["each"]], 1e3))


def arms(part):
    title(f"{part}: each arm against its reference, one at a time (median ms); then at a fixed rate")
    diff = defaultdict(lambda: defaultdict(list))
    rates = defaultdict(lambda: defaultdict(list))
    for (_,), d in load(rf"e19-{part}-new-(\d+)\.json"):
        for name, a in d["arms"].items():
            for step, v in a["steps"].items():
                diff[name][step].append(v["p50"] - a["reference"][step]["p50"])
            for r, v in a["rates"].items():
                rates[name][int(r)].append(v)
    key = lambda n: [int(x) if x.isdigit() else x for x in n.split("-")]
    for name in sorted(diff, key=key):
        print(f"{name:<22}", "  ".join(f"{s} +{show(diff[name][s], 1e3)}" for s in ("claim", "renew", "create", "complete", "post")))
    for name in sorted(rates, key=key):
        for r, v in sorted(rates[name].items()):
            print(f"{name:<22} {r:>5}/s p50 {show([x['p50'] for x in v], 1e3)}  p99 {show([x['p99'] for x in v], 1e3)}"
                  f"  done/s {show([x['per_s'] for x in v], 1, 1)}  errors {sum(x['errors'] for x in v)}")


def can():
    title("P5: POST /can (ms)")
    rows = defaultdict(list)
    for (_,), d in load(r"e19-can-new-(\d+)\.json"):
        for n, v in d["policies"].items():
            rows[int(n)].append(v)
    for n, v in sorted(rows.items()):
        print(f"{n:>4} policies  p50 {show([x['p50'] for x in v], 1e3)}  p99 {show([x['p99'] for x in v], 1e3)}")


def rights():
    title("A: a person and their agent (ms)")
    runs = [d["requests"] for _, d in load(r"e19-rights-new-(\d+)\.json")]
    for what in ("post", "feed", "read 50"):
        for p in ("p50", "p99"):
            a = [r[f"{what} by agent"][p] for r in runs]
            b = [r[f"{what} by person"][p] for r in runs]
            print(f"{what:<8} {p}  person {show(b, 1e3)}  agent {show(a, 1e3)}"
                  f"  difference {show([x - y for x, y in zip(a, b)], 1e3)}")


def forbid():
    title("B: a forbid while agents work")
    for (run,), d in load(r"e19-forbid-new-(\d+)\.json"):
        print(run, {k: v for k, v in d.items() if k not in ("example", "at", "run", "seconds", "load_average")})
    last = [d["ended_after_s"]["max"] for _, d in load(r"e19-forbid-new-(\d+)\.json")]
    print("last claim ended after", show(last), "s; worst", max(last, default=math.nan))


def path():
    title("W: the whole path (ms)")
    rows = defaultdict(list)
    for (c, _), d in load(r"e19-path-c(\d)-(\d+)\.json"):
        for r, v in d["rates"].items():
            rows[(int(c), int(r))].append(v)
    bad = ("lost", "run_or_completed_twice", "webhooks_missing", "webhooks_repeated", "webhooks_badly_signed")
    for (c, r), v in sorted(rows.items()):
        print(f"copies {c} {r:>4}/s  done/s {show([x['completed_per_s'] for x in v], 1, 1)}"
              f"  to done p50 {show([x['post_to_done']['p50'] for x in v], 1e3, 1)} p99 {show([x['post_to_done']['p99'] for x in v], 1e3, 1)}"
              f"  out p50 {show([x['webhook_out']['p50'] for x in v], 1e3, 1)} p99 {show([x['webhook_out']['p99'] for x in v], 1e3, 1)}"
              f"  delivered {sum(x['delivered'] for x in v)} tasks {sum(x['tasks'] for x in v)}"
              f"  bad {[sum(x[b] for x in v) for b in bad]}")


def faults():
    title("F: faults")
    for (seed,), d in load(r"e2-seed(\d)\.json"):
        r = d["report"]
        print(seed, "faults", sum(d["faults"].values()), d["faults"], "states", r["states"], "attempts",
              r["ledger"]["attempts_started"], "refused", r["ledger"]["writes_refused"], "webhooks", r["webhooks"],
              "settled", r["settled_after_s"], r["verdicts"])


def background():
    f = DIR / "background.tsv"
    if not f.exists():
        return
    title("The other programs' CPU (% of one core)")
    xs = sorted(float(l.split("\t")[2]) for l in f.read_text().splitlines() if l.count("\t") == 2)
    q = lambda p: xs[min(len(xs) - 1, int(p * len(xs)))]
    print(f"samples {len(xs)}  min {xs[0]}  p10 {q(.1)}  median {q(.5)}  p90 {q(.9)}  max {xs[-1]}")


if __name__ == "__main__":
    for part in (claims, aged, delay, ops, renew, idle, overload, lambda: arms("policies"), lambda: arms("depth"),
                 can, forbid, rights, path, faults, background):
        part()
