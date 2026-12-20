"""gridcalc: a small spreadsheet engine.

Modules (see SPEC.md for each one's interface):

    values      value types every part shares (written)
    refs        A1 references and ranges
    lexer       formula text -> tokens
    nodes       AST node classes
    parser      tokens -> AST
    evaluator   AST -> value
    deps        which cells a formula reads; ordering; cycles
    sheet       the Sheet
    format      display text for a value
    csvio       CSV in and out
    cli         python3 -m gridcalc
    functions/  the built-in functions, one module per area
"""
