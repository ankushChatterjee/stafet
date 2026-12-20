import unittest

from acme_cart import inventory, money, pricing, tax


class Basics(unittest.TestCase):
    def test_line_total(self):
        self.assertEqual(pricing.line_total(999, 2), 1998)

    def test_ny_tax(self):
        self.assertEqual(tax.sales_tax(10000, "NY"), 400)

    def test_reserve_and_release(self):
        inv = inventory.Inventory({"mug": 5})
        inv.reserve("mug", 2)
        inv.release("mug", 1)
        self.assertEqual(inv.available("mug"), 4)

    def test_usd(self):
        self.assertEqual(money.format_money(999, "USD"), "$9.99")


if __name__ == "__main__":
    unittest.main()
