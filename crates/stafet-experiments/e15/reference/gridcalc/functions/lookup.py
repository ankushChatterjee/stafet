"""VLOOKUP, INDEX, MATCH (exact match only)."""
from gridcalc.functions.registry import register
from gridcalc.values import NA, REF, VALUE, Error, Range, is_number, to_bool, to_number


def same(key, v):
    """Lookup equality: numbers by value, text case-insensitively, booleans
    by value; values of different types never match; None matches nothing."""
    if isinstance(key, bool) or isinstance(v, bool):
        return isinstance(key, bool) and isinstance(v, bool) and key == v
    if is_number(key) and is_number(v):
        return float(key) == float(v)
    if isinstance(key, str) and isinstance(v, str):
        return key.casefold() == v.casefold()
    return False


def _index(v):
    if isinstance(v, Range):
        return VALUE
    n = to_number(v)
    return n if isinstance(n, Error) else int(n)


@register("VLOOKUP")
def VLOOKUP(key, table, col, exact=False):
    if isinstance(key, Error):
        return key
    if not isinstance(table, Range):
        return VALUE
    c = _index(col)
    if isinstance(c, Error):
        return c
    e = to_bool(exact) if not isinstance(exact, Range) else VALUE
    if isinstance(e, Error):
        return e
    if e:
        return VALUE
    if c < 1 or c > table.width:
        return REF
    for row in table.rows:
        if same(key, row[0]):
            return row[c - 1]
    return NA


@register("INDEX")
def INDEX(rng, row, col=None):
    if not isinstance(rng, Range):
        return VALUE
    r = _index(row)
    if isinstance(r, Error):
        return r
    if col is None:
        if rng.height == 1 and rng.width > 1:
            r, c = 1, r
        else:
            c = 1
    else:
        c = _index(col)
        if isinstance(c, Error):
            return c
    if not (1 <= r <= rng.height and 1 <= c <= rng.width):
        return REF
    return rng.rows[r - 1][c - 1]


@register("MATCH")
def MATCH(key, rng, kind=0.0):
    if isinstance(key, Error):
        return key
    if not isinstance(rng, Range):
        return VALUE
    k = _index(kind)
    if isinstance(k, Error):
        return k
    if k != 0:
        return VALUE
    if rng.width != 1 and rng.height != 1:
        return NA
    for i, v in enumerate(rng.values()):
        if same(key, v):
            return float(i + 1)
    return NA
