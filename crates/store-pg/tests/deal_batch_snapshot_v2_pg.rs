//! Real PostgreSQL 19 integration test for bounded multi-deal settlement batch v2 (`C59a`),
//! covering org mixing, hidden direction completeness guard, single-deal parity, Z301 conflicts,
//! and Z302 cold/warm metrics for 50, 1000, and 5000 deals.
//!
//! Run with `AIFINA_C56_PG_URL=postgres://...` pointing at a PostgreSQL 19 instance.

use std::time::Instant;

use aifina_bridges::sibling::settlement_v2::{KIND_BATCH_SNAPSHOT_V2, MAX_BATCH_DEAL_LIMIT};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, OrgId, SessionId, TenantCtx, TenantId,
};
use serde_json::json;
use sqlx::{PgConnection, postgres::PgPoolOptions};
use aifina_store_pg::adapters::settlement::deal_reads::{
    DealBatchReadParams, DealReadParams, read_deal_batch_snapshot_v2, read_deal_snapshot_v2,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const TENANT_1: &str = "ten_01J00000000000000000000001";
const DIR_SALES: &str = "dir_01J00000000000000000000001";
const DIR_OTHER: &str = "dir_01J00000000000000000000002";
const NOW_MS: i64 = 1_797_411_600_000;

fn deal_uuid(n: u32) -> String {
    format!("01940000-0000-7000-8000-{n:012x}")
}

fn ctx_for(org: &str, dirs: &str, epoch: u64) -> TestResult<TenantCtx> {
    Ok(TenantCtx {
        tenant_id: TenantId::parse(TENANT_1)?,
        org_id: OrgId::parse(org)?,
        actor_id: ActorId::parse("usr_01J00000000000000000000001")?,
        actor_kind: ActorKind::Human,
        session_id: SessionId::parse("ses_01J00000000000000000000001")?,
        active_role_id: "builtin.chief_accountant".to_owned(),
        policy_epoch: epoch,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: dirs.to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn batch_params<'a>(
    deal_uuids: Vec<String>,
    currency: Option<CurrencyCode>,
    limit: u32,
    now_ms: i64,
    source_ms: i64,
) -> DealBatchReadParams<'a> {
    DealBatchReadParams {
        deal_uuids,
        mapping_version: 3,
        assignment_epoch: 8,
        currency,
        cursor: None,
        previous_cursor: None,
        expected_snapshot: None,
        limit,
        external_system: "EXT_DEALS".to_owned(),
        now_ms,
        source_ms,
    }
}

async fn bootstrap_schema(conn: &mut PgConnection) -> TestResult {
    sqlx::raw_sql(
        "DROP TABLE IF EXISTS public.fin_settlement_leg CASCADE;
         DROP TABLE IF EXISTS public.fin_settlement_batch CASCADE;
         DROP TABLE IF EXISTS public.fin_open_item CASCADE;
         DROP TABLE IF EXISTS public.fin_journal_entry CASCADE;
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
         CREATE INDEX idx_ext_link_lookup
             ON public.ext_identity_link (org_id, external_system, entity_kind, external_id);

         CREATE TABLE public.doc_header (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             number TEXT,
             economic_date TEXT NOT NULL,
             direction_id TEXT,
             status TEXT NOT NULL,
             currency TEXT NOT NULL,
             total_minor BIGINT NOT NULL,
             draft_revision BIGINT NOT NULL,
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

         CREATE TABLE public.fin_journal_entry (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             book_code TEXT NOT NULL,
             currency TEXT NOT NULL,
             PRIMARY KEY (org_id, id)
         );

         CREATE TABLE public.fin_open_item (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             book_code TEXT NOT NULL,
             item_kind TEXT NOT NULL,
             party_id TEXT NOT NULL,
             contract_id TEXT NOT NULL,
             direction_id TEXT,
             source_document_id TEXT NOT NULL,
             source_entry_id TEXT NOT NULL,
             due_date TEXT,
             open_date TEXT NOT NULL,
             currency TEXT NOT NULL,
             orig_amount_minor BIGINT NOT NULL,
             orig_functional_minor BIGINT NOT NULL,
             open_amount_minor BIGINT NOT NULL,
             open_functional_minor BIGINT NOT NULL,
             settled_amount_minor BIGINT NOT NULL,
             settled_functional_minor BIGINT NOT NULL,
             fx_diff_minor BIGINT NOT NULL,
             write_off_minor BIGINT NOT NULL,
             status TEXT NOT NULL,
             created_at BIGINT NOT NULL,
             updated_at BIGINT NOT NULL,
             PRIMARY KEY (org_id, id)
         );
         CREATE INDEX idx_open_item_doc
             ON public.fin_open_item (org_id, source_document_id, book_code, item_kind);

         CREATE TABLE public.fin_settlement_batch (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             book_code TEXT NOT NULL,
             batch_kind TEXT NOT NULL,
             clearing_entry_id TEXT NOT NULL,
             reversal_of_batch_id TEXT,
             created_at BIGINT NOT NULL,
             PRIMARY KEY (org_id, id)
         );

         CREATE TABLE public.fin_settlement_leg (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             batch_id TEXT NOT NULL,
             leg_no INT NOT NULL,
             open_item_id TEXT NOT NULL,
             leg_role TEXT NOT NULL,
             delta_amount_minor BIGINT NOT NULL,
             PRIMARY KEY (org_id, id)
         );",
    )
    .execute(&mut *conn)
    .await?;
    Ok(())
}

async fn seed_deals(conn: &mut PgConnection, count: u32) -> TestResult {
    // Seed `count` ORG_A deals (each with 1 POSTED RUB invoice of 100000 minor in DIR_SALES),
    // plus 1 hidden-direction invoice in DIR_OTHER on deal #25, and 1 foreign ORG_B deal.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.ext_identity_link
         SELECT 'exd_' || g, '{ORG_A}', 'EXT_DEALS', 'deal',
                '01940000-0000-7000-8000-' || lpad(to_hex(g), 12, '0'),
                'opp_' || g, {NOW_MS}-10000, NULL, {NOW_MS}-10000
         FROM generate_series(1, {count}) AS g;

         INSERT INTO public.doc_header
         SELECT '{ORG_A}', 'doc_' || lpad(g::text, 26, '0'), g::text, '2026-12-16',
                '{DIR_SALES}', 'POSTED', 'RUB', 100000, 1
         FROM generate_series(1, {count}) AS g;

         INSERT INTO public.ext_identity_link
         SELECT 'exi_' || g, '{ORG_A}', 'EXT_DEALS', 'deal_document',
                '01940000-0000-7000-8000-' || lpad(to_hex(g), 12, '0') || '/doc_' || lpad(g::text, 26, '0'),
                'doc_' || lpad(g::text, 26, '0'), {NOW_MS}-10000, NULL, {NOW_MS}-10000
         FROM generate_series(1, {count}) AS g;

         INSERT INTO public.fin_open_item
         SELECT '{ORG_A}', 'oit_' || lpad(g::text, 26, '0'), 'RSBU', 'AR_INVOICE',
                'pty_1', 'ctr_1', NULL, 'doc_' || lpad(g::text, 26, '0'), 'je_1', NULL,
                '2026-12-16', 'RUB', 100000, 100000, 100000, 100000, 0, 0, 0, 0, 'OPEN', {NOW_MS}, {NOW_MS}
         FROM generate_series(1, {count}) AS g;

         -- Extra hidden-direction document attached to deal #25 (must force complete=false for DIR_SALES-only reader)
         INSERT INTO public.doc_header VALUES
           ('{ORG_A}', 'doc_99999999999999999999999025', '25-H', '2026-12-16', '{DIR_OTHER}', 'POSTED', 'RUB', 777000, 1);
         INSERT INTO public.ext_identity_link VALUES
           ('exi_hid_25', '{ORG_A}', 'EXT_DEALS', 'deal_document',
            '01940000-0000-7000-8000-000000000019/doc_99999999999999999999999025',
            'doc_99999999999999999999999025', {NOW_MS}-10000, NULL, {NOW_MS}-10000);
         INSERT INTO public.fin_open_item VALUES
           ('{ORG_A}', 'oit_99999999999999999999999025', 'RSBU', 'AR_INVOICE',
            'pty_1', 'ctr_1', NULL, 'doc_99999999999999999999999025', 'je_1', NULL,
            '2026-12-16', 'RUB', 777000, 777000, 777000, 777000, 0, 0, 0, 0, 'OPEN', {NOW_MS}, {NOW_MS});

         -- Foreign org deal (ORG_B) must be omitted silently when queried from ORG_A
         INSERT INTO public.ext_identity_link VALUES
           ('exd_org_b', '{ORG_B}', 'EXT_DEALS', 'deal',
            '01940000-0000-7000-8000-00000000ffff', 'opp_b', {NOW_MS}-10000, NULL, {NOW_MS}-10000);
         INSERT INTO public.doc_header VALUES
           ('{ORG_B}', 'doc_88888888888888888888888001', 'B-1', '2026-12-16', '{DIR_SALES}', 'POSTED', 'RUB', 555000, 1);
         INSERT INTO public.ext_identity_link VALUES
           ('exi_org_b', '{ORG_B}', 'EXT_DEALS', 'deal_document',
            '01940000-0000-7000-8000-00000000ffff/doc_88888888888888888888888001',
            'doc_88888888888888888888888001', {NOW_MS}-10000, NULL, {NOW_MS}-10000);"
    )))
    .execute(&mut *conn)
    .await?;
    Ok(())
}

fn p95_ms(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    if samples.is_empty() {
        return 0.0;
    }
    let idx = ((samples.len() as f64) * 0.95).ceil() as usize;
    samples[idx.saturating_sub(1).min(samples.len() - 1)]
}

async fn measure_size(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    total_deals: u32,
) -> TestResult<serde_json::Value> {
    let chunk_size = MAX_BATCH_DEAL_LIMIT as usize;
    let mut latencies = Vec::new();
    let mut total_bytes: usize = 0;
    let mut requests: u64 = 0;
    let mut incomplete_pages: u64 = 0;
    let mut seen_deal_25 = false;

    let mut start = 1u32;
    while start <= total_deals {
        let end = (start + chunk_size as u32 - 1).min(total_deals);
        let ids: Vec<String> = (start..=end).map(deal_uuid).collect();
        let t0 = Instant::now();
        let res = read_deal_batch_snapshot_v2(
            conn,
            ctx,
            &batch_params(ids, None, MAX_BATCH_DEAL_LIMIT, NOW_MS, NOW_MS),
        )
        .await?;
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        latencies.push(elapsed_ms);
        requests += 1;
        total_bytes += serde_json::to_vec(&res)?.len();
        if !res.complete {
            incomplete_pages += 1;
            assert!(res.totals_by_currency.is_none());
        }
        if start <= 25 && end >= 25 {
            seen_deal_25 = true;
            assert!(
                !res.complete,
                "batch containing hidden-direction deal #25 must never report complete=true"
            );
            assert!(res.totals_by_currency.is_none());
        }
        start = end + 1;
    }
    assert!(seen_deal_25);
    Ok(json!({
        "deals": total_deals,
        "requests": requests,
        "p95Ms": (p95_ms(&mut latencies) * 100.0).round() / 100.0,
        "bytes": total_bytes,
        "incompletePages": incomplete_pages,
    }))
}

#[tokio::test]
async fn pg19_deal_batch_snapshot_c59a_z301_z302_and_parity() -> TestResult {
    let Ok(url) = std::env::var("AIFINA_C56_PG_URL") else {
        return Err("AIFINA_C56_PG_URL must point to PostgreSQL 19".into());
    };
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await?;
    let mut conn = pool.acquire().await?;
    bootstrap_schema(&mut conn).await?;
    seed_deals(&mut conn, 5000).await?;

    let ctx = ctx_for(ORG_A, DIR_SALES, 7)?;
    let d1 = deal_uuid(1);
    let d2 = deal_uuid(2);
    let d25 = deal_uuid(25);
    let d_org_b = "01940000-0000-7000-8000-00000000ffff".to_owned();

    let count_before: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM public.doc_header),
                (SELECT COUNT(*) FROM public.fin_open_item)",
    )
    .fetch_one(&mut *conn)
    .await?;

    // 1. Complete batch [d1, d2] matches single-deal read 1:1 on the same version.
    let single_d1 = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &DealReadParams {
            deal_uuid: d1.clone(),
            invoice_id: None,
            mapping_version: 3,
            assignment_epoch: 8,
            currency: None,
            cursor: None,
            previous_cursor: None,
            expected_snapshot: None,
            expected_settlement_version: None,
            limit: MAX_BATCH_DEAL_LIMIT,
            external_system: "EXT_DEALS".to_owned(),
            now_ms: NOW_MS,
            source_ms: NOW_MS,
        },
    )
    .await?;
    let complete_batch = read_deal_batch_snapshot_v2(
        &mut conn,
        &ctx,
        &batch_params(
            vec![d1.clone(), d2.clone()],
            None,
            MAX_BATCH_DEAL_LIMIT,
            NOW_MS,
            NOW_MS,
        ),
    )
    .await?;
    assert_eq!(complete_batch.kind, KIND_BATCH_SNAPSHOT_V2);
    assert!(complete_batch.complete);
    assert_eq!(complete_batch.requested_count, 2);
    assert_eq!(complete_batch.returned_count, 2);
    assert_eq!(complete_batch.snapshots[0], single_d1);
    assert_eq!(
        complete_batch.totals_by_currency.as_ref().expect("totals")[0]
            .due
            .minor,
        200_000
    );

    // 2. Mixing ORG_A [d1, d2] and foreign ORG_B deal omits ORG_B silently and drops totals.
    let mixed_org = read_deal_batch_snapshot_v2(
        &mut conn,
        &ctx,
        &batch_params(
            vec![d1.clone(), d2.clone(), d_org_b],
            None,
            MAX_BATCH_DEAL_LIMIT,
            NOW_MS,
            NOW_MS,
        ),
    )
    .await?;
    assert!(!mixed_org.complete);
    assert!(mixed_org.totals_by_currency.is_none());
    assert_eq!(mixed_org.requested_count, 3);
    assert_eq!(mixed_org.returned_count, 2);
    let mixed_json = serde_json::to_string(&mixed_org)?;
    assert!(!mixed_json.contains("555000"));
    assert!(!mixed_json.contains(ORG_B));

    // 3. Hidden direction on deal #25 forces complete=false and totals=None (never disguised as full success).
    let hidden_dir_batch = read_deal_batch_snapshot_v2(
        &mut conn,
        &ctx,
        &batch_params(
            vec![d1.clone(), d25],
            None,
            MAX_BATCH_DEAL_LIMIT,
            NOW_MS,
            NOW_MS,
        ),
    )
    .await?;
    assert!(!hidden_dir_batch.complete);
    assert!(hidden_dir_batch.totals_by_currency.is_none());
    let hidden_json = serde_json::to_string(&hidden_dir_batch)?;
    assert!(!hidden_json.contains("777000"));

    // 4. Pagination (limit=1) + Z301 staleness (90s) + cursor conflicts (409).
    let p1 = read_deal_batch_snapshot_v2(
        &mut conn,
        &ctx,
        &batch_params(
            vec![d1.clone(), d2.clone()],
            Some(CurrencyCode::parse("RUB")?),
            1,
            NOW_MS + 90_000,
            NOW_MS,
        ),
    )
    .await?;
    assert_eq!(p1.staleness_seconds, 90);
    assert!(!p1.complete);
    assert!(p1.totals_by_currency.is_none());
    let cur = p1.next_cursor.as_deref().expect("cursor");

    let mut p2_p = batch_params(
        vec![d1.clone(), d2.clone()],
        Some(CurrencyCode::parse("RUB")?),
        1,
        NOW_MS + 90_000,
        NOW_MS,
    );
    p2_p.cursor = Some(cur);
    let p2 = read_deal_batch_snapshot_v2(&mut conn, &ctx, &p2_p).await?;
    assert!(!p2.complete);
    assert!(p2.totals_by_currency.is_none());
    assert!(p2.next_cursor.is_none());

    let mut rep = p2_p.clone();
    rep.previous_cursor = Some(cur);
    let err_rep = read_deal_batch_snapshot_v2(&mut conn, &ctx, &rep)
        .await
        .unwrap_err();
    assert_eq!(
        (err_rep.status, err_rep.code.as_str()),
        (409, "aifina.conflict.repeated_cursor")
    );

    let mut ccy_bad = p2_p.clone();
    ccy_bad.currency = Some(CurrencyCode::parse("EUR")?);
    let err_ccy = read_deal_batch_snapshot_v2(&mut conn, &ctx, &ccy_bad)
        .await
        .unwrap_err();
    assert_eq!(
        (err_ccy.status, err_ccy.code.as_str()),
        (409, "aifina.conflict.currency_mismatch")
    );

    let ctx_epoch8 = ctx_for(ORG_A, DIR_SALES, 8)?;
    let err_epoch = read_deal_batch_snapshot_v2(&mut conn, &ctx_epoch8, &p2_p)
        .await
        .unwrap_err();
    assert_eq!(
        (err_epoch.status, err_epoch.code.as_str()),
        (409, "aifina.conflict.snapshot_stale")
    );

    // 5. Z302 cold/warm measurements across 50, 1000, and 5000 deals (bounded pages of 50).
    let cold_50 = measure_size(&mut conn, &ctx, 50).await?;
    let warm_50 = measure_size(&mut conn, &ctx, 50).await?;
    let cold_1000 = measure_size(&mut conn, &ctx, 1000).await?;
    let warm_1000 = measure_size(&mut conn, &ctx, 1000).await?;
    let cold_5000 = measure_size(&mut conn, &ctx, 5000).await?;
    let warm_5000 = measure_size(&mut conn, &ctx, 5000).await?;
    let metrics = json!({
        "cold": [cold_50, cold_1000, cold_5000],
        "warm": [warm_50, warm_1000, warm_5000],
    });
    println!("Z302_METRICS={metrics}");

    // 6. Zero write side effects across all reads and rejected probes.
    let count_after: (i64, i64) = sqlx::query_as(
        "SELECT (SELECT COUNT(*) FROM public.doc_header),
                (SELECT COUNT(*) FROM public.fin_open_item)",
    )
    .fetch_one(&mut *conn)
    .await?;
    assert_eq!(count_before, count_after);
    Ok(())
}
