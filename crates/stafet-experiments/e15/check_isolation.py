"""Checks that each area's hidden tests pass with only that area's modules
and their dependencies (DAG.md) on top of the starter.

    python3 check_isolation.py

For each area: starter + those modules from reference/ (with a
functions/__init__.py importing only the function modules present), graded
with grade.py's per-area runner. Prints one line per area and exits 1 if any
area falls short.
"""
import os
import pathlib
import shutil
import sys
import tempfile

import grade

HERE = pathlib.Path(__file__).resolve().parent
STARTER = HERE / "gridcalc"
REFERENCE = HERE / "reference"

# Module (path under gridcalc/, or README.md) -> modules it needs.
NEEDS = {
    "refs.py": [],
    "lexer.py": ["refs.py"],
    "nodes.py": [],
    "parser.py": ["lexer.py", "nodes.py", "refs.py"],
    "evaluator.py": ["nodes.py", "refs.py"],
    "deps.py": ["nodes.py", "refs.py"],
    "sheet.py": ["parser.py", "evaluator.py", "deps.py", "refs.py"],
    "format.py": [],
    "csvio.py": ["sheet.py", "format.py", "refs.py"],
    "cli.py": ["csvio.py", "format.py", "refs.py"],
    "__main__.py": ["cli.py"],
    "functions/math.py": [], "functions/stats.py": [], "functions/logic.py": [],
    "functions/text.py": [], "functions/lookup.py": [], "functions/conditional.py": [],
    "functions/dates.py": [],
    # The reference README's example uses SUM and IF.
    "README.md": ["sheet.py", "functions/math.py", "functions/logic.py"],
}

FUNCS = ["math", "stats", "logic", "text", "lookup", "conditional", "dates"]

# Area -> the modules its tests are about.
AREAS = {
    "refs": ["refs.py"], "lexer": ["lexer.py"], "parser": ["parser.py"],
    "evaluator": ["evaluator.py"], "deps": ["deps.py"], "sheet": ["sheet.py"],
    "format": ["format.py"], "csvio": ["csvio.py"], "cli": ["cli.py", "__main__.py"],
    "readme": ["README.md"],
    "integration": ["sheet.py"] + ["functions/%s.py" % f for f in FUNCS],
}
AREAS.update({f: ["functions/%s.py" % f] for f in FUNCS})


def closure(mods):
    out, todo = set(), list(mods)
    while todo:
        m = todo.pop()
        if m not in out:
            out.add(m)
            todo += NEEDS[m]
    return out


def build(dest, mods):
    shutil.copytree(STARTER, dest, ignore=shutil.ignore_patterns("__pycache__"))
    for m in mods:
        src = REFERENCE / m if m == "README.md" else REFERENCE / "gridcalc" / m
        dst = dest / m if m == "README.md" else dest / "gridcalc" / m
        shutil.copy(src, dst)
    init = dest / "gridcalc" / "functions" / "__init__.py"
    lines = [l for l in init.read_text().splitlines()]
    for f in FUNCS:
        if "functions/%s.py" % f in mods:
            lines.append("from gridcalc.functions import %s  # noqa: F401,E402" % f)
    init.write_text("\n".join(lines) + "\n")


def main():
    bad = 0
    with tempfile.TemporaryDirectory(prefix="gridcalc-iso-") as tmp:
        for area in sorted(AREAS):
            mods = closure(AREAS[area])
            root = pathlib.Path(tmp) / area
            build(root, mods)
            test = HERE / "acceptance" / ("test_%s.py" % area)
            dest = root / "_acceptance"
            dest.mkdir()
            shutil.copy(test, dest / test.name)
            ids = grade.declared(test)
            ok = grade.child(str(root), str(dest / test.name))
            n = sum(1 for i in ids if i in ok)
            bad += n != len(ids)
            print("%-12s %2d/%-2d  %s" % (area, n, len(ids), " ".join(sorted(m.replace("functions/", "f/") for m in mods))))
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
