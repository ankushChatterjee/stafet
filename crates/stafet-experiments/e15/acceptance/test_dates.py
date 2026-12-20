"""Calls the registered functions directly, with evaluated arguments."""
import unittest


def F(name):
    import gridcalc.functions
    return gridcalc.functions.REGISTRY[name]


class TestDates(unittest.TestCase):
    def test_date_serials(self):
        D = F("DATE")
        self.assertEqual(D(1899.0, 12.0, 30.0), 0.0)
        self.assertEqual(D(1900.0, 1.0, 1.0), 2.0)
        self.assertEqual(D(2000.0, 1.0, 1.0), 36526.0)
        self.assertEqual(D(2024.0, 3.0, 15.0), 45366.0)

    def test_date_rolls_months_and_days(self):
        D = F("DATE")
        self.assertEqual(D(2024.0, 13.0, 1.0), D(2025.0, 1.0, 1.0))
        self.assertEqual(D(2024.0, 0.0, 1.0), D(2023.0, 12.0, 1.0))
        self.assertEqual(D(2024.0, 1.0, 0.0), D(2023.0, 12.0, 31.0))
        self.assertEqual(D(2024.0, 2.0, 30.0), D(2024.0, 3.0, 1.0))
        self.assertEqual(D(2024.5, 3.9, 15.7), 45366.0)

    def test_year_month_day(self):
        self.assertEqual(F("YEAR")(45366.0), 2024.0)
        self.assertEqual(F("MONTH")(45366.0), 3.0)
        self.assertEqual(F("DAY")(45366.75), 15.0)
        self.assertEqual(F("DAY")(0.0), 30.0)

    def test_leap_day(self):
        s = F("DATE")(2024.0, 2.0, 29.0)
        self.assertEqual((F("YEAR")(s), F("MONTH")(s), F("DAY")(s)), (2024.0, 2.0, 29.0))
        self.assertEqual(F("DATE")(2023.0, 2.0, 29.0), F("DATE")(2023.0, 3.0, 1.0))

    def test_days(self):
        D = F("DATE")
        self.assertEqual(F("DAYS")(D(2024.0, 3.0, 1.0), D(2024.0, 2.0, 1.0)), 29.0)
        self.assertEqual(F("DAYS")(10.0, 15.9), -5.0)

    def test_errors(self):
        from gridcalc.values import NUM, VALUE
        self.assertEqual(F("DATE")(10000.0, 1.0, 1.0), NUM)
        self.assertEqual(F("YEAR")("soon"), VALUE)
        self.assertEqual(F("YEAR")(1e9), NUM)
