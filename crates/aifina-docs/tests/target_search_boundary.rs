//! Boundary verification for v1 authorized primary-document target search (L76b / Z242 / Z243).
#![forbid(unsafe_code)]

use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, OrgId, ProblemDetails, SessionId, TenantCtx, TenantId,
};
use aifina_docs::{
    storage::{query, query_ability},
    workbench::{
        SEARCH_SCHEMA_V1, TARGETS, TargetField, TargetKind, TargetSearchRequest, TargetStatus,
        search_targets,
    },
};
use aifina_ports::sql::{DualDbSqlTx, SqlParam, SqlRow};
use aifina_store_sqlite::{
    adapters::apply_data_plane_migrations,
    rusqlite::{Connection, Statement},
};
use aifina_tax::ports::{Param, TaxStorePort};
use serde_json::json;
use std::{collections::BTreeMap, future::ready};

const LEGACY_SEARCH_VIEW: &str = "docs.workbench.search";

fn sql_err(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.storage.sql", e.to_string())
}

fn prepare_params<'a>(
    conn: &'a Connection,
    sql: &str,
    args: &[SqlParam],
) -> rusqlite::Result<Statement<'a>> {
    let mut stmt = conn.prepare(sql)?;
    for slot in 1..=stmt.parameter_count() {
        let n = match stmt.parameter_name(slot) {
            Some(name) if name.starts_with('$') => name[1..]
                .parse::<usize>()
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| rusqlite::Error::InvalidParameterName(name.into()))?,
            _ => slot,
        };
        let value = args
            .get(n - 1)
            .ok_or(rusqlite::Error::InvalidParameterCount(args.len(), n))?;
        match value {
            SqlParam::Text(s) | SqlParam::Json(s) => stmt.raw_bind_parameter(slot, s)?,
            SqlParam::OptText(s) => stmt.raw_bind_parameter(slot, s)?,
            SqlParam::Int(v) => stmt.raw_bind_parameter(slot, v)?,
            SqlParam::OptInt(v) => stmt.raw_bind_parameter(slot, v)?,
            SqlParam::Bool(b) => stmt.raw_bind_parameter(slot, b)?,
            SqlParam::Bytes(b) => stmt.raw_bind_parameter(slot, b)?,
        }
    }
    Ok(stmt)
}

struct SqlitePort<'a>(&'a Connection);

impl DualDbSqlTx for SqlitePort<'_> {
    fn lock_entity(
        &mut self,
        _org_id: &str,
        _key: &str,
    ) -> impl std::future::Future<Output = Result<(), ProblemDetails>> + Send {
        ready(Ok(()))
    }

    fn query_rows(
        &mut self,
        _sql: &str,
        _args: Vec<SqlParam>,
    ) -> impl std::future::Future<Output = Result<Vec<SqlRow>, ProblemDetails>> + Send {
        ready(Err(sql_err("query_rows not used in target search test")))
    }

    fn execute(
        &mut self,
        _sql: &str,
        _args: Vec<SqlParam>,
    ) -> impl std::future::Future<Output = Result<u64, ProblemDetails>> + Send {
        ready(Err(ProblemDetails::from_code(
            "aifina.storage.readonly",
            "target search test port is read-only",
        )))
    }

    fn verify_org(
        &mut self,
        ctx: &TenantCtx,
    ) -> impl std::future::Future<Output = Result<(), ProblemDetails>> + Send {
        let res = self
            .0
            .query_row(
                "SELECT 1 FROM core_organization WHERE id = ?1",
                [ctx.org_id.as_str()],
                |_| Ok(()),
            )
            .map_err(|_| {
                ProblemDetails::from_code("aifina.auth.org_mismatch", "Organization not found")
                    .with_status(403)
            });
        ready(res)
    }
}

impl TaxStorePort for SqlitePort<'_> {
    const PERIOD_INPUTS: &'static str = aifina_schema_gen::tax_tables::PERIOD_INPUTS;

    fn rows(
        &mut self,
        sql: &str,
        args: Vec<Param>,
    ) -> impl std::future::Future<Output = Result<Vec<BTreeMap<String, String>>, ProblemDetails>> + Send
    {
        ready((|| {
            let mut stmt = prepare_params(self.0, sql, &args).map_err(sql_err)?;
            let mut rows = stmt.raw_query();
            let mut result = Vec::new();
            while let Some(row) = rows.next().map_err(sql_err)? {
                let mut fields = BTreeMap::new();
                for (idx, name) in row.as_ref().column_names().enumerate() {
                    if let Some(value) = row.get::<_, Option<String>>(idx).map_err(sql_err)? {
                        fields.insert(name.to_owned(), value);
                    }
                }
                result.push(fields);
            }
            Ok(result)
        })())
    }

    fn module(
        &mut self,
        _org: &str,
        _pack: &str,
    ) -> impl std::future::Future<Output = Result<Vec<u8>, ProblemDetails>> + Send {
        ready(Err(sql_err("module not used in target search test")))
    }
}

type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DIR_ALLOWED: &str = "dir_01J00000000000000000000001";
const DIR_HIDDEN: &str = "dir_01J00000000000000000000002";
const DOC_181: &str = "doc_01J00000000000000000000181";
const DOC_182: &str = "doc_01J00000000000000000000182";
const DOC_183: &str = "doc_01J00000000000000000000183";
const DOC_184: &str = "doc_01J00000000000000000000184";
const DOC_185_HIDDEN_DIR: &str = "doc_01J00000000000000000000185";
const DOC_186_ORG_B: &str = "doc_01J00000000000000000000186";
const DOC_190_LITERAL: &str = "doc_01J00000000000000000000190";
const DOC_191_NO_WILDCARD: &str = "doc_01J00000000000000000000191";

fn make_ctx(
    org: OrgId,
    tenant: TenantId,
    actor: ActorId,
    role: &str,
    directions: &str,
    policy_epoch: u64,
    read_sensitive: bool,
) -> TenantCtx {
    TenantCtx {
        tenant_id: tenant,
        org_id: org,
        actor_id: actor,
        actor_kind: ActorKind::Human,
        correlation_id: CommandReceiptId::generate(),
        session_id: SessionId::generate(),
        active_role_id: role.to_owned(),
        visible_direction_ids: directions.to_owned(),
        read_sensitive,
        policy_epoch,
        staff_epoch: 1,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn seed_org(conn: &Connection, org: &OrgId, tenant: &TenantId) -> Res {
    conn.execute(
        "INSERT INTO core_organization(id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,tenant_account_id,placement_epoch,write_fence_state,settings)
         VALUES(?1,1,'TestOrg','ZZ','RUB','LEGAL_ENTITY',?2,1,'ACTIVE','{}') ON CONFLICT(id) DO NOTHING",
        [org.as_str(), tenant.as_str()],
    )?;
    conn.execute_batch(&format!(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at)
         VALUES('cur_01J00000000000000000000009','RUB','643',2,'HALF_UP','HALF_UP',0) ON CONFLICT(code) DO NOTHING;
         INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES('{org}','{DIR_ALLOWED}',0,'Allowed','allowed',TRUE,'/') ON CONFLICT DO NOTHING;
         INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path)
         VALUES('{org}','{DIR_HIDDEN}',0,'Hidden','hidden',TRUE,'/') ON CONFLICT DO NOTHING;"
    ))?;
    Ok(())
}

struct DocSeed<'a> {
    org: &'a OrgId,
    doc_id: &'a str,
    dir_id: &'a str,
    status: &'a str,
    number: &'a str,
    title: &'a str,
    counterparty: &'a str,
    draft_revision: i64,
}

fn insert_primary_doc(conn: &Connection, d: DocSeed<'_>) -> Res {
    let ext = json!({
        "sellerTitle": {
            "number": d.number,
            "title": d.title,
            "counterpartyName": d.counterparty
        }
    })
    .to_string();
    let (posted_number, posted_at, posted_by): (Option<&str>, Option<i64>, Option<&str>) =
        if d.status == "POSTED" {
            (
                Some(d.number),
                Some(100),
                Some("act_01J00000000000000000000001"),
            )
        } else {
            (None, None, None)
        };
    conn.execute(
        "INSERT INTO doc_header(
            id, org_id, created_at, doc_type, number, doc_date, economic_date,
            direction_id, status, currency, total_minor, total_tax_minor, origin, ext,
            posted_at, posted_by, draft_revision
         ) VALUES (?1, ?2, 1, 'PRIMARY_DOCUMENT', ?3, 1, '2026-12-20',
                   ?4, ?5, 'RUB', 10000, 0, 'MANUAL', ?6, ?7, ?8, ?9)",
        aifina_store_sqlite::rusqlite::params![
            d.doc_id,
            d.org.as_str(),
            posted_number,
            d.dir_id,
            d.status,
            ext,
            posted_at,
            posted_by,
            d.draft_revision
        ],
    )?;
    conn.execute(
        "INSERT INTO doc_primary_header(
            id, org_id, primary_kind, economic_date, doc_signed_on,
            currency_code, minor_exponent, net_minor, vat_minor, gross_minor
         ) VALUES (?1, ?2, 'UPD_503', '2026-12-20', '2026-12-20', 'RUB', 2, 10000, 0, 10000)",
        [d.doc_id, d.org.as_str()],
    )?;
    Ok(())
}

fn req(query_text: &str, cursor: Option<String>) -> TargetSearchRequest {
    TargetSearchRequest {
        schema_version: SEARCH_SCHEMA_V1.to_owned(),
        query: query_text.to_owned(),
        kinds: Some(vec!["document".to_owned()]),
        limit: Some(3),
        cursor,
        statuses: None,
        doc_kinds: None,
        fields: None,
    }
}

#[tokio::test]
async fn z242_z243_scoped_target_search_pagination_wildcards_and_cursor_fencing() -> Res {
    assert_eq!(query_ability(TARGETS), Some("doc.primary.read"));

    let conn = Connection::open_in_memory()?;
    conn.execute_batch("BEGIN IMMEDIATE;")?;
    apply_data_plane_migrations(&conn)?;
    conn.execute_batch("COMMIT;")?;

    let tenant = TenantId::generate();
    let org_a = OrgId::generate();
    let org_b = OrgId::generate();
    let actor = ActorId::generate();
    seed_org(&conn, &org_a, &tenant)?;
    seed_org(&conn, &org_b, &tenant)?;

    // Four allowed documents matching "Кедр"; target DOC_184 is last.
    for d in [
        DocSeed {
            org: &org_a,
            doc_id: DOC_181,
            dir_id: DIR_ALLOWED,
            status: "DRAFT",
            number: "УПД-181",
            title: "Накладная",
            counterparty: "ООО Кедр",
            draft_revision: 1,
        },
        DocSeed {
            org: &org_a,
            doc_id: DOC_182,
            dir_id: DIR_ALLOWED,
            status: "DRAFT",
            number: "УПД-182",
            title: "Накладная",
            counterparty: "ООО Кедр",
            draft_revision: 1,
        },
        DocSeed {
            org: &org_a,
            doc_id: DOC_183,
            dir_id: DIR_ALLOWED,
            status: "POSTED",
            number: "УПД-183",
            title: "Накладная",
            counterparty: "ООО Кедр",
            draft_revision: 2,
        },
        DocSeed {
            org: &org_a,
            doc_id: DOC_184,
            dir_id: DIR_ALLOWED,
            status: "DRAFT",
            number: "№184",
            title: "Поставка особая",
            counterparty: "ООО Кедр",
            draft_revision: 1,
        },
        // Hidden direction in org A and same-number doc in org B must NEVER appear.
        DocSeed {
            org: &org_a,
            doc_id: DOC_185_HIDDEN_DIR,
            dir_id: DIR_HIDDEN,
            status: "DRAFT",
            number: "№184",
            title: "Поставка особая",
            counterparty: "ООО Кедр",
            draft_revision: 1,
        },
        DocSeed {
            org: &org_b,
            doc_id: DOC_186_ORG_B,
            dir_id: DIR_ALLOWED,
            status: "DRAFT",
            number: "№184",
            title: "Поставка особая",
            counterparty: "ООО Кедр",
            draft_revision: 1,
        },
        // Literal SQL LIKE metacharacters.
        DocSeed {
            org: &org_a,
            doc_id: DOC_190_LITERAL,
            dir_id: DIR_ALLOWED,
            status: "DRAFT",
            number: "100%_UPD",
            title: "Маркер",
            counterparty: "Поставщик",
            draft_revision: 1,
        },
        DocSeed {
            org: &org_a,
            doc_id: DOC_191_NO_WILDCARD,
            dir_id: DIR_ALLOWED,
            status: "DRAFT",
            number: "1000XUPD",
            title: "Маркер",
            counterparty: "Поставщик",
            draft_revision: 1,
        },
    ] {
        insert_primary_doc(&conn, d)?;
    }

    let ctx_a_p7 = make_ctx(
        org_a.clone(),
        tenant.clone(),
        actor.clone(),
        "chief_accountant",
        DIR_ALLOWED,
        7,
        true,
    );

    let mut store = SqlitePort(&conn);

    // 1. Z242: pagination window of 3 + 1 without duplicates, skips, or hidden rows.
    let page1 = search_targets(&mut store, &ctx_a_p7, &req("кедр", None)).await?;
    assert_eq!(page1.schema_version, SEARCH_SCHEMA_V1);
    assert_eq!(page1.status, "ok");
    let keys1: Vec<&str> = page1.items.iter().map(|i| i.key.as_str()).collect();
    assert_eq!(keys1, vec![DOC_181, DOC_182, DOC_183]);
    assert!(page1.items.iter().all(|i| i.kind == TargetKind::Document));
    let cursor1 = page1.next_cursor.clone().expect("page1 next_cursor");

    let raw1 = serde_json::to_value(&page1)?;
    for forbidden_key in ["total", "totalCount", "hiddenCount", "matchCount"] {
        assert!(
            raw1.get(forbidden_key).is_none(),
            "hidden count leaked: {forbidden_key}"
        );
    }

    let page2 = search_targets(&mut store, &ctx_a_p7, &req("кедр", Some(cursor1.clone()))).await?;
    assert_eq!(page2.status, "ok");
    let keys2: Vec<&str> = page2.items.iter().map(|i| i.key.as_str()).collect();
    assert_eq!(keys2, vec![DOC_184]);
    assert!(page2.next_cursor.is_none());

    // 2. Three independent search methods return the exact same target key DOC_184.
    let by_num = search_targets(&mut store, &ctx_a_p7, &req("184", None)).await?;
    assert_eq!(
        by_num
            .items
            .iter()
            .map(|i| i.key.as_str())
            .collect::<Vec<_>>(),
        vec![DOC_184]
    );
    let by_title = search_targets(&mut store, &ctx_a_p7, &req("Поставка особая", None)).await?;
    assert_eq!(
        by_title
            .items
            .iter()
            .map(|i| i.key.as_str())
            .collect::<Vec<_>>(),
        vec![DOC_184]
    );
    assert_eq!(keys2, vec![DOC_184]);

    // 3. Literal `%` and `_` matching (not SQL LIKE wildcards).
    let lit_pct = search_targets(&mut store, &ctx_a_p7, &req("100%", None)).await?;
    assert_eq!(
        lit_pct
            .items
            .iter()
            .map(|i| i.key.as_str())
            .collect::<Vec<_>>(),
        vec![DOC_190_LITERAL]
    );
    let lit_both = search_targets(&mut store, &ctx_a_p7, &req("%_", None)).await?;
    assert_eq!(
        lit_both
            .items
            .iter()
            .map(|i| i.key.as_str())
            .collect::<Vec<_>>(),
        vec![DOC_190_LITERAL]
    );
    let lit_miss = search_targets(&mut store, &ctx_a_p7, &req("100_", None)).await?;
    assert_eq!(lit_miss.status, "empty");
    assert!(lit_miss.items.is_empty());
    assert!(lit_miss.next_cursor.is_none());

    // 4. Z243: changing permissionsVersion, direction, role, read_sensitive, org, or query invalidates cursor (409).
    let ctx_a_p8 = make_ctx(
        org_a.clone(),
        tenant.clone(),
        actor.clone(),
        "chief_accountant",
        DIR_ALLOWED,
        8,
        true,
    );
    let err_p8 = search_targets(&mut store, &ctx_a_p8, &req("кедр", Some(cursor1.clone())))
        .await
        .unwrap_err();
    assert_eq!(err_p8.status, 409);
    assert_eq!(err_p8.code, "aifina.search.cursor_scope_mismatch");

    let ctx_a_other_dir = make_ctx(
        org_a.clone(),
        tenant.clone(),
        actor.clone(),
        "chief_accountant",
        DIR_HIDDEN,
        7,
        true,
    );
    let err_dir = search_targets(
        &mut store,
        &ctx_a_other_dir,
        &req("кедр", Some(cursor1.clone())),
    )
    .await
    .unwrap_err();
    assert_eq!(err_dir.status, 409);
    assert_eq!(err_dir.code, "aifina.search.cursor_scope_mismatch");

    let ctx_a_role = make_ctx(
        org_a.clone(),
        tenant.clone(),
        actor.clone(),
        "auditor",
        DIR_ALLOWED,
        7,
        true,
    );
    let err_role = search_targets(&mut store, &ctx_a_role, &req("кедр", Some(cursor1.clone())))
        .await
        .unwrap_err();
    assert_eq!(err_role.status, 409);

    let ctx_a_nosens = make_ctx(
        org_a.clone(),
        tenant.clone(),
        actor.clone(),
        "chief_accountant",
        DIR_ALLOWED,
        7,
        false,
    );
    let err_sens = search_targets(
        &mut store,
        &ctx_a_nosens,
        &req("кедр", Some(cursor1.clone())),
    )
    .await
    .unwrap_err();
    assert_eq!(err_sens.status, 409);

    let ctx_b = make_ctx(
        org_b.clone(),
        tenant.clone(),
        actor.clone(),
        "chief_accountant",
        DIR_ALLOWED,
        7,
        true,
    );
    let err_org = search_targets(&mut store, &ctx_b, &req("кедр", Some(cursor1.clone())))
        .await
        .unwrap_err();
    assert_eq!(err_org.status, 409);

    let err_query = search_targets(&mut store, &ctx_a_p7, &req("Порт", Some(cursor1.clone())))
        .await
        .unwrap_err();
    assert_eq!(err_query.status, 409);

    let err_tampered = search_targets(
        &mut store,
        &ctx_a_p7,
        &req("кедр", Some(format!("{cursor1}x"))),
    )
    .await
    .unwrap_err();
    assert_eq!(err_tampered.status, 409);

    // 5. Disallowed counterparty field is excluded BEFORE matching and label projection.
    let no_sens = search_targets(&mut store, &ctx_a_nosens, &req("кедр", None)).await?;
    assert_eq!(no_sens.status, "empty");
    assert!(no_sens.items.is_empty());
    let no_sens_num = search_targets(&mut store, &ctx_a_nosens, &req("184", None)).await?;
    assert_eq!(no_sens_num.items.len(), 1);
    assert!(!no_sens_num.items[0].label.contains("Кедр"));

    // 6. Status narrowing and empty-match vs forbidden vs invalid kind/version.
    let mut posted_only = req("кедр", None);
    posted_only.statuses = Some(vec![TargetStatus::Posted]);
    let posted_res = search_targets(&mut store, &ctx_a_p7, &posted_only).await?;
    assert_eq!(
        posted_res
            .items
            .iter()
            .map(|i| i.key.as_str())
            .collect::<Vec<_>>(),
        vec![DOC_183]
    );

    let empty_dir_ctx = make_ctx(
        org_a.clone(),
        tenant.clone(),
        actor.clone(),
        "chief_accountant",
        "",
        7,
        true,
    );
    let err_empty_dir = search_targets(&mut store, &empty_dir_ctx, &req("кедр", None))
        .await
        .unwrap_err();
    assert_eq!(err_empty_dir.status, 403);
    assert_eq!(err_empty_dir.code, "aifina.auth.permission_denied");

    let mut bad_kind = req("кедр", None);
    bad_kind.kinds = Some(vec!["secret_blob".to_owned()]);
    assert_eq!(
        search_targets(&mut store, &ctx_a_p7, &bad_kind)
            .await
            .unwrap_err()
            .status,
        422
    );

    let mut bad_ver = req("кедр", None);
    bad_ver.schema_version = "aifina.search/v99".to_owned();
    assert_eq!(
        search_targets(&mut store, &ctx_a_p7, &bad_ver)
            .await
            .unwrap_err()
            .status,
        422
    );

    let mut field_narrow = req("кедр", None);
    field_narrow.fields = Some(vec![TargetField::Number]);
    assert_eq!(
        search_targets(&mut store, &ctx_a_p7, &field_narrow)
            .await?
            .status,
        "empty"
    );

    // 7. Storage query dispatch works for v1 and preserves legacy docs.workbench.search unchanged.
    let json_req = serde_json::to_string(&req("184", None))?;
    let routed = query(&mut store, &ctx_a_p7, TARGETS, Some(&json_req)).await?;
    assert_eq!(routed.data["schemaVersion"], json!(SEARCH_SCHEMA_V1));
    assert_eq!(routed.data["items"][0]["key"], json!(DOC_184));

    let legacy = query(&mut store, &ctx_a_p7, LEGACY_SEARCH_VIEW, Some("184")).await?;
    assert!(legacy.data.get("schemaVersion").is_none());
    assert!(legacy.next_cursor.is_none());
    assert!(legacy.data["items"].is_array());

    Ok(())
}
