"""AST -> value."""
import math

from gridcalc.functions import REGISTRY
from gridcalc.nodes import (
    Binary, Bool, Call, Name, Number, Percent, RangeRef, Ref, Text, Unary,
)
from gridcalc.refs import format_ref, parse_ref
from gridcalc.values import (
    DIV0, NAME, NUM, VALUE, Error, Range, is_number, to_number, to_text,
)


def _num_result(x):
    return x if math.isfinite(x) else NUM


def power(a, b):
    """a ** b with the spreadsheet's errors (shared by ^ and POWER)."""
    if a == 0 and b < 0:
        return DIV0
    try:
        r = a ** b
    except (OverflowError, ZeroDivisionError):
        return NUM
    if isinstance(r, complex):
        return NUM
    return _num_result(float(r))


def _rank(v):
    if isinstance(v, bool):
        return 2
    if isinstance(v, str):
        return 1
    return 0


def compare(op, a, b):
    if a is None and b is None:
        a = b = 0.0
    elif a is None:
        a = False if isinstance(b, bool) else ("" if isinstance(b, str) else 0.0)
    elif b is None:
        b = False if isinstance(a, bool) else ("" if isinstance(a, str) else 0.0)
    ra, rb = _rank(a), _rank(b)
    if ra != rb:
        ka, kb = ra, rb
    elif ra == 1:
        ka, kb = a.casefold(), b.casefold()
    else:
        ka, kb = a, b
    return {"=": ka == kb, "<>": ka != kb, "<": ka < kb, ">": ka > kb,
            "<=": ka <= kb, ">=": ka >= kb}[op]


def evaluate(node, get):
    t = type(node)
    if t in (Number, Text, Bool):
        return node.value
    if t is Ref:
        return get(node.ref)
    if t is RangeRef:
        c1, r1 = parse_ref(node.start)
        c2, r2 = parse_ref(node.end)
        return Range([[get(format_ref(c, r)) for c in range(c1, c2 + 1)]
                      for r in range(r1, r2 + 1)])
    if t is Name:
        return NAME
    if t is Unary:
        v = to_number(evaluate(node.operand, get))
        if isinstance(v, Error):
            return v
        return -v if node.op == "-" else v
    if t is Percent:
        v = to_number(evaluate(node.operand, get))
        if isinstance(v, Error):
            return v
        return v / 100.0
    if t is Binary:
        a = evaluate(node.left, get)
        b = evaluate(node.right, get)
        op = node.op
        if isinstance(a, Error):
            return a
        if isinstance(b, Error):
            return b
        if op == "&":
            ta, tb = to_text(a), to_text(b)
            if isinstance(ta, Error):
                return ta
            if isinstance(tb, Error):
                return tb
            return ta + tb
        if op in ("=", "<>", "<", ">", "<=", ">="):
            if isinstance(a, Range) or isinstance(b, Range):
                return VALUE
            return compare(op, a, b)
        x, y = to_number(a), to_number(b)
        if isinstance(x, Error):
            return x
        if isinstance(y, Error):
            return y
        if op == "+":
            return _num_result(x + y)
        if op == "-":
            return _num_result(x - y)
        if op == "*":
            return _num_result(x * y)
        if op == "/":
            if y == 0:
                return DIV0
            return _num_result(x / y)
        if op == "^":
            return power(x, y)
        raise ValueError("unknown operator %r" % op)
    if t is Call:
        fn = REGISTRY.get(node.name)
        if fn is None:
            return NAME
        args = [evaluate(a, get) for a in node.args]
        try:
            return fn(*args)
        except TypeError:
            return VALUE
    raise TypeError("not a node: %r" % (node,))
