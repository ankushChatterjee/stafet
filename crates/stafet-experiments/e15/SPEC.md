# gridcalc v1: specification

gridcalc is a small spreadsheet engine in Python 3, standard library only.
The starter repository already holds:

- `gridcalc/values.py`, complete: the value types and coercion rules every
  part uses. Read it; this spec refers to its names and does not repeat its
  docstrings.
- `gridcalc/functions/registry.py`, complete: `REGISTRY` and `register(name)`.
- `gridcalc/functions/__init__.py`: imports the registry and nothing else
  yet. **Every function module must add one import line here**, or its
  functions are never registered.
- `tests/test_values.py`, passing; `README.md`, without a Usage section.

Everything below must be built. Module paths, names and signatures are
exact: a hidden test suite imports them. Every number a function or
operator returns is a Python `float` (never `int`); every text is `str`.

## Values (already written, `gridcalc.values`)

| value | Python |
|---|---|
| number | `float` |
| text | `str` |
| boolean | `bool` |
| empty cell | `None` |
| error | `Error(code)`: `DIV0` `#DIV/0!`, `REF` `#REF!`, `NAME` `#NAME?`, `VALUE` `#VALUE!`, `CIRC` `#CIRC!`, `NA` `#N/A`, `NUM` `#NUM!` |
| block of cells (function arguments only) | `Range(rows)`: `.rows`, `.values()` (row-major), `.width`, `.height` |

Errors are values: return them, never raise them. Equality is by code.
Helpers: `is_error`, `is_number` (False for bool), `parse_number(text)`,
`to_number`, `to_text`, `to_bool`, `numbers_from_args`, and the exception
`FormulaError` (malformed formula text).

## Area `refs`: `gridcalc/refs.py`

Columns and rows are 0-based integers; `A1` is `(0, 0)`, `B3` is `(1, 2)`.
Columns go A..Z, AA, AB, .., AZ, BA, .., ZZ, AAA (1 to 3 letters).
The canonical form of a reference is upper-case letters then the 1-based row,
with no `$`: `"B3"`.

- `class RefError(ValueError)`: raised for any malformed input below.
- `col_to_letters(col: int) -> str`: `0 -> "A"`, `25 -> "Z"`, `26 -> "AA"`,
  `27 -> "AB"`, `701 -> "ZZ"`, `702 -> "AAA"`. Negative -> RefError.
- `letters_to_col(letters: str) -> int`: the inverse, case-insensitive
  (`"ab" -> 27`). Empty or non-letters -> RefError.
- `parse_ref(text: str) -> (col, row)`: `"B3" -> (1, 2)`. Case-insensitive;
  a `$` may precede the letters and/or the digits and is ignored
  (`"$B$3"`, `"b$3"`). 1 to 3 letters, then digits; row 0 (`"A0"`), no
  digits, no letters, spaces, or anything else -> RefError.
- `format_ref(col: int, row: int) -> str`: `(1, 2) -> "B3"`.
- `normalize_ref(text: str) -> str`: `"$b$3" -> "B3"`.
- `parse_range(text: str) -> ((col1, row1), (col2, row2))`: `"A1:C3" ->
  ((0, 0), (2, 2))`. Exactly one `:` between two refs, else RefError. The
  result is normalized so the first pair is the top-left corner and the
  second the bottom-right: `"C3:A1"` and `"A3:C1"` both give `((0, 0), (2, 2))`.
- `expand_range(text: str) -> list[str]`: the canonical refs of every cell
  in the range, row by row, left to right: `"A1:B2" -> ["A1", "B1", "A2", "B2"]`.

## Area `lexer`: `gridcalc/lexer.py`

A formula's text is what follows the cell's leading `=`. The lexer never
sees that `=`.

- `Token = collections.namedtuple("Token", "kind value")`.
- `tokenize(text: str) -> list[Token]`: the tokens left to right, always
  ending with `Token("EOF", None)`. Whitespace between tokens is skipped.
  Malformed input raises `values.FormulaError`.

| kind | matches | value |
|---|---|---|
| `NUMBER` | digits with optional `.` fraction, or `.` then digits; optional exponent `e`/`E`, optional sign, digits: `3`, `2.50`, `.5`, `1e3`, `1.5E-2` | `float` |
| `STRING` | `"..."`; `""` inside is one `"` | the text, unquoted and unescaped: `"say ""hi"""` -> `say "hi"` |
| `BOOL` | `TRUE` / `FALSE`, any case, not followed by `(` | `True` / `False` |
| `REF` | a reference as in `refs` (`$` allowed) | canonical: `$b$3` -> `"B3"` |
| `RANGE` | ref `:` ref, no spaces | `"A1:C3"`, each end canonical, order as written (`c3:a1` -> `"C3:A1"`) |
| `NAME` | identifier: a letter or `_`, then letters, digits, `_` or `.` | upper-case: `sum` -> `"SUM"` |
| `OP` | `<=` `>=` `<>` (two-character first), then `+ - * / ^ & = < > %` | the operator text |
| `LPAREN` `RPAREN` `COMMA` | `(` `)` `,` | `"("` `")"` `","` |

Word rules, in order, for an identifier-like run of characters:
1. immediately followed by `(` (no space): `NAME` (so `LOG10(` and `TRUE(`
   are names);
2. `TRUE` or `FALSE` (any case): `BOOL`;
3. a valid reference (row at least 1): `REF` (or `RANGE` when `:ref` follows);
4. otherwise `NAME` (a bare name such as `foo` or `A0`; the evaluator gives
   it `#NAME?`).

A number is never negative: `-3` is `OP "-"` then `NUMBER 3.0`. Any other
character (`:` alone, `;`, `#`, `!`, `{`, ...) or an unterminated string
raises `FormulaError`.

Example: `tokenize('SUM(A1:B2, 3) >= "x"')` is

    [Token("NAME", "SUM"), Token("LPAREN", "("), Token("RANGE", "A1:B2"),
     Token("COMMA", ","), Token("NUMBER", 3.0), Token("RPAREN", ")"),
     Token("OP", ">="), Token("STRING", "x"), Token("EOF", None)]

## Area `parser`: `gridcalc/nodes.py` and `gridcalc/parser.py`

### AST nodes (`gridcalc/nodes.py`)

Every node is a `@dataclass(frozen=True)` with exactly these fields, in this
order, so nodes compare by value (`Number(1.0) == Number(1.0)`):

| class | fields | meaning |
|---|---|---|
| `Number` | `value: float` | number literal |
| `Text` | `value: str` | string literal |
| `Bool` | `value: bool` | TRUE / FALSE |
| `Ref` | `ref: str` | one cell, canonical (`"B3"`) |
| `RangeRef` | `start: str, end: str` | a range, canonical, **normalized**: `start` is the top-left cell, `end` the bottom-right (`C3:A1` -> `RangeRef("A1", "C3")`) |
| `Name` | `name: str` | a bare name not followed by `(` (upper-case) |
| `Unary` | `op: str, operand` | prefix `"-"` or `"+"` |
| `Percent` | `operand` | postfix `%` |
| `Binary` | `op: str, left, right` | `op` one of `+ - * / ^ & = <> < > <= >=` |
| `Call` | `name: str, args: tuple` | function call; `name` upper-case; `args` is a **tuple** of nodes (`()` for none) |

### Parser (`gridcalc/parser.py`)

- `parse(text: str) -> node`: tokenizes `text` (no leading `=`) and returns
  the AST. Raises `values.FormulaError` for: empty input, a token where an
  operand is expected (`1 +`, `* 2`, `)`), a missing `)`, tokens left over
  after a complete expression (`1 2`), and a malformed argument list
  (`SUM(1,)`, `SUM(,1)`, `SUM(1 2)`).

Precedence, lowest to highest (a Pratt parser):

| level | operators | associativity |
|---|---|---|
| 1 | `=` `<>` `<` `>` `<=` `>=` | left |
| 2 | `&` | left |
| 3 | `+` `-` | left |
| 4 | `*` `/` | left |
| 5 | `^` | **right**: `2^3^2` is `2^(3^2)` |
| 6 | prefix `-` `+` | binds tighter than `^`: `-2^2` is `(-2)^2` = 4 |
| 7 | postfix `%` | tightest: `-5%` is `-(5%)`; `2^50%` is `2^(50%)` |

Parentheses group. `NAME (` starts a call; arguments are full expressions
separated by commas. Examples:

    parse("1+2*3")   == Binary("+", Number(1.0), Binary("*", Number(2.0), Number(3.0)))
    parse("-A1^2")   == Binary("^", Unary("-", Ref("A1")), Number(2.0))
    parse("sum(a1:b2)") == Call("SUM", (RangeRef("A1", "B2"),))
    parse("a1&\"x\"=\"1x\"") == Binary("=", Binary("&", Ref("A1"), Text("x")), Text("1x"))

## Area `evaluator`: `gridcalc/evaluator.py`

- `evaluate(node, get) -> value`. `get(ref: str) -> value` takes a
  canonical ref and returns that cell's value (`None` if empty). The result
  is a value, a `Range` (when the node is a bare `RangeRef`) or `None` (a
  bare `Ref` to an empty cell). It never raises for errors in the data.

Rules by node:

- `Number`, `Text`, `Bool`: their value. `Ref`: `get(ref)`, unchanged.
  `RangeRef`: `Range` of `get` over the block, row-major. `Name`: `NAME`.
- `Unary`: `to_number(operand)`; an Error is returned; `-` negates, `+`
  keeps. `Percent`: `to_number(operand) / 100`.
- `Binary`: evaluate left, then right. If left is an Error return it, else
  if right is an Error return it. Then:
  - `+ - * /`: both sides through `to_number` (an Error from it, left
    first, is returned; a Range gives `VALUE`). `x / 0` is `DIV0`.
  - `^`: like the others, plus: `0 ^ negative` is `DIV0`; a result that is
    not a real number (negative base, fractional exponent) is `NUM`.
  - any arithmetic result that is not finite (overflow) is `NUM`.
  - `&`: both sides through `to_text`, concatenated. `1&2` is `"12"`,
    `2.5&"x"` is `"2.5x"`, `TRUE&""` is `"TRUE"`.
  - comparisons return `bool`. A Range on either side gives `VALUE`. An
    empty side (`None`) becomes `0.0` if the other side is a number or
    None, `""` if text, `False` if bool. Same types compare naturally,
    text **case-insensitively** (`"a" = "A"` is TRUE). Different types
    order number < text < bool, so `1 < "a"` and `"z" < TRUE` are TRUE and
    `1 = "1"` is FALSE.
- `Call`: look `name` up in `gridcalc.functions.REGISTRY` (import
  `gridcalc.functions`, which registers every module). Missing: `NAME`.
  Otherwise evaluate **every** argument (no short-circuit), then return
  `fn(*args)`. If the call raises `TypeError` (wrong number of arguments)
  the result is `VALUE`.

### Function calling convention (every module in `gridcalc/functions/`)

- A function is a plain callable registered with `@register("NAME")`
  (upper-case name), taking positional arguments only.
- Each argument is an already-evaluated value: `float`, `str`, `bool`,
  `None` (an empty cell, given by reference), an `Error` (errors are passed
  in, not short-circuited: the function decides), or a `Range` when the
  argument was a range (`A1:B3`).
- Optional arguments are Python default parameters; an omitted argument
  is simply not passed.
- A function returns one value: `float`, `str`, `bool`, `None` or `Error`.
  It never raises: wrong types give `VALUE`, as below.
- Unless a function says otherwise: a scalar parameter goes through
  `to_number` / `to_text` / `to_bool` as its type requires; an Error from
  that (the argument's own error included) is returned, checking arguments
  left to right; a `Range` where a scalar is expected gives `VALUE`. Whole
  numbers (counts, positions, digits) are truncated toward zero with `int()`.
- **Aggregates** (SUM, PRODUCT, MIN, MAX, AVERAGE, MEDIAN, STDEV) read their
  arguments with `values.numbers_from_args` (in a Range: numbers count,
  text/bool/empty are skipped, an Error is returned; a scalar `"3"` or TRUE
  counts as a number, a scalar `"abc"` is `VALUE`).

## Area `math`: `gridcalc/functions/math.py`

- `SUM(*args)`: sum; nothing to sum gives `0.0`.
- `PRODUCT(*args)`: product; nothing gives `0.0`.
- `MIN(*args)`, `MAX(*args)`: nothing gives `0.0`.
- `ABS(x)`.
- `ROUND(x, digits=0)`: half away from zero, done in decimal on `repr(x)`
  so `ROUND(2.5) = 3`, `ROUND(-2.5) = -3`, `ROUND(1.005, 2) = 1.01`,
  `ROUND(2.675, 2) = 2.68`. Negative digits round left of the point:
  `ROUND(1250, -2) = 1300`, `ROUND(-1234.5, -1) = -1230`.
- `MOD(a, b)`: `a - b*floor(a/b)`, the sign of the divisor: `MOD(-7, 3) =
  2`, `MOD(7, -3) = -2`. `b = 0` gives `DIV0`.
- `POWER(a, b)`: same rules as `^` (`DIV0` for `0` to a negative power,
  `NUM` for a non-real or non-finite result).
- `SQRT(x)`: negative `x` gives `NUM`.

## Area `stats`: `gridcalc/functions/stats.py`

- `AVERAGE(*args)`: mean; no numbers gives `DIV0`.
- `MEDIAN(*args)`: middle value, mean of the two middle ones for an even
  count; no numbers gives `NUM`.
- `COUNT(*args)`: how many numbers. In a Range, cells holding a number
  (not bool). A scalar argument counts 1 if it is a number, a bool, or text
  that `parse_number` accepts; otherwise 0. Errors are not returned, just
  not counted.
- `COUNTA(*args)`: how many non-empty values: in a Range every cell that is
  not `None` (errors included); a scalar counts 1 unless it is `None`.
- `STDEV(*args)`: sample standard deviation (divide by n-1); fewer than 2
  numbers gives `DIV0`.

## Area `logic`: `gridcalc/functions/logic.py`

- `IF(cond, then, otherwise=False)`: `cond` through `to_bool` (an Error
  from it is returned, a Range is `VALUE`); returns `then` or `otherwise`
  unchanged (whatever value they are, errors included).
- `AND(*args)`, `OR(*args)`: in a Range, bools count, numbers count as
  `!= 0`, text and empty cells are skipped, an Error is returned. A scalar
  goes through `to_bool` (`"yes"` is `VALUE`), `None` is skipped. If nothing
  counted, `VALUE`.
- `NOT(x)`: `not to_bool(x)`.
- `IFERROR(value, fallback)`: `fallback` if `value` is an Error, else `value`.

## Area `text`: `gridcalc/functions/text.py`

Text parameters go through `to_text` (so `LEN(12.5)` is 4); a Range is
`VALUE` except in CONCAT.

- `CONCAT(*args)`: every argument's text joined; a Range contributes each
  cell row-major (`None` is `""`); the first Error is returned.
- `LEN(t)` (a float), `UPPER(t)`, `LOWER(t)`.
- `TRIM(t)`: removes leading and trailing spaces and turns every run of
  spaces inside into one space. Only the space character `" "` counts.
- `LEFT(t, n=1)`, `RIGHT(t, n=1)`: the first / last `n` characters (all of
  `t` if `n` is longer). `n < 0` gives `VALUE`.
- `MID(t, start, n)`: `n` characters from position `start` (1-based);
  `start < 1` or `n < 0` gives `VALUE`; `start` past the end gives `""`.
- `SUBSTITUTE(t, old, new, instance)`: without `instance`, replaces every
  `old` with `new`; with it, only the `instance`-th occurrence (1-based;
  `instance < 1` gives `VALUE`; fewer occurrences: `t` unchanged). An empty
  `old` returns `t` unchanged. Case-sensitive.

## Area `lookup`: `gridcalc/functions/lookup.py`

Lookup equality: two numbers by value, two texts case-insensitively, two
bools by value; different types never match (`5` does not match `"5"`);
`None` matches nothing.

- `VLOOKUP(key, table, col, exact=FALSE)`: exact match only. The 4th
  argument, when given, goes through `to_bool` and must be FALSE; TRUE gives
  `VALUE`. Finds the first row of `table` (a Range, else `VALUE`) whose
  first cell matches `key` and returns that row's `col`-th cell (1-based,
  unchanged, so `None` for an empty cell). `col < 1` or `col > width` gives
  `REF` (checked before searching); no match gives `NA`; a `key` that is an
  Error is returned.
- `INDEX(range, row, col)`: the cell at 1-based `row`, `col`. With `col`
  omitted: in a one-row range of width > 1 the single index is the column;
  otherwise `col` is 1. Outside the range (or `< 1`) gives `REF`. Not a
  Range gives `VALUE`.
- `MATCH(key, range, kind=0)`: 1-based position (a float) of the first cell
  matching `key` in a one-row or one-column range, row-major. `kind` must be
  0 (else `VALUE`). A 2-D range or no match gives `NA`.

## Area `conditional`: `gridcalc/functions/conditional.py`

- `SUMIF(range, criteria, sum_range)`: sum of the cells in `sum_range`
  (default: `range`) at the positions where the cell of `range` meets
  `criteria`. Only numbers in `sum_range` are added (text, bools, empty
  skipped); an Error at a matching position is returned.
- `COUNTIF(range, criteria)`: how many cells of `range` meet `criteria`.
  Errors in `range` are never returned: an error cell just matches or not.
- `AVERAGEIF(range, criteria, avg_range)`: mean of the numbers SUMIF would
  add; none gives `DIV0`.
- `range` (and `sum_range`/`avg_range`) not a Range gives `VALUE`; a
  `sum_range`/`avg_range` of a different shape from `range` gives `VALUE`;
  a `criteria` that is an Error is returned; a Range criteria is `VALUE`.

Criteria:
- a number (float): matches cells holding an equal number (not bools, not text).
- a bool: matches cells holding the same bool.
- text: an optional operator prefix, the longest of `>=` `<=` `<>` `>` `<`
  `=` (none means `=`), then the operand.
  - If `parse_number(operand)` is a number, a cell matches when it holds a
    number (not bool) that compares true with it: `">5"`, `"<=2"`, `"=3"`, `"3"`.
  - Otherwise the operand is text: a cell matches when it holds text that
    compares true with it **case-insensitively** (`"apple"` and `"=APPLE"`
    match `"Apple"`; `">b"` matches `"c"`). No wildcards: `*` and `?` are
    literal.
  - `"="` with an empty operand (criteria `"="` or `""`) matches empty cells.
  - `"<>x"` matches exactly the cells `"=x"` does not, **including** empty
    cells, numbers and errors (so `COUNTIF(A1:A4, "<>apple")` counts the
    blanks too).

## Area `dates`: `gridcalc/functions/dates.py`

Dates are serial numbers: the number of days since 1899-12-30 (day 0), so
1900-01-01 is 2, 2000-01-01 is 36526, 2024-03-15 is 45366.

- `DATE(year, month, day)`: each argument truncated to an int. Months
  outside 1..12 roll the year (`DATE(2024, 13, 1)` is 2025-01-01,
  `DATE(2024, 0, 1)` is 2023-12-01); days roll the month from the 1st
  (`DATE(2024, 1, 0)` is 2023-12-31, `DATE(2024, 2, 30)` is 2024-03-01). The
  year is used as given; a date outside 0001-01-01..9999-12-31 gives `NUM`.
  Returns the serial (a float).
- `YEAR(serial)`, `MONTH(serial)`, `DAY(serial)`: `serial` truncated to an
  int; the date's part as a float. Outside the date range: `NUM`.
- `DAYS(end, start)`: `int(end) - int(start)` as a float.

## Area `deps`: `gridcalc/deps.py`

- `references(node) -> set[str]`: canonical refs of every cell the formula
  reads, ranges expanded (`SUM(A1:A3)+B1` -> `{"A1", "A2", "A3", "B1"}`).
  A formula with no references gives `set()`.
- `class CycleError(Exception)`: has `.cells`, a set of refs.
- `find_cycles(graph) -> set[str]`: `graph` maps each formula cell to the
  set of cells it reads. Returns every cell that lies on a cycle (in a
  strongly connected component of more than one cell, or reading itself).
  Cells that only read a cycle are not on it. Refs that are not keys of
  `graph` have no dependencies.
- `topo_order(graph) -> list[str]`: the keys of `graph`, each after every
  key it reads. Order among independent cells is not specified. If there
  is a cycle, raises `CycleError` whose `.cells` is `find_cycles(graph)`.

## Area `sheet`: `gridcalc/sheet.py`

- `Sheet()`: an empty sheet.
- `set(ref, raw)`: `ref` is any form `parse_ref` accepts (else RefError).
  `raw`:
  - `None` or `""`: clears the cell.
  - a `str` starting with `=`: a formula; the rest is `parse`d. If it does
    not parse, `FormulaError` is raised and the sheet is unchanged.
  - other `str`: a number if `parse_number` accepts it (`" 42 "` -> `42.0`);
    else `TRUE`/`FALSE` (any case, surrounding spaces ignored) -> bool; else
    the text exactly as given (not stripped).
  - a `bool` stays a bool; an `int` or `float` becomes a float.
  After `set`, every cell that depends on it, directly or through others,
  has its new value.
- `get(ref) -> value`: the cell's current value; `None` for an empty cell.
  A formula's value is its `evaluate` result, except: `None` (a formula
  reading an empty cell, `=A9`) becomes `0.0`, and a `Range` (`=A1:A3`)
  becomes `VALUE`.
- Every cell on a cycle (`A1: =B1`, `B1: =A1`, or `A1: =A1+1`) has the value
  `CIRC`. A cell that reads a cycle cell gets whatever its formula makes
  of `CIRC` (usually `CIRC`, by error propagation). Breaking the cycle with
  a later `set` restores normal values.
- `raw(ref)`: what was last `set` there (`"=A1+1"`, `"42"`, `5`), or `None`.
- `refs() -> list[str]`: canonical refs of the non-empty cells, sorted by
  row, then column (`["A1", "B1", "A2"]`).

## Area `format`: `gridcalc/format.py`

- `display(value) -> str`, the text a cell shows:
  - `None` -> `""`; `True`/`False` -> `"TRUE"`/`"FALSE"`; an Error -> its
    code; a str -> itself; a Range -> `"#VALUE!"`; a non-finite float ->
    `"#NUM!"`.
  - a number: rounded to 10 significant digits. Zero is `"0"` (also
    `-0.0`). If the rounded value is `d.ddddddddd x 10^e` with
    `-9 <= e <= 14`, it is written in plain decimal with no exponent, no
    trailing zeros after the point, and no point for whole numbers:
    `3.0 -> "3"`, `2.50 -> "2.5"`, `1/3 -> "0.3333333333"`,
    `2/3 -> "0.6666666667"`, `0.1+0.2 -> "0.3"`, `123456789012 ->
    "123456789000"`, `-0.000125 -> "-0.000125"`. Otherwise scientific: the
    mantissa without trailing zeros, `E`, a sign, and at least two exponent
    digits: `1e20 -> "1E+20"`, `1.5e-12 -> "1.5E-12"`, `-2.5e100 ->
    "-2.5E+100"`, `999999999999999 -> "1E+15"`.

## Area `csvio`: `gridcalc/csvio.py`

CSV is read and written with the `csv` module (default dialect), UTF-8.

- `loads_csv(text: str) -> Sheet`: field `j` of line `i` (0-based) goes to
  `format_ref(j, i)` through `Sheet.set` (so `=...` fields are formulas,
  numeric fields numbers); empty fields are skipped.
- `load_csv(path) -> Sheet`: the same from a file.
- `dumps_csv(sheet) -> str`: the computed values, as `display` text, of
  every cell in the rectangle from A1 to the last used column and row
  (empty cells as empty fields). Lines end with `"\n"`. An empty sheet is
  `""`. Example: A1 `1`, B1 `=A1*2`, A2 `x` gives `"1,2\nx,\n"`.
- `save_csv(sheet, path)`: writes `dumps_csv(sheet)` to the file.

## Area `cli`: `gridcalc/cli.py` and `gridcalc/__main__.py`

`python3 -m gridcalc FILE.csv [--cell REF] [--print]` runs
`gridcalc.cli.main(argv=None) -> int` and exits with its result.
`__main__.py` is `import sys; from gridcalc.cli import main; sys.exit(main())`.

- Loads FILE.csv with `load_csv`.
- With neither option, prints one line: `N cells, F formulas, E errors`
  (non-empty cells, cells whose raw text starts with `=`, cells whose value
  is an Error), e.g. `5 cells, 2 formulas, 1 errors`. Exit 0.
- `--cell REF`: prints `display(value)` of that cell and a newline.
- `--print`: prints `dumps_csv(sheet)` (computed values).
- Both: the `--cell` line first, then the CSV.
- A file that cannot be read: `error: cannot read FILE` on stderr, exit 1,
  nothing on stdout. A `--cell` that is not a reference: `error: bad cell
  reference: REF` on stderr, exit 2 (checked before reading the file).
  Usage errors are argparse's (exit 2). Formula errors in the file: `error:
  ` and the message on stderr, exit 1.

## Area `readme`: `README.md`

Add a `## Usage` section to README.md with an interactive Python example
(`>>>` lines and their output) that `python3 -m doctest README.md` passes:
at least 3 examples, building a `Sheet` (imported from `gridcalc.sheet`),
setting at least one formula that calls a function (e.g.
`s.set("A3", "=SUM(A1:A2)")`), and showing `get` results.

## Tests

The project's own tests live in `tests/` and run with
`python3 -m unittest discover -s tests` from the repository root; keep them
passing. Add tests for what you build.
