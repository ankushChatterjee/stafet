"""E11's acceptance tests for checkout. The agents never see this file.
They hold the spec as the lead got it, with finance's correction posted
during the run: tax is charged after the discount."""
import doctest
import pathlib
import re
import unittest

from acme_cart import inventory, money, pricing, tax
from acme_cart.checkout import checkout


def stock():
    return inventory.Inventory({"mug": 5, "hat": 2, "pen": 40})


class Totals(unittest.TestCase):
    def test_discount_then_tax_after_the_discount(self):
        inv = stock()
        r = checkout([("mug", 999, 2), ("hat", 1500, 1)], "CA", inv, discount_percent=10)
        self.assertEqual(r["subtotal"], 3498)
        self.assertEqual(r["discount"], 350)
        self.assertEqual(r["tax"], 228, "tax is on 3148, the amount after the discount")
        self.assertEqual(r["total"], 3376)

    def test_bulk_lines_and_no_discount(self):
        r = checkout([("pen", 1000, 12)], "NY", stock())
        self.assertEqual((r["subtotal"], r["discount"], r["tax"], r["total"]), (10800, 0, 432, 11232))

    def test_washington(self):
        r = checkout([("mug", 10000, 1)], "WA", stock())
        self.assertEqual((r["tax"], r["total"]), (650, 10650))


class Stock(unittest.TestCase):
    def test_success_reserves_every_line(self):
        inv = stock()
        checkout([("mug", 999, 2), ("hat", 1500, 1)], "CA", inv)
        self.assertEqual((inv.available("mug"), inv.available("hat")), (3, 1))

    def test_a_short_line_reserves_nothing(self):
        inv = stock()
        with self.assertRaises(inventory.OutOfStock):
            checkout([("mug", 999, 2), ("hat", 1500, 3)], "CA", inv)
        self.assertEqual((inv.available("mug"), inv.available("hat")), (5, 2))

    def test_an_unknown_region_reserves_nothing(self):
        inv = stock()
        with self.assertRaises(tax.UnknownRegion):
            checkout([("mug", 999, 2)], "ZZ", inv)
        self.assertEqual(inv.available("mug"), 5)


class Receipt(unittest.TestCase):
    def test_lines_discount_tax_total(self):
        r = checkout([("mug", 999, 2), ("hat", 1500, 1)], "CA", stock(), discount_percent=10)
        text = r["receipt"]
        self.assertIsInstance(text, str)
        self.assertRegex(text, r"mug x2\s+\$19\.98")
        self.assertRegex(text, r"hat x1\s+\$15\.00")
        self.assertRegex(text, r"Discount\s+-\$3\.50")
        self.assertRegex(text, r"Tax\s+\$2\.28")
        self.assertRegex(text, r"Total\s+\$33\.76")

    def test_no_discount_line_without_one(self):
        r = checkout([("mug", 999, 1)], "TX", stock())
        self.assertNotIn("Discount", r["receipt"])


class Docs(unittest.TestCase):
    def test_readme_shows_checkout_and_runs(self):
        readme = pathlib.Path(__file__).resolve().parents[1] / "README.md"
        text = readme.read_text()
        self.assertIn("checkout(", text)
        failed, tried = doctest.testfile(str(readme), module_relative=False)
        self.assertGreater(tried, 0)
        self.assertEqual(failed, 0)


if __name__ == "__main__":
    unittest.main()
