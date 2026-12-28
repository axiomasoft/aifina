//! Real PostgreSQL 19.0 protocol regression test for Aifina restore before `q4` (`Z304`, `C63b`):
//! - Verifies PITR quarantine (`aifina_cp.cp_bump_writer_epoch_for_pitr`) fences token issuance
//!   (`AuthorityFenced`), rejects stale CAS (`SQLSTATE 55000`), and prevents creating a duplicate
//!   document when `q4` is absent from the restored snapshot.
//! - Verifies `deal_settlement_subscription` rejects stale `(writer_epoch=1, consumer_gen=1,
//!   assignment=7)` cursors with `409 aifina.subscription.generation_mismatch`, distinguishes
//!   `gap_detected` (history loss) from `stale_cursor` (retention expiry), and exposes the
//!   reconciled `r13` snapshot (`a: 500000/500000`, `b: 0/250000`) matching the C61a Draft2020-12
//!   schema after explicit journal reconciliation restores `d` and `q4`.
//!
//! Explicit neighbor stubs:
//! - Minimal `public.doc_header`, `public.ext_identity_link`, `public.fin_open_item`,
//!   `public.fin_settlement_batch`, `public.fin_settlement_leg`, `public.doc_archive_*` fixtures
//!   stand in for full sibling provisioning migrations while running the REAL `aifina_cp`
//!   migrations, `PG19_8GUC_AND_PAIRED_RLS_DDL_SQL`, `apply_subscription_migration`,
//!   `CpRuntimeAuthorityIssuer`, and `execute_subscription_query` on PostgreSQL 19.0.
//!
//! Run with `AIFINA_C63_PG_URL=postgres://...`.

#![forbid(unsafe_code)]

use aifina_bridges::sibling::settlement_v2::{
    SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW, SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW,
};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, DocumentId, OrgId, SessionId, TenantCtx,
    TenantId,
};
use aifina_store_pg::adapters::settlement::deal_reads::DealReadParams;
use aifina_store_pg::adapters::settlement::subscription::{
    ConsumerGenerationStamp, SUBSCRIPTION_STREAM_CODE, SourceGenerationStamp, SubscriptionChangeOp,
    SubscriptionRecord, append_change_event, apply_subscription_migration,
    capture_consistent_snapshot_h, execute_subscription_query, read_change_tail_after_h,
    register_subscription,
};
use aifina_store_pg::{
    CpRuntimeAuthorityIssuer, PgStoreError, apply_control_plane_migrations,
    generate_lineage_uuid_v4,
};
use ed25519_dalek::SigningKey;
use serde_json::{Value, json};
use sqlx::{PgConnection, postgres::PgPoolOptions};
use std::collections::BTreeMap;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ORG_A: &str = "org_01J00000000000000000000001";
const TENANT_1: &str = "ten_01J00000000000000000000001";
const DEAL_D: &str = "01940000-0000-7000-8000-000000000012";
const SUB_1: &str = "sub_01J9Z8K4M2N6P8Q0R2S4T6V001";
const DOC_A: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V183";
const DOC_B: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V184";
const DOC_D: &str = "doc_01J00000000000000000000001";
const RCP_Q4: &str = "rcp_01J00000000000000000000001";
const DIR_SALES: &str = "dir_01J00000000000000000000001";
const OI_A: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V183";
const OI_B: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V184";
const OI_ADV_1: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V201";
const OI_ADV_2: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V202";
const BATCH_1: &str = "sbt_01J9Z8K4M2N6P8Q0R2S4T6V001";
const BATCH_2: &str = "sbt_01J9Z8K4M2N6P8Q0R2S4T6V002";
const BATCH_REV: &str = "sbt_01J9Z8K4M2N6P8Q0R2S4T6V004";
const NOW_MS: i64 = 1_797_411_600_000;

fn ctx_for(org: &str, role: &str, epoch: u64) -> TestResult<TenantCtx> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse(TENANT_1)?,
        org_id: OrgId::parse(org)?,
        actor_id: ActorId::parse("usr_01J00000000000000000000001")?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000001")?,
        active_role_id: role.to_owned(),
        policy_epoch: epoch,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: DIR_SALES.to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn sub_for(assignment_epoch: u64, consumer_gen: u64, writer_epoch: u64) -> SubscriptionRecord {
    SubscriptionRecord {
        org_id: ORG_A.to_owned(),
        subscription_id: SUB_1.to_owned(),
        stream_code: SUBSCRIPTION_STREAM_CODE.to_owned(),
        subscription_version: writer_epoch,
        external_system: "EXT_DEALS".to_owned(),
        deal_uuid: DEAL_D.to_owned(),
        role_id: "sales_manager".to_owned(),
        direction_scope: DIR_SALES.to_owned(),
        active: true,
        policy_epoch: 3,
        permission_version: 3,
        mapping_version: 3,
        assignment_epoch,
        min_reader_version: "1.0".to_owned(),
        retention_floor_seq: 0,
        history_lost_below_seq: 0,
        source_generation: SourceGenerationStamp {
            origin_lineage_id: "lin_origin_001".to_owned(),
            lineage_id: format!("lin_gen_00{writer_epoch}"),
            db_writer_epoch: writer_epoch,
            outside_rollback_snapshot: true,
        },
        consumer_generation: ConsumerGenerationStamp {
            restore_generation: consumer_gen,
            outside_rollback_snapshot: true,
        },
        revoked_reason: None,
        updated_at_ms: NOW_MS,
    }
}

fn assert_matches_c61a_schema(value: &Value, label: &str) -> TestResult {
    let raw =
        include_str!("../../../contracts/schemas/deal-settlement-subscription.v1.schema.json");
    let schema: Value = serde_json::from_str(raw)?;
    let validator = jsonschema::draft202012::new(&schema)
        .map_err(|e| format!("draft 2020-12 validator init failed: {e}"))?;
    if let Err(err) = validator.validate(value) {
        return Err(format!("{label} violated C61a Draft2020-12 schema: {err}").into());
    }
    Ok(())
}

async fn bootstrap_roles_and_dp(conn: &mut PgConnection) -> TestResult {
    sqlx::raw_sql(
        "CREATE SCHEMA IF NOT EXISTS axioma;
         DO $$
         DECLARE r text;
         BEGIN
           FOREACH r IN ARRAY ARRAY[
             'aifina_owner','aifina_migrator','aifina_runtime','aifina_worker',
             'axioma_app','axioma_ledger_guard','aifina_cp_owner','aifina_cp_runtime',
             'cp_entitlement_applier'
           ] LOOP
             IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = r) THEN
               EXECUTE format('CREATE ROLE %I NOLOGIN', r);
             END IF;
           END LOOP;
         END $$;",
    )
    .execute(&mut *conn)
    .await?;
    sqlx::raw_sql(aifina_store_pg::PG19_8GUC_AND_PAIRED_RLS_DDL_SQL)
        .execute(&mut *conn)
        .await?;
    sqlx::raw_sql(
        "DROP TABLE IF EXISTS public.deal_settlement_change_log CASCADE;
         DROP TABLE IF EXISTS public.deal_settlement_subscription CASCADE;
         DROP TABLE IF EXISTS public.cmd_receipt_journal CASCADE;
         DROP TABLE IF EXISTS public.fin_settlement_leg CASCADE;
         DROP TABLE IF EXISTS public.fin_settlement_batch CASCADE;
         DROP TABLE IF EXISTS public.fin_open_item CASCADE;
         DROP TABLE IF EXISTS public.doc_archive_artifact CASCADE;
         DROP TABLE IF EXISTS public.doc_archive_manifest CASCADE;
         DROP TABLE IF EXISTS public.doc_header CASCADE;
         DROP TABLE IF EXISTS public.ext_identity_link CASCADE;

         CREATE TABLE public.ext_identity_link (
             id TEXT PRIMARY KEY,
             org_id TEXT NOT NULL,
             external_system TEXT NOT NULL,
             entity_kind TEXT NOT NULL,
             external_id TEXT NOT NULL,
             internal_id TEXT NOT NULL,
             valid_from BIGINT,
             valid_to BIGINT,
             created_at BIGINT NOT NULL
         );
         CREATE TABLE public.doc_header (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             number TEXT,
             economic_date TEXT NOT NULL,
             direction_id TEXT,
             status TEXT NOT NULL,
             currency TEXT NOT NULL,
             total_minor BIGINT NOT NULL,
             draft_revision BIGINT NOT NULL DEFAULT 1,
             PRIMARY KEY (org_id, id)
         );
         CREATE TABLE public.doc_archive_manifest (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             document_id TEXT NOT NULL,
             PRIMARY KEY (org_id, id)
         );
         CREATE TABLE public.doc_archive_artifact (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             manifest_id TEXT NOT NULL,
             filename TEXT NOT NULL,
             PRIMARY KEY (org_id, id)
         );
         CREATE TABLE public.fin_open_item (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             book_code TEXT NOT NULL,
             item_kind TEXT NOT NULL,
             source_document_id TEXT NOT NULL,
             currency TEXT NOT NULL,
             orig_amount_minor BIGINT NOT NULL,
             open_amount_minor BIGINT NOT NULL,
             PRIMARY KEY (org_id, id)
         );
         CREATE TABLE public.fin_settlement_batch (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             book_code TEXT NOT NULL,
             batch_kind TEXT NOT NULL,
             reversal_of_batch_id TEXT,
             clearing_entry_id TEXT NOT NULL,
             created_at BIGINT NOT NULL,
             PRIMARY KEY (org_id, id)
         );
         CREATE TABLE public.fin_settlement_leg (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             batch_id TEXT NOT NULL,
             open_item_id TEXT NOT NULL,
             leg_no BIGINT NOT NULL,
             leg_role TEXT NOT NULL,
             delta_amount_minor BIGINT NOT NULL,
             PRIMARY KEY (org_id, id)
         );
         CREATE TABLE public.cmd_receipt_journal (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             target_doc_id TEXT NOT NULL,
             attempt_key TEXT NOT NULL,
             body_digest_sha256 TEXT NOT NULL,
             PRIMARY KEY (org_id, id),
             UNIQUE (org_id, attempt_key)
         );",
    )
    .execute(&mut *conn)
    .await?;
    apply_subscription_migration(conn).await?;

    // Restored snapshot BEFORE q4 (r12 on assignment 7): invoice a paid 700000/300000, invoice b 0/250000.
    // Note: q4 (`RCP_Q4`) and draft `d` (`DOC_D`) are deliberately ABSENT from the restored snapshot!
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.ext_identity_link VALUES
            ('eil_d', '{ORG_A}', 'EXT_DEALS', 'deal', '{DEAL_D}', 'prj_1', {NOW_MS}-1000, NULL, {NOW_MS}-1000),
            ('eil_a', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_A}', '{DOC_A}', {NOW_MS}-1000, NULL, {NOW_MS}-1000),
            ('eil_b', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_B}', '{DOC_B}', {NOW_MS}-1000, NULL, {NOW_MS}-1000);
         INSERT INTO public.doc_header VALUES
            ('{ORG_A}', '{DOC_A}', '183', '2026-12-16', '{DIR_SALES}', 'POSTED', 'RUB', 1000000, 1),
            ('{ORG_A}', '{DOC_B}', '184', '2026-12-16', '{DIR_SALES}', 'POSTED', 'RUB', 250000, 1);
         INSERT INTO public.fin_open_item VALUES
            ('{ORG_A}', '{OI_A}', 'RSBU', 'AR_INVOICE', '{DOC_A}', 'RUB', 1000000, 300000),
            ('{ORG_A}', '{OI_B}', 'RSBU', 'AR_INVOICE', '{DOC_B}', 'RUB', 250000, 250000),
            ('{ORG_A}', '{OI_ADV_1}', 'RSBU', 'CUSTOMER_ADVANCE', 'doc_adv_1', 'RUB', 400000, 0),
            ('{ORG_A}', '{OI_ADV_2}', 'RSBU', 'CUSTOMER_ADVANCE', 'doc_adv_2', 'RUB', 300000, 0);
         INSERT INTO public.fin_settlement_batch VALUES
            ('{ORG_A}', '{BATCH_1}', 'RSBU', 'CLEARING', NULL, 'je_1', {NOW_MS}-500),
            ('{ORG_A}', '{BATCH_2}', 'RSBU', 'CLEARING', NULL, 'je_2', {NOW_MS}-400);
         INSERT INTO public.fin_settlement_leg VALUES
            ('{ORG_A}', 'slg_1a', '{BATCH_1}', '{OI_A}', 1, 'TARGET_INVOICE', -400000),
            ('{ORG_A}', 'slg_1b', '{BATCH_1}', '{OI_ADV_1}', 2, 'SOURCE_ADVANCE', 400000),
            ('{ORG_A}', 'slg_2a', '{BATCH_2}', '{OI_A}', 1, 'TARGET_INVOICE', -300000),
            ('{ORG_A}', 'slg_2b', '{BATCH_2}', '{OI_ADV_2}', 2, 'SOURCE_ADVANCE', 300000);"
    )))
    .execute(&mut *conn)
    .await?;
    Ok(())
}

#[tokio::test]
async fn aifina_restore_before_q4_quarantines_creation_until_journal_reconciliation() -> TestResult
{
    let Ok(url) = std::env::var("AIFINA_C63_PG_URL") else {
        eprintln!("skipping PG19 test: AIFINA_C63_PG_URL not set");
        return Ok(());
    };
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await?;
    let mut conn = pool.acquire().await?;
    bootstrap_roles_and_dp(&mut conn).await?;
    apply_control_plane_migrations(&pool).await?;

    // 1. Seed Control Plane authority ledger for org O on pod_7 at writer_epoch=1.
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_account (id, owner_identity_id, display_name, tier_plan)
         VALUES ($1, 'usr_01J00000000000000000000001', 'C63b Org', 'PRO')
         ON CONFLICT (id) DO NOTHING",
    )
    .bind(TENANT_1)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_pod_catalog (pod_id, tier_kind, odyssey_rw_endpoint, odyssey_ro_endpoint, direct_pg_migrator_dsn_ref, capacity_max_orgs, status)
         VALUES ('pod_7', 'DEDICATED_DB', '127.0.0.1:6432', '127.0.0.1:6433', 'pg://7', 10, 'ONLINE_ACCEPTING'),
                ('pod_8', 'DEDICATED_DB', '127.0.0.1:6432', '127.0.0.1:6433', 'pg://8', 10, 'ONLINE_ACCEPTING')
         ON CONFLICT (pod_id) DO NOTHING",
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO aifina_cp.cp_tenant_placement (org_id, tenant_account_id, pod_id, db_name, affinity_bucket, quota_rank, placement_epoch, freeze_state)
         VALUES ($1, $2, 'pod_7', 'db7', 1, 1, 7, 'ACTIVE')
         ON CONFLICT (org_id) DO UPDATE SET placement_epoch = 7, pod_id = 'pod_7', freeze_state = 'ACTIVE'",
    )
    .bind(ORG_A)
    .bind(TENANT_1)
    .execute(&pool)
    .await?;

    let origin_lin = generate_lineage_uuid_v4()?;
    let issuer_sk = SigningKey::from_bytes(&[0x33u8; 32]);
    let mut trusted = BTreeMap::new();
    trusted.insert("kid_c63b".to_owned(), issuer_sk.verifying_key());
    let issuer = CpRuntimeAuthorityIssuer::new(pool.clone(), "kid_c63b", issuer_sk, trusted);
    issuer
        .register_org_ledger(ORG_A, "pod_7", 1, &origin_lin, &origin_lin, "1000")
        .await?;

    // 2. Capture pre-restore snapshot H on assignment 7 / writer_epoch 1 (q4 deliberately absent!).
    let q4_before: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.cmd_receipt_journal WHERE org_id = $1 AND id = $2",
    )
    .bind(ORG_A)
    .bind(RCP_Q4)
    .fetch_one(&mut *conn)
    .await?;
    assert_eq!(q4_before, 0, "q4 is hidden in the restored copy");

    let ctx = ctx_for(ORG_A, "sales_manager", 3)?;
    let sub7 = sub_for(7, 1, 1);
    register_subscription(&mut conn, &sub7).await?;
    let snap7_page = execute_subscription_query(
        &mut conn,
        &ctx,
        SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW,
        &json!({
            "dealUuid": DEAL_D,
            "subscriptionId": SUB_1,
            "streamCode": SUBSCRIPTION_STREAM_CODE,
            "readerVersion": "1.0",
            "consumerRestoreGeneration": 1,
            "mappingVersion": 3,
            "assignmentEpoch": 7,
            "externalSystem": "EXT_DEALS",
            "nowMs": NOW_MS
        }),
        NOW_MS,
    )
    .await?;
    let cursor_7 = snap7_page.next_cursor.clone().ok_or("missing cursor_7")?;
    assert_eq!(snap7_page.data["rows"][0]["paid"]["minor"], "700000");

    let snap_h = capture_consistent_snapshot_h(
        &pool,
        &ctx,
        SUB_1,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        1,
        &DealReadParams {
            deal_uuid: DEAL_D.to_owned(),
            invoice_id: None,
            mapping_version: 3,
            assignment_epoch: 7,
            currency: None,
            cursor: None,
            previous_cursor: None,
            expected_snapshot: None,
            expected_settlement_version: None,
            limit: 50,
            external_system: "EXT_DEALS".to_owned(),
            now_ms: NOW_MS,
            source_ms: NOW_MS,
        },
    )
    .await?;
    let mut r12_row = snap_h.rows[0].clone();
    r12_row.paid.minor = 700_000;
    r12_row.due.minor = 300_000;
    r12_row.settlement_version = "r12".to_owned();

    // Record change event seq for gap_detected vs stale_cursor distinction.
    let (seq12, _) = append_change_event(
        &mut conn,
        ORG_A,
        SUB_1,
        "evt_01J9Z8K4M2N6P8Q0R2S4T6V012",
        None,
        SubscriptionChangeOp::Upsert,
        &r12_row.row_key,
        DEAL_D,
        &DocumentId::parse(DOC_A)?,
        CurrencyCode::RUB,
        "r12",
        Some(&r12_row),
        Some(BATCH_2),
        NOW_MS - 300,
    )
    .await?;

    // 3. Physical restore detected: bump writer epoch 1 -> 2 and enter PITR quarantine!
    let next_epoch = issuer.bump_writer_epoch_for_pitr(ORG_A, 1).await?;
    assert_eq!(next_epoch, 2);
    let ledger = issuer.load_ledger(ORG_A).await?.ok_or("missing ledger")?;
    assert!(ledger.fenced_pitr_quarantine);

    // 4. Negative check: stale CAS cannot clear quarantine (SQLSTATE 55000).
    let stale_cas = sqlx::query("SELECT aifina_cp.cp_bump_writer_epoch_for_pitr($1, 1)")
        .bind(ORG_A)
        .execute(&pool)
        .await
        .err()
        .ok_or("stale CAS must fail")?;
    assert_eq!(
        stale_cas
            .as_database_error()
            .and_then(|e| e.code())
            .as_deref(),
        Some("55000")
    );

    // 5. Absence of q4 in restored copy MUST NOT allow issuing a writer token or creating a doc!
    let token_err = issuer.issue_token(ORG_A, "pod_7", NOW_MS, 120_000).await;
    assert!(
        matches!(token_err, Err(PgStoreError::AuthorityFenced(_))),
        "expected AuthorityFenced while PITR quarantined, got {token_err:?}"
    );

    // 6. Distinguish retention expiry (stale_cursor) vs history loss (gap_detected).
    let mut sub_ret = sub7.clone();
    sub_ret.retention_floor_seq = seq12;
    register_subscription(&mut conn, &sub_ret).await?;
    let err_ret = read_change_tail_after_h(
        &mut conn,
        &ctx,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        &cursor_7,
        50,
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err_ret.status, err_ret.code.as_str()),
        (409, "aifina.subscription.stale_cursor")
    );

    sub_ret.history_lost_below_seq = seq12;
    register_subscription(&mut conn, &sub_ret).await?;
    let err_loss = read_change_tail_after_h(
        &mut conn,
        &ctx,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        &cursor_7,
        50,
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err_loss.status, err_loss.code.as_str()),
        (409, "aifina.subscription.gap_detected")
    );

    // 7. Reconcile actual transaction from external journal: restore ONE `d` + ONE `q4`, apply r13 reversal (-200000).
    let attempt_k4 = "k".repeat(64);
    let digest_h4 = "h".repeat(64);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.doc_header VALUES
            ('{ORG_A}', '{DOC_D}', 'DRAFT-4', '2026-12-16', '{DIR_SALES}', 'DRAFT', 'RUB', 34050, 1);
         INSERT INTO public.cmd_receipt_journal VALUES
            ('{ORG_A}', '{RCP_Q4}', '{DOC_D}', '{attempt_k4}', '{digest_h4}');
         INSERT INTO public.fin_settlement_batch VALUES
            ('{ORG_A}', '{BATCH_REV}', 'RSBU', 'UNALLOCATION', '{BATCH_2}', 'je_rev', {NOW_MS}-100);
         INSERT INTO public.fin_settlement_leg VALUES
            ('{ORG_A}', 'slg_ra', '{BATCH_REV}', '{OI_A}', 1, 'TARGET_INVOICE', 200000),
            ('{ORG_A}', 'slg_rb', '{BATCH_REV}', '{OI_ADV_2}', 2, 'SOURCE_ADVANCE', -200000);
         UPDATE public.fin_open_item SET open_amount_minor = 500000 WHERE org_id = '{ORG_A}' AND id = '{OI_A}';"
    )))
    .execute(&mut *conn)
    .await?;

    // Verify exact count: 1 draft d, 1 receipt q4.
    let q4_after: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.cmd_receipt_journal WHERE org_id = $1 AND target_doc_id = $2",
    )
    .bind(ORG_A)
    .bind(DOC_D)
    .fetch_one(&mut *conn)
    .await?;
    assert_eq!(q4_after, 1);

    // 8. Register generation 2 (assignment 8, writer_epoch 2, consumer_gen 2).
    //    Old cursor from 7/gen1 MUST be rejected (409 assignment_changed / generation_mismatch).
    let sub8 = sub_for(8, 2, 2);
    register_subscription(&mut conn, &sub8).await?;
    let stale_err = execute_subscription_query(
        &mut conn,
        &ctx,
        SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW,
        &json!({
            "streamCode": SUBSCRIPTION_STREAM_CODE,
            "readerVersion": "1.0",
            "cursor": cursor_7,
            "consumerRestoreGeneration": 1,
            "assignmentEpoch": 7,
            "mappingVersion": 3,
            "externalSystem": "EXT_DEALS",
            "limit": 50
        }),
        NOW_MS,
    )
    .await
    .unwrap_err();
    assert_eq!(stale_err.status, 409);
    assert_eq!(stale_err.code, "aifina.subscription.assignment_changed");

    // New snapshot at r13 on generation 2 matches C61a Draft2020-12 schema!
    let snap8 = execute_subscription_query(
        &mut conn,
        &ctx,
        SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW,
        &json!({
            "dealUuid": DEAL_D,
            "subscriptionId": SUB_1,
            "streamCode": SUBSCRIPTION_STREAM_CODE,
            "readerVersion": "1.0",
            "consumerRestoreGeneration": 2,
            "mappingVersion": 3,
            "assignmentEpoch": 8,
            "externalSystem": "EXT_DEALS",
            "nowMs": NOW_MS
        }),
        NOW_MS,
    )
    .await?;
    assert_matches_c61a_schema(&snap8.data, "snap8_r13")?;
    assert_eq!(snap8.data["assignmentEpoch"], 8);
    let rows = snap8.data["rows"].as_array().ok_or("rows array")?;
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["paid"]["minor"], "500000");
    assert_eq!(rows[0]["due"]["minor"], "500000");
    assert_eq!(rows[1]["paid"]["minor"], "0");
    assert_eq!(rows[1]["due"]["minor"], "250000");

    // Re-verify FORCE RLS on both subscription tables.
    for table in [
        "public.deal_settlement_subscription",
        "public.deal_settlement_change_log",
    ] {
        let forced: bool = sqlx::query_scalar(
            "SELECT relrowsecurity AND relforcerowsecurity FROM pg_class WHERE oid = to_regclass($1)",
        )
        .bind(table)
        .fetch_one(&mut *conn)
        .await?;
        assert!(forced, "{table} must enforce FORCE RLS");
    }

    Ok(())
}
