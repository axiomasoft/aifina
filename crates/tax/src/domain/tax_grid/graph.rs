//! Signed tag parsing, safe minor bounds, and acyclic topological sorting for [`super::TaxGridAggregator`].

use std::collections::BTreeMap;

use aifina_core::MAX_SAFE_MONEY_MINOR;

use super::{GridSign, TaxGridError, TaxGridLineSpec, TaxGridTerm};

pub(super) type LineKey = (String, String);

pub(super) fn parse_signed_tag(raw: &str) -> Result<(GridSign, &str), TaxGridError> {
    let (sign, rest) = if let Some(s) = raw.strip_prefix('+') {
        (GridSign::Add, s)
    } else if let Some(s) = raw.strip_prefix('-') {
        (GridSign::Sub, s)
    } else {
        (GridSign::Add, raw)
    };
    if rest.trim().is_empty() || rest.starts_with('+') || rest.starts_with('-') {
        return Err(TaxGridError::InvalidTag(raw.to_owned()));
    }
    Ok((sign, rest))
}

pub(super) fn bounded_minor(value: i128) -> Result<i64, TaxGridError> {
    let n = i64::try_from(value).map_err(|_| TaxGridError::Overflow)?;
    if !(-MAX_SAFE_MONEY_MINOR..=MAX_SAFE_MONEY_MINOR).contains(&n) {
        return Err(TaxGridError::Overflow);
    }
    Ok(n)
}

pub(super) fn topo_sort_lines(
    lines: &BTreeMap<LineKey, TaxGridLineSpec>,
) -> Result<Vec<TaxGridLineSpec>, TaxGridError> {
    let mut state: BTreeMap<LineKey, u8> = BTreeMap::new();
    let mut ordered = Vec::with_capacity(lines.len());

    for key in lines.keys() {
        visit_line(key, lines, &mut state, &mut ordered)?;
    }
    Ok(ordered)
}

fn visit_line(
    key: &LineKey,
    lines: &BTreeMap<LineKey, TaxGridLineSpec>,
    state: &mut BTreeMap<LineKey, u8>,
    ordered: &mut Vec<TaxGridLineSpec>,
) -> Result<(), TaxGridError> {
    match state.get(key).copied() {
        Some(2) => return Ok(()),
        Some(1) => {
            return Err(TaxGridError::CyclicLineReference(format!(
                "{}:{}",
                key.0, key.1
            )));
        }
        _ => {}
    }
    state.insert(key.clone(), 1);
    if let Some(line) = lines.get(key) {
        for term in &line.terms {
            if let TaxGridTerm::LineRef {
                section, line_code, ..
            } = term
            {
                let target = (section.clone(), line_code.clone());
                if !lines.contains_key(&target) {
                    return Err(TaxGridError::UnknownLineRef {
                        from: format!("{}:{}", key.0, key.1),
                        target: format!("{section}:{line_code}"),
                    });
                }
                visit_line(&target, lines, state, ordered)?;
            }
        }
        ordered.push(line.clone());
    }
    state.insert(key.clone(), 2);
    Ok(())
}
