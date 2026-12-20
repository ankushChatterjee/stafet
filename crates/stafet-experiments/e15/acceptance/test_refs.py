import unittest


class TestRefs(unittest.TestCase):
    def test_col_to_letters(self):
        from gridcalc.refs import col_to_letters
        self.assertEqual([col_to_letters(c) for c in (0, 1, 25, 26, 27, 51, 52, 701, 702)],
                         ["A", "B", "Z", "AA", "AB", "AZ", "BA", "ZZ", "AAA"])

    def test_letters_to_col(self):
        from gridcalc.refs import letters_to_col
        self.assertEqual([letters_to_col(s) for s in ("A", "Z", "AA", "ab", "ZZ", "AAA")],
                         [0, 25, 26, 27, 701, 702])

    def test_parse_ref(self):
        from gridcalc.refs import parse_ref
        self.assertEqual(parse_ref("A1"), (0, 0))
        self.assertEqual(parse_ref("B3"), (1, 2))
        self.assertEqual(parse_ref("aa10"), (26, 9))

    def test_dollar_markers_ignored(self):
        from gridcalc.refs import normalize_ref, parse_ref
        self.assertEqual(parse_ref("$B$3"), (1, 2))
        self.assertEqual(parse_ref("b$3"), (1, 2))
        self.assertEqual(normalize_ref("$c7"), "C7")

    def test_format_ref_roundtrip(self):
        from gridcalc.refs import format_ref, parse_ref
        self.assertEqual(format_ref(1, 2), "B3")
        for ref in ("A1", "Z99", "AB12", "ZZ1", "AAA5"):
            self.assertEqual(format_ref(*parse_ref(ref)), ref)

    def test_bad_refs_raise(self):
        from gridcalc.refs import RefError, parse_ref
        self.assertTrue(issubclass(RefError, ValueError))
        for bad in ("A0", "1A", "A", "", "A1B", "ABCD1", "A 1", "A1:B2"):
            with self.assertRaises(RefError, msg=bad):
                parse_ref(bad)

    def test_parse_range_normalized(self):
        from gridcalc.refs import parse_range
        self.assertEqual(parse_range("A1:C3"), ((0, 0), (2, 2)))
        self.assertEqual(parse_range("C3:A1"), ((0, 0), (2, 2)))
        self.assertEqual(parse_range("A3:$C$1"), ((0, 0), (2, 2)))

    def test_expand_range(self):
        from gridcalc.refs import RefError, expand_range
        self.assertEqual(expand_range("A1:B2"), ["A1", "B1", "A2", "B2"])
        self.assertEqual(expand_range("b2:b2"), ["B2"])
        self.assertEqual(len(expand_range("A1:C4")), 12)
        with self.assertRaises(RefError):
            expand_range("A1")
