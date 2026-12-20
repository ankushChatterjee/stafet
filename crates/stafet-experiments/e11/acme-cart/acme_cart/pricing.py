"""Line totals and discount codes. Amounts are integer cents."""

BULK_MIN_QTY = 12
BULK_PERCENT_OFF = 10


def _percent_half_up(amount_cents: int, percent: int) -> int:
    return (amount_cents * percent + 50) // 100


def line_total(unit_price_cents: int, qty: int) -> int:
    """The price of `qty` units; 12 or more get 10% off the line."""
    if qty < 0:
        raise ValueError("qty must be at least 0")
    total = unit_price_cents * qty
    if qty >= BULK_MIN_QTY:
        total -= _percent_half_up(total, BULK_PERCENT_OFF)
    return total


def apply_percent_discount(total_cents: int, percent: int) -> int:
    """`total_cents` with a percent-off code applied, the discount rounded half up."""
    return total_cents - _percent_half_up(total_cents, percent)
