import unittest


def toks(text):
    from gridcalc.lexer import tokenize
    return [(t.kind, t.value) for t in tokenize(text)]


class TestLexer(unittest.TestCase):
    def test_numbers(self):
        self.assertEqual(toks("3 2.50 .5 1e3 1.5E-2"),
                         [("NUMBER", 3.0), ("NUMBER", 2.5), ("NUMBER", 0.5),
                          ("NUMBER", 1000.0), ("NUMBER", 0.015), ("EOF", None)])

    def test_strings_with_escaped_quotes(self):
        self.assertEqual(toks('"say ""hi""" & ""'),
                         [("STRING", 'say "hi"'), ("OP", "&"), ("STRING", ""), ("EOF", None)])

    def test_refs_and_ranges(self):
        self.assertEqual(toks("a1 + $B$3 * c3:a1"),
                         [("REF", "A1"), ("OP", "+"), ("REF", "B3"), ("OP", "*"),
                          ("RANGE", "C3:A1"), ("EOF", None)])

    def test_operators_two_char_first(self):
        self.assertEqual([v for k, v in toks("1<=2>=3<>4<5>6=7^8&9%-+/*") if k == "OP"],
                         ["<=", ">=", "<>", "<", ">", "=", "^", "&", "%", "-", "+", "/", "*"])

    def test_function_names_and_punctuation(self):
        from gridcalc.lexer import Token, tokenize
        self.assertEqual(tokenize('sum(A1:B2, 3) >= "x"'), [
            Token("NAME", "SUM"), Token("LPAREN", "("), Token("RANGE", "A1:B2"),
            Token("COMMA", ","), Token("NUMBER", 3.0), Token("RPAREN", ")"),
            Token("OP", ">="), Token("STRING", "x"), Token("EOF", None)])

    def test_booleans_and_name_rules(self):
        self.assertEqual(toks("true FALSE"), [("BOOL", True), ("BOOL", False), ("EOF", None)])
        self.assertEqual(toks("LOG10(x)")[:2], [("NAME", "LOG10"), ("LPAREN", "(")])
        self.assertEqual(toks("foo")[0], ("NAME", "FOO"))

    def test_negative_number_is_two_tokens(self):
        self.assertEqual(toks("-3"), [("OP", "-"), ("NUMBER", 3.0), ("EOF", None)])

    def test_errors(self):
        from gridcalc.lexer import tokenize
        from gridcalc.values import FormulaError
        for bad in ('"open', "1 # 2", "A1 ; B1", "{1}"):
            with self.assertRaises(FormulaError, msg=bad):
                tokenize(bad)
