import doctest
import unittest

from gridcalc import values
from gridcalc.values import (
    DIV0, VALUE, Error, Range, numbers_from_args, parse_number, to_bool,
    to_number, to_text,
)


class TestValues(unittest.TestCase):
    def test_error_equality_by_code(self):
        self.assertEqual(Error("#DIV/0!"), DIV0)
        self.assertNotEqual(Error("#N/A"), DIV0)
        self.assertEqual(str(DIV0), "#DIV/0!")

    def test_range_shape(self):
        r = Range([[1.0, 2.0, 3.0], [4.0, 5.0, 6.0]])
        self.assertEqual((r.width, r.height), (3, 2))
        self.assertEqual(r.values(), [1.0, 2.0, 3.0, 4.0, 5.0, 6.0])

    def test_coercions(self):
        self.assertEqual(to_number(" 4 "), 4.0)
        self.assertEqual(to_number("four"), VALUE)
        self.assertEqual(to_text(7.0), "7")
        self.assertIs(to_bool("TRUE"), True)
        self.assertIsNone(parse_number("1_000"))

    def test_numbers_from_args(self):
        self.assertEqual(numbers_from_args([Range([[1.0, "a"]]), True]), [1.0, 1.0])

    def test_doctests(self):
        self.assertEqual(doctest.testmod(values).failed, 0)


if __name__ == "__main__":
    unittest.main()
