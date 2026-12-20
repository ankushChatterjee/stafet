"""Calls the registered functions directly, with evaluated arguments."""
import unittest


def F(name):
    import gridcalc.functions
    return gridcalc.functions.REGISTRY[name]


def R(*rows):
    from gridcalc.values import Range
    return Range(rows)


class TestStats(unittest.TestCase):
    def test_average(self):
        from gridcalc.values import DIV0
        self.assertEqual(F("AVERAGE")(R([1.0, 2.0], ["x", 6.0])), 3.0)
        self.assertEqual(F("AVERAGE")(R(["x", None])), DIV0)

    def test_median(self):
        from gridcalc.values import NUM
        self.assertEqual(F("MEDIAN")(R([3.0, 1.0, 2.0])), 2.0)
        self.assertEqual(F("MEDIAN")(R([4.0, 1.0], [3.0, 2.0])), 2.5)
        self.assertEqual(F("MEDIAN")(R([None])), NUM)

    def test_count(self):
        from gridcalc.values import NA
        self.assertEqual(F("COUNT")(R([1.0, "2", True], [None, NA, 3.0])), 2.0)
        self.assertEqual(F("COUNT")(1.0, "2", True, "x", None), 3.0)

    def test_counta(self):
        from gridcalc.values import NA
        self.assertEqual(F("COUNTA")(R([1.0, "a", None], [False, NA, None])), 4.0)
        self.assertEqual(F("COUNTA")(None, "", 0.0), 2.0)

    def test_stdev(self):
        self.assertAlmostEqual(F("STDEV")(R([2.0, 4.0, 4.0, 4.0], [5.0, 5.0, 7.0, 9.0])),
                               2.138089935299395, places=12)
        self.assertEqual(F("STDEV")(1.0, 3.0), 1.4142135623730951)

    def test_stdev_needs_two(self):
        from gridcalc.values import DIV0
        self.assertEqual(F("STDEV")(5.0), DIV0)
        self.assertEqual(F("STDEV")(R(["a", 1.0])), DIV0)

    def test_errors_propagate(self):
        from gridcalc.values import DIV0
        self.assertEqual(F("AVERAGE")(R([1.0, DIV0])), DIV0)
        self.assertEqual(F("MEDIAN")(1.0, DIV0), DIV0)
