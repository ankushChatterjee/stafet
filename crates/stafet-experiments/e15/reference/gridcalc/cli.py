"""python3 -m gridcalc FILE.csv [--cell REF] [--print]"""
import argparse
import sys

from gridcalc.csvio import dumps_csv, load_csv
from gridcalc.format import display
from gridcalc.refs import RefError, normalize_ref
from gridcalc.values import Error, FormulaError


def main(argv=None):
    p = argparse.ArgumentParser(prog="gridcalc")
    p.add_argument("file")
    p.add_argument("--cell")
    p.add_argument("--print", action="store_true", dest="print_")
    a = p.parse_args(argv)
    if a.cell is not None:
        try:
            cell = normalize_ref(a.cell)
        except RefError:
            sys.stderr.write("error: bad cell reference: %s\n" % a.cell)
            return 2
    try:
        sheet = load_csv(a.file)
    except OSError:
        sys.stderr.write("error: cannot read %s\n" % a.file)
        return 1
    except FormulaError as e:
        sys.stderr.write("error: %s\n" % e)
        return 1
    if a.cell is None and not a.print_:
        refs = sheet.refs()
        formulas = sum(1 for r in refs if isinstance(sheet.raw(r), str) and sheet.raw(r).startswith("="))
        errors = sum(1 for r in refs if isinstance(sheet.get(r), Error))
        sys.stdout.write("%d cells, %d formulas, %d errors\n" % (len(refs), formulas, errors))
        return 0
    if a.cell is not None:
        sys.stdout.write(display(sheet.get(cell)) + "\n")
    if a.print_:
        sys.stdout.write(dumps_csv(sheet))
    return 0
