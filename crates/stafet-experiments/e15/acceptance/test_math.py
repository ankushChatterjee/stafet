"""Calls the registered functions directly, with evaluated arguments."""
import unittest


def F(name):
    import gridcalc.functions
    return gridcalc.functions.REGISTRY[name]


def R(*rows):
    from gridcalc.values import Range
    return Range(rows)


class TestMath(unittest.TestCase):
    def test_sum(self):
        self.assertEqual(F("SUM")(1.0, 2.0, 3.0), 6.0)
        self.assertEqual(F("SUM")(R([1.0, "x"], [None, True]), "3", True), 5.0)
        self.assertEqual(F("SUM")(), 0.0)

    def test_sum_errors(self):
        from gridcalc.values import NA, VALUE
        self.assertEqual(F("SUM")(R([1.0], [NA])), NA)
        self.assertEqual(F("SUM")(1.0, "abc"), VALUE)

    def test_product_min_max(self):
        self.assertEqual(F("PRODUCT")(R([2.0, 3.0]), 4.0), 24.0)
        self.assertEqual(F("MIN")(R([5.0, -2.0], ["a", 9.0])), -2.0)
        self.assertEqual(F("MAX")(R([5.0, -2.0], ["a", 9.0]), 1.0), 9.0)
        self.assertEqual(F("MAX")(R(["a", None])), 0.0)

    def test_abs_power_sqrt(self):
        from gridcalc.values import DIV0, NUM
        self.assertEqual(F("ABS")(-3.5), 3.5)
        self.assertEqual(F("POWER")(2.0, 10.0), 1024.0)
        self.assertEqual(F("POWER")(0.0, -1.0), DIV0)
        self.assertEqual(F("SQRT")(16.0), 4.0)
        self.assertEqual(F("SQRT")(-1.0), NUM)

    def test_round_half_away_from_zero(self):
        ROUND = F("ROUND")
        self.assertEqual(ROUND(2.5), 3.0)
        self.assertEqual(ROUND(-2.5), -3.0)
        self.assertEqual(ROUND(1.005, 2.0), 1.01)
        self.assertEqual(ROUND(2.675, 2.0), 2.68)
        self.assertEqual(ROUND(3.14159, 3.0), 3.142)

    def test_round_negative_digits(self):
        ROUND = F("ROUND")
        self.assertEqual(ROUND(1250.0, -2.0), 1300.0)
        self.assertEqual(ROUND(-1234.5, -1.0), -1230.0)
        self.assertEqual(ROUND(1234.0, -2.9), 1200.0)  # digits truncated to -2

    def test_mod_sign_of_divisor(self):
        from gridcalc.values import DIV0, VALUE
        MOD = F("MOD")
        self.assertEqual(MOD(7.0, 3.0), 1.0)
        self.assertEqual(MOD(-7.0, 3.0), 2.0)
        self.assertEqual(MOD(7.0, -3.0), -2.0)
        self.assertEqual(MOD(5.0, 0.0), DIV0)
        self.assertEqual(MOD("x", 2.0), VALUE)
