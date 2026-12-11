//! Independent fact branches reduced to the same (row, column) grain before alignment.
use super::query_cost_guard::{EAGER_CELLS, Expansion, QueryCostGuard};
use aifina_core::{CurrencyCode, Money, OrgId, PrefixedUlid};
use std::collections::BTreeMap;

/// A single observation at the native grain of one branch.
pub struct PivotFact {
    /// Organization owning the observed dimensions and measure.
    pub org: OrgId,
    /// Row axis at the requested reporting grain.
    pub row: PrefixedUlid,
    /// Column axis at the requested reporting grain.
    pub column: PrefixedUlid,
    /// Measure from this branch only.
    pub amount: Money,
}

/// One pivot cell. Axis identifiers belong to the scoped input view.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct CellKey {
    /// Row dimension.
    pub row: PrefixedUlid,
    /// Column dimension.
    pub column: PrefixedUlid,
    /// Currency of this cell.
    pub currency: CurrencyCode,
}

/// Cardinality-checked pivot plan. Each branch reads its own facts at their native grain.
#[derive(Debug)]
pub struct PivotPlan {
    /// Fetch policy derived from the estimated matrix size.
    pub expansion: Expansion,
    budget: QueryCostGuard,
}

impl PivotPlan {
    /// Compile the two independent scans and enforce the combined cost limit.
    pub fn compile(
        guard: &QueryCostGuard,
        rows: u64,
        columns: u64,
        branch_scans: [u64; 2],
    ) -> Result<Self, &'static str> {
        let scan = branch_scans[0]
            .checked_add(branch_scans[1])
            .ok_or("ERR_QUERY_COST")?;
        Ok(Self {
            expansion: guard.assess(rows, columns, scan)?,
            budget: *guard,
        })
    }

    /// Aggregate an eager matrix or the cells of one expanded row. Missing branch values stay zero.
    pub fn cells<I>(
        &self,
        org: &OrgId,
        branches: [I; 2],
        parent: Option<&PrefixedUlid>,
    ) -> Result<BTreeMap<CellKey, [i64; 2]>, &'static str>
    where
        I: IntoIterator<Item = PivotFact>,
    {
        if self.expansion == Expansion::LazyChildren && parent.is_none() {
            return Err("ERR_QUERY_PARENT_REQUIRED");
        }
        let cell_limit = match self.expansion {
            Expansion::Eager => self.budget.max_cells.min(EAGER_CELLS),
            Expansion::LazyChildren => self.budget.max_cells,
        };
        let mut remaining = self.budget.max_scan_rows;
        let mut cells = BTreeMap::new();
        for (index, facts) in branches.into_iter().enumerate() {
            for PivotFact {
                org: owner,
                row,
                column,
                amount,
            } in facts
            {
                if owner != *org {
                    return Err("ERR_QUERY_TENANT_SCOPE");
                }
                remaining = remaining.checked_sub(1).ok_or("ERR_QUERY_COST")?;
                if parent.is_some_and(|id| id != &row) {
                    continue;
                }
                let key = CellKey {
                    row,
                    column,
                    currency: amount.currency,
                };
                let sums = cells.entry(key).or_insert([0_i128; 2]);
                sums[index] = sums[index]
                    .checked_add(i128::from(amount.minor))
                    .ok_or("ERR_QUERY_OVERFLOW")?;
                if cells.len() as u64 > cell_limit {
                    return Err("ERR_QUERY_COST");
                }
            }
        }
        cells
            .into_iter()
            .map(|(key, [a, b])| {
                Ok((
                    key,
                    [
                        i64::try_from(a).map_err(|_| "ERR_QUERY_OVERFLOW")?,
                        i64::try_from(b).map_err(|_| "ERR_QUERY_OVERFLOW")?,
                    ],
                ))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn independent_branches_and_expansion_boundary() -> Result<(), Box<dyn std::error::Error>> {
        let guard = QueryCostGuard {
            max_scan_rows: 10,
            max_cells: 10_000,
        };
        let plan = PivotPlan::compile(&guard, 50, 100, [1, 2])?;
        assert_eq!(plan.expansion, Expansion::Eager);
        let id = PrefixedUlid::from_parts("acc", 0, 0, 1)?;
        let org = OrgId::from_parts(0, 0, 1);
        let fact = |n| {
            Ok::<_, aifina_core::MoneyError>(PivotFact {
                org: org.clone(),
                row: id.clone(),
                column: id.clone(),
                amount: Money::new(n, CurrencyCode::EUR)?,
            })
        };
        let cells = plan.cells(&org, [vec![fact(100)?], vec![fact(10)?, fact(20)?]], None)?;
        let other_org = OrgId::from_parts(0, 0, 2);
        assert!(matches!(
            plan.cells(&other_org, [vec![fact(1)?], vec![]], None),
            Err("ERR_QUERY_TENANT_SCOPE")
        ));
        assert_eq!(cells.values().next(), Some(&[100, 30]));
        assert_eq!(
            PivotPlan::compile(&guard, 1, 5_001, [1, 2])?.expansion,
            Expansion::LazyChildren
        );
        assert!(PivotPlan::compile(&guard, u64::MAX, 2, [1, 2]).is_err());
        Ok(())
    }
}
