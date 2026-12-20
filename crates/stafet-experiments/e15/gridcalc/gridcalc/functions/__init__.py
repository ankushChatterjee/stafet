"""Built-in functions.

Importing this package registers every built-in function in REGISTRY.
A function module registers its functions only when it is imported, so
EACH FUNCTION MODULE MUST BE IMPORTED HERE, one line per module, e.g.

    from gridcalc.functions import math  # noqa: F401
"""
from gridcalc.functions.registry import REGISTRY, register  # noqa: F401

# Function modules (one import per module in gridcalc/functions/):
