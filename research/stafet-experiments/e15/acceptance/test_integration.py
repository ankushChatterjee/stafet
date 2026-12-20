"""Several areas at once, through Sheet."""
import unittest


def sheet(rows):
    """rows: list of lists of raw cell text, A1 at rows[0][0]."""
    from gridcalc.refs import format_ref
    from gridcalc.sheet import Sheet
    s = Sheet()
    for r, row in enumerate(rows):
        for c, raw in enumerate(row):
            if raw is not None:
                s.set(format_ref(c, r), raw)
    return s


BUDGET = [
    ["item", "category", "amount", "rate"],
    ["rent", "home", "1200", "=VLOOKUP(B2, $F$2:$G$4, 2, FALSE)"],
    ["food", "living", "333.333", "=VLOOKUP(B3, $F$2:$G$4, 2)"],
    ["power", "home", "87.5", "=VLOOKUP(B4, $F$2:$G$4, 2, FALSE)"],
    ["fun", "Living", "150", "=IFERROR(VLOOKUP(B5, F2:G3, 2, FALSE), 0)"],
    ["total", None, "=ROUND(SUM(C2:C5), 1)", None],
    ["home", None, "=SUMIF(B2:B5, \"home\", C2:C5)", None],
    ["verdict", None, "=IF(C6 > 1700, \"over\", \"ok\")", None],
]


def budget():
    rows = [list(r) + [None] * (7 - len(r)) for r in BUDGET]
    rows[1][5], rows[1][6] = "home", "0.1"
    rows[2][5], rows[2][6] = "living", "0.2"
    rows[3][5], rows[3][6] = "other", "0.3"
    return sheet(rows)


class TestIntegration(unittest.TestCase):
    def test_budget_totals(self):
        s = budget()
        self.assertEqual(s.get("C6"), 1770.8)
        self.assertEqual(s.get("C7"), 1287.5)
        self.assertEqual(s.get("C8"), "over")

    def test_budget_lookups(self):
        s = budget()
        self.assertEqual([s.get("D2"), s.get("D3"), s.get("D4"), s.get("D5")], [0.1, 0.2, 0.1, 0.2])

    def test_budget_recalculates(self):
        s = budget()
        s.set("C2", "900")
        self.assertEqual((s.get("C6"), s.get("C7"), s.get("C8")), (1470.8, 987.5, "ok"))
        s.set("G3", "0.25")
        self.assertEqual(s.get("D5"), 0.25)

    def test_errors_flow_through_functions(self):
        from gridcalc.values import DIV0, NAME
        s = sheet([["=1/0", "=SUM(A1, 1)", "=IFERROR(B1, -1)", "=NOPE(1)", "=COUNTIF(A1:D1, \"<>0\")"]])
        self.assertEqual((s.get("A1"), s.get("B1"), s.get("C1"), s.get("D1")), (DIV0, DIV0, -1.0, NAME))
        self.assertEqual(s.get("E1"), 4.0)

    def test_text_and_dates_pipeline(self):
        s = sheet([["  ada   lovelace ", "=UPPER(LEFT(TRIM(A1), 3))", "=LEN(TRIM(A1))&\" chars\""],
                   ["=DATE(2024, 2, 28)", "=A2 + 2", "=MONTH(B2)*100 + DAY(B2)"],
                   ["=MATCH(\"lovelace\", A4:C4, 0)", "=INDEX(A4:C4, A3)", None],
                   ["ada", "LOVELACE", "byron"]])
        self.assertEqual((s.get("B1"), s.get("C1")), ("ADA", "12 chars"))
        self.assertEqual(s.get("C2"), 301.0)
        self.assertEqual((s.get("A3"), s.get("B3")), (2.0, "LOVELACE"))

    def test_stats_and_cycles(self):
        from gridcalc.values import CIRC
        s = sheet([["4", "8", "15", "16", "23", "42"],
                   ["=AVERAGE(A1:F1)", "=MEDIAN(A1:F1)", "=ROUND(STDEV(A1:F1), 3)", "=MAX(A1:F1)-MIN(A1:F1)"],
                   ["=B3+1", "=A3*2", "=ROUND(SUM(A2:D2), 2)", None]])
        self.assertEqual((s.get("A2"), s.get("B2"), s.get("C2"), s.get("D2")),
                         (18.0, 15.5, 13.491, 38.0))
        self.assertEqual((s.get("A3"), s.get("B3")), (CIRC, CIRC))
        self.assertEqual(s.get("C3"), 84.99)
