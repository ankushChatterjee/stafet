# gridcalc

gridcalc is a small spreadsheet engine in pure Python (standard library
only). A `Sheet` holds cells addressed A1-style; a cell holds a number, a
text, a boolean, or a formula such as `=SUM(A1:A3)*2`. Setting a cell
recalculates every cell that depends on it. Sheets load from and save to
CSV, and `python3 -m gridcalc FILE.csv` evaluates one from the command line.

Run the tests with:

    python3 -m unittest discover -s tests
