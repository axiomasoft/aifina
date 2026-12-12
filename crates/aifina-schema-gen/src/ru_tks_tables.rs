//! Tenant-owned TKS submission and response evidence.

use crate::{
    DualDbDdlCompiler,
    LogicalType::{BusinessDate, CanonicalText, PrefixedUlid, UnixEpochMsI64},
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant},
    SchemaGenError, TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

/// Upgrade artifact emitted for each database dialect.
pub const MIGRATION: &str = "0017_ru_tks_submission_outbox_docflow_demands.sql";

const OUTBOX: &str = "ru_tax_submission_outbox";
const FLOW: &str = "ru_tks_docflow";
const DEMAND: &str = "ru_tks_demand";
const ITEM: &str = "ru_tks_demand_item_submission";

/// Parent-first tenant tables with immutable submission links.
pub fn tables() -> Vec<TableSpec> {
    let mutable = MutableTenant {
        allow_delete: false,
    };
    let digest = req("artifact_sha256", CanonicalText)
        .with_check("length(artifact_sha256) = 64 AND artifact_sha256 = lower(artifact_sha256)");
    let outbox = tbl(
        OUTBOX,
        vec![
            req("snapshot_id", PrefixedUlid),
            req("fns_authority_code", CanonicalText).with_check("length(fns_authority_code) = 4"),
            req("form_knd", CanonicalText).with_check("length(form_knd) = 7"),
            digest,
            req("created_at_ms", UnixEpochMsI64),
        ],
        AppendOnlyWorm,
        vec![uq(
            "ru_tax_submission_artifact_uq",
            vec!["org_id", "fns_authority_code", "artifact_sha256"],
        )],
    );
    let flow = tbl(
        FLOW,
        vec![
            // Unsolicited incoming demands may open an operator flow.
            opt("submission_id", PrefixedUlid),
            req("operator_name", CanonicalText),
            req("operator_docflow_id", CanonicalText),
            req("state", CanonicalText).with_check(concat!(
                "state IN ('QUEUED','SENT','DELIVERED_OPERATOR','RECEIVED_FNS',",
                "'ACCEPTED','REJECTED','CLARIFICATION_REQUESTED')",
            )),
            req("updated_at_ms", UnixEpochMsI64),
        ],
        mutable,
        vec![uq(
            "ru_tks_operator_flow_uq",
            vec!["org_id", "operator_name", "operator_docflow_id"],
        )],
    );
    let demand = tbl(
        DEMAND,
        vec![
            req("docflow_id", PrefixedUlid),
            req("demand_number", CanonicalText),
            req("form_knd", CanonicalText).with_check("form_knd = '1165050'"),
            req("article", CanonicalText).with_check("article IN ('88.3','93.1','93')"),
            req("delivered_on", BusinessDate),
            req("received_on", BusinessDate).with_check("received_on >= delivered_on"),
            req("receipt_due_on", BusinessDate).with_check("receipt_due_on > delivered_on"),
            req("answer_due_on", BusinessDate).with_check("answer_due_on > received_on"),
            opt("receipt_sent_at_ms", UnixEpochMsI64),
            opt("fns_authority_code", CanonicalText).with_check("length(fns_authority_code) = 4"),
        ],
        mutable,
        vec![uq(
            "ru_tks_flow_demand_uq",
            vec!["org_id", "docflow_id", "demand_number"],
        )],
    );
    let item = tbl(
        ITEM,
        vec![
            req("demand_id", PrefixedUlid),
            req("item_code", CanonicalText),
            req("submission_id", PrefixedUlid),
        ],
        AppendOnlyWorm,
        vec![uq(
            "ru_tks_demand_item_submission_uq",
            vec!["org_id", "demand_id", "item_code", "submission_id"],
        )],
    );
    vec![outbox, flow, demand, item]
}

const RESPONSE: &str = "ru_tks_demand_archive_response";
const RESPONSE_ITEM: &str = "ru_tks_demand_archive_item";

/// A KND 1184076 submission has a demand as its parent. The existing
/// return-submission outbox instead requires a tax-return snapshot.
pub(crate) fn archive_response_tables() -> [TableSpec; 2] {
    let authority =
        req("fns_authority_code", CanonicalText).with_check("length(fns_authority_code) = 4");
    let response = tbl(
        RESPONSE,
        vec![
            req("demand_id", PrefixedUlid),
            authority.clone(),
            req("form_knd", CanonicalText).with_check("form_knd = '1184076'"),
            req("inventory_sha256", crate::LogicalType::DigestBlob)
                .with_check("length(inventory_sha256) = 32"),
            req("notification_due_on", BusinessDate),
            req("submitted_at_ms", UnixEpochMsI64),
        ],
        AppendOnlyWorm,
        vec![uq(
            "ru_tks_archive_response_authority_uq",
            vec!["org_id", "id", "fns_authority_code"],
        )],
    );
    let item = tbl(
        RESPONSE_ITEM,
        vec![
            req("submission_id", PrefixedUlid),
            req("item_code", CanonicalText).with_check("length(trim(item_code)) > 0"),
            req("artifact_id", PrefixedUlid),
            authority,
            req("artifact_sha256", crate::LogicalType::DigestBlob)
                .with_check("length(artifact_sha256) = 32"),
        ],
        AppendOnlyWorm,
        vec![uq(
            "ru_tks_demand_archive_digest_uq",
            vec!["org_id", "fns_authority_code", "artifact_sha256"],
        )],
    );
    [response, item]
}

pub(crate) fn append_foreign_keys(table: &str, ddl: &mut String) {
    let parents: &[(&str, &str)] = match table {
        RESPONSE => &[("demand_id", DEMAND)],
        RESPONSE_ITEM => {
            ddl.push_str(",\n    FOREIGN KEY (org_id, artifact_id, artifact_sha256) REFERENCES doc_archive_artifact (org_id, id, artifact_sha256) ON DELETE RESTRICT");
            ddl.push_str(",\n    FOREIGN KEY (org_id, submission_id, fns_authority_code) REFERENCES ru_tks_demand_archive_response (org_id, id, fns_authority_code) ON DELETE RESTRICT");
            &[]
        }
        OUTBOX => &[("snapshot_id", "tax_return_snapshot")],
        FLOW => &[("submission_id", OUTBOX)],
        DEMAND => &[("docflow_id", FLOW)],
        ITEM => &[("demand_id", DEMAND), ("submission_id", OUTBOX)],
        _ => match crate::archive_tables::parents(table) {
            Some(p) => p,
            None => return,
        },
    };
    ddl.push_str(
        ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
    );
    for (column, parent) in parents {
        ddl.push_str(&format!(",\n    FOREIGN KEY (org_id, {column}) REFERENCES {parent} (org_id, id) ON DELETE RESTRICT"));
    }
}

/// Emits the same constraints and policies used when initializing a fresh baseline.
pub fn upgrade_sql(postgres: bool) -> Result<String, SchemaGenError> {
    let compile = if postgres {
        DualDbDdlCompiler::compile_pg19
    } else {
        DualDbDdlCompiler::compile_sqlite_strict
    };
    tables().iter().map(compile).collect()
}

#[cfg(test)]
#[path = "../tests/support/tks_release.rs"]
mod tks_release;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tks_smoke_ru_tks_ddl_parity() -> Result<(), Box<dyn std::error::Error>> {
        let baseline = crate::baseline_table_specs();
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let pg_sql = std::fs::read_to_string(
            root.join("migrations/pg/0017_ru_tks_submission_outbox_docflow_demands.sql"),
        )?;
        let sq_sql = std::fs::read_to_string(
            root.join("migrations/sqlite/0017_ru_tks_submission_outbox_docflow_demands.sql"),
        )?;
        for (pg, artifact) in [(true, pg_sql.as_str()), (false, sq_sql.as_str())] {
            assert_eq!(upgrade_sql(pg)?, tks_release::current(pg, artifact));
            for name in [OUTBOX, FLOW, DEMAND, ITEM] {
                assert!(
                    baseline
                        .iter()
                        .any(|t| t.name == name && t.rls.tenant_scoped)
                );
                if pg {
                    assert!(artifact.contains(&format!(
                        "CALL axioma.install_paired_force_rls('public', '{name}', 'org_id'"
                    )));
                }
            }
            if !pg {
                assert_eq!(artifact.matches(") STRICT;").count(), 4);
            }
            assert!(artifact.contains(
                "FOREIGN KEY (org_id, snapshot_id) REFERENCES tax_return_snapshot (org_id, id)"
            ));
            let dedup = artifact.lines().find(|line| {
                line.starts_with(
                    "CREATE UNIQUE INDEX IF NOT EXISTS ru_tax_submission_artifact_uq ON ",
                )
            });
            assert!(dedup.is_some_and(|line| {
                line.ends_with("(org_id, fns_authority_code, artifact_sha256);")
            }));
        }
        Ok(())
    }
}
