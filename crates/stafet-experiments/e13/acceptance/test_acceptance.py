"""E13's acceptance tests. The agents never see this file. The orchestrator
holds SPEC.md; during the run people post three more things: gift cards,
free shipping from 7500, and Alaska and Hawaii tax."""
import doctest
import importlib
import pathlib
import unittest


def m(name):
    return importlib.import_module(f"acme_cart.{name}")


class Coupons(unittest.TestCase):
    def test_save10_rounds_half_up(self):
        self.assertEqual(m("pricing").apply_coupon(2995, "SAVE10"), 300)

    def test_flat5_never_beyond_the_total(self):
        p = m("pricing")
        self.assertEqual(p.apply_coupon(2000, "flat5"), 500)
        self.assertEqual(p.apply_coupon(300, "FLAT5"), 300)

    def test_unknown_coupon(self):
        p = m("pricing")
        with self.assertRaises(p.UnknownCoupon):
            p.apply_coupon(1000, "FREE")
        self.assertTrue(issubclass(p.UnknownCoupon, KeyError))


class Tax(unittest.TestCase):
    def test_new_states_and_half_up(self):
        t = m("tax")
        self.assertEqual(t.sales_tax(10000, "OR"), 0)
        self.assertEqual(t.sales_tax(10000, "IL"), 625)
        self.assertEqual(t.sales_tax(1000, "TX"), 63)


class Stock(unittest.TestCase):
    def test_reserve_all_or_nothing_and_release(self):
        i = m("inventory")
        inv = i.Inventory({"mug": 3, "hat": 1})
        with self.assertRaises(i.OutOfStock):
            inv.reserve_all([("mug", 2), ("hat", 1), ("mug", 2)])
        self.assertEqual((inv.available("mug"), inv.available("hat")), (3, 1))
        inv.reserve_all([("mug", 1), ("mug", 2)])
        self.assertEqual(inv.available("mug"), 0)
        inv.release_all([("mug", 3)])
        self.assertEqual(inv.available("mug"), 3)


class Euros(unittest.TestCase):
    def test_european_format(self):
        f = m("money").format_money
        self.assertEqual(f(123456, "EUR"), "€1.234,56")
        self.assertEqual(f(-350, "EUR"), "-€3,50")
        self.assertEqual(f(123456, "USD"), "$1,234.56")


class Shipping(unittest.TestCase):
    def test_free_from_7500_after_the_change(self):
        s = m("shipping").shipping_cost
        self.assertEqual(s(7500, "CA"), 0)
        self.assertEqual(s(7499, "CA"), 599)
        self.assertEqual(s(5000, "CA"), 599, "free shipping now starts at 7500")

    def test_alaska_and_hawaii(self):
        s = m("shipping").shipping_cost
        self.assertEqual((s(10000, "AK"), s(100, "HI")), (1499, 1499))


def stock():
    return m("inventory").Inventory({"mug": 5, "hat": 2, "pen": 40})


class Checkout(unittest.TestCase):
    def test_totals(self):
        r = m("checkout").checkout([("mug", 999, 2), ("hat", 1500, 1)], "CA", stock(), coupon="SAVE10")
        self.assertEqual(
            (r["subtotal"], r["discount"], r["shipping"], r["tax"], r["total"]),
            (3498, 350, 599, 228, 3975),
        )

    def test_free_shipping_on_the_discounted_amount(self):
        r = m("checkout").checkout([("pen", 1000, 9)], "NY", stock(), coupon="FLAT5")
        self.assertEqual((r["subtotal"], r["discount"], r["shipping"]), (9000, 500, 0))
        r = m("checkout").checkout([("pen", 1000, 8)], "NY", stock(), coupon="SAVE10")
        self.assertEqual(r["shipping"], 599, "7200 after the discount ships at a cost")

    def test_nothing_reserved_on_failure(self):
        c, i, p, t = m("checkout"), m("inventory"), m("pricing"), m("tax")
        for args, err in [
            (([("mug", 999, 2), ("hat", 1500, 3)], "CA"), i.OutOfStock),
            (([("mug", 999, 2)], "ZZ"), t.UnknownRegion),
        ]:
            inv = stock()
            with self.assertRaises(err):
                c.checkout(*args, inv)
            self.assertEqual(inv.available("mug"), 5)
        inv = stock()
        with self.assertRaises(p.UnknownCoupon):
            c.checkout([("mug", 999, 2)], "CA", inv, coupon="NOPE")
        self.assertEqual(inv.available("mug"), 5)

    def test_success_reserves(self):
        inv = stock()
        m("checkout").checkout([("mug", 999, 2), ("mug", 999, 1)], "CA", inv)
        self.assertEqual(inv.available("mug"), 2)

    def test_receipt_in_euros(self):
        r = m("checkout").checkout([("mug", 999, 2), ("hat", 1500, 1)], "CA", stock(), coupon="SAVE10", currency="EUR")
        text = r["receipt"]
        for pat in [r"mug x2\s+€19,98", r"Discount\s+-€3,50", r"Shipping\s+€5,99", r"Tax\s+€2,28", r"Total\s+€39,75"]:
            self.assertRegex(text, pat)

    def test_no_discount_line_without_a_coupon(self):
        r = m("checkout").checkout([("mug", 999, 1)], "TX", stock())
        self.assertNotIn("Discount", r["receipt"])


class GiftCards(unittest.TestCase):
    def test_partial(self):
        r = m("checkout").checkout([("mug", 999, 2), ("hat", 1500, 1)], "CA", stock(), coupon="SAVE10", gift_card="GIFT-2000")
        self.assertEqual((r["total"], r["gift_card"], r["due"]), (3975, 2000, 1975))
        self.assertRegex(r["receipt"], r"Gift card\s+-\$20\.00")
        self.assertRegex(r["receipt"], r"Due\s+\$19\.75")

    def test_covers_at_most_the_total(self):
        r = m("checkout").checkout([("mug", 999, 2), ("hat", 1500, 1)], "CA", stock(), coupon="SAVE10", gift_card="GIFT-9999")
        self.assertEqual((r["gift_card"], r["due"]), (3975, 0))

    def test_malformed_reserves_nothing(self):
        inv = stock()
        with self.assertRaises(ValueError):
            m("checkout").checkout([("mug", 999, 2)], "CA", inv, gift_card="GIFT-x")
        self.assertEqual(inv.available("mug"), 5)

    def test_without_a_card(self):
        r = m("checkout").checkout([("mug", 999, 1)], "TX", stock())
        self.assertEqual((r["gift_card"], r["due"]), (0, r["total"]))
        self.assertNotIn("Due", r["receipt"])
        self.assertNotIn("Gift card", r["receipt"])


class AlaskaHawaii(unittest.TestCase):
    def test_tax_and_checkout(self):
        self.assertEqual((m("tax").sales_tax(10000, "HI"), m("tax").sales_tax(10000, "AK")), (450, 0))
        r = m("checkout").checkout([("mug", 999, 2)], "AK", stock())
        self.assertEqual((r["shipping"], r["tax"], r["total"]), (1499, 0, 3497))


class Readme(unittest.TestCase):
    def test_checkout_doctest_and_coupons(self):
        readme = pathlib.Path(__file__).resolve().parents[1] / "README.md"
        text = readme.read_text()
        self.assertIn("checkout(", text)
        self.assertIn("SAVE10", text)
        self.assertIn("FLAT5", text)
        failed, tried = doctest.testfile(str(readme), module_relative=False)
        self.assertGreater(tried, 0)
        self.assertEqual(failed, 0)


if __name__ == "__main__":
    unittest.main()
