"""Calls the registered functions directly, with evaluated arguments."""
import unittest


def F(name):
    import gridcalc.functions
    return gridcalc.functions.REGISTRY[name]


def R(*rows):
    from gridcalc.values import Range
    return Range(rows)


class TestText(unittest.TestCase):
    def test_concat(self):
        from gridcalc.values import NA
        self.assertEqual(F("CONCAT")("a", 1.0, True, 2.5), "a1TRUE2.5")
        self.assertEqual(F("CONCAT")(R(["x", None], [3.0, "y"]), "!"), "x3y!")
        self.assertEqual(F("CONCAT")("a", NA), NA)

    def test_len_upper_lower(self):
        self.assertEqual(F("LEN")("hello"), 5.0)
        self.assertEqual(F("LEN")(12.5), 4.0)
        self.assertEqual(F("LEN")(None), 0.0)
        self.assertEqual(F("UPPER")("MiXed 1"), "MIXED 1")
        self.assertEqual(F("LOWER")("MiXed"), "mixed")

    def test_trim(self):
        self.assertEqual(F("TRIM")("   a   b  c "), "a b c")
        self.assertEqual(F("TRIM")("x"), "x")
        self.assertEqual(F("TRIM")("    "), "")

    def test_left_right(self):
        from gridcalc.values import VALUE
        self.assertEqual(F("LEFT")("spreadsheet"), "s")
        self.assertEqual(F("LEFT")("spreadsheet", 6.0), "spread")
        self.assertEqual(F("RIGHT")("spreadsheet", 5.0), "sheet")
        self.assertEqual(F("RIGHT")("ab", 10.0), "ab")
        self.assertEqual(F("RIGHT")("ab", 0.0), "")
        self.assertEqual(F("LEFT")("ab", -1.0), VALUE)

    def test_mid(self):
        from gridcalc.values import VALUE
        self.assertEqual(F("MID")("spreadsheet", 3.0, 4.0), "read")
        self.assertEqual(F("MID")("abc", 5.0, 2.0), "")
        self.assertEqual(F("MID")("abc", 2.0, 99.0), "bc")
        self.assertEqual(F("MID")("abc", 0.0, 1.0), VALUE)

    def test_substitute(self):
        self.assertEqual(F("SUBSTITUTE")("a-b-c", "-", "+"), "a+b+c")
        self.assertEqual(F("SUBSTITUTE")("a-b-c", "-", "+", 2.0), "a-b+c")
        self.assertEqual(F("SUBSTITUTE")("a-b", "-", "+", 5.0), "a-b")
        self.assertEqual(F("SUBSTITUTE")("Aa", "a", "x"), "Ax")
        self.assertEqual(F("SUBSTITUTE")("abc", "", "x"), "abc")

    def test_range_argument_is_value_error(self):
        from gridcalc.values import VALUE
        self.assertEqual(F("UPPER")(R(["a"])), VALUE)
        self.assertEqual(F("LEN")(R(["a", "b"])), VALUE)
