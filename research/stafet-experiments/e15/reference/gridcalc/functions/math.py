"""SUM, PRODUCT, MIN, MAX, ABS, ROUND, MOD, POWER, SQRT."""
import math
from decimal import ROUND_HALF_UP, Decimal

from gridcalc.functions.registry import register
from gridcalc.values import DIV0, NUM, Error, numbers_from_args, to_number


def _finite(x):
    return x if math.isfinite(x) else NUM


@register("SUM")
def SUM(*args):
    ns = numbers_from_args(args)
    if isinstance(ns, Error):
        return ns
    return _finite(float(sum(ns)))


@register("PRODUCT")
def PRODUCT(*args):
    ns = numbers_from_args(args)
    if isinstance(ns, Error):
        return ns
    p = 1.0
    for n in ns:
        p *= n
    return _finite(p) if ns else 0.0


@register("MIN")
def MIN(*args):
    ns = numbers_from_args(args)
    if isinstance(ns, Error):
        return ns
    return min(ns) if ns else 0.0


@register("MAX")
def MAX(*args):
    ns = numbers_from_args(args)
    if isinstance(ns, Error):
        return ns
    return max(ns) if ns else 0.0


@register("ABS")
def ABS(x):
    x = to_number(x)
    return x if isinstance(x, Error) else abs(x)


@register("ROUND")
def ROUND(x, digits=0.0):
    x = to_number(x)
    if isinstance(x, Error):
        return x
    d = to_number(digits)
    if isinstance(d, Error):
        return d
    d = int(d)
    q = Decimal(repr(x)).scaleb(d).quantize(Decimal(1), rounding=ROUND_HALF_UP).scaleb(-d)
    return float(q)


@register("MOD")
def MOD(a, b):
    a, b = to_number(a), to_number(b)
    if isinstance(a, Error):
        return a
    if isinstance(b, Error):
        return b
    if b == 0:
        return DIV0
    return _finite(a - b * math.floor(a / b))


@register("POWER")
def POWER(a, b):
    a, b = to_number(a), to_number(b)
    if isinstance(a, Error):
        return a
    if isinstance(b, Error):
        return b
    if a == 0 and b < 0:
        return DIV0
    try:
        r = a ** b
    except (OverflowError, ZeroDivisionError):
        return NUM
    if isinstance(r, complex):
        return NUM
    return _finite(float(r))


@register("SQRT")
def SQRT(x):
    x = to_number(x)
    if isinstance(x, Error):
        return x
    if x < 0:
        return NUM
    return math.sqrt(x)
