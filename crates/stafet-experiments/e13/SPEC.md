# acme-cart v2: what to deliver

acme-cart (the package in the work folder) prices, taxes, stocks and shows
amounts for the acme shop. Amounts are integer cents. v2 adds coupons,
shipping, euro formatting, and checkout. Everything below must hold, with
tests in `tests/` for each part, and `python3 -m unittest discover -s tests`
and `python3 -m doctest README.md` passing.

## 1. Coupons (`acme_cart/pricing.py`)

`apply_coupon(total_cents, code)` returns the discount in cents.
- `SAVE10`: 10% of the total, rounded half up.
- `FLAT5`: 500, but never more than the total.
- Codes are case-insensitive. Any other code raises `pricing.UnknownCoupon`
  (a `KeyError`).

## 2. Tax (`acme_cart/tax.py`)

- Add Oregon (`OR`, no sales tax) and Illinois (`IL`, 6.25%).
- `sales_tax` rounds half up to the cent: 6.25% of 1000 is 63.

## 3. Stock (`acme_cart/inventory.py`)

- `Inventory.reserve_all(lines)`, lines being `(sku, qty)` pairs: all or
  nothing. Quantities of a repeated sku add up. If any sku is short, raise
  `OutOfStock` and change nothing.
- `Inventory.release_all(lines)` puts them back.

## 4. Euros (`acme_cart/money.py`)

`format_money(amount, "EUR")` writes euros the European way: `€1.234,56`
(dot between thousands, comma before cents); negative `-€3,50`. USD and JPY
stay as they are.

## 5. Shipping (new `acme_cart/shipping.py`)

`shipping_cost(amount_cents, region)`: free (0) when `amount_cents` is 5000
or more; otherwise 599. Alaska and Hawaii (`AK`, `HI`) always cost 1499.

## 6. Checkout (new `acme_cart/checkout.py`)

`checkout(cart, region, inventory, coupon=None, currency="USD")`, cart
being `(sku, unit_price_cents, qty)` lines. It returns a dict:
- `subtotal`: the sum of `pricing.line_total` over the lines.
- `discount`: `apply_coupon(subtotal, coupon)`, 0 without one.
- `shipping`: `shipping_cost(subtotal - discount, region)`.
- `tax`: `sales_tax(subtotal - discount, region)`. Shipping is not taxed.
- `total`: subtotal - discount + shipping + tax.
- `receipt`: a str. One line per cart line, `<sku> x<qty>  <line total>`;
  then `Discount  -<discount>` if there is one; then `Shipping  <shipping>`,
  `Tax  <tax>`, `Total  <total>`. Amounts in `currency` via `format_money`.
Stock is reserved with `reserve_all` only after everything else is worked
out: an unknown region, an unknown coupon, or a short line raises and
reserves nothing.

## 7. README

A "Checkout" section with a doctest of `checkout` that passes, and the list
of coupon codes.
