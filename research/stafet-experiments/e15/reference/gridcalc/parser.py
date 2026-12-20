"""Tokens -> AST (a Pratt parser)."""
from gridcalc.lexer import tokenize
from gridcalc.nodes import (
    Binary, Bool, Call, Name, Number, Percent, RangeRef, Ref, Text, Unary,
)
from gridcalc.refs import format_ref, parse_range
from gridcalc.values import FormulaError

_BP = {"=": 10, "<>": 10, "<": 10, ">": 10, "<=": 10, ">=": 10,
       "&": 20, "+": 30, "-": 30, "*": 40, "/": 40, "^": 50}
_PREFIX_BP = 60
_PERCENT_BP = 70


class _Parser:
    def __init__(self, toks):
        self.toks = toks
        self.i = 0

    def peek(self):
        return self.toks[self.i]

    def next(self):
        t = self.toks[self.i]
        if t.kind != "EOF":
            self.i += 1
        return t

    def expect(self, kind):
        t = self.next()
        if t.kind != kind:
            raise FormulaError("expected %s, got %s %r" % (kind, t.kind, t.value))
        return t

    def expr(self, rbp=0):
        left = self.nud(self.next())
        while True:
            t = self.peek()
            if t.kind != "OP":
                break
            if t.value == "%":
                if _PERCENT_BP <= rbp:
                    break
                self.next()
                left = Percent(left)
                continue
            bp = _BP.get(t.value)
            if bp is None or bp <= rbp:
                break
            self.next()
            right = self.expr(bp - 1 if t.value == "^" else bp)
            left = Binary(t.value, left, right)
        return left

    def nud(self, t):
        k = t.kind
        if k == "NUMBER":
            return Number(t.value)
        if k == "STRING":
            return Text(t.value)
        if k == "BOOL":
            return Bool(t.value)
        if k == "REF":
            return Ref(t.value)
        if k == "RANGE":
            (c1, r1), (c2, r2) = parse_range(t.value)
            return RangeRef(format_ref(c1, r1), format_ref(c2, r2))
        if k == "NAME":
            if self.peek().kind == "LPAREN":
                self.next()
                args = []
                if self.peek().kind == "RPAREN":
                    self.next()
                    return Call(t.value, ())
                while True:
                    args.append(self.expr(0))
                    s = self.next()
                    if s.kind == "RPAREN":
                        return Call(t.value, tuple(args))
                    if s.kind != "COMMA":
                        raise FormulaError("expected , or ) in call to %s" % t.value)
            return Name(t.value)
        if k == "LPAREN":
            e = self.expr(0)
            self.expect("RPAREN")
            return e
        if k == "OP" and t.value in ("+", "-"):
            return Unary(t.value, self.expr(_PREFIX_BP))
        raise FormulaError("unexpected %s %r" % (k, t.value))


def parse(text):
    p = _Parser(tokenize(text))
    node = p.expr(0)
    if p.peek().kind != "EOF":
        t = p.peek()
        raise FormulaError("unexpected %s %r after expression" % (t.kind, t.value))
    return node
