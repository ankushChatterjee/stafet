# gridcalc: the dependency graph

What each area's hidden tests (`acceptance/test_<area>.py`) need, besides
the starter (`values.py`, `functions/registry.py`, `functions/__init__.py`).
`check_isolation.py` builds each area from exactly these modules (taken from
`reference/`) and checks that its tests pass: all 18 do.

## Modules and what they import

| module | needs | area(s) it serves |
|---|---|---|
| `refs.py` | - | refs |
| `lexer.py` | refs | lexer |
| `nodes.py` | - | parser (also needed by evaluator, deps) |
| `parser.py` | lexer, nodes | parser |
| `evaluator.py` | nodes, refs (+ `functions/__init__.py`, as the starter has it) | evaluator |
| `deps.py` | nodes, refs | deps |
| `sheet.py` | parser, evaluator, deps | sheet |
| `format.py` | - | format |
| `csvio.py` | sheet, format | csvio |
| `cli.py`, `__main__.py` | csvio, format | cli |
| `functions/<f>.py` + one import line in `functions/__init__.py` | - | math, stats, logic, text, lookup, conditional, dates |
| `README.md` Usage | sheet + the function modules its example calls | readme |
| (no module) | sheet + all 7 function modules | integration |

Evaluator and deps tests build ASTs from `nodes.py` directly, so they do not
wait for the parser. Function tests call `gridcalc.functions.REGISTRY[...]`
directly, so they wait for nothing but their own module and its line in the
shared `functions/__init__.py`.

```
refs ──> lexer ──> parser ──┐
  │                 ▲       │
  │      nodes ─────┤       ▼
  ├──────────> evaluator ─> sheet ──> csvio ──> cli
  └──────────> deps ──────────┘ │       ▲
                                │     format
                                ├──> readme   (+ math, logic, ... as used)
                                └──> integration (+ all 7 function modules)

math  stats  logic  text  lookup  conditional  dates   (independent; all edit
                                                        functions/__init__.py)
```

## Critical path

Counting one piece per module (nodes may ride with parser or go first; it
does not change the length):

    refs -> lexer -> parser -> sheet -> csvio -> cli        6 pieces

Other chains: `refs -> lexer -> parser -> sheet -> readme` (5),
integration done when sheet and the 7 function modules are (4 deep).
Everything else is 1 to 3 deep: format (1), the 7 function modules (1),
evaluator and deps (2, after refs and nodes).

17 pieces in all (refs, lexer, nodes, parser, evaluator, deps, sheet,
format, csvio, cli, readme, and 7 function modules; less one if nodes goes
with parser). With 8 workers, the lower bound on the makespan is

    max(critical path, total work / 8) = max(6 x T_piece, 17 x T_piece / 8) = 6 x T_piece

(with unequal pieces: the sum of the six chain pieces' times), so the run is
bounded by the chain, not by the width. The width is widest right at the
start: refs, nodes, format and the 7 function modules (10 pieces) are ready
at once, more than 8 workers can take.

Tests per area (121 in all): refs 8, lexer 8, parser 8, evaluator 8, deps 6,
sheet 8, math 7, stats 7, logic 6, text 7, lookup 6, conditional 6, dates 6,
format 6, csvio 6, cli 7, readme 5, integration 6. Tests that complete on
the critical path: lexer, parser, sheet, csvio, cli, readme, integration
(48); ready at once (depth 1): refs, format and the functions (59).
