"""Sales tax by US state. Amounts are integer cents."""

RATES = {
    "CA": 0.0725,
    "NY": 0.04,
    "TX": 0.0625,
    "WA": 0.065,
}


class UnknownRegion(KeyError):
    pass


def sales_tax(amount_cents: int, region: str) -> int:
    """The tax on `amount_cents` in `region`, in cents."""
    if region not in RATES:
        raise UnknownRegion(region)
    return round(amount_cents * RATES[region])
