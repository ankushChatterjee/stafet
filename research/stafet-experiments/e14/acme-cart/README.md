# acme-cart

Prices, tax, stock and money formatting for the acme shop. Amounts are
integer cents (yen for JPY).

Run the tests with `python3 -m unittest discover -s tests`, and the
examples below with `python3 -m doctest README.md`.

## Usage

```python
>>> from acme_cart.money import format_money
>>> format_money(123456, "USD")
'$1,234.56'
>>> from acme_cart.pricing import apply_percent_discount, line_total
>>> apply_percent_discount(2997, 15)
2547
>>> line_total(1000, 12)
10800

```
