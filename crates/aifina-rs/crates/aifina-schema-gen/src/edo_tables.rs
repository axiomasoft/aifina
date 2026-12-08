//! Operator mailbox cursors and primary-document transport envelopes.
use crate::{
    LogicalType::{CanonicalText as Text, PrefixedUlid as Id, UnixEpochMsI64 as Int},
    MutabilityPolicy, TableSpec,
    ru_vat_tables::{opt, req, tbl, uq},
};

const CURSOR: &str = "doc_edo_sync_cursor";
const ENVELOPE: &str = "doc_edo_envelope";

/// Install mailbox projections and delivery records using the same definitions as the baseline.
pub fn upgrade_sql(pg: bool) -> Result<String, crate::SchemaGenError> {
    tables()
        .iter()
        .map(if pg {
            crate::DualDbDdlCompiler::compile_pg19
        } else {
            crate::DualDbDdlCompiler::compile_sqlite_strict
        })
        .collect()
}

pub(crate) fn tables() -> Vec<TableSpec> {
    let policy = MutabilityPolicy::MutableTenant {
        allow_delete: false,
    };
    let mailbox = [
        req("operator_code", Text).with_check("length(trim(operator_code)) > 0"),
        req("box_id", Text).with_check("length(trim(box_id)) > 0"),
    ];
    let mut cursor = mailbox.to_vec();
    cursor.extend([
        req("cursor_token", Text),
        req("overlap_window_seconds", Int)
            .with_default("60", "60")
            .with_check("overlap_window_seconds BETWEEN 0 AND 4294967295"),
    ]);
    let mut envelope = mailbox.to_vec();
    envelope.extend([
        opt("document_id", Id),
        req("counterparty_participant_id", Text),
        opt("message_id", Text),
        opt("entity_id", Text).with_check("(message_id IS NULL) = (entity_id IS NULL)"),
    ]);
    vec![
        tbl(
            CURSOR,
            cursor,
            policy,
            vec![uq(
                "doc_edo_cursor_mailbox_uq",
                vec!["org_id", "operator_code", "box_id"],
            )],
        ),
        tbl(
            ENVELOPE,
            envelope,
            policy,
            vec![uq(
                "doc_edo_envelope_entity_uq",
                vec![
                    "org_id",
                    "operator_code",
                    "box_id",
                    "message_id",
                    "entity_id",
                ],
            )],
        ),
        tbl(
            "doc_edo_artifact",
            vec![req("edo_state", Text), req("custody_refs_jcs", Text)],
            policy,
            vec![],
        ),
        tbl(
            "doc_edo_delivery",
            vec![
                req("delivery_key", Text),
                req("effect_jcs", Text),
                req("state", Text).with_check("state IN ('PENDING','DONE')"),
            ],
            policy,
            vec![uq(
                "doc_edo_delivery_key_uq",
                vec!["org_id", "delivery_key"],
            )],
        ),
    ]
}

pub(crate) fn append_foreign_keys(table: &str, ddl: &mut String) {
    if matches!(
        table,
        CURSOR | ENVELOPE | "doc_edo_delivery" | "doc_edo_artifact"
    ) {
        ddl.push_str(",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id)");
    }
    if table == "doc_edo_artifact" {
        ddl.push_str(",\n    FOREIGN KEY (org_id, id) REFERENCES doc_edo_envelope (org_id, id)");
    }
    if table == ENVELOPE {
        ddl.push_str(
            ",\n    FOREIGN KEY (org_id, document_id) REFERENCES doc_primary_header (org_id, id)",
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn edo_schema_dual_db_and_rls_generation() -> Result<(), SchemaGenError> {
        let baseline = baseline_table_specs();
        let parent = baseline
            .iter()
            .position(|t| t.name == "doc_primary_header")
            .expect("header registered");
        for (table, index, columns) in [
            (
                CURSOR,
                "doc_edo_cursor_mailbox_uq",
                "org_id, operator_code, box_id",
            ),
            (
                ENVELOPE,
                "doc_edo_envelope_entity_uq",
                "org_id, operator_code, box_id, message_id, entity_id",
            ),
        ] {
            let spec = baseline[parent + 1..]
                .iter()
                .find(|t| t.name == table)
                .expect("registered EDO table");
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
            for (ddl, schema) in [(&pg, "public."), (&sqlite, "")] {
                assert!(ddl.contains(&format!(
                    "CREATE UNIQUE INDEX IF NOT EXISTS {index} ON {schema}{table} ({columns});"
                )));
                assert!(ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization (id)"));
                if table == ENVELOPE {
                    assert!(ddl.contains("FOREIGN KEY (org_id, document_id) REFERENCES doc_primary_header (org_id, id)"));
                }
            }
            assert!(sqlite.contains(") STRICT;"));
            assert!(pg.contains(&format!("CALL axioma.install_paired_force_rls('public', '{table}', 'org_id', NULL, NULL, false, false,")));
        }
        let installer = include_str!(
            "../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
        );
        for clause in [
            "ALTER TABLE %s FORCE ROW LEVEL SECURITY",
            "AS RESTRICTIVE FOR ALL TO axioma_app",
            "AS PERMISSIVE FOR SELECT TO axioma_app",
            "AS PERMISSIVE FOR INSERT TO axioma_app",
        ] {
            assert!(installer.contains(clause));
        }
        Ok(())
    }
}
