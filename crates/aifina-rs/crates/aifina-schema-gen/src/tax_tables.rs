//! Single-source tax catalog, calculation and filing tables.
use crate::{ColumnSpec as C, IndexSpec, LogicalType as T, MutabilityPolicy, RlsConfig, TableSpec};
use T::{
    BoolFlag as Flag, BusinessDate as Date, CanonicalText as Text, DigestBlob as Blob,
    MoneyMinorI64 as Minor, PrefixedUlid as Id, SearchableJson as Json, SignedJcsText as Jcs,
    UnixEpochMsI64 as Int,
};

/// Shared first steps of the transactional tax catalog upgrade, in dependency order.
pub fn catalog_upgrade_sql(
    postgres: bool,
    predecessor: bool,
) -> Result<String, crate::SchemaGenError> {
    let mut ddl = upgrade_sql(postgres, predecessor)?;
    ddl.push_str(&crate::regcloud_tables::upgrade_sql(postgres)?);
    ddl.push_str(&crate::ru_usn_tables::upgrade_sql(postgres)?);
    Ok(ddl)
}

/// Named projections of sealed financial differences, period entries and prior filing evidence.
pub const PERIOD_INPUTS: &str = include_str!("../sql/tax_period_inputs.sql");

const fn req(name: &'static str, ty: T) -> C {
    C::not_null(name, ty)
}
const fn opt(name: &'static str, ty: T) -> C {
    C::nullable(name, ty)
}
fn index(
    name: &'static str,
    columns: Vec<&'static str>,
    unique: bool,
    where_clause: Option<&'static str>,
) -> IndexSpec {
    IndexSpec {
        name,
        columns,
        unique,
        where_clause,
    }
}
#[path = "tax_catalog.rs"]
mod tax_catalog;
#[path = "tax_events.rs"]
mod tax_events;
#[path = "tax_returns.rs"]
mod tax_returns;
/// Tax tables and the two expanded shared catalogs in dependency order.
pub fn tax_tables() -> Vec<TableSpec> {
    let legacy = crate::rls_manifest::legacy_tax_catalogs();
    let mut list = Vec::new();
    for (name, (columns, indexes)) in [
        ("tax_jurisdiction", tax_catalog::tax_jurisdiction()),
        ("tax_pack_install", tax_catalog::tax_pack_install()),
        ("tax_regime", tax_catalog::tax_regime()),
        ("tax_filing_unit", tax_catalog::tax_filing_unit()),
        ("tax_rule", tax_catalog::tax_rule()),
        ("tax_period_lock", tax_events::tax_period_lock()),
        ("tax_event", tax_events::tax_event()),
        ("tax_ledger_entry", tax_events::tax_ledger_entry()),
        ("tax_entry_tag", tax_events::tax_entry_tag()),
        ("tax_threshold_state", tax_events::tax_threshold_state()),
        ("tax_return_snapshot", tax_returns::tax_return_snapshot()),
        ("tax_return_file", tax_returns::tax_return_file()),
        ("tax_control_finding", tax_returns::tax_control_finding()),
        ("tax_pack_apply_log", tax_returns::tax_pack_apply_log()),
        (
            "tax_amendment_proposal",
            tax_returns::tax_amendment_proposal(),
        ),
    ] {
        if let Some(old) = legacy.iter().find(|t| t.name == name) {
            let mut table = old.clone();
            table.rls = RlsConfig::shared_nullable_org();
            for c in columns {
                if let Some(col) = table.columns.iter_mut().find(|p| p.name == c.name) {
                    if c.extra_check.is_some() && col.extra_check.is_none() {
                        col.extra_check = c.extra_check;
                    }
                } else {
                    table.columns.push(c);
                }
            }
            table.indexes = indexes;
            list.push(table);
            continue;
        }
        let global = name == "tax_jurisdiction";
        let mutable = matches!(
            name,
            "tax_period_lock" | "tax_threshold_state" | "tax_pack_install" | "tax_filing_unit"
        );
        list.push(TableSpec {
            schema: "public",
            name,
            columns,
            indexes,
            primary_key: match name {
                "tax_entry_tag" => vec!["ledger_entry_id", "tag_code"],
                "tax_jurisdiction" => vec!["id"],
                _ => vec!["org_id", "id"],
            },
            mutability: if mutable {
                MutabilityPolicy::MutableTenant {
                    allow_delete: false,
                }
            } else {
                MutabilityPolicy::AppendOnlyWorm
            },
            rls: if global {
                RlsConfig::global_catalog()
            } else {
                RlsConfig::tenant()
            },
        });
    }
    list
}
pub(crate) fn extend(specs: &mut Vec<TableSpec>) {
    specs.retain(|t| !matches!(t.name, "tax_regime" | "tax_rule"));
    specs.extend(tax_tables());
}
pub(crate) fn constraints(table: &TableSpec) -> &'static str {
    if matches!(table.name, "tax_rule" | "tax_regime") && !table.rls.shared_nullable_org {
        return "";
    }
    match table.name {
        "tax_jurisdiction" => {
            ",\n    FOREIGN KEY (parent_id) REFERENCES tax_jurisdiction (id) ON DELETE RESTRICT"
        }
        "tax_pack_install" => concat!(
            ",\n    FOREIGN KEY (jurisdiction_id) REFERENCES tax_jurisdiction (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (package_id) REFERENCES regc_package (id) ON DELETE RESTRICT"
        ),
        "tax_regime" => concat!(
            ",\n    UNIQUE (org_id, id)",
            ",\n    FOREIGN KEY (org_id, pack_install_id) REFERENCES tax_pack_install (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (jurisdiction_id) REFERENCES tax_jurisdiction (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, superseded_by_id) REFERENCES tax_regime (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    CHECK (org_id IS NULL OR (id IS NOT NULL AND pack_install_id IS NOT NULL AND jurisdiction_id IS NOT NULL AND code IS NOT NULL AND name IS NOT NULL AND tax_family IS NOT NULL AND accounting_basis IS NOT NULL AND deduction_mode IS NOT NULL AND filing_cadence IS NOT NULL AND valid_from IS NOT NULL AND recorded_at_ms IS NOT NULL AND config_json IS NOT NULL))",
            ",\n    FOREIGN KEY (org_id, pack_install_id, jurisdiction_id) REFERENCES tax_pack_install (org_id, id, jurisdiction_id)"
        ),
        "tax_filing_unit" => concat!(
            ",\n    FOREIGN KEY (org_id, parent_filing_unit_id) REFERENCES tax_filing_unit (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (jurisdiction_id) REFERENCES tax_jurisdiction (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, regime_id) REFERENCES tax_regime (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (org_id, superseded_by_id) REFERENCES tax_filing_unit (org_id, id) DEFERRABLE INITIALLY DEFERRED"
        ),
        "tax_rule" => concat!(
            ",\n    UNIQUE (org_id, id)",
            ",\n    FOREIGN KEY (org_id, pack_install_id) REFERENCES tax_pack_install (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (org_id, regime_id) REFERENCES tax_regime (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (org_id, superseded_by_id) REFERENCES tax_rule (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    CHECK (org_id IS NULL OR (id IS NOT NULL AND pack_install_id IS NOT NULL AND jurisdiction_id IS NOT NULL AND rule_code IS NOT NULL AND rule_kind IS NOT NULL AND priority IS NOT NULL AND rate_num IS NOT NULL AND rate_den IS NOT NULL AND rounding_mode IS NOT NULL AND condition_cel IS NOT NULL AND repartition_json IS NOT NULL AND legal_source_ref IS NOT NULL AND valid_from IS NOT NULL AND recorded_at_ms IS NOT NULL))",
            ",\n    FOREIGN KEY (org_id, pack_install_id, jurisdiction_id) REFERENCES tax_pack_install (org_id, id, jurisdiction_id)"
        ),
        "tax_period_lock" => {
            ",\n    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) DEFERRABLE INITIALLY DEFERRED"
        }
        "tax_event" => concat!(
            ",\n    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (org_id, reverses_event_id) REFERENCES tax_event (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (supply_jurisdiction_id) REFERENCES tax_jurisdiction (id) ON DELETE RESTRICT"
        ),
        "tax_ledger_entry" => concat!(
            ",\n    FOREIGN KEY (org_id, event_id) REFERENCES tax_event (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (jurisdiction_id) REFERENCES tax_jurisdiction (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, rule_id) REFERENCES tax_rule (org_id, id) DEFERRABLE INITIALLY DEFERRED"
        ),
        "tax_entry_tag" => {
            ",\n    FOREIGN KEY (org_id, ledger_entry_id) REFERENCES tax_ledger_entry (org_id, id) DEFERRABLE INITIALLY DEFERRED"
        }
        "tax_threshold_state" => concat!(
            ",\n    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (jurisdiction_id) REFERENCES tax_jurisdiction (id) ON DELETE RESTRICT",
            ",\n    FOREIGN KEY (org_id, rule_id) REFERENCES tax_rule (org_id, id) DEFERRABLE INITIALLY DEFERRED"
        ),
        "tax_return_snapshot" => concat!(
            ",\n    FOREIGN KEY (org_id, filing_unit_id) REFERENCES tax_filing_unit (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (org_id, pack_id) REFERENCES tax_pack_install (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (org_id, base_snapshot_id) REFERENCES tax_return_snapshot (org_id, id) DEFERRABLE INITIALLY DEFERRED"
        ),
        "tax_return_file" => {
            ",\n    FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_return_snapshot (org_id, id) DEFERRABLE INITIALLY DEFERRED"
        }
        "tax_control_finding" => {
            ",\n    FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_return_snapshot (org_id, id) DEFERRABLE INITIALLY DEFERRED"
        }
        "tax_amendment_proposal" => concat!(
            ",\n    FOREIGN KEY (org_id, event_id) REFERENCES tax_event (org_id, id) DEFERRABLE INITIALLY DEFERRED",
            ",\n    FOREIGN KEY (org_id, period_lock_id) REFERENCES tax_period_lock (org_id, id) DEFERRABLE INITIALLY DEFERRED"
        ),
        _ => "",
    }
}
/// Filing-lock and installed-pack integrity guards.
pub const PG_GUARDS: &str = include_str!("../../aifina-store-pg/sql/tax/guards.sql");
/// Filing-lock and installed-pack integrity guards.
pub const SQLITE_GUARDS: &str = include_str!("../../aifina-store-sqlite/sql/tax/guards.sql");

/// Replace predecessor catalog constraints in the enclosing migration transaction.
/// The caller holds the migration lock and has checked for the legacy table shape.
pub fn upgrade_sql(postgres: bool, predecessor: bool) -> Result<String, crate::SchemaGenError> {
    let catalogs = crate::rls_manifest::legacy_tax_catalogs();
    let mut sql = String::new();
    if predecessor {
        // Old catalog tables only have self references in 0003. Preserve exact prior columns.
        for table in &catalogs {
            let n = table.name;
            sql.push_str(&format!(
                "CREATE TEMP TABLE saved_{n} AS SELECT * FROM {n};\nDROP TABLE {n};\n"
            ));
        }
    }
    for table in tax_tables() {
        let ddl = if postgres {
            crate::DualDbDdlCompiler::compile_pg19(&table)?
        } else {
            crate::DualDbDdlCompiler::compile_sqlite_strict(&table)?
        };
        sql.push_str(&ddl);
        if predecessor && let Some(old) = catalogs.iter().find(|old| old.name == table.name) {
            let cols = old
                .columns
                .iter()
                .map(|c| c.name)
                .collect::<Vec<_>>()
                .join(", ");
            let n = table.name;
            sql.push_str(&format!("INSERT INTO {n} ({cols}) SELECT {cols} FROM saved_{n} ORDER BY id;\nDROP TABLE saved_{n};\n"));
        }
    }
    sql.push_str(if postgres { PG_GUARDS } else { SQLITE_GUARDS });
    Ok(sql)
}
