"""CONCAT, LEN, UPPER, LOWER, TRIM, LEFT, RIGHT, MID, SUBSTITUTE."""
import re

from gridcalc.functions.registry import register
from gridcalc.values import VALUE, Error, Range, to_number, to_text


def _text(v):
    if isinstance(v, Range):
        return VALUE
    return to_text(v)


def _int(v):
    if isinstance(v, Range):
        return VALUE
    n = to_number(v)
    return n if isinstance(n, Error) else int(n)


@register("CONCAT")
def CONCAT(*args):
    parts = []
    for a in args:
        for v in (a.values() if isinstance(a, Range) else [a]):
            t = to_text(v)
            if isinstance(t, Error):
                return t
            parts.append(t)
    return "".join(parts)


@register("LEN")
def LEN(t):
    t = _text(t)
    return t if isinstance(t, Error) else float(len(t))


@register("UPPER")
def UPPER(t):
    t = _text(t)
    return t if isinstance(t, Error) else t.upper()


@register("LOWER")
def LOWER(t):
    t = _text(t)
    return t if isinstance(t, Error) else t.lower()


@register("TRIM")
def TRIM(t):
    t = _text(t)
    return t if isinstance(t, Error) else re.sub(" +", " ", t.strip(" "))


@register("LEFT")
def LEFT(t, n=1.0):
    t, n = _text(t), _int(n)
    if isinstance(t, Error):
        return t
    if isinstance(n, Error):
        return n
    if n < 0:
        return VALUE
    return t[:n]


@register("RIGHT")
def RIGHT(t, n=1.0):
    t, n = _text(t), _int(n)
    if isinstance(t, Error):
        return t
    if isinstance(n, Error):
        return n
    if n < 0:
        return VALUE
    return t[len(t) - n:] if n else ""


@register("MID")
def MID(t, start, n):
    t, s, n = _text(t), _int(start), _int(n)
    for v in (t, s, n):
        if isinstance(v, Error):
            return v
    if s < 1 or n < 0:
        return VALUE
    return t[s - 1:s - 1 + n]


@register("SUBSTITUTE")
def SUBSTITUTE(t, old, new, instance=None):
    t, old, new = _text(t), _text(old), _text(new)
    for v in (t, old, new):
        if isinstance(v, Error):
            return v
    if old == "":
        return t
    if instance is None:
        return t.replace(old, new)
    k = _int(instance)
    if isinstance(k, Error):
        return k
    if k < 1:
        return VALUE
    pos = -1
    for _ in range(k):
        pos = t.find(old, pos + 1)
        if pos < 0:
            return t
    return t[:pos] + new + t[pos + len(old):]
