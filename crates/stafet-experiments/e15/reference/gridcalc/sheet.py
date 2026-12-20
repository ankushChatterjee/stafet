"""The Sheet."""
from gridcalc.deps import find_cycles, references, topo_order
from gridcalc.evaluator import evaluate
from gridcalc.parser import parse
from gridcalc.refs import normalize_ref, parse_ref
from gridcalc.values import CIRC, VALUE, Range, parse_number


class Sheet:
    def __init__(self):
        self._raw = {}
        self._consts = {}
        self._formulas = {}
        self._values = {}

    def set(self, ref, raw):
        ref = normalize_ref(ref)
        if isinstance(raw, str) and raw.startswith("="):
            node = parse(raw[1:])
            self._consts.pop(ref, None)
            self._formulas[ref] = node
            self._raw[ref] = raw
        else:
            value = self._constant(raw)
            self._formulas.pop(ref, None)
            if value is None:
                self._consts.pop(ref, None)
                self._raw.pop(ref, None)
            else:
                self._consts[ref] = value
                self._raw[ref] = raw
        self._recalc()

    @staticmethod
    def _constant(raw):
        if raw is None:
            return None
        if isinstance(raw, bool):
            return raw
        if isinstance(raw, (int, float)):
            return float(raw)
        if raw == "":
            return None
        n = parse_number(raw)
        if n is not None:
            return n
        if raw.strip().upper() in ("TRUE", "FALSE"):
            return raw.strip().upper() == "TRUE"
        return raw

    def _recalc(self):
        graph = {r: references(n) for r, n in self._formulas.items()}
        values = dict(self._consts)
        cyc = find_cycles(graph)
        for r in cyc:
            values[r] = CIRC
        rest = {r: d for r, d in graph.items() if r not in cyc}
        for r in topo_order(rest):
            v = evaluate(self._formulas[r], values.get)
            if v is None:
                v = 0.0
            elif isinstance(v, Range):
                v = VALUE
            elif isinstance(v, int) and not isinstance(v, bool):
                v = float(v)
            values[r] = v
        self._values = values

    def get(self, ref):
        return self._values.get(normalize_ref(ref))

    def raw(self, ref):
        return self._raw.get(normalize_ref(ref))

    def refs(self):
        return sorted(self._raw, key=lambda r: parse_ref(r)[::-1])
