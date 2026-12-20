"""Calls the registered functions directly, with evaluated arguments."""
import unittest


def F(name):
    import gridcalc.functions
    return gridcalc.functions.REGISTRY[name]


def R(*rows):
    from gridcalc.values import Range
    return Range(rows)


TABLE = None


def table():
    return R(["apple", 1.5, "red"], ["Banana", 0.25, None], [3.0, 9.0, "three"], ["3", 8.0, "text3"])


class TestLookup(unittest.TestCase):
    def test_vlookup_exact(self):
        V = F("VLOOKUP")
        self.assertEqual(V("apple", table(), 2.0), 1.5)
        self.assertEqual(V("banana", table(), 2.0, False), 0.25)
        self.assertEqual(V(3.0, table(), 3.0), "three")
        self.assertEqual(V("3", table(), 3.0), "text3")
        self.assertIsNone(V("Banana", table(), 3.0))

    def test_vlookup_errors(self):
        from gridcalc.values import NA, REF, VALUE
        V = F("VLOOKUP")
        self.assertEqual(V("kiwi", table(), 2.0), NA)
        self.assertEqual(V("apple", table(), 4.0), REF)
        self.assertEqual(V("apple", table(), 0.0), REF)
        self.assertEqual(V("apple", table(), 2.0, True), VALUE)
        self.assertEqual(V(NA, table(), 2.0), NA)
        self.assertEqual(V("apple", "notarange", 2.0), VALUE)

    def test_index_2d(self):
        from gridcalc.values import REF
        t = R([1.0, 2.0, 3.0], [4.0, 5.0, 6.0])
        self.assertEqual(F("INDEX")(t, 2.0, 3.0), 6.0)
        self.assertEqual(F("INDEX")(t, 1.0, 2.0), 2.0)
        self.assertEqual(F("INDEX")(t, 3.0, 1.0), REF)
        self.assertEqual(F("INDEX")(t, 1.0, 0.0), REF)

    def test_index_one_dimension(self):
        self.assertEqual(F("INDEX")(R([10.0], [20.0], [30.0]), 3.0), 30.0)
        self.assertEqual(F("INDEX")(R([10.0, 20.0, 30.0]), 2.0), 20.0)
        self.assertEqual(F("INDEX")(R([10.0, 20.0], [30.0, 40.0]), 2.0), 30.0)

    def test_match(self):
        M = F("MATCH")
        self.assertEqual(M("b", R(["a", "B", "c"])), 2.0)
        self.assertEqual(M(30.0, R([10.0], [20.0], [30.0]), 0.0), 3.0)
        self.assertEqual(M(True, R([1.0, True])), 2.0)

    def test_match_errors(self):
        from gridcalc.values import NA, VALUE
        M = F("MATCH")
        self.assertEqual(M("z", R(["a", "b"])), NA)
        self.assertEqual(M(5.0, R(["5", None])), NA)
        self.assertEqual(M(1.0, R([1.0, 2.0], [3.0, 4.0])), NA)
        self.assertEqual(M(1.0, R([1.0]), 1.0), VALUE)
