//! Receipt evidence is a flat list, even for nested logistics units.
use super::{BTreeMap, BTreeSet, ProblemDetails, QtyMicro, invalid, parse_kiz};
use crate::gs1::valid_sscc;
use serde::Deserialize;

/// One SSCC and its immediate contents.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Container {
    /// GS1 logistics identifier.
    pub sscc: String,
    /// Direct child identifiers.
    #[serde(default)]
    pub children: Vec<String>,
    /// Directly packed unit scans.
    #[serde(default)]
    pub scans: Vec<String>,
}

/// Validate the entire tree before returning scan-to-immediate-container pairs.
pub fn expand(nodes: &[Container], qty: QtyMicro) -> Result<Vec<(&str, &str)>, ProblemDetails> {
    let bad = || invalid("invalid SSCC packing tree");
    if nodes.is_empty() || nodes.len() > 256 || qty.0 <= 0 || qty.0 > 10_000 * QtyMicro::SCALE {
        return Err(bad());
    }
    let mut boxes = BTreeMap::new();
    let mut children = BTreeSet::new();
    let mut count = 0;
    for node in nodes {
        count += node.scans.len();
        if count > 10_000
            || !valid_sscc(&node.sscc)
            || boxes.insert(node.sscc.as_str(), node).is_some()
            || node.scans.is_empty() && node.children.is_empty()
            || node
                .children
                .iter()
                .any(|id| !children.insert(id.as_str()) || children.len() >= nodes.len())
        {
            return Err(bad());
        }
    }
    if i64::try_from(count).map_err(|_| bad())? * QtyMicro::SCALE != qty.0
        || children.len() + 1 != nodes.len()
    {
        return Err(bad());
    }
    let mut stack: Vec<_> = boxes
        .keys()
        .copied()
        .filter(|id| !children.contains(id))
        .collect();
    if stack.len() != 1 {
        return Err(bad());
    }
    let mut seen = BTreeSet::new();
    let mut units = Vec::with_capacity(count);
    while let Some(id) = stack.pop() {
        let node = boxes.remove(id).ok_or_else(bad)?;
        stack.extend(node.children.iter().rev().map(String::as_str));
        for scan in &node.scans {
            if !seen.insert(parse_kiz(scan).ok_or_else(bad)?.0) {
                return Err(bad());
            }
            units.push((scan.as_str(), id));
        }
    }
    if !boxes.is_empty() {
        return Err(bad());
    }
    Ok(units)
}
