//! Holding consolidation [`SchemaModule`] (`grp_*`, IFRS 10 period mapping & IAS 21 per-entity CTA).

use crate::dual_db_ddl_generator::{
    ColumnSpec, DialectScope, LogicalType as T, MutabilityPolicy, NamedConstraint, RlsConfig,
    SchemaNamespace, SyncClass, TableSpec, ix, opt, req, uq,
};
use crate::schemas::SchemaModule;

/// Composable holding schema module combining baseline `grp_*` tables with IFRS 10 / IAS 21 seams.
pub struct HoldingSchemaModule;

impl SchemaModule for HoldingSchemaModule {
    fn module_id(&self) -> &'static str {
        "holding"
    }

    fn namespace(&self) -> SchemaNamespace {
        SchemaNamespace::Core
    }

    fn tables(&self) -> Vec<TableSpec> {
        let mut tables = crate::holding_tables::tables();
        tables.extend(holding_multicountry_tables());
        tables
    }
}

/// IFRS 10.B93 period-mapping and IAS 21 per-entity CTA rollforward tables.
#[must_use]
pub fn holding_multicountry_tables() -> Vec<TableSpec> {
    vec![
        // IFRS 10.B93 parent/subsidiary period mapping (supports <= 3-month reporting gap)
        TableSpec {
            schema: "public",
            name: "grp_period_mapping",
            columns: vec![
                req("id", T::PrefixedUlid),
                req("org_id", T::PrefixedUlid),
                req("parent_period_id", T::PrefixedUlid),
                req("member_org_id", T::PrefixedUlid),
                req("member_period_id", T::PrefixedUlid),
                req("reporting_gap_days", T::UnixEpochMsI64)
                    .with_check("reporting_gap_days BETWEEN -92 AND 92"),
                ColumnSpec::soft_delete_tombstone(),
                ColumnSpec::unknown_fields(),
            ],
            primary_key: vec!["org_id", "id"],
            mutability: MutabilityPolicy::MutableTenant {
                allow_delete: false,
            },
            rls: RlsConfig::tenant(),
            indexes: vec![uq(
                "uq_grp_period_mapping_pair",
                vec!["org_id", "parent_period_id", "member_org_id"],
            )],
            sync_class: SyncClass::ClassCMasterData,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![NamedConstraint::dual(
                "fk_grp_period_mapping_member",
                "FOREIGN KEY (org_id, member_org_id) REFERENCES grp_perimeter (org_id, member_org_id) ON DELETE RESTRICT",
            )],
        },
        // IAS 21 per-entity Cumulative Translation Adjustment (CTA) WORM rollforward ledger
        TableSpec {
            schema: "public",
            name: "grp_entity_cta_ledger",
            columns: vec![
                req("id", T::PrefixedUlid),
                req("org_id", T::PrefixedUlid),
                req("member_org_id", T::PrefixedUlid),
                req("book_code", T::CanonicalText),
                req("period_label", T::CanonicalText),
                req("functional_currency", T::CanonicalText)
                    .with_check("length(functional_currency) = 3"),
                req("presentation_currency", T::CanonicalText)
                    .with_check("length(presentation_currency) = 3"),
                ColumnSpec::fx_rate_numeric("closing_fx_rate"),
                req("cta_delta_minor", T::MoneyMinorI64),
                req("cta_cumulative_minor", T::MoneyMinorI64),
                req("reclassified_to_pnl", T::BoolFlag).with_default("FALSE", "0"),
                opt("disposal_entry_id", T::PrefixedUlid),
                req("recorded_at", T::UnixEpochMsI64),
            ],
            primary_key: vec!["org_id", "id"],
            mutability: MutabilityPolicy::AppendOnlyWorm,
            rls: RlsConfig::tenant(),
            indexes: vec![ix(
                "idx_grp_entity_cta_member_period",
                vec!["org_id", "member_org_id", "period_label"],
            )],
            sync_class: SyncClass::ClassALedgerWorm,
            dialect_scope: DialectScope::DualDb,
            constraints: vec![
                NamedConstraint::dual(
                    "chk_grp_entity_cta_book",
                    "CHECK (book_code IN ('IFRS','IFRS_ELIMINATION','MGMT','MGMT_ELIM'))",
                ),
                NamedConstraint::dual(
                    "fk_grp_entity_cta_member",
                    "FOREIGN KEY (org_id, member_org_id) REFERENCES grp_perimeter (org_id, member_org_id) ON DELETE RESTRICT",
                ),
            ],
        },
    ]
}
