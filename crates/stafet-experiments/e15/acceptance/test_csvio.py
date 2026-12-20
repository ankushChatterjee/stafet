import os
import tempfile
import unittest


class TestCsvio(unittest.TestCase):
    def test_loads_places_cells(self):
        from gridcalc.csvio import loads_csv
        s = loads_csv("1,hello\n,3.5\n")
        self.assertEqual(s.get("A1"), 1.0)
        self.assertEqual(s.get("B1"), "hello")
        self.assertIsNone(s.get("A2"))
        self.assertEqual(s.get("B2"), 3.5)

    def test_loads_formulas(self):
        from gridcalc.csvio import loads_csv
        s = loads_csv("2,=A1*10\n=B1+A1,\n")
        self.assertEqual(s.get("B1"), 20.0)
        self.assertEqual(s.get("A2"), 22.0)

    def test_quoted_fields(self):
        from gridcalc.csvio import loads_csv
        s = loads_csv('"a, b","say ""x"""\n')
        self.assertEqual(s.get("A1"), "a, b")
        self.assertEqual(s.get("B1"), 'say "x"')

    def test_dumps_computed_values(self):
        from gridcalc.csvio import loads_csv, dumps_csv
        self.assertEqual(dumps_csv(loads_csv("1,=A1*2\nx\n")), "1,2\nx,\n")
        self.assertEqual(dumps_csv(loads_csv(",,\n,,=1/3\n")), ",,\n,,0.3333333333\n")

    def test_dumps_quotes_and_errors(self):
        from gridcalc.csvio import dumps_csv
        from gridcalc.sheet import Sheet
        s = Sheet()
        s.set("A1", "a,b")
        s.set("B1", "=1/0")
        s.set("A2", "true")
        self.assertEqual(dumps_csv(s), '"a,b",#DIV/0!\nTRUE,\n')
        self.assertEqual(dumps_csv(Sheet()), "")

    def test_file_roundtrip(self):
        from gridcalc.csvio import load_csv, save_csv
        with tempfile.TemporaryDirectory() as d:
            src, out = os.path.join(d, "in.csv"), os.path.join(d, "out.csv")
            with open(src, "w", newline="") as f:
                f.write("3,4\n=A1+B1,=A2/2\n")
            save_csv(load_csv(src), out)
            with open(out, newline="") as f:
                self.assertEqual(f.read(), "3,4\n7,3.5\n")
