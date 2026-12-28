//! Resolve supplier item aliases within the tenant, supplier and OKEI unit group.
use aifina_core::{OrgId, PartyId, PrefixedUlid};

/// Catalog scope shared by the OCR observation and its candidate mappings.
#[derive(PartialEq, Eq)]
pub struct SupplierItemScope<'a> {
    /// Organization owning the map.
    pub org: &'a OrgId,
    /// Supplier owning the alias.
    pub supplier: &'a PartyId,
    /// Compatible OKEI unit group.
    pub okei_group: &'a str,
}

/// Observed identifiers and the verbatim printed item description.
pub struct ItemDescription<'a> {
    /// Supplier SKU, when present.
    pub sku: Option<&'a str>,
    /// Trade item barcode, when present.
    pub gtin: Option<&'a str>,
    /// Printed supplier description.
    pub raw_name: &'a str,
}

/// One catalog alias with its source scope.
pub struct SupplierItem<'a> {
    /// Scope under which this alias was learned.
    pub scope: SupplierItemScope<'a>,
    /// Internal catalog identity.
    pub item: &'a PrefixedUlid,
    /// Known identifiers and supplier alias.
    pub description: ItemDescription<'a>,
}

/// Prefer exact identifiers, then the BLAKE3 name key, then an in-group semantic match.
pub struct SupplierItemMatcher;
impl SupplierItemMatcher {
    /// Semantic scores come from the caller's matcher; None means below its threshold.
    /// Ties between distinct catalog items require operator selection.
    pub fn resolve<'a>(
        scope: &SupplierItemScope<'_>,
        printed: &ItemDescription<'_>,
        candidates: &[SupplierItem<'a>],
        semantic: impl Fn(&str, &str) -> Option<u32>,
    ) -> Option<&'a PrefixedUlid> {
        let scoped = candidates.iter().filter(|row| row.scope == *scope);
        let same =
            |a: Option<&str>, b: Option<&str>| a.is_some_and(|s| !s.trim().is_empty()) && a == b;
        let mut ids = scoped.clone().filter(|row| {
            same(printed.sku, row.description.sku) || same(printed.gtin, row.description.gtin)
        });
        if let Some(first) = ids.next() {
            return ids.all(|row| row.item == first.item).then_some(first.item);
        }
        if printed.raw_name.trim().is_empty() {
            return None;
        }
        let name_key = blake3::hash(printed.raw_name.as_bytes());
        let mut aliases = scoped
            .clone()
            .filter(|row| blake3::hash(row.description.raw_name.as_bytes()) == name_key);
        if let Some(first) = aliases.next() {
            return aliases
                .all(|row| row.item == first.item)
                .then_some(first.item);
        }
        let mut best = None;
        let mut item = None;
        for row in scoped {
            if let Some(score) = semantic(printed.raw_name, row.description.raw_name) {
                if Some(score) > best {
                    best = Some(score);
                    item = Some(row.item);
                } else if Some(score) == best && item != Some(row.item) {
                    item = None;
                }
            }
        }
        item
    }
}
