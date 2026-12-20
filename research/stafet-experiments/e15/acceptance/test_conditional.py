"""Calls the registered functions directly, with evaluated arguments."""
import unittest


def F(name):
    import gridcalc.functions
    return gridcalc.functions.REGISTRY[name]


def R(*rows):
    from gridcalc.values import Range
    return Range(rows)


NUMS = None


def nums():
    return R([1.0], [5.0], [7.0], [2.0], ["8"], [True], [None], [10.0])


def fruit():
    return R(["apple"], ["Banana"], ["APPLE"], [None], ["cherry"])


def amounts():
    return R([10.0], [20.0], [30.0], [40.0], [50.0])


class TestConditional(unittest.TestCase):
    def test_numeric_operators(self):
        C = F("COUNTIF")
        self.assertEqual(C(nums(), ">5"), 2.0)
        self.assertEqual(C(nums(), "<=2"), 2.0)
        self.assertEqual(C(nums(), ">=7"), 2.0)
        self.assertEqual(C(nums(), "=5"), 1.0)
        self.assertEqual(C(nums(), "5"), 1.0)
        self.assertEqual(C(nums(), 10.0), 1.0)

    def test_text_match_case_insensitive(self):
        C = F("COUNTIF")
        self.assertEqual(C(fruit(), "apple"), 2.0)
        self.assertEqual(C(fruit(), "=BANANA"), 1.0)
        self.assertEqual(C(fruit(), ">b"), 2.0)
        self.assertEqual(C(fruit(), "app*"), 0.0)

    def test_not_equal_includes_blanks(self):
        C = F("COUNTIF")
        self.assertEqual(C(fruit(), "<>apple"), 3.0)
        self.assertEqual(C(nums(), "<>5"), 7.0)
        self.assertEqual(C(fruit(), "="), 1.0)

    def test_sumif(self):
        S = F("SUMIF")
        self.assertEqual(S(nums(), ">5"), 17.0)
        self.assertEqual(S(fruit(), "apple", amounts()), 40.0)
        self.assertEqual(S(fruit(), "<>apple", amounts()), 110.0)
        self.assertEqual(S(fruit(), "kiwi", amounts()), 0.0)

    def test_averageif(self):
        from gridcalc.values import DIV0
        A = F("AVERAGEIF")
        self.assertEqual(A(fruit(), "apple", amounts()), 20.0)
        self.assertEqual(A(nums(), "<5"), 1.5)
        self.assertEqual(A(fruit(), "kiwi", amounts()), DIV0)

    def test_errors(self):
        from gridcalc.values import NA, VALUE
        self.assertEqual(F("SUMIF")(fruit(), "apple", R([1.0], [2.0])), VALUE)
        self.assertEqual(F("COUNTIF")("apple", "apple"), VALUE)
        self.assertEqual(F("COUNTIF")(fruit(), NA), NA)
        self.assertEqual(F("SUMIF")(R(["a"], ["b"]), "a", R([NA], [1.0])), NA)
        self.assertEqual(F("SUMIF")(R(["a"], ["b"]), "b", R([NA], [1.0])), 1.0)
