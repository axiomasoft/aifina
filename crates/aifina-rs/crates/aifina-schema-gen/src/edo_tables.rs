//! Operator mailbox cursors and primary-document transport envelopes.
use crate::{
    LogicalType::{
        CanonicalText as Text, DigestBlob as Blob, MoneyMinorI64 as Minor, PrefixedUlid as Id,
        SignedJcsText as Jcs, UnixEpochMsI64 as Int,
    },
    MutabilityPolicy, TableSpec,
    dual_db_ddl_generator::{ix, opt, req, tbl, uq},
};

const CURSOR: &str = "doc_edo_sync_cursor";
const ENVELOPE: &str = "doc_edo_envelope";

const CHALLENGE: &str = "doc_ukep_challenge";
const SIGNATURE: &str = "doc_ukep_signature";
const QUEUE: &str = "local_cades_enhance_queue";
const REGISTRY: &str = "doc_mchd_registry";
const CACHE: &str = "doc_mchd_cache";

const LIMIT_JCS: &str = r#"(amount_limit_jcs IS NULL) = (amount_limit_minor IS NULL)
        AND (amount_limit_jcs IS NULL OR amount_limit_jcs = '{"currency":"' || currency || '","minor":"' || CAST(amount_limit_minor AS TEXT) || '"}')"#;
const CACHE_MODE: &str = "cache_mode IN ('SINGLE_USE','PERSISTENT')
        AND (cache_mode <> 'PERSISTENT' OR (status = 'REVOKED' AND revocation_effective_at_ms IS NOT NULL))";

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
        tbl(
            CHALLENGE,
            vec![
                req("envelope_id", Id),
                req("actor_id", Id),
                req("session_id", Id),
                req("challenge_jcs", Jcs),
                req("payload_ref", Text),
            ],
            policy,
            vec![ix(
                "doc_ukep_envelope_challenge_idx",
                vec!["org_id", "envelope_id", "id"],
            )],
        ),
        tbl(
            REGISTRY,
            vec![
                req("mchd_guid", Text).with_check("length(trim(mchd_guid)) > 0"),
                req("principal_inn", Text),
                req("representative_vault_id", Id),
                req("valid_from_ms", Int),
                req("valid_to_ms", Int).with_check("valid_from_ms <= valid_to_ms"),
                req("authority_jcs", Jcs),
                opt("amount_limit_minor", Minor)
                    .with_check("amount_limit_minor BETWEEN 0 AND 999999999999999"),
                opt("currency", Text)
                    .with_check("(currency IS NULL) = (amount_limit_minor IS NULL)"),
                opt("amount_limit_jcs", Jcs).with_check(LIMIT_JCS),
            ],
            policy,
            vec![uq(
                "doc_mchd_registry_key_uq",
                vec![
                    "org_id",
                    "mchd_guid",
                    "principal_inn",
                    "representative_vault_id",
                ],
            )],
        ),
        tbl(
            CACHE,
            vec![
                req("mchd_id", Id),
                req("request_id", Id),
                req("received_at_ms", Int),
                opt("consumed_at_ms", Int),
                req("status", Text)
                    .with_check("status IN ('ACTIVE','REVOCATION_PENDING','REVOKED')"),
                opt("revocation_effective_at_ms", Int),
                req("cache_mode", Text).with_check(CACHE_MODE),
                req("evidence_jcs", Jcs),
            ],
            policy,
            vec![uq(
                "doc_mchd_cache_request_uq",
                vec!["org_id", "request_id"],
            )],
        ),
        tbl(
            SIGNATURE,
            vec![
                req("envelope_id", Id),
                req("actor_id", Id),
                req("challenge_id", Id),
                req("signer_vault_id", Id),
                opt("mchd_id", Id),
                req("payload_streebog256", Blob).with_check("length(payload_streebog256) = 32"),
                req("cms_der", Blob).with_check("length(cms_der) > 0"),
                req("cades_level", Text)
                    .with_check("cades_level IN ('CADES_BES','CADES_X_LONG_TYPE1','CADES_E_A')"),
                opt("t_sig_ms", Int)
                    .with_check("cades_level = 'CADES_BES' OR t_sig_ms IS NOT NULL"),
                opt("next_restamp_at_ms", Int),
                req("inspection_jcs", Jcs),
            ],
            policy,
            vec![
                uq("doc_ukep_challenge_uq", vec!["org_id", "challenge_id"]),
                ix("doc_ukep_restamp_idx", vec!["org_id", "next_restamp_at_ms"]),
            ],
        ),
        tbl(
            QUEUE,
            vec![
                req("signature_id", Id),
                req("next_attempt_at_ms", Int),
                req("state", Text).with_check("state IN ('PENDING','DONE')"),
            ],
            policy,
            vec![uq(
                "local_cades_enhance_signature_uq",
                vec!["org_id", "signature_id"],
            )],
        ),
    ]
}

pub(crate) fn append_foreign_keys(table: &str, ddl: &mut String) {
    if matches!(
        table,
        CURSOR
            | ENVELOPE
            | CHALLENGE
            | SIGNATURE
            | QUEUE
            | CACHE
            | REGISTRY
            | "doc_edo_delivery"
            | "doc_edo_artifact"
    ) {
        ddl.push_str(",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id)");
    }
    if table == REGISTRY {
        ddl.push_str(",\n    FOREIGN KEY (currency) REFERENCES ref_currency (code)");
    }
    let references: &[(&str, &str)] = match table {
        REGISTRY => &[("representative_vault_id", "hr_pii_vault")],
        CHALLENGE => &[("envelope_id", ENVELOPE)],
        CACHE => &[("mchd_id", REGISTRY)],
        SIGNATURE => &[
            ("signer_vault_id", "hr_pii_vault"),
            ("envelope_id", ENVELOPE),
            ("mchd_id", REGISTRY),
        ],
        QUEUE => &[("signature_id", SIGNATURE)],
        _ => &[],
    };
    for (column, parent) in references {
        ddl.push_str(&format!(
            ",\n    FOREIGN KEY (org_id, {column}) REFERENCES {parent} (org_id, id)"
        ));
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

// The shared SQLite ID type checks length. Match PG's Crockford alphabet and prefix here.
pub(crate) fn append_sqlite_id_checks(table: &TableSpec, ddl: &mut String) {
    if !matches!(table.name, SIGNATURE | REGISTRY | CACHE | QUEUE | CHALLENGE) {
        return;
    }
    for column in table.columns.iter().filter(|col| col.ty == Id) {
        let c = column.name;
        ddl.push_str(&format!(",\n    CHECK (({c} GLOB '[a-z][a-z][a-z]_[0-7]*' OR {c} GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND length(substr({c},instr({c},'_')+1)) = 26 AND substr({c},-26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, SchemaGenError, baseline_table_specs};

    #[test]
    fn ukep_dual_db_schema_and_rls_generation_test() -> Result<(), SchemaGenError> {
        let baseline = baseline_table_specs();
        for table in [REGISTRY, CACHE, SIGNATURE, QUEUE] {
            let spec = baseline
                .iter()
                .find(|t| t.name == table)
                .expect("registered table");
            assert_eq!(spec.primary_key, ["org_id", "id"]);
            assert_eq!(spec.columns[0].ty, Id);
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{table}', 'org_id'"
            )));
            assert!(sqlite.contains(") STRICT;"));
            assert!(sqlite.contains("substr(id,-26) NOT GLOB"));
            assert!(pg.contains("^[a-z]{3,4}_[0-7][0-9A-HJKMNP-TV-Z]{25}$"));
            for ddl in [pg, sqlite] {
                assert!(ddl.contains("FOREIGN KEY (org_id) REFERENCES core_organization (id)"));
                for part in match table {
                    REGISTRY => &[
                        "REFERENCES hr_pii_vault (org_id, id)",
                        r#"'","minor":"' || CAST(amount_limit_minor AS TEXT) || '"}'"#,
                    ][..],
                    CACHE => &[
                        "status = 'REVOKED' AND revocation_effective_at_ms IS NOT NULL",
                        "doc_mchd_cache_request_uq",
                    ],
                    SIGNATURE => &[
                        "REFERENCES hr_pii_vault (org_id, id)",
                        "doc_ukep_restamp_idx",
                        "inspection_jcs",
                    ],
                    _ => &["REFERENCES doc_ukep_signature (org_id, id)"],
                } {
                    assert!(ddl.contains(part), "{part}");
                }
            }
        }
        Ok(())
    }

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
