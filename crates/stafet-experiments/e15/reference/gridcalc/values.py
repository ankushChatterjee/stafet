"""Value types shared by every part of gridcalc, and the coercion rules.

A cell value is one of:

    float   a number (always float: 3 is stored and returned as 3.0)
    str     a text
    bool    a boolean (True / False)
    None    an empty cell
    Error   an error value, such as #DIV/0!

A function argument can also be a Range (a 2-D block of cell values).

Note that bool is a subclass of int in Python: code that asks "is this a
number?" must use is_number(), which says False for booleans.
"""
import math
import re


class FormulaError(Exception):
    """A formula that cannot be read: raised by lexer.tokenize(),
    parser.parse() and Sheet.set() for malformed formula text."""


class Error:
    """An error value. Errors are values, not exceptions: they flow through
    formulas and are shown in cells.

    Two Errors are equal when their codes are equal; str() is the code.

        >>> Error("#DIV/0!") == DIV0
        True
        >>> str(NA)
        '#N/A'
    """
    __slots__ = ("code",)

    def __init__(self, code):
        self.code = code

    def __eq__(self, other):
        return isinstance(other, Error) and other.code == self.code

    def __ne__(self, other):
        return not self.__eq__(other)

    def __hash__(self):
        return hash(("Error", self.code))

    def __str__(self):
        return self.code

    def __repr__(self):
        return "Error(%r)" % self.code


DIV0 = Error("#DIV/0!")   # division by zero; AVERAGE of nothing
REF = Error("#REF!")      # a reference or index outside its range
NAME = Error("#NAME?")    # an unknown function or name
VALUE = Error("#VALUE!")  # a value of the wrong type
CIRC = Error("#CIRC!")    # a cell in a circular reference
NA = Error("#N/A")        # a lookup found nothing
NUM = Error("#NUM!")      # a numeric result that is not a finite real number

ERRORS = (DIV0, REF, NAME, VALUE, CIRC, NA, NUM)


class Range:
    """A rectangular block of cell values, row-major.

        >>> r = Range([[1.0, 2.0], [3.0, None]])
        >>> r.width, r.height
        (2, 2)
        >>> r.values()
        [1.0, 2.0, 3.0, None]

    .rows is a list of rows, each a list of values (all rows the same length,
    at least one row and one column). Two Ranges are equal when their rows
    are equal.
    """

    def __init__(self, rows):
        rows = [list(r) for r in rows]
        if not rows or not rows[0]:
            raise ValueError("a Range needs at least one cell")
        if any(len(r) != len(rows[0]) for r in rows):
            raise ValueError("a Range must be rectangular")
        self.rows = rows

    @property
    def height(self):
        """Number of rows."""
        return len(self.rows)

    @property
    def width(self):
        """Number of columns."""
        return len(self.rows[0])

    def values(self):
        """Every value, row by row, left to right (row-major), as a list."""
        return [v for row in self.rows for v in row]

    def __eq__(self, other):
        return isinstance(other, Range) and other.rows == self.rows

    def __ne__(self, other):
        return not self.__eq__(other)

    __hash__ = None

    def __repr__(self):
        return "Range(%r)" % (self.rows,)


def is_error(v):
    """True when v is an Error."""
    return isinstance(v, Error)


def is_number(v):
    """True when v is an int or float but not a bool."""
    return isinstance(v, (int, float)) and not isinstance(v, bool)


_NUMBER = re.compile(r"[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)(?:[eE][+-]?[0-9]+)?")


def parse_number(text):
    """The float that TEXT spells, or None.

    TEXT is stripped of surrounding whitespace, then must be entirely: an
    optional sign, digits with an optional decimal point (or a point then
    digits), and an optional exponent. So "42", " -1.5 ", "1e3", ".5", "5."
    are numbers; "", "1,000", "1_000", "nan", "inf", "0x10", "12abc" are not.

        >>> parse_number(" 2.5e1 ")
        25.0
        >>> parse_number("abc") is None
        True
    """
    if not isinstance(text, str):
        return None
    s = text.strip()
    if not _NUMBER.fullmatch(s):
        return None
    return float(s)


def to_number(v):
    """Coerce a value to a float, or return an Error.

        Error   -> the same Error
        None    -> 0.0
        bool    -> 1.0 for True, 0.0 for False
        number  -> float(v)
        str     -> parse_number(v) if it is a number, else VALUE (#VALUE!)
                   (so "" and "abc" are #VALUE!)
        Range   -> VALUE

        >>> to_number("3"), to_number(True), to_number(None)
        (3.0, 1.0, 0.0)
        >>> to_number("x")
        Error('#VALUE!')
    """
    if isinstance(v, Error):
        return v
    if v is None:
        return 0.0
    if isinstance(v, bool):
        return 1.0 if v else 0.0
    if isinstance(v, (int, float)):
        return float(v)
    if isinstance(v, str):
        n = parse_number(v)
        return VALUE if n is None else n
    return VALUE


def to_text(v):
    """Coerce a value to a str, or return an Error.

        Error   -> the same Error
        None    -> ""
        bool    -> "TRUE" or "FALSE"
        number  -> a whole number with absolute value below 1e15 is written
                   without a decimal point ("3", "-12", "0"); any other number
                   is Python's repr(float(v)) ("2.5", "0.30000000000000004",
                   "1e+20")
        str     -> itself
        Range   -> VALUE

    (This is the text a number becomes inside a formula, e.g. with &. The
    display text of a cell is a different rule: format.display().)

        >>> to_text(3.0), to_text(2.5), to_text(True), to_text(None)
        ('3', '2.5', 'TRUE', '')
    """
    if isinstance(v, Error):
        return v
    if v is None:
        return ""
    if isinstance(v, bool):
        return "TRUE" if v else "FALSE"
    if isinstance(v, (int, float)):
        f = float(v)
        if math.isfinite(f) and f == int(f) and abs(f) < 1e15:
            return str(int(f))
        return repr(f)
    if isinstance(v, str):
        return v
    return VALUE


def to_bool(v):
    """Coerce a value to a bool, or return an Error.

        Error   -> the same Error
        None    -> False
        bool    -> itself
        number  -> True when v != 0
        str     -> "TRUE" / "FALSE" in any case, surrounding spaces ignored;
                   any other text is VALUE
        Range   -> VALUE

        >>> to_bool(2.0), to_bool("false"), to_bool(None)
        (True, False, False)
    """
    if isinstance(v, Error):
        return v
    if v is None:
        return False
    if isinstance(v, bool):
        return v
    if isinstance(v, (int, float)):
        return v != 0
    if isinstance(v, str):
        s = v.strip().upper()
        if s == "TRUE":
            return True
        if s == "FALSE":
            return False
        return VALUE
    return VALUE


def numbers_from_args(args):
    """The numbers an aggregate function (SUM, AVERAGE, MIN, ...) works on,
    as a list of floats, or the first Error met.

    Arguments are read left to right:

        Range   -> each cell, row-major: a number counts; an Error is
                   returned at once; text, booleans and None are skipped
        Error   -> returned at once
        None    -> skipped
        bool    -> counts as 1.0 or 0.0
        number  -> counts
        str     -> parse_number(v) counts if it is a number, else VALUE is
                   returned

        >>> numbers_from_args([Range([[1.0, "x"], [None, True]]), 2.0, "3"])
        [1.0, 2.0, 3.0]
        >>> numbers_from_args([1.0, "abc"])
        Error('#VALUE!')
    """
    out = []
    for a in args:
        if isinstance(a, Range):
            for v in a.values():
                if isinstance(v, Error):
                    return v
                if is_number(v):
                    out.append(float(v))
        elif isinstance(a, Error):
            return a
        elif a is None:
            continue
        else:
            n = to_number(a)
            if isinstance(n, Error):
                return n
            out.append(n)
    return out
