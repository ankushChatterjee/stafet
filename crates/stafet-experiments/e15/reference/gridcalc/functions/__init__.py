"""Built-in functions.

Importing this package registers every built-in function in REGISTRY.
A function module registers its functions only when it is imported, so
EACH FUNCTION MODULE MUST BE IMPORTED HERE, one line per module, e.g.

    from gridcalc.functions import math  # noqa: F401
"""
from gridcalc.functions.registry import REGISTRY, register  # noqa: F401

# Function modules (one import per module in gridcalc/functions/):
from gridcalc.functions import conditional  # noqa: F401,E402
from gridcalc.functions import dates  # noqa: F401,E402
from gridcalc.functions import logic  # noqa: F401,E402
from gridcalc.functions import lookup  # noqa: F401,E402
from gridcalc.functions import math  # noqa: F401,E402
from gridcalc.functions import stats  # noqa: F401,E402
from gridcalc.functions import text  # noqa: F401,E402
