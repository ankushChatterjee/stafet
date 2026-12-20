use std::collections::BTreeSet;

use stafet_proto::Id;

/// Whether `task` needing `needs` would make a cycle. `edges(x)` answers
/// what `x` needs now. Each task is visited once, so a large graph costs
/// one lookup per task reachable from `needs`.
pub fn creates_cycle<F, I>(task: &Id, needs: &[Id], mut edges: F) -> bool
where
    F: FnMut(&Id) -> I,
    I: IntoIterator<Item = Id>,
{
    let mut seen = BTreeSet::new();
    let mut stack: Vec<Id> = needs.to_vec();
    while let Some(n) = stack.pop() {
        if n == *task {
            return true;
        }
        if seen.insert(n) {
            stack.extend(edges(&n));
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use stafet_proto::IdKind;

    use super::*;

    #[test]
    fn finds_cycles_through_the_graph() {
        let [a, b, c, d] = [(); 4].map(|_| Id::new(IdKind::Message));
        let graph: BTreeMap<Id, Vec<Id>> = [(b, vec![c]), (c, vec![d]), (d, vec![])].into();
        let edges = |x: &Id| graph.get(x).cloned().unwrap_or_default();
        assert!(!creates_cycle(&a, &[b], edges));
        // d needing a, where a already reaches d through b and c.
        let mut g2 = graph.clone();
        g2.insert(a, vec![b]);
        assert!(creates_cycle(&d, &[a], |x: &Id| g2
            .get(x)
            .cloned()
            .unwrap_or_default()));
        assert!(creates_cycle(&a, &[a], edges));
    }
}
