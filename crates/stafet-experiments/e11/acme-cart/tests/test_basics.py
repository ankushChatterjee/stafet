import unittest

from acme_cart import inventory, money, pricing, tax


class Basics(unittest.TestCase):
    def test_line_total_and_bulk(self):
        self.assertEqual(pricing.line_total(999, 2), 1998)
        self.assertEqual(pricing.line_total(1000, 12), 10800)

    def test_discount_code(self):
        self.assertEqual(pricing.apply_percent_discount(2997, 15), 2547)

    def test_tax(self):
        self.assertEqual(tax.sales_tax(10000, "CA"), 725)
        self.assertEqual(tax.sales_tax(10000, "WA"), 650)

    def test_reserve(self):
        inv = inventory.Inventory({"mug": 3})
        with self.assertRaises(inventory.OutOfStock):
            inv.reserve("mug", 4)
        inv.reserve("mug", 3)
        self.assertEqual(inv.available("mug"), 0)

    def test_money(self):
        self.assertEqual(money.format_money(123456, "USD"), "$1,234.56")
        self.assertEqual(money.format_money(120000, "JPY"), "¥120,000")


if __name__ == "__main__":
    unittest.main()
