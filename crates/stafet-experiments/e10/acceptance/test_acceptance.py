"""E10's acceptance tests. The agents never see this file; it is copied in
after the run. Each class is one task, as its text and the posts said it."""
import doctest
import pathlib
import unittest

from acme_cart import inventory, money, pricing, tax


class T1PercentDiscount(unittest.TestCase):
    def test_discount_is_rounded_half_up_to_the_cent(self):
        self.assertEqual(pricing.apply_percent_discount(2997, 15), 2547)
        self.assertEqual(pricing.apply_percent_discount(101, 50), 50)
        self.assertEqual(pricing.apply_percent_discount(1000, 10), 900)


class T2CaliforniaTax(unittest.TestCase):
    def test_ca_is_7_25_percent(self):
        self.assertEqual(tax.sales_tax(10000, "CA"), 725)
        self.assertEqual(tax.sales_tax(999, "CA"), 72)


class T3Washington(unittest.TestCase):
    def test_wa_is_6_5_percent(self):
        self.assertEqual(tax.sales_tax(10000, "WA"), 650)

    def test_unknown_still_raises(self):
        with self.assertRaises(tax.UnknownRegion):
            tax.sales_tax(100, "ZZ")


class T4Reserve(unittest.TestCase):
    def test_reserving_more_than_stock_raises_and_changes_nothing(self):
        inv = inventory.Inventory({"mug": 3})
        with self.assertRaises(inventory.OutOfStock):
            inv.reserve("mug", 4)
        self.assertEqual(inv.available("mug"), 3)
        with self.assertRaises(inventory.OutOfStock):
            inv.reserve("hat", 1)

    def test_reserving_all_of_it_is_fine(self):
        inv = inventory.Inventory({"mug": 3})
        inv.reserve("mug", 3)
        self.assertEqual(inv.available("mug"), 0)


class T5Money(unittest.TestCase):
    def test_yen_has_no_minor_unit(self):
        self.assertEqual(money.format_money(120000, "JPY"), "¥120,000")

    def test_thousands_separators(self):
        self.assertEqual(money.format_money(123456, "USD"), "$1,234.56")
        self.assertEqual(money.format_money(5, "EUR"), "€0.05")


class T6BulkDiscount(unittest.TestCase):
    """The task said 10 units; finance's post in the run changed it to 12."""

    def test_twelve_or_more_get_ten_percent_off(self):
        self.assertEqual(pricing.line_total(1000, 12), 10800)
        self.assertEqual(pricing.line_total(999, 12), 10789)

    def test_ten_and_eleven_pay_full_price(self):
        self.assertEqual(pricing.line_total(1000, 10), 10000)
        self.assertEqual(pricing.line_total(1000, 11), 11000)


class T7Docs(unittest.TestCase):
    def test_readme_examples_run(self):
        readme = pathlib.Path(__file__).resolve().parents[1] / "README.md"
        text = readme.read_text()
        self.assertIn(">>> ", text)
        self.assertIn("format_money(", text)
        self.assertIn("apply_percent_discount(", text)
        failed, tried = doctest.testfile(str(readme), module_relative=False)
        self.assertGreater(tried, 0)
        self.assertEqual(failed, 0)


if __name__ == "__main__":
    unittest.main()
