//! Real PostgreSQL 19 integration tests for consistent snapshot boundary `H`,
//! predecessor-linked change tail, concurrent cancellation during page reading,
//! retention-vs-history-loss distinction, and Z303/Z304 checks (`C61b`).
//!
//! Run with `AIFINA_C61_PG_URL=postgres://...` pointing at a PostgreSQL 19 instance.

use aifina_bridges::sibling::settlement_v2::{
    SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW, SETTLEMENT_SUBSCRIPTION_SNAPSHOT_V1_VIEW,
};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, DocumentId, OrgId, SessionId, TenantCtx,
    TenantId,
};
use serde_json::json;
use sqlx::{Acquire, PgConnection, postgres::PgPoolOptions};
use aifina_store_pg::adapters::settlement::deal_reads::{DealReadParams, read_deal_snapshot_v2};
use aifina_store_pg::adapters::settlement::subscription::{
    ConsumerGenerationStamp, SUBSCRIPTION_STREAM_CODE, SourceGenerationStamp, SubscriptionChangeOp,
    SubscriptionCursor, SubscriptionRecord, append_change_event, apply_subscription_migration,
    apply_tail_to_snapshot, capture_consistent_snapshot_h, execute_subscription_query,
    read_change_tail_after_h, read_consistent_snapshot_h_in_tx, register_subscription,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const TENANT_1: &str = "ten_01J00000000000000000000001";
const DEAL_D: &str = "01940000-0000-7000-8000-000000000012";
const DEAL_OTHER: &str = "01940000-0000-7000-8000-000000000099";
const SUB_1: &str = "sub_01J9Z8K4M2N6P8Q0R2S4T6V001";
const DOC_A: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V183";
const DOC_B: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V184";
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

fn deal_params(assignment_epoch: u64) -> DealReadParams<'static> {
    DealReadParams {
        deal_uuid: DEAL_D.to_owned(),
        invoice_id: None,
        mapping_version: 3,
        assignment_epoch,
        currency: None,
        cursor: None,
        previous_cursor: None,
        expected_snapshot: None,
        expected_settlement_version: None,
        limit: 50,
        external_system: "EXT_DEALS".to_owned(),
        now_ms: NOW_MS,
        source_ms: NOW_MS,
    }
}

fn base_sub(assignment_epoch: u64, consumer_gen: u64, writer_epoch: u64) -> SubscriptionRecord {
    SubscriptionRecord {
        org_id: ORG_A.to_owned(),
        subscription_id: SUB_1.to_owned(),
        stream_code: SUBSCRIPTION_STREAM_CODE.to_owned(),
        subscription_version: 1,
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

fn assert_matches_c61a_schema(value: &serde_json::Value, label: &str) -> TestResult {
    let raw =
        include_str!("../../../contracts/schemas/deal-settlement-subscription.v1.schema.json");
    let schema: serde_json::Value = serde_json::from_str(raw)?;
    let validator = jsonschema::draft202012::new(&schema)
        .map_err(|e| format!("draft 2020-12 validator init failed: {e}"))?;
    if let Err(err) = validator.validate(value) {
        return Err(format!("{label} violated C61a Draft2020-12 schema: {err}").into());
    }
    Ok(())
}

async fn bootstrap_schema(conn: &mut PgConnection) -> TestResult {
    sqlx::raw_sql(
        "CREATE SCHEMA IF NOT EXISTS axioma;
         DO $$
         DECLARE r text;
         BEGIN
           FOREACH r IN ARRAY ARRAY['aifina_owner','aifina_migrator','aifina_runtime','aifina_worker','axioma_app','axioma_ledger_guard'] LOOP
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
         );",
    )
    .execute(&mut *conn)
    .await?;
    apply_subscription_migration(conn).await?;

    // Seed deal D with invoice a (1000000 RUB, paid 400000 on r11) and b (250000 RUB, unpaid)
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.ext_identity_link VALUES
            ('eil_d', '{ORG_A}', 'EXT_DEALS', 'deal', '{DEAL_D}', 'prj_1', {NOW_MS}-1000, NULL, {NOW_MS}-1000),
            ('eil_a', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_A}', '{DOC_A}', {NOW_MS}-1000, NULL, {NOW_MS}-1000),
            ('eil_b', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_B}', '{DOC_B}', {NOW_MS}-1000, NULL, {NOW_MS}-1000);
         INSERT INTO public.doc_header VALUES
            ('{ORG_A}', '{DOC_A}', '183', '2026-12-16', '{DIR_SALES}', 'POSTED', 'RUB', 1000000, 1),
            ('{ORG_A}', '{DOC_B}', '184', '2026-12-16', '{DIR_SALES}', 'POSTED', 'RUB', 250000, 1);
         INSERT INTO public.fin_open_item VALUES
            ('{ORG_A}', '{OI_A}', 'RSBU', 'AR_INVOICE', '{DOC_A}', 'RUB', 1000000, 600000),
            ('{ORG_A}', '{OI_B}', 'RSBU', 'AR_INVOICE', '{DOC_B}', 'RUB', 250000, 250000),
            ('{ORG_A}', '{OI_ADV_1}', 'RSBU', 'CUSTOMER_ADVANCE', 'doc_adv_1', 'RUB', 400000, 0),
            ('{ORG_A}', '{OI_ADV_2}', 'RSBU', 'CUSTOMER_ADVANCE', 'doc_adv_2', 'RUB', 300000, 0);
         INSERT INTO public.fin_settlement_batch VALUES
            ('{ORG_A}', '{BATCH_1}', 'RSBU', 'CLEARING', NULL, 'je_1', {NOW_MS}-500);
         INSERT INTO public.fin_settlement_leg VALUES
            ('{ORG_A}', 'slg_1a', '{BATCH_1}', '{OI_A}', 1, 'TARGET_INVOICE', -400000),
            ('{ORG_A}', 'slg_1b', '{BATCH_1}', '{OI_ADV_1}', 2, 'SOURCE_ADVANCE', 400000);"
    )))
    .execute(&mut *conn)
    .await?;
    Ok(())
}

#[tokio::test]
async fn deal_settlement_subscription_snapshot_h_and_tail_pg() -> TestResult {
    let Ok(url) = std::env::var("AIFINA_C61_PG_URL") else {
        eprintln!("skipping PG19 test: AIFINA_C61_PG_URL not set");
        return Ok(());
    };
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await?;
    let mut setup_conn = pool.acquire().await?;
    bootstrap_schema(&mut setup_conn).await?;

    // Verify FORCE RLS and paired axioma_app/axioma_ledger_guard policies on both tables.
    for table in [
        "public.deal_settlement_subscription",
        "public.deal_settlement_change_log",
    ] {
        let rls_ok: bool = sqlx::query_scalar(
            "SELECT relrowsecurity AND relforcerowsecurity
             AND EXISTS (SELECT 1 FROM pg_policy WHERE polrelid = c.oid AND NOT polpermissive AND polname = 'axg_tenant' AND 'axioma_app'::regrole = ANY(polroles))
             AND EXISTS (SELECT 1 FROM pg_policy WHERE polrelid = c.oid AND polpermissive AND polname = 'axg_scope_select' AND 'axioma_app'::regrole = ANY(polroles))
             AND EXISTS (SELECT 1 FROM pg_policy WHERE polrelid = c.oid AND NOT polpermissive AND polname = 'axg_guard_tenant' AND 'axioma_ledger_guard'::regrole = ANY(polroles))
             FROM pg_class c WHERE oid = to_regclass($1)",
        )
        .bind(table)
        .fetch_one(&mut *setup_conn)
        .await?;
        assert!(rls_ok, "{table} must have FORCE RLS and paired policies");
    }

    let ctx = ctx_for(ORG_A, "sales_manager", 3)?;
    let sub7 = base_sub(7, 1, 1);
    register_subscription(&mut setup_conn, &sub7).await?;

    // Verify cross-org RLS isolation under non-superuser axioma_app role (fail-closed when unset/foreign org).
    {
        let mut rls_tx = pool.begin().await?;
        sqlx::query("SET LOCAL ROLE axioma_app")
            .execute(&mut *rls_tx)
            .await?;
        let unset_cnt: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM public.deal_settlement_subscription")
                .fetch_one(&mut *rls_tx)
                .await?;
        assert_eq!(unset_cnt, 0, "unset GUCs must fail closed");
        sqlx::query(
            "SELECT set_config('axioma.org_id', $1, true), set_config('axioma.actor_id', 'usr_01J00000000000000000000001', true)",
        )
        .bind(ORG_B)
        .execute(&mut *rls_tx)
        .await?;
        let foreign_cnt: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM public.deal_settlement_subscription")
                .fetch_one(&mut *rls_tx)
                .await?;
        assert_eq!(foreign_cnt, 0, "foreign org must see zero rows");
        sqlx::query("SELECT set_config('axioma.org_id', $1, true)")
            .bind(ORG_A)
            .execute(&mut *rls_tx)
            .await?;
        let own_cnt: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM public.deal_settlement_subscription")
                .fetch_one(&mut *rls_tx)
                .await?;
        assert_eq!(own_cnt, 1, "own org must see its subscription row");
        rls_tx.rollback().await?;
    }

    // Reject legacy stream code and incompatible N-1 reader
    let mut legacy = sub7.clone();
    legacy.stream_code = "account_62_receivables".to_owned();
    let err_leg = register_subscription(&mut setup_conn, &legacy)
        .await
        .unwrap_err();
    assert_eq!(err_leg.code, "aifina.subscription.legacy_stream_rejected");
    assert_eq!(err_leg.status, 422);

    let err_old = capture_consistent_snapshot_h(
        &pool,
        &ctx,
        SUB_1,
        SUBSCRIPTION_STREAM_CODE,
        "0.9",
        1,
        &deal_params(7),
    )
    .await
    .unwrap_err();
    assert_eq!(
        err_old.code,
        "aifina.subscription.unsupported_reader_version"
    );
    assert_eq!(err_old.status, 426);

    // Open a REPEATABLE READ READ ONLY snapshot H transaction at r11
    let mut snap_tx = pool.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *snap_tx)
        .await?;
    let snap_h = read_consistent_snapshot_h_in_tx(
        snap_tx.acquire().await?,
        &ctx,
        SUB_1,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        1,
        &deal_params(7),
    )
    .await?;
    assert_eq!(snap_h.watermark.commit_seq, 0);
    assert_eq!(snap_h.rows.len(), 2);
    assert_eq!(snap_h.rows[0].paid.minor, 400_000);
    assert_eq!(snap_h.rows[0].due.minor, 600_000);
    assert_eq!(snap_h.rows[1].due.minor, 250_000);
    assert_matches_c61a_schema(&serde_json::to_value(&snap_h)?, "snap_h")?;

    // Negative scope checks on read_consistent_snapshot_h_in_tx (C61B-CURSOR-SCOPE-BYPASS)
    let mut wrong_deal = deal_params(7);
    wrong_deal.deal_uuid = DEAL_OTHER.to_owned();
    let err_deal = read_consistent_snapshot_h_in_tx(
        snap_tx.acquire().await?,
        &ctx,
        SUB_1,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        1,
        &wrong_deal,
    )
    .await
    .unwrap_err();
    assert_eq!(err_deal.code, "aifina.subscription.stale_cursor");
    assert_eq!(err_deal.status, 409);

    let mut wrong_sys = deal_params(7);
    wrong_sys.external_system = "OTHER_SYS".to_owned();
    let err_sys = read_consistent_snapshot_h_in_tx(
        snap_tx.acquire().await?,
        &ctx,
        SUB_1,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        1,
        &wrong_sys,
    )
    .await
    .unwrap_err();
    assert_eq!(err_sys.code, "aifina.subscription.stale_cursor");
    assert_eq!(err_sys.status, 409);

    let mut wrong_map = deal_params(7);
    wrong_map.mapping_version = 99;
    let err_map = read_consistent_snapshot_h_in_tx(
        snap_tx.acquire().await?,
        &ctx,
        SUB_1,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        1,
        &wrong_map,
    )
    .await
    .unwrap_err();
    assert_eq!(err_map.code, "aifina.subscription.generation_mismatch");
    assert_eq!(err_map.status, 409);

    // Concurrently commit r12 clearing (+300000) and r13 linked reversal (-200000) on ANOTHER connection
    // while snap_tx is still open!
    let mut write_conn = pool.acquire().await?;
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.fin_settlement_batch VALUES
            ('{ORG_A}', '{BATCH_2}', 'RSBU', 'CLEARING', NULL, 'je_2', {NOW_MS}-200),
            ('{ORG_A}', '{BATCH_REV}', 'RSBU', 'UNALLOCATION', '{BATCH_1}', 'je_3', {NOW_MS}-100);
         INSERT INTO public.fin_settlement_leg VALUES
            ('{ORG_A}', 'slg_2a', '{BATCH_2}', '{OI_A}', 1, 'TARGET_INVOICE', -300000),
            ('{ORG_A}', 'slg_2b', '{BATCH_2}', '{OI_ADV_2}', 2, 'SOURCE_ADVANCE', 300000),
            ('{ORG_A}', 'slg_ra', '{BATCH_REV}', '{OI_A}', 1, 'TARGET_INVOICE', 200000),
            ('{ORG_A}', 'slg_rb', '{BATCH_REV}', '{OI_ADV_1}', 2, 'SOURCE_ADVANCE', -200000);
         UPDATE public.fin_open_item SET open_amount_minor = 500000 WHERE org_id = '{ORG_A}' AND id = '{OI_A}';"
    )))
    .execute(&mut *write_conn)
    .await?;

    let mut r12_row = snap_h.rows[0].clone();
    r12_row.paid.minor = 700_000;
    r12_row.due.minor = 300_000;
    r12_row.settlement_version = "r12".to_owned();
    let doc_a = DocumentId::parse(DOC_A)?;
    let (seq12, replay12) = append_change_event(
        &mut write_conn,
        ORG_A,
        SUB_1,
        "evt_r12_0001",
        None,
        SubscriptionChangeOp::Upsert,
        &r12_row.row_key,
        DEAL_D,
        &doc_a,
        CurrencyCode::RUB,
        "r12",
        Some(&r12_row),
        Some(BATCH_2),
        NOW_MS,
    )
    .await?;
    assert!(!replay12);

    let mut r13_row = snap_h.rows[0].clone();
    r13_row.paid.minor = 500_000;
    r13_row.due.minor = 500_000;
    r13_row.settlement_version = "r13".to_owned();
    let (seq13, replay13) = append_change_event(
        &mut write_conn,
        ORG_A,
        SUB_1,
        "evt_r13_0002",
        Some("evt_r12_0001"),
        SubscriptionChangeOp::Upsert,
        &r13_row.row_key,
        DEAL_D,
        &doc_a,
        CurrencyCode::RUB,
        "r13",
        Some(&r13_row),
        Some(BATCH_REV),
        NOW_MS,
    )
    .await?;
    assert!(seq13 > seq12 && !replay13);

    // Duplicate delivery of reversal batch (both same event_id and different event_id/same batch_id) -> appears ONCE
    let (dup_seq_1, dup_1) = append_change_event(
        &mut write_conn,
        ORG_A,
        SUB_1,
        "evt_r13_0002",
        Some("evt_r12_0001"),
        SubscriptionChangeOp::Upsert,
        &r13_row.row_key,
        DEAL_D,
        &doc_a,
        CurrencyCode::RUB,
        "r13",
        Some(&r13_row),
        Some(BATCH_REV),
        NOW_MS,
    )
    .await?;
    assert_eq!(dup_seq_1, seq13);
    assert!(dup_1);
    let (dup_seq_2, dup_2) = append_change_event(
        &mut write_conn,
        ORG_A,
        SUB_1,
        "evt_r13_dup_batch",
        Some("evt_r12_0001"),
        SubscriptionChangeOp::Upsert,
        &r13_row.row_key,
        DEAL_D,
        &doc_a,
        CurrencyCode::RUB,
        "r13",
        Some(&r13_row),
        Some(BATCH_REV),
        NOW_MS,
    )
    .await?;
    assert_eq!(dup_seq_2, seq13);
    assert!(dup_2);

    // Conflicting body for existing event_id rejected
    let mut bad_row = r13_row.clone();
    bad_row.paid.minor = 999_999;
    let err_conf = append_change_event(
        &mut write_conn,
        ORG_A,
        SUB_1,
        "evt_r13_0002",
        Some("evt_r12_0001"),
        SubscriptionChangeOp::Upsert,
        &bad_row.row_key,
        DEAL_D,
        &doc_a,
        CurrencyCode::RUB,
        "r13",
        Some(&bad_row),
        Some(BATCH_REV),
        NOW_MS,
    )
    .await
    .unwrap_err();
    assert_eq!(err_conf.code, "aifina.subscription.body_conflict");
    assert_eq!(err_conf.status, 409);

    // Snapshot tx STILL sees r11 (REPEATABLE READ isolation!)
    let snap_h_repeat = read_consistent_snapshot_h_in_tx(
        snap_tx.acquire().await?,
        &ctx,
        SUB_1,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        1,
        &deal_params(7),
    )
    .await?;
    assert_eq!(snap_h_repeat.rows[0].paid.minor, 400_000);
    snap_tx.commit().await?;

    // Verify WORM trigger forbids UPDATE/DELETE on deal_settlement_change_log.
    let worm_err = sqlx::query(
        "DELETE FROM public.deal_settlement_change_log WHERE org_id = $1 AND event_id = 'evt_r12_0001'",
    )
    .bind(ORG_A)
    .execute(&mut *write_conn)
    .await
    .unwrap_err();
    assert!(
        worm_err.to_string().contains("WORM") || worm_err.to_string().contains("append-only"),
        "expected WORM guard error, got: {worm_err}"
    );

    // Read change tail strictly after H and verify parity against independent read_deal_snapshot_v2
    let snap_h_cursor = snap_h.next_page_cursor.as_deref().expect("cursor");
    let tail = read_change_tail_after_h(
        &mut write_conn,
        &ctx,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        snap_h_cursor,
        50,
    )
    .await?;
    assert_matches_c61a_schema(&serde_json::to_value(&tail)?, "change_tail")?;
    assert_eq!(tail.events.len(), 2);
    assert_eq!(tail.events[0].event_id, "evt_r12_0001");
    assert_eq!(tail.events[1].event_id, "evt_r13_0002");

    let (reconciled_rows, complete, totals, effects) =
        apply_tail_to_snapshot(&snap_h.rows, &tail.events)?;
    assert!(complete && effects == 2);
    let independent = read_deal_snapshot_v2(&mut write_conn, &ctx, &deal_params(7)).await?;
    assert_eq!(
        reconciled_rows[0].paid.minor,
        independent.items[0].paid.minor
    );
    assert_eq!(reconciled_rows[0].due.minor, independent.items[0].due.minor);
    assert_eq!(reconciled_rows[1].due.minor, independent.items[1].due.minor);
    let rub = totals.expect("totals");
    assert_eq!(rub[0].paid.minor, 500_000);
    assert_eq!(rub[0].due.minor, 750_000);

    // Negative cursor.policy_epoch bypass check (C61B-CURSOR-SCOPE-BYPASS):
    // Bumping policy_epoch 3 -> 4 without changing subscription_version/permission_version
    // MUST reject the old policy_epoch=3 cursor even for a caller holding policy_epoch=4.
    let mut bumped_policy = sub7.clone();
    bumped_policy.policy_epoch = 4;
    register_subscription(&mut write_conn, &bumped_policy).await?;
    let ctx_ep4 = ctx_for(ORG_A, "sales_manager", 4)?;
    let err_ep = read_change_tail_after_h(
        &mut write_conn,
        &ctx_ep4,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        snap_h_cursor,
        50,
    )
    .await
    .unwrap_err();
    assert_eq!(err_ep.code, "aifina.subscription.stale_cursor");
    assert_eq!(err_ep.status, 409);

    // Foreign-org cursor rejected before hitting subscription row.
    let foreign_ctx = ctx_for(ORG_B, "sales_manager", 3)?;
    let err_org = read_change_tail_after_h(
        &mut write_conn,
        &foreign_ctx,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        snap_h_cursor,
        50,
    )
    .await
    .unwrap_err();
    assert_eq!(err_org.code, "aifina.subscription.stale_cursor");
    assert_eq!(err_org.status, 409);

    // Tampered cursor deal_uuid rejected (re-encoded with valid tag).
    let mut bad_cur = SubscriptionCursor::decode(snap_h_cursor)?;
    bad_cur.deal_uuid = DEAL_OTHER.to_owned();
    let bad_cur_tok = bad_cur.encode();
    register_subscription(&mut write_conn, &sub7).await?;
    let err_cur_deal = read_change_tail_after_h(
        &mut write_conn,
        &ctx,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        &bad_cur_tok,
        50,
    )
    .await
    .unwrap_err();
    assert_eq!(err_cur_deal.code, "aifina.subscription.stale_cursor");
    assert_eq!(err_cur_deal.status, 409);

    // Distinguish retention expiry vs history loss
    let mut ret_sub = sub7.clone();
    ret_sub.retention_floor_seq = seq12;
    ret_sub.history_lost_below_seq = 0;
    register_subscription(&mut write_conn, &ret_sub).await?;
    let err_ret = read_change_tail_after_h(
        &mut write_conn,
        &ctx,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        snap_h_cursor,
        50,
    )
    .await
    .unwrap_err();
    assert_eq!(err_ret.code, "aifina.subscription.stale_cursor");
    assert_eq!(err_ret.status, 409);

    ret_sub.history_lost_below_seq = seq12;
    register_subscription(&mut write_conn, &ret_sub).await?;
    let err_loss = read_change_tail_after_h(
        &mut write_conn,
        &ctx,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        snap_h_cursor,
        50,
    )
    .await
    .unwrap_err();
    assert_eq!(err_loss.code, "aifina.subscription.gap_detected");
    assert_eq!(err_loss.status, 409);

    // Z304: assignment 7 -> 8, writer/consumer generation 1 -> 2, and revoked/other-role cursor
    let other_role = ctx_for(ORG_A, "accountant", 3)?;
    let err_role = read_change_tail_after_h(
        &mut write_conn,
        &other_role,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        snap_h_cursor,
        50,
    )
    .await
    .unwrap_err();
    assert_eq!(err_role.code, "aifina.subscription.stale_cursor");

    // Required mappingVersion / externalSystem / consumerRestoreGeneration checks on execute_subscription_query
    register_subscription(&mut write_conn, &sub7).await?;
    let err_missing_cg = execute_subscription_query(
        &mut write_conn,
        &ctx,
        SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW,
        &json!({
            "streamCode": SUBSCRIPTION_STREAM_CODE,
            "readerVersion": "1.0",
            "cursor": snap_h_cursor,
            "assignmentEpoch": 7,
            "mappingVersion": 3,
            "externalSystem": "EXT_DEALS",
            "limit": 50
        }),
        NOW_MS,
    )
    .await
    .unwrap_err();
    assert_eq!(err_missing_cg.status, 422);

    let err_bad_map = execute_subscription_query(
        &mut write_conn,
        &ctx,
        SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW,
        &json!({
            "streamCode": SUBSCRIPTION_STREAM_CODE,
            "readerVersion": "1.0",
            "cursor": snap_h_cursor,
            "consumerRestoreGeneration": 1,
            "assignmentEpoch": 7,
            "mappingVersion": 99,
            "externalSystem": "EXT_DEALS",
            "limit": 50
        }),
        NOW_MS,
    )
    .await
    .unwrap_err();
    assert_eq!(err_bad_map.code, "aifina.subscription.generation_mismatch");
    assert_eq!(err_bad_map.status, 409);

    let err_bad_sys = execute_subscription_query(
        &mut write_conn,
        &ctx,
        SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW,
        &json!({
            "streamCode": SUBSCRIPTION_STREAM_CODE,
            "readerVersion": "1.0",
            "cursor": snap_h_cursor,
            "consumerRestoreGeneration": 1,
            "assignmentEpoch": 7,
            "mappingVersion": 3,
            "externalSystem": "OTHER_SYS",
            "limit": 50
        }),
        NOW_MS,
    )
    .await
    .unwrap_err();
    assert_eq!(err_bad_sys.code, "aifina.subscription.stale_cursor");
    assert_eq!(err_bad_sys.status, 409);

    let mut sub8 = base_sub(8, 2, 2);
    sub8.subscription_version = 2;
    register_subscription(&mut write_conn, &sub8).await?;
    let err_assign = execute_subscription_query(
        &mut write_conn,
        &ctx,
        SETTLEMENT_SUBSCRIPTION_CHANGES_V1_VIEW,
        &json!({
            "streamCode": SUBSCRIPTION_STREAM_CODE,
            "readerVersion": "1.0",
            "cursor": snap_h_cursor,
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
    assert_eq!(err_assign.code, "aifina.subscription.assignment_changed");

    // New snapshot on assignment 8 succeeds cleanly at r13 and matches C61a schema
    let snap8_page = execute_subscription_query(
        &mut write_conn,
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
    assert_matches_c61a_schema(&snap8_page.data, "snap8_page")?;
    assert_eq!(snap8_page.data["assignmentEpoch"], 8);
    assert_eq!(snap8_page.data["rows"][0]["paid"]["minor"], "500000");

    // Inactive subscription blocks continuation
    sub8.active = false;
    sub8.revoked_reason = Some("revoked_by_admin".to_owned());
    register_subscription(&mut write_conn, &sub8).await?;
    let err_inactive = read_change_tail_after_h(
        &mut write_conn,
        &ctx,
        SUBSCRIPTION_STREAM_CODE,
        "1.0",
        &snap8_page.next_cursor.expect("cursor"),
        50,
    )
    .await
    .unwrap_err();
    assert_eq!(err_inactive.code, "aifina.subscription.inactive");
    assert_eq!(err_inactive.status, 403);

    Ok(())
}
