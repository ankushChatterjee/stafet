"""SUMIF, COUNTIF, AVERAGEIF."""
from gridcalc.functions.registry import register
from gridcalc.values import DIV0, VALUE, Error, Range, is_number, parse_number

_OPS = (">=", "<=", "<>", ">", "<", "=")


def criterion(crit):
    """A predicate on cell values for criteria CRIT (see SPEC.md)."""
    if isinstance(crit, bool):
        return lambda v: isinstance(v, bool) and v == crit
    if is_number(crit):
        return lambda v: is_number(v) and float(v) == float(crit)
    if crit is None:
        crit = ""
    op = "="
    for o in _OPS:
        if crit.startswith(o):
            op, crit = o, crit[len(o):]
            break
    if op == "<>":
        inner = _match("=", crit)
        return lambda v: not inner(v)
    return _match(op, crit)


def _match(op, operand):
    n = parse_number(operand)
    cmp = {"=": lambda a, b: a == b, "<": lambda a, b: a < b, ">": lambda a, b: a > b,
           "<=": lambda a, b: a <= b, ">=": lambda a, b: a >= b}[op]
    if n is not None:
        return lambda v: is_number(v) and cmp(float(v), n)
    if operand == "" and op == "=":
        return lambda v: v is None
    t = operand.casefold()
    return lambda v: isinstance(v, str) and not isinstance(v, bool) and cmp(v.casefold(), t)


def _pick(rng, crit, target, errors=True):
    if isinstance(crit, Error):
        return crit
    if not isinstance(rng, Range):
        return VALUE
    if target is None:
        target = rng
    if not isinstance(target, Range) or (target.width, target.height) != (rng.width, rng.height):
        return VALUE
    if isinstance(crit, Range):
        return VALUE
    pred = criterion(crit)
    out = []
    for v, t in zip(rng.values(), target.values()):
        if pred(v):
            if errors and isinstance(t, Error):
                return t
            out.append(t)
    return out


@register("SUMIF")
def SUMIF(rng, crit, sum_range=None):
    vs = _pick(rng, crit, sum_range)
    if isinstance(vs, Error):
        return vs
    return float(sum(float(v) for v in vs if is_number(v)))


@register("COUNTIF")
def COUNTIF(rng, crit):
    vs = _pick(rng, crit, None, errors=False)
    if isinstance(vs, Error):
        return vs
    return float(len(vs))


@register("AVERAGEIF")
def AVERAGEIF(rng, crit, avg_range=None):
    vs = _pick(rng, crit, avg_range)
    if isinstance(vs, Error):
        return vs
    ns = [float(v) for v in vs if is_number(v)]
    if not ns:
        return DIV0
    return sum(ns) / len(ns)
