"""Evaluator tests build ASTs from gridcalc.nodes directly (no parser)."""
import unittest

CELLS = {"A1": 2.0, "A2": 3.0, "A3": "4", "B1": "abc", "B2": True}


def get(ref):
    return CELLS.get(ref)


def ev(node, cells=None):
    from gridcalc.evaluator import evaluate
    return evaluate(node, (cells or CELLS).get)


class TestEvaluator(unittest.TestCase):
    def test_arithmetic_and_coercion(self):
        from gridcalc.nodes import Binary, Number, Ref
        self.assertEqual(ev(Binary("+", Ref("A1"), Binary("*", Ref("A2"), Ref("A3")))), 14.0)
        self.assertEqual(ev(Binary("+", Ref("B2"), Ref("Z9"))), 1.0)  # TRUE + empty
        self.assertEqual(ev(Binary("^", Number(2.0), Number(10.0))), 1024.0)

    def test_unary_and_percent(self):
        from gridcalc.nodes import Number, Percent, Ref, Unary
        self.assertEqual(ev(Unary("-", Ref("A1"))), -2.0)
        self.assertEqual(ev(Percent(Number(50.0))), 0.5)
        self.assertEqual(ev(Unary("+", Ref("A3"))), 4.0)

    def test_errors_as_values(self):
        from gridcalc.nodes import Binary, Number, Ref
        from gridcalc.values import DIV0, NUM, VALUE
        self.assertEqual(ev(Binary("/", Number(1.0), Number(0.0))), DIV0)
        self.assertEqual(ev(Binary("*", Ref("B1"), Number(2.0))), VALUE)
        self.assertEqual(ev(Binary("^", Number(0.0), Number(-1.0))), DIV0)
        self.assertEqual(ev(Binary("^", Number(-8.0), Number(0.5))), NUM)
        self.assertEqual(ev(Binary("*", Number(1e308), Number(10.0))), NUM)

    def test_error_propagation_left_first(self):
        from gridcalc.nodes import Binary, Number, Ref
        from gridcalc.values import DIV0, NA, Error
        cells = {"E1": NA, "E2": DIV0}
        self.assertEqual(ev(Binary("+", Ref("E1"), Ref("E2")), cells), NA)
        self.assertEqual(ev(Binary("&", Number(1.0), Ref("E2")), cells), Error("#DIV/0!"))
        self.assertEqual(ev(Binary("=", Ref("E2"), Number(1.0)), cells), DIV0)

    def test_concat(self):
        from gridcalc.nodes import Binary, Bool, Number, Text
        self.assertEqual(ev(Binary("&", Number(1.0), Number(2.0))), "12")
        self.assertEqual(ev(Binary("&", Number(2.5), Text("x"))), "2.5x")
        self.assertEqual(ev(Binary("&", Bool(True), Text(""))), "TRUE")

    def test_comparisons(self):
        from gridcalc.nodes import Binary, Bool, Number, Ref, Text
        self.assertIs(ev(Binary("=", Text("a"), Text("A"))), True)
        self.assertIs(ev(Binary("<", Number(1.0), Text("a"))), True)
        self.assertIs(ev(Binary("<", Text("z"), Bool(True))), True)
        self.assertIs(ev(Binary("=", Number(1.0), Text("1"))), False)
        self.assertIs(ev(Binary("=", Ref("Z9"), Number(0.0))), True)
        self.assertIs(ev(Binary("<>", Ref("Z9"), Text(""))), False)
        self.assertIs(ev(Binary(">=", Number(3.0), Number(3.0))), True)

    def test_ranges(self):
        from gridcalc.nodes import Binary, Number, RangeRef
        from gridcalc.values import VALUE, Range
        self.assertEqual(ev(RangeRef("A1", "B2")), Range([[2.0, "abc"], [3.0, True]]))
        self.assertEqual(ev(Binary("+", RangeRef("A1", "A2"), Number(1.0))), VALUE)

    def test_calls_use_registry(self):
        from gridcalc.functions.registry import REGISTRY, register
        from gridcalc.nodes import Call, Name, Number, RangeRef, Ref
        from gridcalc.values import DIV0, NAME, VALUE, Range
        seen = []

        @register("ZZTEST")
        def zz(*args):
            seen.append(args)
            return 7.0

        @register("ZZONE")
        def zz1(x):
            return x

        try:
            self.assertEqual(ev(Call("ZZTEST", (Ref("A1"), RangeRef("A1", "A2"), Ref("Z9")))), 7.0)
            self.assertEqual(seen[0], (2.0, Range([[2.0], [3.0]]), None))
            self.assertEqual(ev(Call("ZZONE", (Call("ZZTEST", ()),))), 7.0)
            self.assertEqual(ev(Call("ZZONE", (Number(1.0), Number(2.0)))), VALUE)
            from gridcalc.nodes import Binary
            self.assertEqual(ev(Call("ZZONE", (Binary("/", Number(1.0), Number(0.0)),))), DIV0)
        finally:
            REGISTRY.pop("ZZTEST", None)
            REGISTRY.pop("ZZONE", None)
        self.assertEqual(ev(Call("NOSUCHFN", (Number(1.0),))), NAME)
        self.assertEqual(ev(Name("FOO")), NAME)
