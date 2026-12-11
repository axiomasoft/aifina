//! Immutable signed legal sources and tenant-scoped due-diligence results.
use crate::{
    LogicalType::{
        BusinessDate as Date, CanonicalText as Text, MoneyMinorI64 as Int, PrefixedUlid as Id,
    },
    MutabilityPolicy::AppendOnlyWorm,
    RlsConfig, TableSpec,
    dual_db_ddl_generator::{ix, opt, req, tbl, uq},
};

/// Parent-first evidence catalog.
pub fn tables() -> Vec<TableSpec> {
    let mut tables = Vec::new();
    for (name, keys, period_index) in [
        ("kk_legal_doc_r0", vec!["revision"], "ix_legal_doc_period"),
        (
            "kk_legal_norm_r1",
            vec!["revision", "norm_id"],
            "ix_legal_norm_period",
        ),
        (
            "kk_legal_toc_r2",
            vec!["revision", "norm_id"],
            "ix_legal_toc_period",
        ),
        (
            "kk_legal_cross_ref_edges",
            vec!["revision", "norm_id", "to_revision", "to_norm_id"],
            "ix_legal_edge_period",
        ),
    ] {
        let mut columns: Vec<_> = keys.iter().map(|k| req(k, Id)).collect();
        columns.extend([
            req("valid_from", Date),
            opt("valid_to", Date).with_check("valid_to IS NULL OR valid_from < valid_to"),
            req("published_at", Date),
            req("evidence", Text),
        ]);
        tables.push(TableSpec {
            schema: "public",
            name,
            columns,
            primary_key: keys,
            mutability: AppendOnlyWorm,
            rls: RlsConfig::global_catalog(),
            indexes: vec![ix(
                period_index,
                vec!["valid_from", "published_at", "revision"],
            )],
            sync_class: crate::SyncClass::ClassCMasterData,
            dialect_scope: crate::DialectScope::DualDb,
            constraints: vec![],
        });
    }
    tables.push(tbl(
        "pty_due_diligence_check",
        vec![
            req("party_id", Id),
            req("request_key", Text),
            req("request_digest", Text),
            req("checked_on", Date),
            req("fresh_through", Date),
            req("disposition", Text)
                .with_check("disposition IN ('Green','Yellow','Red','Incomplete')"),
            req("score", Int).with_check("score BETWEEN 0 AND 100"),
            req("deal_jcs", Text),
            req("dossier_ref", Text),
        ],
        AppendOnlyWorm,
        vec![
            uq("uq_diligence_request", vec!["org_id", "request_key"]),
            ix(
                "ix_diligence_latest",
                vec!["org_id", "party_id", "checked_on", "id"],
            ),
        ],
    ));
    tables
}
pub(crate) fn foreign_keys(table: &str) -> &'static str {
    match table {
        "kk_legal_norm_r1" => ", FOREIGN KEY (revision) REFERENCES kk_legal_doc_r0 (revision)",
        "kk_legal_toc_r2" => {
            ", FOREIGN KEY (revision,norm_id) REFERENCES kk_legal_norm_r1 (revision,norm_id)"
        }
        "kk_legal_cross_ref_edges" => {
            ", FOREIGN KEY (revision,norm_id) REFERENCES kk_legal_norm_r1 (revision,norm_id), FOREIGN KEY (to_revision,to_norm_id) REFERENCES kk_legal_norm_r1 (revision,norm_id)"
        }
        "pty_due_diligence_check" => {
            ", FOREIGN KEY (org_id,party_id) REFERENCES party_party (org_id,id)"
        }
        _ => "",
    }
}
pub(crate) fn sqlite_guard(t: &TableSpec) -> String {
    if !t.name.starts_with("kk_legal_") && t.name != "pty_due_diligence_check" {
        return String::new();
    }
    let mut key = t
        .primary_key
        .iter()
        .map(|k| format!("{k}=NEW.{k}"))
        .collect::<Vec<_>>()
        .join(" AND ");
    if t.name == "pty_due_diligence_check" {
        key.push_str(" OR (org_id=NEW.org_id AND request_key=NEW.request_key)");
    }
    format!(
        "CREATE TRIGGER IF NOT EXISTS {n}_no_replace BEFORE INSERT ON {n} WHEN EXISTS(SELECT 1 FROM {n} WHERE {key}) BEGIN SELECT RAISE(ABORT,'ERR_WORM_IMMUTABLE'); END;\n",
        n = t.name
    )
}

/// Runtime has SELECT only on global catalogs. The owner function only projects
/// the exact inventory digest previously registered by the external publisher.
pub(crate) fn pg_installer() -> String {
    let mut sql=String::from("CREATE OR REPLACE FUNCTION axioma.install_legal_sources(pack_hash text, inventory text) RETURNS integer LANGUAGE plpgsql SECURITY DEFINER SET search_path=pg_catalog AS $$ BEGIN
IF NOT EXISTS(SELECT 1 FROM public.regc_package WHERE manifest_hash=pack_hash AND pack_kind='legal_evidence' AND signature_meta::jsonb->>'legalEvidenceSha256'=encode(sha256(convert_to(inventory,'UTF8')),'hex')) THEN RAISE EXCEPTION 'unregistered legal evidence'; END IF;\n");
    for (table, array, keys, fields) in [
        ("kk_legal_doc_r0", "revisions", "revision", "e->>'revision'"),
        (
            "kk_legal_norm_r1",
            "norms",
            "revision,norm_id",
            "e#>>'{key,revision}',e#>>'{key,norm_id}'",
        ),
        (
            "kk_legal_toc_r2",
            "headings",
            "revision,norm_id",
            "e#>>'{key,revision}',e#>>'{key,norm_id}'",
        ),
        (
            "kk_legal_cross_ref_edges",
            "edges",
            "revision,norm_id,to_revision,to_norm_id",
            "e#>>'{from,revision}',e#>>'{from,norm_id}',e#>>'{to,revision}',e#>>'{to,norm_id}'",
        ),
    ] {
        sql.push_str(&format!("INSERT INTO public.{table}({keys},valid_from,valid_to,published_at,evidence) SELECT {fields},e#>>'{{period,valid_from}}',e#>>'{{period,valid_to}}',e#>>'{{period,published_at}}',e::text FROM jsonb_array_elements(inventory::jsonb->'{array}') e WHERE NOT EXISTS(SELECT 1 FROM public.{table} WHERE ({keys})=({fields}) AND evidence::jsonb=e);\n"));
    }
    sql.push_str("RETURN 1; END $$;\nALTER FUNCTION axioma.install_legal_sources(text,text) OWNER TO aifina_owner;\nREVOKE ALL ON FUNCTION axioma.install_legal_sources(text,text) FROM PUBLIC;\nGRANT EXECUTE ON FUNCTION axioma.install_legal_sources(text,text) TO axioma_app;\n");
    sql
}
#[test]
fn legal_evidence_baseline_policies_and_immutability() {
    use crate::DualDbDdlCompiler;
    for spec in tables() {
        let pg = DualDbDdlCompiler::compile_pg19(&spec).unwrap();
        let sqlite = DualDbDdlCompiler::compile_sqlite_strict(&spec).unwrap();
        assert!(sqlite.contains(") STRICT;") && sqlite.contains("_no_replace"));
        assert!(pg.contains("BEFORE UPDATE OR DELETE") && pg.contains("BEFORE TRUNCATE"));
        if spec.name != "kk_legal_doc_r0" {
            assert!(pg.contains("FOREIGN KEY") && sqlite.contains("FOREIGN KEY"))
        }
        if spec.rls.tenant_scoped {
            assert!(pg.contains("install_paired_force_rls") && pg.contains("uq_diligence_request"))
        } else {
            assert!(pg.contains(&format!(
                "GRANT SELECT ON TABLE public.{} TO axioma_app",
                spec.name
            )));
        }
    }
}
