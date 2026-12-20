"""Stock on hand, and reservations against it."""


class OutOfStock(Exception):
    pass


class Inventory:
    def __init__(self, stock: dict[str, int] | None = None):
        self.stock = dict(stock or {})

    def available(self, sku: str) -> int:
        return self.stock.get(sku, 0)

    def reserve(self, sku: str, qty: int) -> None:
        """Hold `qty` units of `sku` for an order."""
        self.stock[sku] = self.available(sku) - qty

    def release(self, sku: str, qty: int) -> None:
        """Put `qty` held units back."""
        self.stock[sku] = self.available(sku) + qty
