//! Tenant-owned regulatory evidence, from source cursors through reviewed release ceremonies.

use crate::{
    LogicalType::{
        BoolFlag, BusinessDate, CanonicalText, DigestBlob, PrefixedUlid, SignedJcsText,
        UnixEpochMsI64,
    },
    MutabilityPolicy::{AppendOnlyWorm, MutableTenant},
    TableSpec,
    dual_db_ddl_generator::{req, tbl, uq},
};

const CURSOR: &str = "regcloud_source_cursor";
const RAW: &str = "regcloud_raw_act";
const DIFF: &str = "regcloud_norm_diff";
const PATCH: &str = "regcloud_candidate_patch";
const SHADOW: &str = "regcloud_shadow_run";
const REVIEW: &str = "regcloud_hitl_review";
const CEREMONY: &str = "regcloud_tuf_ceremony";

/// Single-source tables in parent-before-child order. Only ingestion cursors can advance.
pub fn tables() -> Vec<TableSpec> {
    let recorded = req("recorded_at_ms", UnixEpochMsI64);
    let cursor = tbl(
        CURSOR,
        vec![
            req("source_code", CanonicalText).with_check("length(trim(source_code)) > 0"),
            req("cursor_token", CanonicalText),
            recorded.clone(),
        ],
        MutableTenant {
            allow_delete: false,
        },
        vec![uq(
            "regcloud_source_cursor_org_source_uq",
            vec!["org_id", "source_code"],
        )],
    );
    let raw = tbl(
        RAW,
        vec![
            req("source_cursor_id", PrefixedUlid),
            req("source_uri", CanonicalText),
            req("content_sha256", CanonicalText).with_check(
                "length(content_sha256) = 64 AND content_sha256 = lower(content_sha256)",
            ),
            req("blob_ref", CanonicalText)
                .with_check("blob_ref = ('vault://sha256/' || content_sha256)"),
            req("published_on", BusinessDate),
            recorded.clone(),
        ],
        AppendOnlyWorm,
        vec![],
    );
    let diff = tbl(
        DIFF,
        vec![
            req("raw_act_id", PrefixedUlid),
            req("diff_jcs", SignedJcsText),
            req("verbatim_quote", CanonicalText).with_check("length(trim(verbatim_quote)) > 0"),
            req("effective_on", BusinessDate),
            req("require_exclusion_pair_test", BoolFlag),
            recorded.clone(),
        ],
        AppendOnlyWorm,
        vec![],
    );
    let patch = tbl(
        PATCH,
        vec![
            req("norm_diff_id", PrefixedUlid),
            req("patch_jcs", SignedJcsText),
            req("candidate_sha256", DigestBlob).with_check("length(candidate_sha256) = 32"),
            req("extractor_provider", CanonicalText).with_check(
                "length(trim(extractor_provider)) > 0 AND extractor_provider = lower(trim(extractor_provider))",
            ),
            req("verifier_provider", CanonicalText).with_check(
                "length(trim(verifier_provider)) > 0 AND verifier_provider = lower(trim(verifier_provider)) AND extractor_provider <> verifier_provider",
            ),
            req("verification_jcs", SignedJcsText),
            recorded.clone(),
        ],
        AppendOnlyWorm,
        vec![],
    );
    let shadow = tbl(
        SHADOW,
        vec![
            req("candidate_patch_id", PrefixedUlid),
            req("profiles_total", UnixEpochMsI64).with_check("profiles_total = 500"),
            req("foreign_region_leak_count", UnixEpochMsI64)
                .with_check("foreign_region_leak_count = 0"),
            req("report_jcs", SignedJcsText),
            recorded.clone(),
        ],
        AppendOnlyWorm,
        vec![],
    );
    let review = tbl(
        REVIEW,
        vec![
            req("shadow_run_id", PrefixedUlid),
            req("queue", CanonicalText).with_check("queue IN ('QUEUE_A','QUEUE_B','QUEUE_C')"),
            req("decision", CanonicalText).with_check("decision IN ('APPROVED','REJECTED')"),
            req("votes_jcs", SignedJcsText),
            recorded.clone(),
        ],
        AppendOnlyWorm,
        vec![],
    );
    let ceremony = tbl(
        CEREMONY,
        vec![
            req("hitl_review_id", PrefixedUlid),
            req("target_sha256", DigestBlob).with_check("length(target_sha256) = 32"),
            req("targets_version", UnixEpochMsI64).with_check("targets_version > 0"),
            req("expires_at_ms", UnixEpochMsI64).with_check("expires_at_ms > recorded_at_ms"),
            req("signatures_jcs", SignedJcsText),
            recorded,
        ],
        AppendOnlyWorm,
        vec![],
    );
    vec![cursor, raw, diff, patch, shadow, review, ceremony]
}

/// Checked-in connector upgrade generated from the same catalog as fresh installs.
pub const MIGRATION: &str = "0016_ru_regcloud_law_watch_hitl_and_tuf.sql";

/// Compile the seven evidence tables for an existing installation.
pub fn upgrade_sql(postgres: bool) -> Result<String, crate::SchemaGenError> {
    tables()
        .iter()
        .map(if postgres {
            crate::DualDbDdlCompiler::compile_pg19
        } else {
            crate::DualDbDdlCompiler::compile_sqlite_strict
        })
        .collect()
}

pub(crate) fn append_foreign_keys(name: &str, ddl: &mut String) {
    let parent = match name {
        CURSOR => None,
        RAW => Some(("source_cursor_id", CURSOR)),
        DIFF => Some(("raw_act_id", RAW)),
        PATCH => Some(("norm_diff_id", DIFF)),
        SHADOW => Some(("candidate_patch_id", PATCH)),
        REVIEW => Some(("shadow_run_id", SHADOW)),
        CEREMONY => Some(("hitl_review_id", REVIEW)),
        _ => return,
    };
    ddl.push_str(
        ",\n    FOREIGN KEY (org_id) REFERENCES core_organization (id) ON DELETE RESTRICT",
    );
    if let Some((column, parent)) = parent {
        ddl.push_str(&format!(",\n    FOREIGN KEY (org_id, {column}) REFERENCES {parent} (org_id, id) ON DELETE RESTRICT"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DualDbDdlCompiler, baseline_table_specs};

    #[test]
    fn law_watch_regcloud_schema_dual_ddl_smoke() -> Result<(), Box<dyn std::error::Error>> {
        let pg = include_str!("../../../migrations/pg/0016_ru_regcloud_law_watch_hitl_and_tuf.sql");
        let sqlite =
            include_str!("../../../migrations/sqlite/0016_ru_regcloud_law_watch_hitl_and_tuf.sql");
        assert_eq!(upgrade_sql(true)?, pg);

        // The published SQLite artifact predates strict ULID validation. Compile
        // its original column profile, then pin the exact live delta separately.
        let mut published = String::new();
        let mut current = sqlite.to_owned();
        for mut table in tables() {
            for c in &mut table.columns {
                if c.ty != PrefixedUlid {
                    continue;
                }
                let name = c.name;
                c.ty = CanonicalText;
                c.extra_check = Some(match name {
                    "id" => "length(id) BETWEEN 30 AND 31",
                    "org_id" => "length(org_id) BETWEEN 30 AND 31",
                    "source_cursor_id" => "length(source_cursor_id) BETWEEN 30 AND 31",
                    "raw_act_id" => "length(raw_act_id) BETWEEN 30 AND 31",
                    "norm_diff_id" => "length(norm_diff_id) BETWEEN 30 AND 31",
                    "candidate_patch_id" => "length(candidate_patch_id) BETWEEN 30 AND 31",
                    "shadow_run_id" => "length(shadow_run_id) BETWEEN 30 AND 31",
                    "hitl_review_id" => "length(hitl_review_id) BETWEEN 30 AND 31",
                    _ => return Err("unrecognized historical ID".into()),
                });
                let old = format!("length({name}) BETWEEN 30 AND 31)");
                let strict = format!(
                    "length({name}) BETWEEN 30 AND 31 AND instr({name}, char(0)) = 0 AND ({name} GLOB '[a-z][a-z][a-z]_[0-7]*' OR {name} GLOB '[a-z][a-z][a-z][a-z]_[0-7]*') AND substr({name}, -27, 1) = '_' AND substr({name}, -26) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*')"
                );
                current = current.replace(&old, &strict);
            }
            published.push_str(&DualDbDdlCompiler::compile_sqlite_strict(&table)?);
        }
        assert_eq!(published, sqlite);
        assert_eq!(upgrade_sql(false)?, current);
        let catalog = baseline_table_specs();
        let specs: Vec<_> = catalog
            .iter()
            .filter(|s| s.name.starts_with("regcloud_"))
            .collect();
        assert_eq!(
            specs.iter().map(|t| t.name).collect::<Vec<_>>(),
            [CURSOR, RAW, DIFF, PATCH, SHADOW, REVIEW, CEREMONY]
        );
        for (i, spec) in specs.iter().enumerate() {
            let pg = DualDbDdlCompiler::compile_pg19(spec)?;
            let sqlite = DualDbDdlCompiler::compile_sqlite_strict(spec)?;
            assert!(pg.contains(&format!(
                "CALL axioma.install_paired_force_rls('public', '{}', 'org_id'",
                spec.name
            )));
            assert!(sqlite.contains(") STRICT;"));
            for ddl in [pg, sqlite] {
                assert!(ddl.contains("PRIMARY KEY (org_id, id)"));
                assert!(ddl.contains("REFERENCES core_organization (id)"));
                if i > 0 {
                    assert!(
                        ddl.contains(&format!("REFERENCES {} (org_id, id)", specs[i - 1].name))
                    );
                    assert_eq!(spec.mutability, AppendOnlyWorm);
                }
                match spec.name {
                    CURSOR => assert!(
                        ddl.contains("(org_id, source_code)")
                            && ddl.contains("CREATE UNIQUE INDEX")
                    ),
                    PATCH => assert!(ddl.contains("extractor_provider <> verifier_provider")),
                    SHADOW => assert!(
                        ddl.contains("profiles_total = 500")
                            && ddl.contains("foreign_region_leak_count = 0")
                    ),
                    _ => {}
                }
            }
        }
        Ok(())
    }
}
