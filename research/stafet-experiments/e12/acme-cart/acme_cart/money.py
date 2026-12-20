"""Showing amounts to shoppers."""

SYMBOLS = {"USD": "$", "EUR": "€", "JPY": "¥"}
MINOR_DIGITS = {"USD": 2, "EUR": 2, "JPY": 0}


def format_money(amount_minor: int, currency: str) -> str:
    """`amount_minor` (cents for USD and EUR, yen for JPY) as shoppers read it."""
    symbol = SYMBOLS[currency]
    sign = "-" if amount_minor < 0 else ""
    a = abs(amount_minor)
    if MINOR_DIGITS[currency] == 0:
        return f"{sign}{symbol}{a:,}"
    return f"{sign}{symbol}{a // 100:,}.{a % 100:02d}"
