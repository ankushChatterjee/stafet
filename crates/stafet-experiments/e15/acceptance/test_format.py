import unittest


def D(v):
    from gridcalc.format import display
    return display(v)


class TestFormat(unittest.TestCase):
    def test_non_numbers(self):
        from gridcalc.values import DIV0, NA, Range
        self.assertEqual([D(None), D(True), D(False), D("text"), D(DIV0), D(NA)],
                         ["", "TRUE", "FALSE", "text", "#DIV/0!", "#N/A"])
        self.assertEqual(D(Range([[1.0]])), "#VALUE!")

    def test_whole_numbers(self):
        self.assertEqual([D(3.0), D(-12.0), D(0.0), D(-0.0), D(100.0), D(7)],
                         ["3", "-12", "0", "0", "100", "7"])

    def test_decimals_without_trailing_zeros(self):
        self.assertEqual([D(2.50), D(-2.5), D(0.1 + 0.2), D(-0.000125), D(1234567.891)],
                         ["2.5", "-2.5", "0.3", "-0.000125", "1234567.891"])

    def test_ten_significant_digits(self):
        self.assertEqual([D(1 / 3), D(2 / 3), D(123456789012.0), D(3.14159265358979)],
                         ["0.3333333333", "0.6666666667", "123456789000", "3.141592654"])

    def test_scientific(self):
        self.assertEqual([D(1e20), D(1.5e-12), D(-2.5e100), D(999999999999999.0), D(1e15)],
                         ["1E+20", "1.5E-12", "-2.5E+100", "1E+15", "1E+15"])

    def test_boundaries(self):
        self.assertEqual([D(1e14), D(1e-9), D(1.23e-10)],
                         ["100000000000000", "0.000000001", "1.23E-10"])
        self.assertEqual(D(float("inf")), "#NUM!")
