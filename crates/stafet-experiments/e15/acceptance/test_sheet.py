"""Sheet tests use operators only, no functions."""
import unittest


def sheet(**cells):
    from gridcalc.sheet import Sheet
    s = Sheet()
    for ref, raw in cells.items():
        s.set(ref, raw)
    return s


class TestSheet(unittest.TestCase):
    def test_raw_classification(self):
        s = sheet(A1=" 42 ", A2="hello ", A3="true", A4="1e3", A5="12abc")
        self.assertEqual(s.get("A1"), 42.0)
        self.assertEqual(s.get("A2"), "hello ")
        self.assertIs(s.get("A3"), True)
        self.assertEqual(s.get("A4"), 1000.0)
        self.assertEqual(s.get("A5"), "12abc")
        self.assertIsNone(s.get("Z99"))

    def test_formula_and_python_values(self):
        s = sheet(A1=5, A2=2.5, A3="=A1*A2+1")
        self.assertEqual(s.get("A3"), 13.5)
        self.assertIsInstance(s.get("A1"), float)
        self.assertEqual(s.raw("A3"), "=A1*A2+1")

    def test_recalculates_dependents(self):
        s = sheet(A1="1", B1="=A1+1", C1="=B1*10", D1="=C1&\"!\"")
        self.assertEqual(s.get("D1"), "20!")
        s.set("a1", "4")
        self.assertEqual((s.get("B1"), s.get("C1"), s.get("D1")), (5.0, 50.0, "50!"))

    def test_formula_set_before_its_inputs(self):
        s = sheet(C1="=A1+B1")
        self.assertEqual(s.get("C1"), 0.0)
        s.set("A1", "2")
        s.set("$B$1", "3")
        self.assertEqual(s.get("C1"), 5.0)

    def test_empty_and_range_results(self):
        from gridcalc.values import VALUE
        s = sheet(A1="=B9", A2="=B1:B2", A3="=1/0")
        self.assertEqual(s.get("A1"), 0.0)
        self.assertEqual(s.get("A2"), VALUE)
        self.assertEqual(str(s.get("A3")), "#DIV/0!")

    def test_cycles(self):
        from gridcalc.values import CIRC
        s = sheet(A1="=B1", B1="=A1+1", C1="=C1", D1="=A1*2", E1="7")
        self.assertEqual((s.get("A1"), s.get("B1"), s.get("C1"), s.get("D1")),
                         (CIRC, CIRC, CIRC, CIRC))
        self.assertEqual(s.get("E1"), 7.0)
        s.set("A1", "3")
        self.assertEqual((s.get("B1"), s.get("D1")), (4.0, 6.0))

    def test_clear_and_refs(self):
        s = sheet(B2="x", A1="1", C1="=A1", A2="y")
        self.assertEqual(s.refs(), ["A1", "C1", "A2", "B2"])
        s.set("A1", "")
        s.set("B2", None)
        self.assertEqual(s.refs(), ["C1", "A2"])
        self.assertEqual(s.get("C1"), 0.0)

    def test_bad_formula_raises_and_keeps_sheet(self):
        from gridcalc.refs import RefError
        from gridcalc.values import FormulaError
        s = sheet(A1="5")
        with self.assertRaises(FormulaError):
            s.set("A1", "=1+")
        self.assertEqual(s.get("A1"), 5.0)
        with self.assertRaises(RefError):
            s.set("A0", "1")
