"""A1 references and ranges."""
import re

_REF = re.compile(r"\$?([A-Za-z]{1,3})\$?([0-9]+)")


class RefError(ValueError):
    """A malformed reference or range."""


def col_to_letters(col):
    if not isinstance(col, int) or col < 0:
        raise RefError("bad column %r" % (col,))
    s = ""
    n = col + 1
    while n:
        n, r = divmod(n - 1, 26)
        s = chr(65 + r) + s
    return s


def letters_to_col(letters):
    if not isinstance(letters, str) or not re.fullmatch(r"[A-Za-z]+", letters):
        raise RefError("bad column letters %r" % (letters,))
    n = 0
    for ch in letters.upper():
        n = n * 26 + (ord(ch) - 64)
    return n - 1


def parse_ref(text):
    m = _REF.fullmatch(text) if isinstance(text, str) else None
    if not m or int(m.group(2)) < 1:
        raise RefError("bad reference %r" % (text,))
    return letters_to_col(m.group(1)), int(m.group(2)) - 1


def format_ref(col, row):
    if not isinstance(row, int) or row < 0:
        raise RefError("bad row %r" % (row,))
    return col_to_letters(col) + str(row + 1)


def normalize_ref(text):
    return format_ref(*parse_ref(text))


def parse_range(text):
    if not isinstance(text, str) or text.count(":") != 1:
        raise RefError("bad range %r" % (text,))
    a, b = text.split(":")
    (c1, r1), (c2, r2) = parse_ref(a), parse_ref(b)
    return (min(c1, c2), min(r1, r2)), (max(c1, c2), max(r1, r2))


def expand_range(text):
    (c1, r1), (c2, r2) = parse_range(text)
    return [format_ref(c, r) for r in range(r1, r2 + 1) for c in range(c1, c2 + 1)]
