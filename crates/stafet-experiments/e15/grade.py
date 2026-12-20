"""Grades a gridcalc work dir against the hidden acceptance tests.

    python3 grade.py WORKDIR

Copies WORKDIR to a temp dir, puts the acceptance tests in it (under
_acceptance/, so the work dir's own tests/ are untouched), runs each area's
file in its own process with a 20 s timeout (all areas at once), and prints
one JSON line:

    {"passed": n, "total": m, "areas": {"refs": [passed, total], ...},
     "failing": [test ids], "suite_ok": bool, "doctest_ok": bool}

Totals come from the test files themselves (every test_* method of every
class), so an area whose module will not even import still counts all its
tests as failing. suite_ok: the work dir's own `python3 -m unittest discover
-s tests` passes. doctest_ok: `python3 -m doctest README.md` passes and the
README has at least one example.
"""
import ast
import concurrent.futures
import doctest
import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
ACCEPTANCE = HERE / "acceptance"
TIMEOUT = 20


def declared(path):
    """Test ids declared in a test file: module.Class.test_method."""
    mod = path.stem
    tree = ast.parse(path.read_text())
    ids = []
    for node in tree.body:
        if isinstance(node, ast.ClassDef):
            for f in node.body:
                if isinstance(f, ast.FunctionDef) and f.name.startswith("test"):
                    ids.append("%s.%s.%s" % (mod, node.name, f.name))
    return ids


def run_area(root, path):
    """In a child process: run one test file, print the ids that passed."""
    sys.path.insert(0, root)
    os.environ["GRIDCALC_ROOT"] = root
    os.chdir(root)
    suite = unittest.defaultTestLoader.discover(
        str(pathlib.Path(path).parent), pattern=pathlib.Path(path).name,
        top_level_dir=str(pathlib.Path(path).parent))
    passed = []

    class Result(unittest.TestResult):
        def addSuccess(self, test):
            super().addSuccess(test)
            passed.append(test.id())

    with open(os.devnull, "w") as null:
        saved = sys.stdout, sys.stderr
        sys.stdout = sys.stderr = null
        try:
            suite.run(Result())
        finally:
            sys.stdout, sys.stderr = saved
    print(json.dumps(passed))


def child(root, path):
    env = dict(os.environ, PYTHONPATH=root, GRIDCALC_ROOT=root, PYTHONDONTWRITEBYTECODE="1")
    try:
        r = subprocess.run([sys.executable, __file__, "--run-area", root, path], cwd=root,
                           env=env, capture_output=True, text=True, timeout=TIMEOUT)
        return set(json.loads(r.stdout.strip().splitlines()[-1])) if r.stdout.strip() else set()
    except (subprocess.TimeoutExpired, ValueError, IndexError):
        return set()


def own_suite(root):
    if not os.path.isdir(os.path.join(root, "tests")):
        return False
    env = dict(os.environ, PYTHONPATH=root, PYTHONDONTWRITEBYTECODE="1")
    try:
        r = subprocess.run([sys.executable, "-m", "unittest", "discover", "-s", "tests"],
                           cwd=root, env=env, capture_output=True, text=True, timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        return False
    return r.returncode == 0


def readme_doctest(root):
    path = os.path.join(root, "README.md")
    if not os.path.isfile(path):
        return False
    with open(path, encoding="utf-8") as f:
        if not doctest.DocTestParser().get_examples(f.read()):
            return False
    env = dict(os.environ, PYTHONPATH=root, PYTHONDONTWRITEBYTECODE="1")
    try:
        r = subprocess.run([sys.executable, "-m", "doctest", "README.md"], cwd=root, env=env,
                           capture_output=True, text=True, timeout=TIMEOUT)
    except subprocess.TimeoutExpired:
        return False
    return r.returncode == 0


def grade(workdir):
    with tempfile.TemporaryDirectory(prefix="gridcalc-grade-") as tmp:
        root = os.path.join(tmp, "work")
        shutil.copytree(workdir, root, symlinks=False,
                        ignore=shutil.ignore_patterns(".git", "__pycache__", "*.pyc", "_acceptance"))
        dest = pathlib.Path(root) / "_acceptance"
        dest.mkdir()
        files = sorted(ACCEPTANCE.glob("test_*.py"))
        for f in files:
            shutil.copy(f, dest / f.name)
        with concurrent.futures.ThreadPoolExecutor(max_workers=len(files) + 2) as pool:
            futs = {f: pool.submit(child, root, str(dest / f.name)) for f in files}
            suite = pool.submit(own_suite, root)
            doc = pool.submit(readme_doctest, root)
            areas, failing, passed, total = {}, [], 0, 0
            for f in files:
                ids = declared(f)
                ok = futs[f].result()
                n = sum(1 for i in ids if i in ok)
                areas[f.stem[len("test_"):]] = [n, len(ids)]
                failing += [i for i in ids if i not in ok]
                passed += n
                total += len(ids)
            return {"passed": passed, "total": total, "areas": areas, "failing": failing,
                    "suite_ok": suite.result(), "doctest_ok": doc.result()}


if __name__ == "__main__":
    if len(sys.argv) == 4 and sys.argv[1] == "--run-area":
        run_area(sys.argv[2], sys.argv[3])
    elif len(sys.argv) == 2 and os.path.isdir(sys.argv[1]):
        print(json.dumps(grade(sys.argv[1])))
    else:
        sys.exit("usage: python3 grade.py WORKDIR")
