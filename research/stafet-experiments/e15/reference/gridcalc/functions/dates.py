"""DATE, YEAR, MONTH, DAY, DAYS: serial numbers, day 0 = 1899-12-30."""
import datetime

from gridcalc.functions.registry import register
from gridcalc.values import NUM, VALUE, Error, Range, to_number

EPOCH = datetime.date(1899, 12, 30)


def _int(v):
    if isinstance(v, Range):
        return VALUE
    n = to_number(v)
    return n if isinstance(n, Error) else int(n)


@register("DATE")
def DATE(year, month, day):
    y, m, d = _int(year), _int(month), _int(day)
    for v in (y, m, d):
        if isinstance(v, Error):
            return v
    y += (m - 1) // 12
    m = (m - 1) % 12 + 1
    try:
        first = datetime.date(y, m, 1)
        date = first + datetime.timedelta(days=d - 1)
    except (ValueError, OverflowError):
        return NUM
    return float((date - EPOCH).days)


def _date(serial):
    s = _int(serial)
    if isinstance(s, Error):
        return s
    try:
        return EPOCH + datetime.timedelta(days=s)
    except OverflowError:
        return NUM


@register("YEAR")
def YEAR(serial):
    d = _date(serial)
    return d if isinstance(d, Error) else float(d.year)


@register("MONTH")
def MONTH(serial):
    d = _date(serial)
    return d if isinstance(d, Error) else float(d.month)


@register("DAY")
def DAY(serial):
    d = _date(serial)
    return d if isinstance(d, Error) else float(d.day)


@register("DAYS")
def DAYS(end, start):
    e, s = _int(end), _int(start)
    if isinstance(e, Error):
        return e
    if isinstance(s, Error):
        return s
    return float(e - s)
