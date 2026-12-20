"""Writes each Stafet agent's prompt into an e14_real run folder.

`python3 render.py <run folder>`: the orchestrator's prompt now, and each
worker's once `joined` names the swarm (run it again then).
"""
import json, pathlib, sys

here = pathlib.Path(__file__).resolve().parent
run = pathlib.Path(sys.argv[1]).resolve()
sc = json.loads((here / "scenario.json").read_text())
skills = here.parents[2] / "skills"
roster = "\n".join(f"- `agent:{w['name']}`: {w['about']}" for w in sc["workers"])
joined = run / "joined"
swarm = joined.read_text().strip() if joined.exists() else None


def render(t, **v):
    for k, x in v.items():
        t = t.replace("{{" + k + "}}", x)
    assert "{{" not in t, t[t.index("{{"):][:40]
    return t


o = sc["orchestrator"]
(run / "agents" / o["name"] / "prompt.md").write_text(render(
    (here / "prompts/orchestrator.md").read_text(), RUN=str(run), NAME=o["name"],
    ABOUT=o["about"], WORKERS=roster, SKILLS=str(skills)))
print("orchestrator")
if swarm:
    for w in sc["workers"]:
        (run / "agents" / w["name"] / "prompt.md").write_text(render(
            (here / "prompts/worker.md").read_text(), RUN=str(run), NAME=w["name"],
            ABOUT=w["about"], SWARM=swarm))
        print(w["name"])
