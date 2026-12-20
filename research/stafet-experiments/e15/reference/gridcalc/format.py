"""Display text for a value."""
import math
from decimal import Decimal

from gridcalc.values import Error, Range


def display(value):
    if value is None:
        return ""
    if isinstance(value, bool):
        return "TRUE" if value else "FALSE"
    if isinstance(value, Error):
        return value.code
    if isinstance(value, str):
        return value
    if isinstance(value, Range):
        return "#VALUE!"
    v = float(value)
    if not math.isfinite(v):
        return "#NUM!"
    if v == 0:
        return "0"
    s = "%.9e" % v
    mant, exp = s.split("e")
    exp = int(exp)
    if -9 <= exp <= 14:
        out = format(Decimal(s), "f")
        if "." in out:
            out = out.rstrip("0").rstrip(".")
        return out
    mant = mant.rstrip("0").rstrip(".")
    return "%sE%s%02d" % (mant, "+" if exp >= 0 else "-", abs(exp))
