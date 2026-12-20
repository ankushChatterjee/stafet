"""README.md's Usage section, run as a doctest from the repository root."""
import doctest
import os
import re
import subprocess
import sys
import unittest

ROOT = os.environ.get("GRIDCALC_ROOT", os.getcwd())
PATH = os.path.join(ROOT, "README.md")


def readme():
    with open(PATH, encoding="utf-8") as f:
        return f.read()


def usage():
    text = readme()
    m = re.search(r"^## Usage\s*$(.*?)(?=^## |\Z)", text, re.M | re.S)
    return m.group(1) if m else ""


class TestReadme(unittest.TestCase):
    def test_has_usage_section(self):
        self.assertRegex(readme(), r"(?m)^## Usage\s*$")

    def test_usage_has_examples(self):
        examples = doctest.DocTestParser().get_examples(usage())
        self.assertGreaterEqual(len(examples), 3)

    def test_doctest_passes(self):
        env = dict(os.environ, PYTHONPATH=ROOT)
        r = subprocess.run([sys.executable, "-m", "doctest", "README.md"], cwd=ROOT, env=env,
                           capture_output=True, text=True, timeout=15)
        self.assertEqual(r.returncode, 0, r.stdout + r.stderr)
        self.assertGreater(len(doctest.DocTestParser().get_examples(readme())), 0)

    def test_uses_sheet(self):
        src = "\n".join(e.source for e in doctest.DocTestParser().get_examples(usage()))
        self.assertIn("from gridcalc.sheet import Sheet", src)
        self.assertRegex(src, r"\.get\(")

    def test_formula_with_function(self):
        src = "\n".join(e.source for e in doctest.DocTestParser().get_examples(usage()))
        self.assertRegex(src, r"\.set\([^\n]*=[^\n]*[A-Z]+\(")
