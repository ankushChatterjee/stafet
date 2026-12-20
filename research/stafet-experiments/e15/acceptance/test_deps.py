"""deps tests build ASTs from gridcalc.nodes directly (no parser)."""
import unittest


class TestDeps(unittest.TestCase):
    def test_references(self):
        from gridcalc.deps import references
        from gridcalc.nodes import Binary, Call, Number, RangeRef, Ref
        node = Binary("+", Call("SUM", (RangeRef("A1", "A3"),)), Ref("B1"))
        self.assertEqual(references(node), {"A1", "A2", "A3", "B1"})
        self.assertEqual(references(Number(1.0)), set())

    def test_references_nested(self):
        from gridcalc.deps import references
        from gridcalc.nodes import Binary, Call, Percent, RangeRef, Ref, Unary
        node = Unary("-", Call("IF", (Binary(">", Ref("C1"), Percent(Ref("C2"))),
                                      RangeRef("A1", "B2"), Ref("C1"))))
        self.assertEqual(references(node), {"C1", "C2", "A1", "B1", "A2", "B2"})

    def test_topo_order_chain(self):
        from gridcalc.deps import topo_order
        g = {"C1": {"B1"}, "B1": {"A1"}, "A1": {"Z9"}}
        self.assertEqual(topo_order(g), ["A1", "B1", "C1"])

    def test_topo_order_diamond(self):
        from gridcalc.deps import topo_order
        g = {"D1": {"B1", "C1"}, "B1": {"A1"}, "C1": {"A1"}, "A1": set(), "E1": set()}
        order = topo_order(g)
        self.assertEqual(sorted(order), sorted(g))
        pos = {c: i for i, c in enumerate(order)}
        for cell, reads in g.items():
            for r in reads:
                self.assertLess(pos[r], pos[cell])

    def test_find_cycles(self):
        from gridcalc.deps import find_cycles
        g = {"A1": {"B1"}, "B1": {"C1"}, "C1": {"A1"}, "D1": {"A1"}, "E1": {"E1"}, "F1": {"Z1"}}
        self.assertEqual(find_cycles(g), {"A1", "B1", "C1", "E1"})
        self.assertEqual(find_cycles({"A1": {"B1"}, "B1": set()}), set())

    def test_topo_order_raises_on_cycle(self):
        from gridcalc.deps import CycleError, topo_order
        with self.assertRaises(CycleError) as cm:
            topo_order({"A1": {"B1"}, "B1": {"A1"}, "C1": {"A1"}})
        self.assertEqual(cm.exception.cells, {"A1", "B1"})
