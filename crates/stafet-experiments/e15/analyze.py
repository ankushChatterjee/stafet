"""Measures E15 runs: `python3 analyze.py <run folder>...` (see README.md).

A worker is busy from its claim to its task's end (S, H: the board's
events) or from `mark start` to `mark end` (N). Times are seconds after
`go`; the run ends when `finished` appears.
"""
import datetime, json, os, pathlib, sys

SLOTS = 8


def at(s, go):
    return datetime.datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp() - go


def intervals(run, go):
    """[(worker, piece, start, end)] for every piece a worker took."""
    out = []
    marks = run / "activity.jsonl"
    if marks.exists():
        open_ = {}
        for l in marks.read_text().splitlines():
            m = json.loads(l)
            k = (m["worker"], m["piece"])
            if m["what"] == "start":
                open_[k] = m["t"] - go
            elif k in open_:
                out.append((*k, open_.pop(k), m["t"] - go))
        out += [(*k, s, None) for k, s in open_.items()]
    ev = run / "events.jsonl"
    if ev.exists() and not out:
        held = {}
        for l in ev.read_text().splitlines():
            if not l.strip():
                continue
            e = json.loads(l)
            k, t = e["kind"], at(e["at"], go)
            if k == "task.claimed":
                held[e["subject"]] = (e["actor"].split(":")[-1], t)
            elif k in ("task.completed", "task.failed", "task.released", "task.expired",
                       "task.preempted", "task.canceled") and e["subject"] in held:
                w, s = held.pop(e["subject"])
                out.append((w, e["subject"], s, t))
        out += [(w, p, s, None) for p, (w, s) in held.items()]
    return out


def measure(run):
    go = os.path.getmtime(run / "go")
    fin = run / "finished"
    end = os.path.getmtime(fin) - go if fin.exists() else None
    st = json.loads((run / "status.json").read_text())
    grades = st["progress"]
    last = grades[-1]
    end = end or last["t"]
    total = last["total"] or 1
    iv = [(w, p, s, e if e is not None else end) for w, p, s, e in intervals(run, go)]

    def first(frac):
        return next((round(g["t"]) for g in grades if g["passed"] >= frac * total), None)

    # Concurrency, second by second, from the first start to the last end.
    lo = min((s for _, _, s, _ in iv), default=0)
    hi = max((e for _, _, _, e in iv), default=0)
    secs = [lo + i for i in range(int(hi - lo) + 1)]
    conc = [sum(1 for _, _, s, e in iv if s <= t < e) for t in secs]
    n = len(conc) or 1
    busy = sum(e - s for _, _, s, e in iv)

    # An area's passing count dropping between two grades.
    regressions = []
    for a, b in zip(grades, grades[1:]):
        for area, (p, _) in (a.get("areas") or {}).items():
            q = (b.get("areas") or {}).get(area, [p])[0]
            if q < p:
                regressions.append(f"{round(b['t'])}s {area} {p}->{q}")
    done_at = {}
    for g in grades:
        for area, (p, tot) in (g.get("areas") or {}).items():
            if p == tot and area not in done_at:
                done_at[area] = round(g["t"])

    msgs = json.loads((run / "result.json").read_text()).get("messages", []) \
        if (run / "result.json").exists() else []
    questions = [m for m in msgs if m.get("thread") and "orchestrator" not in m["author"]
                 and "?" in m["text"]]
    return {
        "mode": (run / "mode").read_text().strip() if (run / "mode").exists() else "?",
        "final": f"{last['passed']}/{total}",
        "t50": first(0.5), "t90": first(0.9), "t100": first(1.0),
        "finished": round(end),
        "pieces": len(iv),
        "workers used": len({w for w, *_ in iv}),
        "mean concurrency": round(sum(conc) / n, 2),
        "peak concurrency": max(conc, default=0),
        "overlap (>=2 busy)": round(sum(c >= 2 for c in conc) / n, 2),
        "serial (<=1 busy)": round(sum(c <= 1 for c in conc) / n, 2),
        "utilization": round(busy / (SLOTS * max(end, 1)), 2),
        "first start": round(lo),
        "regressions": regressions,
        "area done at": dict(sorted(done_at.items(), key=lambda kv: kv[1])),
        "questions in threads": len(questions),
    }


if __name__ == "__main__":
    out = {pathlib.Path(p).name: measure(pathlib.Path(p)) for p in sys.argv[1:]}
    print(json.dumps(out, indent=2))
