"""Writes the agents' prompts into an E15 run folder.

`python3 render.py <run folder> N|S|H`: the orchestrator's prompt and the
worker prompt now; for S, each pool worker's once `joined` names the swarm
(run it again then).
"""
import json, os, pathlib, shutil, stat, sys

here = pathlib.Path(__file__).resolve().parent
run = pathlib.Path(sys.argv[1]).resolve()
mode = sys.argv[2]
assert mode in ("N", "S", "H"), mode
sc = json.loads((here / "scenario.json").read_text())
skills = here.parents[2] / "skills"
roster = "\n".join(f"- `agent:{w['name']}`: {w['about']}" for w in sc["workers"])
joined = run / "joined"
swarm = joined.read_text().strip() if joined.exists() else None
(run / "mode").write_text(mode)


def render(t, **v):
    for k, x in v.items():
        t = t.replace("{{" + k + "}}", x)
    assert "{{" not in t, t[t.index("{{"):][:40]
    return t


o = sc["orchestrator"]
block = render((here / f"prompts/mode-{mode}.md").read_text(), RUN=str(run),
               NAME=o["name"], WORKERS=roster, SKILLS=str(skills))
(run / "agents" / o["name"] / "prompt.md").write_text(render(
    (here / "prompts/orchestrator.md").read_text(), RUN=str(run), NAME=o["name"],
    MODE=block))
print("orchestrator")
(run / "prompts").mkdir(exist_ok=True)
if mode in ("N", "H"):
    (run / "prompts/worker.md").write_text(
        render((here / f"prompts/worker-{mode}.md").read_text(), RUN=str(run)))
    print("worker")
mark = run / "mark"
shutil.copy(here / "mark", mark)
mark.chmod(mark.stat().st_mode | stat.S_IXUSR)
if mode == "S" and swarm:
    for w in sc["workers"]:
        (run / "agents" / w["name"] / "prompt.md").write_text(render(
            (here / "prompts/worker-S.md").read_text(), RUN=str(run), NAME=w["name"],
            SWARM=swarm))
        print(w["name"])
