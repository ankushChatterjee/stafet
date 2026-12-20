"""IF, AND, OR, NOT, IFERROR."""
from gridcalc.functions.registry import register
from gridcalc.values import VALUE, Error, Range, is_number, to_bool


@register("IF")
def IF(cond, then, otherwise=False):
    if isinstance(cond, Range):
        return VALUE
    c = to_bool(cond)
    if isinstance(c, Error):
        return c
    return then if c else otherwise


def _bools(args):
    out = []
    for a in args:
        if isinstance(a, Range):
            for v in a.values():
                if isinstance(v, Error):
                    return v
                if isinstance(v, bool):
                    out.append(v)
                elif is_number(v):
                    out.append(v != 0)
        elif a is None:
            continue
        else:
            b = to_bool(a)
            if isinstance(b, Error):
                return b
            out.append(b)
    if not out:
        return VALUE
    return out


@register("AND")
def AND(*args):
    bs = _bools(args)
    return bs if isinstance(bs, Error) else all(bs)


@register("OR")
def OR(*args):
    bs = _bools(args)
    return bs if isinstance(bs, Error) else any(bs)


@register("NOT")
def NOT(x):
    if isinstance(x, Range):
        return VALUE
    b = to_bool(x)
    return b if isinstance(b, Error) else not b


@register("IFERROR")
def IFERROR(value, fallback):
    return fallback if isinstance(value, Error) else value
