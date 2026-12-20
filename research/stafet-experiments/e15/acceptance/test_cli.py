"""Runs `python3 -m gridcalc` as a subprocess from the repository root."""
import os
import subprocess
import sys
import tempfile
import unittest

ROOT = os.environ.get("GRIDCALC_ROOT", os.getcwd())
CSV = "10,20\n=A1+B1,=A2*2\n=1/0,label\n"


def run(*args):
    env = dict(os.environ, PYTHONPATH=ROOT)
    return subprocess.run([sys.executable, "-m", "gridcalc", *args], cwd=ROOT, env=env,
                          capture_output=True, text=True, timeout=15)


class TestCli(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.path = os.path.join(self.dir.name, "s.csv")
        with open(self.path, "w", newline="") as f:
            f.write(CSV)

    def tearDown(self):
        self.dir.cleanup()

    def test_summary(self):
        r = run(self.path)
        self.assertEqual((r.returncode, r.stdout), (0, "6 cells, 3 formulas, 1 errors\n"))

    def test_cell(self):
        r = run(self.path, "--cell", "b2")
        self.assertEqual((r.returncode, r.stdout), (0, "60\n"))
        self.assertEqual(run(self.path, "--cell", "A3").stdout, "#DIV/0!\n")
        self.assertEqual(run(self.path, "--cell", "Z9").stdout, "\n")

    def test_print(self):
        r = run(self.path, "--print")
        self.assertEqual((r.returncode, r.stdout), (0, "10,20\n30,60\n#DIV/0!,label\n"))

    def test_cell_then_print(self):
        r = run(self.path, "--print", "--cell", "A2")
        self.assertEqual(r.stdout, "30\n10,20\n30,60\n#DIV/0!,label\n")

    def test_missing_file(self):
        missing = os.path.join(self.dir.name, "nope.csv")
        r = run(missing)
        self.assertEqual((r.returncode, r.stdout), (1, ""))
        self.assertEqual(r.stderr, "error: cannot read %s\n" % missing)

    def test_bad_cell(self):
        r = run(self.path, "--cell", "A0")
        self.assertEqual((r.returncode, r.stdout, r.stderr), (2, "", "error: bad cell reference: A0\n"))

    def test_main_returns_code(self):
        from gridcalc.cli import main
        import contextlib
        import io
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            code = main([self.path, "--cell", "B1"])
        self.assertEqual((code, buf.getvalue()), (0, "20\n"))
