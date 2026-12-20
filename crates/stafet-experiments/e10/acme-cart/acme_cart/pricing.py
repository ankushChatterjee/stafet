"""Line totals and discount codes. Amounts are integer cents."""


def line_total(unit_price_cents: int, qty: int) -> int:
    """The price of `qty` units."""
    if qty < 0:
        raise ValueError("qty must be at least 0")
    return unit_price_cents * qty


def apply_percent_discount(total_cents: int, percent: int) -> int:
    """`total_cents` with a percent-off code applied."""
    discount = int(total_cents * percent / 100)
    return total_cents - discount
