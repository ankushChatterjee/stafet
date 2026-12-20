"""Showing amounts to shoppers."""

SYMBOLS = {"USD": "$", "EUR": "€", "JPY": "¥"}


def format_money(amount_minor: int, currency: str) -> str:
    """`amount_minor` (cents for USD and EUR) as shoppers read it."""
    symbol = SYMBOLS[currency]
    return f"{symbol}{amount_minor / 100:.2f}"
