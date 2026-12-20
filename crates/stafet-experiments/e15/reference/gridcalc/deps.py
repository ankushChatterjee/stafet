"""Which cells a formula reads; evaluation order; cycles."""
from gridcalc.nodes import Binary, Call, Percent, RangeRef, Ref, Unary
from gridcalc.refs import expand_range


class CycleError(Exception):
    def __init__(self, cells):
        self.cells = set(cells)
        super().__init__("cycle through " + ", ".join(sorted(self.cells)))


def references(node):
    out = set()

    def walk(n):
        if isinstance(n, Ref):
            out.add(n.ref)
        elif isinstance(n, RangeRef):
            out.update(expand_range(n.start + ":" + n.end))
        elif isinstance(n, (Unary, Percent)):
            walk(n.operand)
        elif isinstance(n, Binary):
            walk(n.left)
            walk(n.right)
        elif isinstance(n, Call):
            for a in n.args:
                walk(a)

    walk(node)
    return out


def find_cycles(graph):
    """Cells on a cycle: strongly connected components of size > 1, and
    cells that list themselves. Tarjan's algorithm, iterative."""
    index, low, on, stack, out = {}, {}, set(), [], set()
    counter = [0]

    def succ(v):
        return [w for w in graph.get(v, ()) if w in graph]

    for root in graph:
        if root in index:
            continue
        work = [(root, iter(succ(root)))]
        index[root] = low[root] = counter[0]
        counter[0] += 1
        stack.append(root)
        on.add(root)
        while work:
            v, it = work[-1]
            advanced = False
            for w in it:
                if w not in index:
                    index[w] = low[w] = counter[0]
                    counter[0] += 1
                    stack.append(w)
                    on.add(w)
                    work.append((w, iter(succ(w))))
                    advanced = True
                    break
                if w in on:
                    low[v] = min(low[v], index[w])
            if advanced:
                continue
            work.pop()
            if work:
                low[work[-1][0]] = min(low[work[-1][0]], low[v])
            if low[v] == index[v]:
                comp = []
                while True:
                    w = stack.pop()
                    on.discard(w)
                    comp.append(w)
                    if w == v:
                        break
                if len(comp) > 1 or v in graph.get(v, ()):
                    out.update(comp)
    return out


def topo_order(graph):
    cyc = find_cycles(graph)
    if cyc:
        raise CycleError(cyc)
    order, done = [], set()
    for root in graph:
        if root in done:
            continue
        work = [(root, iter([w for w in graph[root] if w in graph]))]
        seen = {root}
        while work:
            v, it = work[-1]
            for w in it:
                if w not in done and w not in seen:
                    seen.add(w)
                    work.append((w, iter([x for x in graph[w] if x in graph])))
                    break
            else:
                work.pop()
                done.add(v)
                order.append(v)
    return order
