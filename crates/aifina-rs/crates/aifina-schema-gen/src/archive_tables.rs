//! Additive archive schema, installed after document signatures and TKS demands.

use crate::{
    DualDbDdlCompiler,
    LogicalType::{
        BusinessDate, CanonicalText, DigestBlob, PrefixedUlid, SignedJcsText, UnixEpochMsI64,
    },
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant},
    SchemaGenError, TableSpec,
    dual_db_ddl_generator::{opt, req, tbl, uq},
};

const MANIFEST: &str = "doc_archive_manifest";
const ARTIFACT: &str = "doc_archive_artifact";
const EVIDENCE: &str = "doc_archive_evidence";

pub(crate) fn tables() -> Vec<TableSpec> {
    let mut specs = vec![
        tbl(
            MANIFEST,
            vec![
                req("document_id", PrefixedUlid),
                req("retention_rule", CanonicalText),
                opt("retain_until", BusinessDate),
                req("manifest_jcs", SignedJcsText),
                req("manifest_blake3", DigestBlob).with_check("length(manifest_blake3) = 32"),
            ],
            MutableTenant {
                allow_delete: false,
            },
            vec![],
        ),
        tbl(
            ARTIFACT,
            vec![
                req("manifest_id", PrefixedUlid),
                req("blob_ref", CanonicalText),
                req("filename", CanonicalText).with_check("length(filename) BETWEEN 1 AND 100"),
                req("artifact_sha256", DigestBlob).with_check("length(artifact_sha256) = 32"),
            ],
            AppendOnlyWorm,
            vec![uq(
                "doc_archive_artifact_identity_digest_uq",
                vec!["org_id", "id", "artifact_sha256"],
            )],
        ),
        tbl(
            EVIDENCE,
            vec![
                req("artifact_id", PrefixedUlid),
                req("cades_signature_id", PrefixedUlid),
                req("evidence_seq", UnixEpochMsI64).with_check("evidence_seq >= 1"),
                req("cms_der", DigestBlob).with_check("length(cms_der) > 0"),
                req("restamped_at_ms", UnixEpochMsI64),
            ],
            AppendOnlyWorm,
            vec![uq(
                "doc_archive_evidence_seq_uq",
                vec!["org_id", "cades_signature_id", "evidence_seq"],
            )],
        ),
    ];
    specs.extend(crate::ru_tks_tables::archive_response_tables());
    specs
}

pub(crate) fn parents(table: &str) -> Option<&'static [(&'static str, &'static str)]> {
    Some(match table {
        MANIFEST => &[("document_id", "doc_header")],
        ARTIFACT => &[("manifest_id", MANIFEST)],
        EVIDENCE => &[
            ("artifact_id", ARTIFACT),
            ("cades_signature_id", "doc_ukep_signature"),
        ],
        _ => return None,
    })
}

fn manifest_guards(table: &TableSpec, pg: bool) -> String {
    // All columns other than the horizon are sealed from the first insert.
    let mut guards = table
        .columns
        .iter()
        .filter(|c| c.name != "retain_until")
        .map(|c| format!("NEW.{0} IS DISTINCT FROM OLD.{0}", c.name))
        .collect::<Vec<_>>();
    guards.push("(NEW.retain_until IS NOT NULL AND (OLD.retain_until IS NULL OR NEW.retain_until < OLD.retain_until))".into());
    let predicate = guards.join(" OR ");
    if pg {
        format!(
            "DROP TRIGGER IF EXISTS archive_manifest_sealed ON public.{MANIFEST};
CREATE TRIGGER archive_manifest_sealed BEFORE UPDATE ON public.{MANIFEST}
FOR EACH ROW WHEN ({predicate}) EXECUTE FUNCTION axioma.fn_worm_append_only_guard();
DROP TRIGGER IF EXISTS archive_manifest_delete ON public.{MANIFEST};
CREATE TRIGGER archive_manifest_delete BEFORE DELETE ON public.{MANIFEST}
FOR EACH ROW EXECUTE FUNCTION axioma.fn_worm_append_only_guard();\n"
        )
    } else {
        format!(
            "CREATE TRIGGER IF NOT EXISTS archive_manifest_sealed BEFORE UPDATE ON {MANIFEST}
WHEN {predicate} BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;
CREATE TRIGGER IF NOT EXISTS archive_manifest_delete BEFORE DELETE ON {MANIFEST}
BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n"
        )
    }
}

// SQLite REPLACE can remove a conflicting row without firing its DELETE trigger.
fn guard_replace(t: &TableSpec) -> String {
    let keys = std::iter::once(&t.primary_key)
        .chain(t.indexes.iter().filter(|i| i.unique).map(|i| &i.columns));
    let conflicts = keys
        .map(|cols| {
            let condition = cols
                .iter()
                .map(|c| format!("{c} = NEW.{c}"))
                .collect::<Vec<_>>()
                .join(" AND ");
            format!("EXISTS (SELECT 1 FROM {} WHERE {condition})", t.name)
        })
        .collect::<Vec<_>>()
        .join(" OR ");
    format!(
        "CREATE TRIGGER IF NOT EXISTS archive_no_replace_{n} BEFORE INSERT ON {n} WHEN {conflicts} BEGIN SELECT RAISE(ABORT, 'ERR_WORM_IMMUTABLE'); END;\n",
        n = t.name
    )
}

pub(crate) fn append_guards(ddl: &mut String, t: &TableSpec, postgres: bool) {
    if parents(t.name).is_none()
        && !matches!(
            t.name,
            "ru_tks_demand_archive_response" | "ru_tks_demand_archive_item"
        )
    {
        return;
    }
    if t.name == MANIFEST {
        ddl.push_str(&manifest_guards(t, postgres));
    }
    if !postgres {
        ddl.push_str(&guard_replace(t));
    }
}

/// Complete schema unit for archive custody and item submissions. Apply as one
/// migration inside the caller's transaction after the parent schemas exist.
pub fn upgrade_sql(postgres: bool) -> Result<String, SchemaGenError> {
    let mut ddl = String::new();
    for t in tables() {
        let sql = if postgres {
            DualDbDdlCompiler::compile_pg19(&t)?
        } else {
            DualDbDdlCompiler::compile_sqlite_strict(&t)?
        };
        ddl.push_str(&sql);
        append_guards(&mut ddl, &t, postgres);
    }
    Ok(ddl)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn archive_core_smoke_dual_db_ddl() -> Result<(), SchemaGenError> {
        for pg in [true, false] {
            let ddl = upgrade_sql(pg)?;
            for t in tables() {
                if pg {
                    assert!(ddl.contains(&format!(
                        "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
                        t.name
                    )));
                    let installer = include_str!(
                        "../../../../../infra/pg19/migrations/0002_8guc_initplan_helpers_and_paired_rls_installer.sql"
                    );
                    assert!(
                        installer.contains("FORCE ROW LEVEL SECURITY")
                            && installer.contains("FOR ALL TO axioma_app")
                    );
                } else {
                    assert!(ddl.contains(&format!("archive_no_replace_{}", t.name)));
                }
            }
            if !pg {
                assert_eq!(ddl.matches(") STRICT;").count(), 5);
            }
            for required in [
                "(org_id, cades_signature_id, evidence_seq);",
                "REFERENCES doc_ukep_signature (org_id, id)",
                "REFERENCES doc_archive_manifest (org_id, id)",
                "REFERENCES ru_tks_demand (org_id, id)",
                "REFERENCES doc_archive_artifact (org_id, id, artifact_sha256)",
                "archive_manifest_sealed",
                "NEW.manifest_jcs IS DISTINCT FROM OLD.manifest_jcs",
                "NEW.retain_until < OLD.retain_until",
                "worm_doc_archive_evidence",
                "worm_doc_archive_artifact",
            ] {
                assert!(ddl.contains(required), "missing {required}");
            }
        }
        Ok(())
    }
}
