//! Domain 01 metadata registry and additive module links.
use aifina_core::{CustomRecordId, PrefixedUlid};
use serde::Deserialize;
use serde_json::Value;
/// The closed metadata primitive registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Primitive {
    /// Hierarchical directory.
    Catalog,
    /// Revisable draft with final posting.
    BusinessDocument,
    /// Concurrent stock and cash admission.
    BalanceGuard,
    /// Append-only signed movements.
    AccumulationRegister,
    /// Facts by valid and known time.
    BitemporalInfoRegister,
    /// Immutable accruals with displacements.
    CalculationRegister,
}
/// All supported primitives.
pub const PRIMITIVES: [Primitive; 6] = [
    Primitive::Catalog,
    Primitive::BusinessDocument,
    Primitive::BalanceGuard,
    Primitive::AccumulationRegister,
    Primitive::BitemporalInfoRegister,
    Primitive::CalculationRegister,
];
/// Zero-DDL record stored in the verified sandbox.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CustomRecord {
    /// Custom record identity.
    pub id: CustomRecordId,
    /// Configured custom namespace.
    pub entity_key: String,
    /// Searchable object.
    pub data: Value,
}
/// A typed reference resolved in the same organization and sandbox.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Endpoint {
    /// System entity or custom namespace.
    pub entity: String,
    /// Referenced row.
    pub id: PrefixedUlid,
}
/// Named relation extending the source.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModuleLink {
    /// Link identity.
    pub id: PrefixedUlid,
    /// Source row.
    pub source: Endpoint,
    /// Target row.
    pub target: Endpoint,
    /// Extension field name.
    pub link_name: String,
}
