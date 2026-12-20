"""CSV in and out."""
import csv
import io

from gridcalc.format import display
from gridcalc.refs import format_ref, parse_ref
from gridcalc.sheet import Sheet


def loads_csv(text):
    sheet = Sheet()
    for r, row in enumerate(csv.reader(io.StringIO(text))):
        for c, field in enumerate(row):
            if field != "":
                sheet.set(format_ref(c, r), field)
    return sheet


def load_csv(path):
    with open(path, newline="", encoding="utf-8") as f:
        return loads_csv(f.read())


def dumps_csv(sheet):
    cells = [parse_ref(r) for r in sheet.refs()]
    if not cells:
        return ""
    width = max(c for c, _ in cells) + 1
    height = max(r for _, r in cells) + 1
    out = io.StringIO()
    w = csv.writer(out, lineterminator="\n")
    for r in range(height):
        w.writerow([display(sheet.get(format_ref(c, r))) for c in range(width)])
    return out.getvalue()


def save_csv(sheet, path):
    with open(path, "w", newline="", encoding="utf-8") as f:
        f.write(dumps_csv(sheet))
