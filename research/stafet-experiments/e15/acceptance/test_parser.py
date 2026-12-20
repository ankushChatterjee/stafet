import unittest


def P(text):
    from gridcalc.parser import parse
    return parse(text)


class TestParser(unittest.TestCase):
    def test_literals(self):
        from gridcalc.nodes import Bool, Number, Ref, Text
        self.assertEqual(P("42"), Number(42.0))
        self.assertEqual(P('"hi"'), Text("hi"))
        self.assertEqual(P("TRUE"), Bool(True))
        self.assertEqual(P("$b$2"), Ref("B2"))

    def test_precedence_mul_over_add(self):
        from gridcalc.nodes import Binary, Number
        self.assertEqual(P("1+2*3"),
                         Binary("+", Number(1.0), Binary("*", Number(2.0), Number(3.0))))
        self.assertEqual(P("(1+2)*3"),
                         Binary("*", Binary("+", Number(1.0), Number(2.0)), Number(3.0)))

    def test_left_assoc_and_right_assoc_power(self):
        from gridcalc.nodes import Binary, Number
        self.assertEqual(P("8-3-2"),
                         Binary("-", Binary("-", Number(8.0), Number(3.0)), Number(2.0)))
        self.assertEqual(P("2^3^2"),
                         Binary("^", Number(2.0), Binary("^", Number(3.0), Number(2.0))))

    def test_unary_and_percent(self):
        from gridcalc.nodes import Binary, Number, Percent, Ref, Unary
        self.assertEqual(P("-A1^2"), Binary("^", Unary("-", Ref("A1")), Number(2.0)))
        self.assertEqual(P("-5%"), Unary("-", Percent(Number(5.0))))
        self.assertEqual(P("2^50%"), Binary("^", Number(2.0), Percent(Number(50.0))))

    def test_comparison_and_concat_levels(self):
        from gridcalc.nodes import Binary, Number, Ref, Text
        self.assertEqual(P('a1&"x"="1x"'),
                         Binary("=", Binary("&", Ref("A1"), Text("x")), Text("1x")))
        self.assertEqual(P("1+1&2"),
                         Binary("&", Binary("+", Number(1.0), Number(1.0)), Number(2.0)))

    def test_calls_and_ranges(self):
        from gridcalc.nodes import Call, Number, RangeRef, Ref
        self.assertEqual(P("sum(c3:a1, B2, 4)"),
                         Call("SUM", (RangeRef("A1", "C3"), Ref("B2"), Number(4.0))))
        self.assertEqual(P("NOW()"), Call("NOW", ()))
        self.assertEqual(P("IF(1,2,3)").args, (Number(1.0), Number(2.0), Number(3.0)))

    def test_bare_name(self):
        from gridcalc.nodes import Name
        self.assertEqual(P("foo"), Name("FOO"))

    def test_errors(self):
        from gridcalc.values import FormulaError
        for bad in ("", "1 +", "* 2", "(1+2", "1 2", "SUM(1,)", "SUM(,1)", "SUM(1 2)", ")"):
            with self.assertRaises(FormulaError, msg=repr(bad)):
                P(bad)
