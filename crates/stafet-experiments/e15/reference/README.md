# gridcalc

gridcalc is a small spreadsheet engine in pure Python (standard library
only). A `Sheet` holds cells addressed A1-style; a cell holds a number, a
text, a boolean, or a formula such as `=SUM(A1:A3)*2`. Setting a cell
recalculates every cell that depends on it. Sheets load from and save to
CSV, and `python3 -m gridcalc FILE.csv` evaluates one from the command line.

Run the tests with:

    python3 -m unittest discover -s tests

## Usage

    >>> from gridcalc.sheet import Sheet
    >>> s = Sheet()
    >>> s.set("A1", "10")
    >>> s.set("A2", "32")
    >>> s.set("A3", "=SUM(A1:A2) / 2")
    >>> s.get("A3")
    21.0
    >>> s.set("A1", "20")
    >>> s.get("A3")
    26.0
    >>> s.set("B1", '=IF(A3 > 25, "big", "small")')
    >>> s.get("B1")
    'big'

From the command line:

    python3 -m gridcalc budget.csv --cell B3
