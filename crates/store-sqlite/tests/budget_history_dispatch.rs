//! Real SQLite 3.54 STRICT dispatch proof for versioned budget PUBLISH, HISTORY, and LIMITS (B39a).
use aifina_core::{ActorId, CommandReceiptId, CurrencyCode, OrgId, PrefixedUlid, SessionId, TenantCtx};
use rusqlite::{Connection, TransactionBehavior, params};
use aifina_schema_gen::budget_version_tables;
use serde_json::{Value, json};
use aifina_store_sqlite::adapters::tax;
use aifina_treasury::adapters::sql::treasury_requests::{HISTORY, LIMITS, PUBLISH};

type Err = Box<dyn std::error::Error>;
type TestResult = Result<(), Err>;

const TENANT: &str = "ten_01J00000000000000000000001";

fn make_ctx(org: &OrgId, role: &str, scope: &str, policy_epoch: u64) -> Result<TenantCtx, Err> {
    Ok(serde_json::from_value(json!({
        "tenantId": TENANT,
        "orgId": org,
        "actorId": ActorId::from_parts(1, 0, 1),
        "actorKind": "human",
        "sessionId": SessionId::generate(),
        "activeRoleId": role,
        "policyEpoch": policy_epoch,
        "staffEpoch": 1,
        "correlationId": CommandReceiptId::generate(),
        "visibleDirectionIds": scope,
        "readSensitive": true
    }))?)
}

fn money(minor: i64) -> Value {
    json!({"minor": minor.to_string(), "currency": CurrencyCode::RUB.as_str()})
}

#[test]
fn sqlite_strict_dispatches_publish_history_and_preserves_december_limit() -> TestResult {
    let mut conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    let org_a = OrgId::from_parts(1, 0, 1);
    let org_b = OrgId::from_parts(1, 0, 2);
    let dir_1 = PrefixedUlid::from_parts("dir", 1, 0, 1)?;
    let art_1 = PrefixedUlid::from_parts("art", 1, 0, 1)?;
    let lim_1 = PrefixedUlid::from_parts("lim", 1, 0, 1)?;
    let brv_1 = PrefixedUlid::from_parts("brv", 1, 0, 1)?;
    let brv_2 = PrefixedUlid::from_parts("brv", 1, 0, 2)?;
    let bop_1 = PrefixedUlid::from_parts("bop", 1, 0, 1)?;
    let bop_2 = PrefixedUlid::from_parts("bop", 1, 0, 2)?;

    let tx = conn.transaction()?;
    for spec in aifina_schema_gen::baseline_table_specs() {
        tx.execute_batch(&aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict(
            &spec,
        )?)?;
    }
    tax::migrate(&tx).map_err(|e| format!("tax::migrate: {e}"))?;
    tx.execute_batch(&budget_version_tables::upgrade_sql(false)?)?;
    for org in [&org_a, &org_b] {
        tx.execute(
            "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Org','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
            params![org.as_str(), TENANT],
        )?;
    }
    tx.execute(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) VALUES(?1,'RUB','643',2,'HALF_UP','HALF_UP',1) ON CONFLICT(code) DO NOTHING",
        params![PrefixedUlid::from_parts("cur", 1, 0, 1)?.as_str()],
    )?;
    tx.execute(
        "INSERT INTO ref_direction(org_id,id,created_at,name,name_sort_key,is_active,hierarchy_path) VALUES(?1,?2,1,'Main','main',1,'/')",
        params![org_a.as_str(), dir_1.as_str()],
    )?;
    tx.execute(
        "INSERT INTO ref_article(org_id,id,created_at,name,name_sort_key,is_active,parent_path,is_sensitive,article_kind,nu_deductible_mode) VALUES(?1,?2,1,'Rent','rent',1,'/',0,'CF_OP','DEDUCTIBLE_100')",
        params![org_a.as_str(), art_1.as_str()],
    )?;
    tx.commit()?;

    let ctx_a = make_ctx(&org_a, "standalone_owner", "*", 7)?;
    let ctx_b = make_ctx(&org_b, "standalone_owner", "*", 7)?;

    // Publish December v1 through tax::command (policyEpoch omitted -> server records 7).
    let v1_payload = json!({
        "id": lim_1,
        "revisionId": brv_1,
        "operationId": bop_1,
        "directionId": dir_1,
        "articleId": art_1,
        "periodMonth": "2026-12",
        "periodStartDay": "2026-12-01",
        "periodEndDay": "2027-01-01",
        "limit": money(10_000_000),
        "policy": "SIGNAL",
        "basisRef": "dec-v1",
        "expectedRevisionNo": null,
        "attemptKey": "attempt-sql-dec-v1",
        "schemaVersion": 1
    });
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let v1_raw = tax::command(&tx, &ctx_a, PUBLISH, &v1_payload, "idem-dec-v1", 1000)?;
    tx.commit()?;
    let v1: Value = serde_json::from_str(&v1_raw)?;
    assert_eq!(v1["revisionNo"], 1);
    assert_eq!(v1["policyEpoch"], 7);

    // Publish January v2 through tax::command.
    let v2_payload = json!({
        "id": lim_1,
        "revisionId": brv_2,
        "operationId": bop_2,
        "directionId": dir_1,
        "articleId": art_1,
        "periodMonth": "2027-01",
        "periodStartDay": "2027-01-01",
        "periodEndDay": "2027-02-01",
        "limit": money(12_000_000),
        "policy": "BLOCKING_ESCALATE",
        "executionLimit": money(8_000_000),
        "executionPolicy": "BLOCKING_ESCALATE",
        "basisRef": "jan-v2",
        "expectedRevisionNo": 1,
        "attemptKey": "attempt-sql-jan-v2",
        "schemaVersion": 1
    });
    let ctx_a_v2 = make_ctx(&org_a, "standalone_owner", "*", 7)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let v2_raw = tax::command(&tx, &ctx_a_v2, PUBLISH, &v2_payload, "idem-jan-v2", 2000)?;
    tx.commit()?;
    let v2: Value = serde_json::from_str(&v2_raw)?;
    assert_eq!(v2["revisionNo"], 2);

    // B39A-01: LIMITS query via real SQLite keeps December row intact.
    let limits_page = tax::query(&conn, &ctx_a, LIMITS, &json!({}), 2100)?;
    let dec = limits_page
        .data
        .as_array()
        .and_then(|rows| rows.iter().find(|r| r["id"] == lim_1.as_str()))
        .ok_or("missing december row in LIMITS")?;
    assert_eq!(dec["periodMonth"], "2026-12");
    assert_eq!(dec["limit"]["minor"], "10000000");
    assert_eq!(dec["policy"], "SIGNAL");

    // B39A-04: HISTORY dispatches via tax::query -> storage::query on real SQLite.
    let hist_page = tax::query(
        &conn,
        &ctx_a,
        HISTORY,
        &json!({
            "limitId": lim_1,
            "schemaVersion": 1,
            "periodMonth": "2026-12",
            "confirmedFact": money(6_000_000)
        }),
        2200,
    )?;
    assert_eq!(hist_page.data["activeRevisionNo"], 2);
    assert_eq!(
        hist_page.data["revisions"].as_array().map(Vec::len),
        Some(2)
    );
    assert_eq!(hist_page.data["planFact"]["plan"]["minor"], "10000000");
    assert_eq!(
        hist_page.data["planFact"]["factMinusPlan"]["minor"],
        "-4000000"
    );

    // Switch ORG_A -> ORG_B -> ORG_A: ORG_B cannot read ORG_A history.
    let err_b = tax::query(
        &conn,
        &ctx_b,
        HISTORY,
        &json!({ "limitId": lim_1, "schemaVersion": 1 }),
        2300,
    )
    .expect_err("ORG_B must not read ORG_A budget history");
    assert!(matches!(err_b.status, 403 | 404));
    let hist_back = tax::query(
        &conn,
        &ctx_a,
        HISTORY,
        &json!({ "limitId": lim_1, "schemaVersion": 1 }),
        2400,
    )?;
    assert_eq!(hist_back.data["activeRevisionNo"], 2);
    Ok(())
}
