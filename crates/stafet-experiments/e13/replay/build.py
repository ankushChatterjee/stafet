"""Builds the E12 replay page from a run folder.

python3 build.py <run folder> [story.json]

story.json: {"title", "lede", "chapters": [{"t", "title", "body": [..]}],
"findings": [{"h", "items": [..]}], "method": [..]}, all plain text.

Reads the recorded event log (events.jsonl), result.json and the plan,
fetches each message's text from the run's board with the admin token,
and writes data.json and index.html beside this file."""
import json, os, pathlib, subprocess, sys
from datetime import datetime, timezone

here = pathlib.Path(__file__).resolve().parent
run = pathlib.Path(sys.argv[1]).expanduser()
story = json.loads(pathlib.Path(sys.argv[2]).read_text()) if len(sys.argv) > 2 else {}
chapters = story.get("chapters", [])
plan = json.loads((here.parent / "plan.json").read_text())


def ts(s):
    return datetime.fromisoformat(s.replace("Z", "+00:00")).timestamp()


t0 = os.stat(run / "go").st_mtime
ev = [json.loads(l) for l in open(run / "events.jsonl") if l.strip()]
res = json.loads((run / "result.json").read_text()) if (run / "result.json").exists() else {}
ranker = [json.loads(l) for l in open(run / "ranker.jsonl") if l.strip()]

env = dict(os.environ)
for l in open(run / "agents" / plan["lead"] / "env"):
    l = l.strip().removeprefix("export ")
    if l.startswith("STAFET_URL=") or l.startswith("PATH="):
        k, v = l.split("=", 1)
        env[k] = v.strip('"')
env["STAFET_TOKEN"] = (run / "admin.token").read_text().strip()
env["STAFET_HOME"] = str(run / "home-admin")

texts = {}


def text_of(mid):
    if mid not in texts:
        out = subprocess.run(["stafet", "--json", "read", mid], env=env, capture_output=True, text=True)
        try:
            ms = json.loads(out.stdout)["messages"]
            for m in ms:
                texts[m["id"]] = m
        except Exception:
            texts[mid] = None
    return texts.get(mid)


def rel(s):
    return round(ts(s) - t0, 2)


short = lambda p: (p or "").split(":", 1)[-1]
tasks, order, posts = {}, [], []
narr = []


def clip(text, n=150):
    text = " ".join(text.split())
    if len(text) <= n:
        return text
    cut = text[:n].rsplit(" ", 1)[0].rstrip(",;:(")
    return cut + "…"


def say(t, lane, kind, text, ref=None):
    narr.append({"t": t, "lane": lane, "kind": kind, "text": clip(text), "ref": ref})


for e in ev:
    k, s, at = e["kind"], e["subject"], e.get("at")
    if not at or ts(at) < t0 - 5:
        continue
    t = rel(at)
    a = short(e["actor"])
    d = e.get("data") or {}
    if k == "task.created":
        m = text_of(s) or {}
        tk = tasks.setdefault(s, {"id": s, "n": len(order) + 1, "author": a, "created": t,
                                  "assignee": short(d.get("assignee")), "text": m.get("text", ""),
                                  "offers": [], "claims": [], "passes": [], "returns": [], "done": None,
                                  "canceled": None, "amended": [], "needs": []})
        if s not in order:
            order.append(s)
        first = tk["text"].strip().splitlines()[0] if tk["text"].strip() else ""
        tk["title"] = first[:110]
        for_ = "" if tk["assignee"] == "open" else f" for {tk['assignee']}"
        say(t, a, "created", f"posts task {tk['n']}{for_}: {tk['title']}", s)
    elif k == "task.offered" and s in tasks:
        tk = tasks[s]
        offs = sorted(d.get("offers", []), key=lambda o: -o["score"])
        tk["offers"].append({"t": t, "by": d.get("by"), "offers": [{"agent": short(o["agent"]), "score": round(o["score"], 3), "wave": o.get("wave", 1)} for o in offs]})
        w1 = [o for o in offs if o.get("wave", 1) == 1]
        if w1:
            who = ", ".join("%s (%.2f)" % (short(o["agent"]), o["score"]) for o in w1)
            say(t, "board", "offered", f"Gemini offers task {tk['n']} to {who}", s)
        else:
            say(t, "board", "offered", f"Gemini finds no agent for task {tk['n']}", s)
    elif k == "task.claimed" and s in tasks:
        tasks[s]["claims"].append({"agent": a, "t": t})
        say(t, a, "claimed", f"claims task {tasks[s]['n']}", s)
    elif k == "task.passed" and s in tasks:
        tasks[s]["passes"].append({"agent": a, "t": t, "reason": d.get("reason") or d.get("text")})
        say(t, a, "passed", f"passes task {tasks[s]['n']}" + (f": {d.get('reason') or d.get('text')}" if d.get("reason") or d.get("text") else ""), s)
    elif k == "task.completed" and s in tasks:
        tk = tasks[s]
        full = None
        out = subprocess.run(["stafet", "--json", "task", "show", s], env=env, capture_output=True, text=True)
        try:
            j = json.loads(out.stdout)
            j = j.get("task", j)
            full = (j.get("outcome") or {}).get("text")
            tk["needs"] = j.get("needs") or []
        except Exception:
            pass
        tk["done"] = {"t": t, "by": a, "text": full or d.get("text", "")}
        say(t, a, "completed", f"completes task {tk['n']}", s)
    elif k in ("task.returned", "task.blocked") and s in tasks:
        tasks[s]["returns"].append({"t": t, "kind": k, "text": d.get("text") or d.get("reason")})
        say(t, "board", "returned", f"task {tasks[s]['n']} comes back: {d.get('text') or d.get('reason') or 'returned'}", s)
    elif k == "task.canceled" and s in tasks:
        tasks[s]["canceled"] = {"t": t, "by": a}
        say(t, a, "canceled", f"cancels task {tasks[s]['n']}", s)
    elif k == "task.amended" and s in tasks:
        tasks[s]["amended"].append({"t": t, "by": a})
        say(t, a, "amended", f"amends the result of task {tasks[s]['n']}", s)
    elif k == "message.posted":
        m = text_of(s)
        if not m or m.get("task"):
            continue
        is_reply = d.get("thread") and d.get("thread") != s
        th = d.get("thread")
        if is_reply and th in tasks:
            # a task's own replies: results and notes in its thread
            if m.get("data") and isinstance(m["data"], dict) and m["data"].get("action"):
                continue
            posts.append({"id": s, "t": t, "author": a, "channel": e["channel"], "text": m["text"], "reply_to": tasks[th]["n"], "routed": []})
            say(t, a, "reply", f"writes in task {tasks[th]['n']}'s thread: {m['text']}", s)
            continue
        posts.append({"id": s, "t": t, "author": a, "channel": e["channel"], "text": m["text"], "reply_to": None, "routed": []})
        say(t, a, "post", f"posts in #{e['channel']}: {m['text']}", s)

for f in res.get("feed_items", []):
    for p in posts:
        if p["id"] == f["item"]:
            p["routed"].append({"agent": short(f["agent"]), "score": round(f["score"], 3), "kind": f["kind"],
                                "t": rel(f["at"]) if f.get("at") else None,
                                "read": rel(f["read_at"]) if f.get("read_at") else None})
for p in posts:
    for r in p["routed"]:
        if r["t"] is not None and p["reply_to"] is None:
            say(r["t"], r["agent"], "delivered", f"gets {p['author']}'s post in its feed (score {r['score']:.2f})", p["id"])
        if r["read"] is not None and p["reply_to"] is None:
            say(r["read"], r["agent"], "read", f"reads {p['author']}'s post", p["id"])
    if p["reply_to"] is None and p["t"] is not None and not any(r for r in p["routed"]) and p["author"] in [short(x) for x in plan["people"]]:
        say(p["t"] + 1.5, "board", "nobody", f"Gemini routes {p['author']}'s post to nobody", p["id"])

narr.sort(key=lambda n: n["t"])
progress = (res.get("status") or {}).get("progress") or []
if not progress and (run / "status.json").exists():
    progress = json.loads((run / "status.json").read_text()).get("progress", [])
end = max([n["t"] for n in narr] + [p["t"] for p in progress] + [1])
finished_at = os.stat(run / "finished").st_mtime - t0 if (run / "finished").exists() else end
end = max(end, finished_at)

lanes = []
for a in plan["agents"]:
    n = a["name"]
    lanes.append({"name": n, "role": "orchestrator" if n == plan["lead"] else ("worker" if a["real"] else "decoy"),
                  "model": "Sonnet" if n == plan["lead"] else ("Haiku" if a["real"] else "no model"), "about": a["about"]})
gem = [r for r in ranker if r.get("tokens")]
data = {
    "end": round(end + 5, 1),
    "lanes": lanes,
    "people": [short(p) for p in plan["people"]],
    "tasks": [tasks[i] for i in order],
    "posts": posts,
    "narr": narr,
    "progress": progress,
    "chapters": chapters,
    "gemini": {"tokens": sum(r["tokens"] for r in gem), "calls": len(gem),
               "ms": sorted(r["ms"] for r in gem)},
    "finished": (run / "finished").exists(),
    "finishedAt": round(finished_at, 1),
}
(here / "data.json").write_text(json.dumps(data, indent=1, ensure_ascii=False))
import html
e = lambda t: html.escape(t, quote=True)
tpl = (here / "template.html").read_text()
findings = "".join(
    f"<div><h2>{e(f['h'])}</h2><ul class=\"plain\">" + "".join(f"<li>{e(i)}</li>" for i in f["items"]) + "</ul></div>"
    for f in story.get("findings", []))
method = "".join(f"<p>{e(m)}</p>" for m in story.get("method", []))
blob = json.dumps(data, ensure_ascii=False).replace("</", "<\\/")
out = (tpl.replace("__EXP__", e(story.get("exp", here.parent.name.upper())))
       .replace("__TITLE__", e(story.get("title", "Orchestration run replay")))
       .replace("__LEDE__", e(story.get("lede", "")))
       .replace("__FINDINGS__", findings).replace("__METHOD__", method)
       .replace("/*DATA*/null", blob))
(here / "index.html").write_text(out)
print(f"tasks {len(order)}  posts {len(posts)}  events {len(narr)}  end {end:.0f}s")
