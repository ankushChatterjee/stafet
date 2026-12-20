"""Puts E14 runs side by side: `python3 compare.py <run folder>...`.

A folder named `e14-real-*` is a Stafet run (`e14_real`), `e14-board-*` a
board run (`board/run.py`). Times are seconds since `go`.
"""
import datetime, json, os, pathlib, sys

# What marks each manager change in what the orchestrator writes.
MARKS = {"SHIPCHANGE": ["7500"], "GIFT": ["gift"], "AKHI": ["HI", "4.5", "450"]}


def iso(at, go):
    return datetime.datetime.fromisoformat(at.replace("Z", "+00:00")).timestamp() - go


def stafet(run):
    d = json.loads((run / "result.json").read_text())
    go = os.path.getmtime(run / "go")
    s = d["status"]
    msgs = [dict(m, t=iso(m["at"], go)) for m in d["messages"]]
    events = [json.loads(l) for l in open(run / "events.jsonl") if l.strip()]
    tasks = {}
    for e in events:
        if not e["kind"].startswith("task."):
            continue
        t = tasks.setdefault(e["subject"], {"claims": [], "done": None})
        at = iso(e["at"], go)
        if e["kind"] == "task.created":
            t["created"] = at
        elif e["kind"] == "task.claimed":
            t["claims"].append((e["actor"].split(":")[-1], at))
        elif e["kind"] == "task.completed":
            t["done"] = at
    by_id = {m["id"]: m for m in msgs}
    for i, t in tasks.items():
        t["text"] = by_id.get(i, {}).get("text", "")
    work = s["joined"] or "swarms/"
    return {
        "kind": "stafet",
        "grades": [(p["t"], p["passed"], p["suite"]) for p in s["progress"]],
        "finished": next((float(x) for x in []), None),
        "end": max(p["t"] for p in s["progress"]),
        "msgs": [{"t": m["t"], "channel": m["channel"], "author": m["author"].split(":")[-1],
                  "root": m["thread"] is None, "text": m["text"]} for m in msgs],
        "work": work,
        "tasks": tasks,
        "states": [t["state"] for t in s["made"]],
        "ci": [(c["at"], c["title"]) for c in s["ci"]],
        "sent": [json.loads(l) for l in open(run / "sent.jsonl")] if (run / "sent.jsonl").exists() else [],
        "gemini": d["budget"].get("tokens_today") if isinstance(d["budget"], dict) else None,
        "feed": d["feed_items"],
    }


def board(run):
    d = json.loads((run / "result.json").read_text())
    short = lambda a: (a or "").split("+")[-1]
    tasks = {}
    for t in d["tasks"]:
        claims = t["claims"] if isinstance(t["claims"], list) else []
        done = t["completed"]["at"] if isinstance(t.get("completed"), dict) and "at" in t["completed"] else None
        if done is None:
            done = next((h["at"] for h in t.get("history", []) if isinstance(h, dict) and h.get("type") == "completed"), None)
        tasks[t["id"]] = {"created": t["created"], "claims": [(short(c["by"]), c["at"]) for c in claims],
                          "done": done, "text": t["text"]}
    return {
        "kind": "board",
        "grades": [(g["t"], g["passed"], g["suite"]) for g in d["grades"]],
        "end": d["ended"],
        "msgs": [{"t": m["at"], "channel": m["channel"], "author": short(m["actor"]) or m["author"],
                  "root": m["thread"] is None, "text": m["text"]} for m in d["messages"]],
        "work": "acme-cart/",
        "tasks": tasks,
        "states": [t["state"] for t in d["tasks"]],
        "ci": [(c["at"], c["text"]) for c in d["ci"]],
        "sent": [json.loads(l) for l in open(run / "sent.jsonl")] if (run / "sent.jsonl").exists() else [],
        "gemini": 0,
        "feed": [],
    }


def measure(r):
    g = r["grades"]
    first20 = next((t for t, p, _ in g if p == 20), None)
    dips = sum(1 for a, b in zip(g, g[1:]) if b[1] < a[1])
    red = [t for t, _, ok in g if not ok]
    roots = [m for m in r["msgs"] if m["root"] and m["channel"].startswith(r["work"].rstrip("/"))]
    others = [m for m in roots if m["author"] != "orchestrator"]
    outside = sorted({(m["channel"], m["author"]) for m in r["msgs"]
                      if m["author"] in ("orchestrator",) and not m["channel"].startswith(r["work"].rstrip("/"))})
    # Each change: when it was sent, when the orchestrator first wrote it
    # down (a task or a reply), and when a worker first claimed a task
    # that carries it.
    changes = {}
    for s in r["sent"]:
        if "key" not in s:
            continue
        k, at = s["key"], s["sent"]
        marks = MARKS[k]
        hit = lambda text: any(x.lower() in text.lower() for x in marks) if k != "AKHI" else ("HI" in text and ("4.5" in text or "450" in text))
        wrote = min((m["t"] for m in r["msgs"] if m["author"] == "orchestrator" and m["t"] >= at and hit(m["text"])), default=None)
        claimed = min((c[1] for t in r["tasks"].values() if hit(t["text"]) for c in t["claims"] if c[1] >= at), default=None)
        changes[k] = {"sent": at, "orchestrator": wrote and round(wrote - at), "claimed": claimed and round(claimed - at)}
    states = {}
    for s in r["states"]:
        states[s] = states.get(s, 0) + 1
    return {
        "first 20/20 (s)": first20 and round(first20),
        "end (s)": round(r["end"]),
        "final": f"{g[-1][1]}/20, suite {'ok' if g[-1][2] else 'red'}",
        "dips in score": dips,
        "grades with suite red": f"{len(red)} of {len(g)}",
        "tasks": states,
        "threads started in the work channel by others": len(others),
        "orchestrator posts outside it": outside,
        "ci posts": [f"{round(t)}s {x[:50]}" for t, x in r["ci"]],
        "changes (s after sent)": changes,
        "interventions": [s["intervention"] for s in r["sent"] if "intervention" in s],
        "gemini tokens": r["gemini"],
        "feed items to workers": sum(1 for f in r["feed"] if f["agent"] != "agent:orchestrator" and f["channel"] != "ops"),
    }


if __name__ == "__main__":
    out = {}
    for p in sys.argv[1:]:
        run = pathlib.Path(p)
        r = board(run) if "board" in run.name else stafet(run)
        out[run.name] = measure(r)
    print(json.dumps(out, indent=2, default=str))
