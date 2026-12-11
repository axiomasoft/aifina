//! Cost allocation over the complete directed lineage of one lot.
use super::invalid;
use aifina_core::{Money, MoneyAllocation, ProblemDetails, QtyMicro};
use std::collections::{BTreeMap, BTreeSet};

/// A quantity transferred between two immutable lineage nodes.
pub struct LotTransfer<'a> {
    /// Source movement identity.
    pub from: &'a str,
    /// Destination movement identity.
    pub to: &'a str,
    /// Strictly positive quantity transferred.
    pub quantity: QtyMicro,
}
/// Resolves final shares in one Hamilton allocation; intermediate balances may retain stock.
pub struct DeltaCostingAllocator;
impl DeltaCostingAllocator {
    /// Validate connectivity, conservation and acyclicity before allocating any money.
    pub fn allocate(
        root: &str,
        initial: QtyMicro,
        total: Money,
        transfers: &[LotTransfer<'_>],
        retained: &[(&str, QtyMicro)],
    ) -> Result<BTreeMap<String, Money>, ProblemDetails> {
        if initial.0 <= 0 {
            return Err(invalid("invalid initial lot quantity"));
        }
        let mut incoming = BTreeMap::from([(root, i128::from(initial.0))]);
        let mut outgoing = BTreeMap::<_, Vec<_>>::new();
        let mut degrees = BTreeMap::<_, usize>::new();
        let mut edges = BTreeSet::new();
        for edge in transfers {
            if edge.quantity.0 <= 0 || edge.to == root || !edges.insert((edge.from, edge.to)) {
                return Err(invalid("duplicate or invalid lineage transfer"));
            }
            outgoing.entry(edge.from).or_default().push(edge);
            *incoming.entry(edge.to).or_default() += i128::from(edge.quantity.0);
            *degrees.entry(edge.to).or_default() += 1;
        }
        let sinks: BTreeMap<_, _> = retained
            .iter()
            .map(|(key, q)| (*key, i128::from(q.0)))
            .collect();
        if sinks.len() != retained.len()
            || sinks
                .iter()
                .any(|(key, q)| *q <= 0 || !incoming.contains_key(key))
        {
            return Err(invalid("invalid terminal quantity"));
        }
        let mut ready = vec![root];
        let mut visited = 0;
        while let Some(node) = ready.pop() {
            visited += 1;
            let mut used = sinks.get(node).copied().unwrap_or_default();
            for edge in outgoing.remove(node).unwrap_or_default() {
                used += i128::from(edge.quantity.0);
                let degree = degrees
                    .get_mut(edge.to)
                    .ok_or_else(|| invalid("missing lineage node"))?;
                *degree -= 1;
                if *degree == 0 {
                    ready.push(edge.to);
                }
            }
            if used != incoming[node] {
                return Err(invalid("incomplete or duplicated lot quantity"));
            }
        }
        if visited != incoming.len() || !outgoing.is_empty() {
            return Err(invalid("cyclic or disconnected lot lineage"));
        }
        MoneyAllocation::allocate_keyed(total, &sinks.into_iter().collect::<Vec<_>>())
            .map_err(invalid)
    }
}
