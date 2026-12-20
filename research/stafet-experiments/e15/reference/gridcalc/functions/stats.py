"""AVERAGE, MEDIAN, COUNT, COUNTA, STDEV."""
import math

from gridcalc.functions.registry import register
from gridcalc.values import DIV0, NUM, Error, Range, is_number, numbers_from_args, parse_number


@register("AVERAGE")
def AVERAGE(*args):
    ns = numbers_from_args(args)
    if isinstance(ns, Error):
        return ns
    if not ns:
        return DIV0
    return sum(ns) / len(ns)


@register("MEDIAN")
def MEDIAN(*args):
    ns = numbers_from_args(args)
    if isinstance(ns, Error):
        return ns
    if not ns:
        return NUM
    ns = sorted(ns)
    m = len(ns) // 2
    return ns[m] if len(ns) % 2 else (ns[m - 1] + ns[m]) / 2


@register("COUNT")
def COUNT(*args):
    n = 0
    for a in args:
        if isinstance(a, Range):
            n += sum(1 for v in a.values() if is_number(v))
        elif isinstance(a, bool) or is_number(a) or (isinstance(a, str) and parse_number(a) is not None):
            n += 1
    return float(n)


@register("COUNTA")
def COUNTA(*args):
    n = 0
    for a in args:
        if isinstance(a, Range):
            n += sum(1 for v in a.values() if v is not None)
        elif a is not None:
            n += 1
    return float(n)


@register("STDEV")
def STDEV(*args):
    ns = numbers_from_args(args)
    if isinstance(ns, Error):
        return ns
    if len(ns) < 2:
        return DIV0
    mean = sum(ns) / len(ns)
    return math.sqrt(sum((x - mean) ** 2 for x in ns) / (len(ns) - 1))
