"""Calls the registered functions directly, with evaluated arguments."""
import unittest


def F(name):
    import gridcalc.functions
    return gridcalc.functions.REGISTRY[name]


def R(*rows):
    from gridcalc.values import Range
    return Range(rows)


class TestLogic(unittest.TestCase):
    def test_if(self):
        IF = F("IF")
        self.assertEqual(IF(True, "yes", "no"), "yes")
        self.assertEqual(IF(0.0, "yes", "no"), "no")
        self.assertIs(IF(False, "yes"), False)
        self.assertEqual(IF("TRUE", 1.0, 2.0), 1.0)

    def test_if_errors(self):
        from gridcalc.values import DIV0, VALUE
        IF = F("IF")
        self.assertEqual(IF(DIV0, 1.0, 2.0), DIV0)
        self.assertEqual(IF("maybe", 1.0, 2.0), VALUE)
        self.assertEqual(IF(True, 1.0, DIV0), 1.0)
        self.assertEqual(IF(R([True]), 1.0, 2.0), VALUE)

    def test_and_or(self):
        self.assertIs(F("AND")(True, 1.0, "true"), True)
        self.assertIs(F("AND")(True, 0.0), False)
        self.assertIs(F("OR")(False, 0.0, None, 2.0), True)
        self.assertIs(F("OR")(False, "FALSE"), False)

    def test_and_or_ranges(self):
        from gridcalc.values import NA, VALUE
        self.assertIs(F("AND")(R([True, "text", None, 3.0])), True)
        self.assertIs(F("OR")(R([False, "TRUE", 0.0])), False)
        self.assertEqual(F("AND")(R(["a", None])), VALUE)
        self.assertEqual(F("OR")(R([True, NA])), NA)
        self.assertEqual(F("AND")(True, "yes"), VALUE)

    def test_not(self):
        from gridcalc.values import VALUE
        self.assertIs(F("NOT")(True), False)
        self.assertIs(F("NOT")(0.0), True)
        self.assertIs(F("NOT")(None), True)
        self.assertEqual(F("NOT")("x"), VALUE)

    def test_iferror(self):
        from gridcalc.values import DIV0, NA
        self.assertEqual(F("IFERROR")(DIV0, "oops"), "oops")
        self.assertEqual(F("IFERROR")(NA, 0.0), 0.0)
        self.assertEqual(F("IFERROR")(5.0, "oops"), 5.0)
        self.assertEqual(F("IFERROR")("", 1.0), "")
