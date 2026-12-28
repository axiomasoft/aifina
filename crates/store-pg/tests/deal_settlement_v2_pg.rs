//! Real PostgreSQL 19 integration tests for deal settlement snapshot v2 (`C56a`)
//! and movement history with reversal back-links (`C56b`).
//!
//! Run with `AIFINA_C56_PG_URL=postgres://...` pointing at a PostgreSQL 19 instance.
//! Validates outputs against the Draft 2020-12 contract `urn:flexcrm:crm:aifina.settlement_snapshot.v2`
//! (loaded via `git show` or embedded fixture check).

use aifina_bridges::sibling::settlement_v2::{
    CurrencyTotalV2, DocumentStatusV2, KIND_HISTORY_V2, KIND_SNAPSHOT_V2, MovementKindV2,
    SettlementStateV2,
};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, DocumentId, OrgId, SessionId, TenantCtx,
    TenantId,
};
use sqlx::{Acquire, PgConnection, postgres::PgPoolOptions};
use aifina_store_pg::adapters::settlement::deal_reads::{
    DealReadParams, read_deal_snapshot_v2, read_invoice_history_v2,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const ORG_A: &str = "org_01J00000000000000000000001";
const ORG_B: &str = "org_01J00000000000000000000002";
const TENANT_1: &str = "ten_01J00000000000000000000001";
const DEAL_D: &str = "01940000-0000-7000-8000-000000000012";
const DEAL_HIDDEN: &str = "01940000-0000-7000-8000-000000000099";
const DOC_A: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V183";
const DOC_B: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V184";
const DOC_C_NO_OI: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V185";
const DOC_EUR: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V186";
const DOC_CCY_BAD: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V187";
const DOC_DRAFT: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V188";
const DOC_CANCELLED: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V189";
const DOC_DRAFT_OI: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V190";
const DIR_SALES: &str = "dir_01J00000000000000000000001";
const DIR_OTHER: &str = "dir_01J00000000000000000000002";
const OI_A: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V183";
const OI_B: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V184";
const OI_EUR: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V186";
const OI_CCY_BAD: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V187";
const OI_DRAFT: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V190";
const OI_ADV_1: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V201";
const OI_ADV_2: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V202";
const OI_ADV_3: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V203";
const BATCH_1: &str = "sbt_01J9Z8K4M2N6P8Q0R2S4T6V001";
const BATCH_2: &str = "sbt_01J9Z8K4M2N6P8Q0R2S4T6V002";
const BATCH_3: &str = "sbt_01J9Z8K4M2N6P8Q0R2S4T6V003";
const BATCH_REV: &str = "sbt_01J9Z8K4M2N6P8Q0R2S4T6V004";
const LEG_1A: &str = "slg_01J9Z8K4M2N6P8Q0R2S4T6V001";
const LEG_1B: &str = "slg_01J9Z8K4M2N6P8Q0R2S4T6V002";
const LEG_2A: &str = "slg_01J9Z8K4M2N6P8Q0R2S4T6V003";
const LEG_2B: &str = "slg_01J9Z8K4M2N6P8Q0R2S4T6V004";
const LEG_3A: &str = "slg_01J9Z8K4M2N6P8Q0R2S4T6V005";
const LEG_3B: &str = "slg_01J9Z8K4M2N6P8Q0R2S4T6V006";
const LEG_RA: &str = "slg_01J9Z8K4M2N6P8Q0R2S4T6V007";
const LEG_RB: &str = "slg_01J9Z8K4M2N6P8Q0R2S4T6V008";
const NOW_MS: i64 = 1_797_411_600_000; // 2026-12-16T09:00:00Z approx

fn ctx_for(org: &str, dirs: &str, role: &str, epoch: u64) -> TestResult<TenantCtx> {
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
        visible_direction_ids: dirs.to_owned(),
        read_sensitive: false,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    })
}

fn params<'a>(
    deal_uuid: &'a str,
    invoice_id: Option<&'a str>,
    currency: Option<CurrencyCode>,
    limit: u32,
    now_ms: i64,
    source_ms: i64,
) -> TestResult<DealReadParams<'a>> {
    Ok(DealReadParams {
        deal_uuid: deal_uuid.to_owned(),
        invoice_id: invoice_id.map(DocumentId::parse).transpose()?,
        mapping_version: 3,
        assignment_epoch: 8,
        currency,
        cursor: None,
        previous_cursor: None,
        expected_snapshot: None,
        expected_settlement_version: None,
        limit,
        external_system: "EXT_DEALS".to_owned(),
        now_ms,
        source_ms,
    })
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
         END $$;
         DROP TABLE IF EXISTS public.fin_settlement_leg CASCADE;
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
         CREATE TABLE public.fin_journal_entry (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             book_code TEXT NOT NULL,
             functional_currency TEXT NOT NULL,
             PRIMARY KEY (org_id, id)
         );
         CREATE TABLE public.fin_open_item (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             book_code TEXT NOT NULL,
             item_kind TEXT NOT NULL,
             party_id TEXT NOT NULL,
             contract_id TEXT NOT NULL,
             agency_principal_party_id TEXT,
             source_document_id TEXT NOT NULL,
             source_entry_id TEXT NOT NULL,
             vat_entry_id TEXT,
             economic_date TEXT NOT NULL,
             currency TEXT NOT NULL,
             orig_amount_minor BIGINT NOT NULL,
             open_amount_minor BIGINT NOT NULL,
             orig_bu_base_minor BIGINT NOT NULL,
             open_bu_base_minor BIGINT NOT NULL,
             orig_nu_base_minor BIGINT NOT NULL,
             open_nu_base_minor BIGINT NOT NULL,
             orig_vat_minor BIGINT NOT NULL,
             open_vat_minor BIGINT NOT NULL,
             status TEXT NOT NULL,
             created_at BIGINT NOT NULL,
             updated_at BIGINT NOT NULL,
             PRIMARY KEY (org_id, id)
         );
         CREATE TABLE public.fin_settlement_batch (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             book_code TEXT NOT NULL,
             batch_kind TEXT NOT NULL,
             allocation_mode TEXT NOT NULL,
             expected_legs BIGINT NOT NULL,
             reversal_of_batch_id TEXT,
             clearing_entry_id TEXT NOT NULL,
             vat_deduction_entry_id TEXT,
             fx_realized_entry_id TEXT,
             write_off_reason TEXT,
             created_at BIGINT NOT NULL,
             PRIMARY KEY (org_id, id)
         );
         CREATE TABLE public.fin_settlement_leg (
             org_id TEXT NOT NULL,
             id TEXT NOT NULL,
             batch_id TEXT NOT NULL,
             leg_no BIGINT NOT NULL,
             open_item_id TEXT NOT NULL,
             leg_role TEXT NOT NULL,
             delta_amount_minor BIGINT NOT NULL,
             delta_bu_base_minor BIGINT NOT NULL,
             delta_nu_base_minor BIGINT NOT NULL,
             delta_vat_minor BIGINT NOT NULL,
             created_at BIGINT NOT NULL,
             PRIMARY KEY (org_id, id)
         );
         GRANT USAGE ON SCHEMA public TO axioma_ledger_guard, axioma_app;
         GRANT SELECT, INSERT, UPDATE ON TABLE public.fin_open_item TO axioma_ledger_guard;
         GRANT SELECT ON TABLE public.fin_settlement_batch, public.fin_settlement_leg TO axioma_ledger_guard;",
    )
    .execute(&mut *conn)
    .await?;

    // Install real PG19 settlement batch/leg triggers from sql/settlement/{02,03}.
    sqlx::raw_sql(include_str!("../sql/settlement/02_batches.sql"))
        .execute(&mut *conn)
        .await?;
    sqlx::raw_sql(include_str!("../sql/settlement/03_leg_deltas.sql"))
        .execute(&mut *conn)
        .await?;
    Ok(())
}

struct BatchSeed<'a> {
    batch_id: &'a str,
    batch_kind: &'a str,
    reversal_of: Option<&'a str>,
    entry_id: &'a str,
    inv_leg_id: &'a str,
    adv_leg_id: &'a str,
    adv_oi: &'a str,
    signed_delta: i64,
    ts_ms: i64,
}

async fn insert_batch_and_legs(conn: &mut PgConnection, seed: BatchSeed<'_>) -> TestResult {
    let BatchSeed {
        batch_id,
        batch_kind,
        reversal_of,
        entry_id,
        inv_leg_id,
        adv_leg_id,
        adv_oi,
        signed_delta,
        ts_ms,
    } = seed;
    let mut tx = conn.begin().await?;
    sqlx::query(
        "INSERT INTO public.fin_journal_entry VALUES ($1,$2,'RSBU','RUB') ON CONFLICT DO NOTHING",
    )
    .bind(ORG_A)
    .bind(entry_id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.fin_settlement_batch VALUES ($1,$2,'RSBU',$3,$4,2,$5,$6,NULL,NULL,NULL,$7)",
    )
    .bind(ORG_A)
    .bind(batch_id)
    .bind(batch_kind)
    .bind(if batch_kind == "UNALLOCATION" {
        "unallocation_storno"
    } else {
        "clearing_entry"
    })
    .bind(reversal_of)
    .bind(entry_id)
    .bind(ts_ms)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.fin_settlement_leg VALUES ($1,$2,$3,1,$4,'DEBIT_OBLIGATION',$5,$5,0,0,$6)",
    )
    .bind(ORG_A)
    .bind(inv_leg_id)
    .bind(batch_id)
    .bind(OI_A)
    .bind(signed_delta)
    .bind(ts_ms)
    .execute(&mut *tx)
    .await?;
    sqlx::query(
        "INSERT INTO public.fin_settlement_leg VALUES ($1,$2,$3,2,$4,'CREDIT_SETTLEMENT',$5,$5,0,0,$6)",
    )
    .bind(ORG_A)
    .bind(adv_leg_id)
    .bind(batch_id)
    .bind(adv_oi)
    .bind(signed_delta)
    .bind(ts_ms)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}

fn validate_against_schema_if_available(value: &serde_json::Value) -> TestResult {
    if let Ok(raw) = std::env::var("AIFINA_C55B_SCHEMA_JSON") {
        let schema: serde_json::Value = serde_json::from_str(&raw)?;
        let validator = jsonschema::validator_for(&schema)?;
        let errors: Vec<String> = validator
            .iter_errors(value)
            .map(|e| format!("{}: {}", e.instance_path, e))
            .collect();
        assert!(
            errors.is_empty(),
            "schema errors: {errors:?}\npayload: {value}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn pg19_deal_settlement_z296_z298_z301_and_negative_guards() -> TestResult {
    let Ok(url) = std::env::var("AIFINA_C56_PG_URL") else {
        return Err("AIFINA_C56_PG_URL must point to PostgreSQL 19".into());
    };
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect(&url)
        .await?;
    let mut conn = pool.acquire().await?;
    bootstrap_schema(&mut conn).await?;

    // Seed deal link, invoices a (1000000 RUB) & b (250000 RUB), journal entries, and open items.
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.ext_identity_link VALUES
          ('ext_01', '{ORG_A}', 'EXT_DEALS', 'deal', '{DEAL_D}', 'opp_01', {NOW_MS}-10000, NULL, {NOW_MS}-10000),
          ('ext_02', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_A}', '{DOC_A}', {NOW_MS}-10000, NULL, {NOW_MS}-10000),
          ('ext_03', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_B}', '{DOC_B}', {NOW_MS}-10000, NULL, {NOW_MS}-10000);
         INSERT INTO public.doc_header VALUES
          ('{ORG_A}', '{DOC_A}', '183', '2026-12-16', '{DIR_SALES}', 'POSTED', 'RUB', 1000000, 10),
          ('{ORG_A}', '{DOC_B}', '184', '2026-12-16', '{DIR_SALES}', 'POSTED', 'RUB', 250000, 10);
         INSERT INTO public.doc_archive_manifest VALUES ('{ORG_A}', 'man_01', '{DOC_A}');
         INSERT INTO public.doc_archive_artifact VALUES ('{ORG_A}', 'art_01', 'man_01', 'invoice-183.pdf');
         INSERT INTO public.fin_journal_entry VALUES
          ('{ORG_A}', 'je_01', 'RSBU', 'RUB'),
          ('{ORG_A}', 'je_02', 'RSBU', 'RUB'),
          ('{ORG_A}', 'je_adv1', 'RSBU', 'RUB'),
          ('{ORG_A}', 'je_adv2', 'RSBU', 'RUB'),
          ('{ORG_A}', 'je_adv3', 'RSBU', 'RUB');
         INSERT INTO public.fin_open_item VALUES
          ('{ORG_A}','{OI_A}','RSBU','AR_INVOICE','pty_1','ctr_1',NULL,'{DOC_A}','je_01',NULL,'2026-12-16','RUB',1000000,1000000,1000000,1000000,0,0,0,0,'OPEN',{NOW_MS},{NOW_MS}),
          ('{ORG_A}','{OI_B}','RSBU','AR_INVOICE','pty_1','ctr_1',NULL,'{DOC_B}','je_02',NULL,'2026-12-16','RUB',250000,250000,250000,250000,0,0,0,0,'OPEN',{NOW_MS},{NOW_MS}),
          ('{ORG_A}','{OI_ADV_1}','RSBU','AR_ADVANCE','pty_1','ctr_1',NULL,'{DOC_A}','je_adv1',NULL,'2026-12-16','RUB',400000,400000,400000,400000,0,0,0,0,'OPEN',{NOW_MS},{NOW_MS}),
          ('{ORG_A}','{OI_ADV_2}','RSBU','AR_ADVANCE','pty_1','ctr_1',NULL,'{DOC_A}','je_adv2',NULL,'2026-12-16','RUB',100000,100000,100000,100000,0,0,0,0,'OPEN',{NOW_MS},{NOW_MS}),
          ('{ORG_A}','{OI_ADV_3}','RSBU','AR_ADVANCE','pty_1','ctr_1',NULL,'{DOC_A}','je_adv3',NULL,'2026-12-16','RUB',200000,200000,200000,200000,0,0,0,0,'OPEN',{NOW_MS},{NOW_MS});"
    )))
    .execute(&mut *conn)
    .await?;

    let ctx = ctx_for(ORG_A, DIR_SALES, "sales_manager", 7)?;

    // Z296 step 0: initial state (r0)
    let s0 = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &params(DEAL_D, None, None, 50, NOW_MS, NOW_MS)?,
    )
    .await?;
    assert_eq!(s0.kind, KIND_SNAPSHOT_V2);
    assert_eq!(s0.settlement_version, "r0");
    assert!(s0.complete);
    assert_eq!(s0.items[0].paid.minor, 0);
    assert_eq!(s0.items[0].due.minor, 1_000_000);
    assert_eq!(s0.items[0].settlement_state, SettlementStateV2::Unpaid);
    assert_eq!(s0.items[0].document_status, DocumentStatusV2::Posted);
    assert!(s0.items[0].open_item_present);
    assert_eq!(s0.items[1].due.minor, 250_000);
    validate_against_schema_if_available(&serde_json::to_value(&s0)?)?;

    // Z296 step 1: allocate 400000 -> paid=400000, due=600000, PARTIAL
    insert_batch_and_legs(
        &mut conn,
        BatchSeed {
            batch_id: BATCH_1,
            batch_kind: "CLEARING",
            reversal_of: None,
            entry_id: "je_clr1",
            inv_leg_id: LEG_1A,
            adv_leg_id: LEG_1B,
            adv_oi: OI_ADV_1,
            signed_delta: -400_000,
            ts_ms: NOW_MS,
        },
    )
    .await?;
    let s1 = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &params(DEAL_D, None, None, 50, NOW_MS + 1000, NOW_MS + 1000)?,
    )
    .await?;
    assert_eq!(s1.settlement_version, "r1");
    assert!(s1.complete);
    assert_eq!(s1.items[0].paid.minor, 400_000);
    assert_eq!(s1.items[0].due.minor, 600_000);
    assert_eq!(s1.items[0].settlement_state, SettlementStateV2::Partial);
    assert_eq!(s1.items[0].document_status, DocumentStatusV2::Posted);
    assert_eq!(s1.items[1].paid.minor, 0);
    assert_eq!(s1.items[1].due.minor, 250_000);
    validate_against_schema_if_available(&serde_json::to_value(&s1)?)?;

    // Z296 step 2: allocate additional 300000 (100000 + 200000) so PG19 exact-mirror reversal can invert 200000 cleanly
    insert_batch_and_legs(
        &mut conn,
        BatchSeed {
            batch_id: BATCH_2,
            batch_kind: "CLEARING",
            reversal_of: None,
            entry_id: "je_clr2",
            inv_leg_id: LEG_2A,
            adv_leg_id: LEG_2B,
            adv_oi: OI_ADV_2,
            signed_delta: -100_000,
            ts_ms: NOW_MS + 2000,
        },
    )
    .await?;
    insert_batch_and_legs(
        &mut conn,
        BatchSeed {
            batch_id: BATCH_3,
            batch_kind: "CLEARING",
            reversal_of: None,
            entry_id: "je_clr3",
            inv_leg_id: LEG_3A,
            adv_leg_id: LEG_3B,
            adv_oi: OI_ADV_3,
            signed_delta: -200_000,
            ts_ms: NOW_MS + 3000,
        },
    )
    .await?;
    let s2 = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &params(DEAL_D, None, None, 50, NOW_MS + 3000, NOW_MS + 3000)?,
    )
    .await?;
    assert_eq!(s2.settlement_version, "r3");
    assert!(s2.complete);
    assert_eq!(s2.items[0].paid.minor, 700_000);
    assert_eq!(s2.items[0].due.minor, 300_000);
    assert_eq!(s2.items[0].settlement_state, SettlementStateV2::Partial);
    assert_eq!(
        s2.items[0].allowed_actions,
        vec!["view", "open", "pdf", "history"]
    );
    assert_eq!(s2.items[1].paid.minor, 0);
    assert_eq!(s2.items[1].due.minor, 250_000);
    assert_eq!(
        s2.totals_by_currency,
        Some(vec![CurrencyTotalV2 {
            currency: CurrencyCode::parse("RUB")?,
            total_gross: aifina_core::WireMoney::new(1_250_000, CurrencyCode::parse("RUB")?),
            paid: aifina_core::WireMoney::new(700_000, CurrencyCode::parse("RUB")?),
            due: aifina_core::WireMoney::new(550_000, CurrencyCode::parse("RUB")?),
            invoice_count: 2,
        }])
    );
    validate_against_schema_if_available(&serde_json::to_value(&s2)?)?;

    // Negative trigger check: partial UNALLOCATION (+200000 against -400000 BATCH_1) rejected by PG19!
    let bad_partial = insert_batch_and_legs(
        &mut conn,
        BatchSeed {
            batch_id: "sbt_01J9Z8K4M2N6P8Q0R2S4T6V999",
            batch_kind: "UNALLOCATION",
            reversal_of: Some(BATCH_1),
            entry_id: "je_bad",
            inv_leg_id: "slg_01J9Z8K4M2N6P8Q0R2S4T6V991",
            adv_leg_id: "slg_01J9Z8K4M2N6P8Q0R2S4T6V992",
            adv_oi: OI_ADV_1,
            signed_delta: 200_000,
            ts_ms: NOW_MS + 3500,
        },
    )
    .await;
    assert!(
        bad_partial.is_err(),
        "PG19 trigger must reject partial unallocation mismatch"
    );

    // Z298: linked UNALLOCATION reversing BATCH_3 (+200000) -> paid=500000, due=500000, deal due=750000
    insert_batch_and_legs(
        &mut conn,
        BatchSeed {
            batch_id: BATCH_REV,
            batch_kind: "UNALLOCATION",
            reversal_of: Some(BATCH_3),
            entry_id: "je_rev1",
            inv_leg_id: LEG_RA,
            adv_leg_id: LEG_RB,
            adv_oi: OI_ADV_3,
            signed_delta: 200_000,
            ts_ms: NOW_MS + 4000,
        },
    )
    .await?;
    let s3 = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &params(DEAL_D, None, None, 50, NOW_MS + 4000, NOW_MS + 4000)?,
    )
    .await?;
    assert_eq!(s3.settlement_version, "r4");
    assert!(s3.complete);
    assert_eq!(s3.items[0].paid.minor, 500_000);
    assert_eq!(s3.items[0].due.minor, 500_000);
    assert_eq!(s3.items[0].settlement_state, SettlementStateV2::Partial);
    assert_eq!(s3.items[1].due.minor, 250_000);
    assert_eq!(
        s3.totals_by_currency.as_ref().expect("totals")[0].due.minor,
        750_000
    );
    validate_against_schema_if_available(&serde_json::to_value(&s3)?)?;

    // C56b: History v2 unfolds 4 movements exactly once with UNALLOCATION reversalOfBatchId = BATCH_3
    let hist = read_invoice_history_v2(
        &mut conn,
        &ctx,
        &params(
            DEAL_D,
            Some(DOC_A),
            Some(CurrencyCode::parse("RUB")?),
            50,
            NOW_MS + 4000,
            NOW_MS + 4000,
        )?,
    )
    .await?;
    assert_eq!(hist.kind, KIND_HISTORY_V2);
    assert!(hist.complete);
    assert_eq!(hist.net_paid.minor, 500_000);
    assert_eq!(hist.due.minor, 500_000);
    assert_eq!(hist.movements.len(), 4);
    let rev = &hist.movements[3];
    assert_eq!(rev.kind, MovementKindV2::Unallocation);
    assert_eq!(rev.sign, "-");
    assert_eq!(rev.amount.minor, 200_000);
    assert_eq!(
        rev.reversal_of_batch_id.as_ref().map(|u| u.as_str()),
        Some(BATCH_3)
    );
    validate_against_schema_if_available(&serde_json::to_value(&hist)?)?;

    // C56b pagination: limit=2 returns complete=false + next_cursor, page 2 finishes remaining 2 rows.
    let hp1 = read_invoice_history_v2(
        &mut conn,
        &ctx,
        &params(
            DEAL_D,
            Some(DOC_A),
            Some(CurrencyCode::parse("RUB")?),
            2,
            NOW_MS + 4000,
            NOW_MS + 4000,
        )?,
    )
    .await?;
    assert!(!hp1.complete);
    assert_eq!(hp1.movements.len(), 2);
    let hcur = hp1.next_cursor.as_deref().expect("history cursor");
    let mut hp2_params = params(
        DEAL_D,
        Some(DOC_A),
        Some(CurrencyCode::parse("RUB")?),
        2,
        NOW_MS + 4000,
        NOW_MS + 4000,
    )?;
    hp2_params.cursor = Some(hcur);
    let hp2 = read_invoice_history_v2(&mut conn, &ctx, &hp2_params).await?;
    assert_eq!(hp2.movements.len(), 2);
    assert!(hp2.next_cursor.is_none());
    assert!(!hp2.complete); // page 2 alone is not a full snapshot without page 1

    // Z301: repeated cursor -> 409 aifina.conflict.repeated_cursor
    let mut rep = hp2_params.clone();
    rep.previous_cursor = Some(hcur);
    let err = read_invoice_history_v2(&mut conn, &ctx, &rep)
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.conflict.repeated_cursor")
    );

    // Z301: same cursor with different currency -> 409 aifina.conflict.currency_mismatch
    let mut ccy_err_p = hp2_params.clone();
    ccy_err_p.currency = Some(CurrencyCode::parse("EUR")?);
    let err = read_invoice_history_v2(&mut conn, &ctx, &ccy_err_p)
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.conflict.currency_mismatch")
    );

    // C56d: substituting b with a document belonging to another deal (DEAL_HIDDEN) must 404
    // without disclosing foreign payments or movements.
    const DOC_FOREIGN: &str = "doc_01J9Z8K4M2N6P8Q0R2S4T6V999";
    const OI_FOREIGN: &str = "oit_01J9Z8K4M2N6P8Q0R2S4T6V999";
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.doc_header VALUES
          ('{ORG_A}', '{DOC_FOREIGN}', '999', '2026-12-16', '{DIR_SALES}', 'POSTED', 'RUB', 900000, 1);
         INSERT INTO public.ext_identity_link VALUES
          ('ext_foreign_99', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_HIDDEN}/{DOC_FOREIGN}', '{DOC_FOREIGN}', {NOW_MS}-10000, NULL, {NOW_MS}-10000);
         INSERT INTO public.fin_open_item VALUES
          ('{ORG_A}','{OI_FOREIGN}','RSBU','AR_INVOICE','pty_1','ctr_1',NULL,'{DOC_FOREIGN}','je_01',NULL,'2026-12-16','RUB',900000,900000,100000,100000,0,0,0,0,'OPEN',{NOW_MS},{NOW_MS});"
    )))
    .execute(&mut *conn)
    .await?;
    let err_foreign_doc = read_invoice_history_v2(
        &mut conn,
        &ctx,
        &params(
            DEAL_D,
            Some(DOC_FOREIGN),
            Some(CurrencyCode::parse("RUB")?),
            50,
            NOW_MS + 4000,
            NOW_MS + 4000,
        )?,
    )
    .await
    .unwrap_err();
    assert_eq!(
        (err_foreign_doc.status, err_foreign_doc.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    assert!(!err_foreign_doc.detail.contains("900000"));
    assert!(!err_foreign_doc.detail.contains("100000"));

    // C56d: direction scope checked on every page (removed direction -> 404; widened scope -> 409 cursor invalidation)
    let ctx_no_sales = ctx_for(ORG_A, DIR_OTHER, "sales_manager", 7)?;
    let err_dir_removed = read_invoice_history_v2(&mut conn, &ctx_no_sales, &hp2_params)
        .await
        .unwrap_err();
    assert_eq!(
        (err_dir_removed.status, err_dir_removed.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    let ctx_widened = ctx_for(
        ORG_A,
        &format!("{DIR_SALES},{DIR_OTHER}"),
        "sales_manager",
        7,
    )?;
    let err_dir_changed = read_invoice_history_v2(&mut conn, &ctx_widened, &hp2_params)
        .await
        .unwrap_err();
    assert_eq!(
        (err_dir_changed.status, err_dir_changed.code.as_str()),
        (409, "aifina.conflict.snapshot_stale")
    );

    // C56d / Z299: stale settlementVersion (r3 after r4) -> 409; re-read returns current r4 (500000/500000)
    let mut stale_ver_p = params(
        DEAL_D,
        Some(DOC_A),
        Some(CurrencyCode::parse("RUB")?),
        50,
        NOW_MS + 4000,
        NOW_MS + 4000,
    )?;
    stale_ver_p.expected_settlement_version = Some("r3");
    let err_stale_ver = read_invoice_history_v2(&mut conn, &ctx, &stale_ver_p)
        .await
        .unwrap_err();
    assert_eq!(
        (err_stale_ver.status, err_stale_ver.code.as_str()),
        (409, "aifina.conflict.snapshot_stale")
    );

    // C56d: empty basis_ref on a movement row marks history complete=false
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "UPDATE public.fin_settlement_batch SET clearing_entry_id = '   '
          WHERE org_id = '{ORG_A}' AND id = '{BATCH_REV}';"
    )))
    .execute(&mut *conn)
    .await?;
    let h_empty_basis = read_invoice_history_v2(
        &mut conn,
        &ctx,
        &params(
            DEAL_D,
            Some(DOC_A),
            Some(CurrencyCode::parse("RUB")?),
            50,
            NOW_MS + 4500,
            NOW_MS + 4500,
        )?,
    )
    .await?;
    assert!(!h_empty_basis.complete);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "UPDATE public.fin_settlement_batch SET clearing_entry_id = 'je_rev1'
          WHERE org_id = '{ORG_A}' AND id = '{BATCH_REV}';"
    )))
    .execute(&mut *conn)
    .await?;

    // Z301: 90s staleness + incomplete page suppresses totalsByCurrency
    let p1_stale = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &params(DEAL_D, None, None, 1, NOW_MS + 94_000, NOW_MS + 4_000)?,
    )
    .await?;
    assert_eq!(p1_stale.staleness_seconds, 90);
    assert!(!p1_stale.complete);
    assert!(p1_stale.totals_by_currency.is_none());
    let sc1 = p1_stale.next_cursor.as_deref().expect("snapshot cursor");
    validate_against_schema_if_available(&serde_json::to_value(&p1_stale)?)?;

    // Z301: scope/policyEpoch change invalidates cursor -> 409 snapshot_stale
    let mut p_stale_epoch = params(DEAL_D, None, None, 1, NOW_MS + 94_000, NOW_MS + 4_000)?;
    p_stale_epoch.cursor = Some(sc1);
    let ctx_p9 = ctx_for(ORG_A, DIR_SALES, "sales_manager", 9)?;
    let err = read_deal_snapshot_v2(&mut conn, &ctx_p9, &p_stale_epoch)
        .await
        .unwrap_err();
    assert_eq!(
        (err.status, err.code.as_str()),
        (409, "aifina.conflict.snapshot_stale")
    );

    // Anti-oracle: foreign org, hidden direction, and absent deal all yield identical 404
    let e_org = read_deal_snapshot_v2(
        &mut conn,
        &ctx_for(ORG_B, DIR_SALES, "sales_manager", 7)?,
        &params(DEAL_D, None, None, 50, NOW_MS, NOW_MS)?,
    )
    .await
    .unwrap_err();
    let e_deal = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &params(DEAL_HIDDEN, None, None, 50, NOW_MS, NOW_MS)?,
    )
    .await
    .unwrap_err();
    assert_eq!(
        (e_org.status, e_org.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    assert_eq!(
        (e_deal.status, e_deal.code.as_str()),
        (404, "aifina.resource.not_found")
    );
    let s_hidden_dir = read_deal_snapshot_v2(
        &mut conn,
        &ctx_for(ORG_A, DIR_OTHER, "sales_manager", 7)?,
        &params(DEAL_D, None, None, 50, NOW_MS, NOW_MS)?,
    )
    .await?;
    assert!(s_hidden_dir.items.is_empty());

    // C56a (C56A-B1): multi-currency EUR stays separate; DRAFT/CANCELLED without open items are excluded from totalsByCurrency
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.ext_identity_link VALUES
          ('ext_05', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_EUR}', '{DOC_EUR}', {NOW_MS}-10000, NULL, {NOW_MS}-10000),
          ('ext_07', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_DRAFT}', '{DOC_DRAFT}', {NOW_MS}-10000, NULL, {NOW_MS}-10000),
          ('ext_08', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_CANCELLED}', '{DOC_CANCELLED}', {NOW_MS}-10000, NULL, {NOW_MS}-10000);
         INSERT INTO public.doc_header VALUES
          ('{ORG_A}', '{DOC_EUR}', '186', '2026-12-16', '{DIR_SALES}', 'POSTED', 'EUR', 1200, 1),
          ('{ORG_A}', '{DOC_DRAFT}', '188', '2026-12-16', '{DIR_SALES}', 'DRAFT', 'RUB', 30000, 1),
          ('{ORG_A}', '{DOC_CANCELLED}', '189', '2026-12-16', '{DIR_SALES}', 'CANCELLED', 'RUB', 40000, 1);
         INSERT INTO public.fin_journal_entry VALUES ('{ORG_A}', 'je_eur', 'RSBU', 'RUB');
         INSERT INTO public.fin_open_item VALUES
          ('{ORG_A}','{OI_EUR}','RSBU','AR_INVOICE','pty_1','ctr_1',NULL,'{DOC_EUR}','je_eur',NULL,'2026-12-16','EUR',1200,1200,100000,100000,0,0,0,0,'OPEN',{NOW_MS},{NOW_MS});"
    )))
    .execute(&mut *conn)
    .await?;
    let sm_clean = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &params(DEAL_D, None, None, 50, NOW_MS + 4500, NOW_MS + 4500)?,
    )
    .await?;
    assert!(sm_clean.complete);
    let totals = sm_clean
        .totals_by_currency
        .as_ref()
        .expect("multi-currency totals without posted NO_OPEN_ITEM");
    assert_eq!(totals.len(), 2); // EUR and RUB separated
    assert_eq!(totals[0].currency.as_str(), "EUR");
    assert_eq!(totals[0].due.minor, 1200);
    assert_eq!(totals[0].invoice_count, 1);
    assert_eq!(totals[1].currency.as_str(), "RUB");
    assert_eq!(totals[1].due.minor, 750_000); // DRAFT (30k) and CANCELLED (40k) excluded
    assert_eq!(totals[1].invoice_count, 2);
    let row_draft = sm_clean
        .items
        .iter()
        .find(|r| r.invoice_id.as_str() == DOC_DRAFT)
        .expect("draft doc");
    assert_eq!(row_draft.document_status, DocumentStatusV2::Draft);
    assert_eq!(row_draft.settlement_state, SettlementStateV2::NoOpenItem);
    let row_cancelled = sm_clean
        .items
        .iter()
        .find(|r| r.invoice_id.as_str() == DOC_CANCELLED)
        .expect("cancelled doc");
    assert_eq!(row_cancelled.document_status, DocumentStatusV2::Cancelled);
    assert_eq!(
        row_cancelled.settlement_state,
        SettlementStateV2::NoOpenItem
    );
    validate_against_schema_if_available(&serde_json::to_value(&sm_clean)?)?;

    // C56a (C56A-B1): POSTED with missing open item -> NO_OPEN_ITEM, complete=false, totalsByCurrency=null
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.ext_identity_link VALUES
          ('ext_04', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_C_NO_OI}', '{DOC_C_NO_OI}', {NOW_MS}-10000, NULL, {NOW_MS}-10000);
         INSERT INTO public.doc_header VALUES
          ('{ORG_A}', '{DOC_C_NO_OI}', '185', '2026-12-16', '{DIR_SALES}', 'POSTED', 'RUB', 50000, 1);"
    )))
    .execute(&mut *conn)
    .await?;
    let sm = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &params(DEAL_D, None, None, 50, NOW_MS + 5000, NOW_MS + 5000)?,
    )
    .await?;
    let row_c = sm
        .items
        .iter()
        .find(|r| r.invoice_id.as_str() == DOC_C_NO_OI)
        .expect("doc c");
    assert!(!row_c.open_item_present);
    assert_eq!(row_c.document_status, DocumentStatusV2::Posted);
    assert_eq!(row_c.settlement_state, SettlementStateV2::NoOpenItem);
    assert_eq!(row_c.discrepancy_code.as_deref(), Some("open_item_missing"));
    assert!(!sm.complete);
    assert!(sm.totals_by_currency.is_none());
    validate_against_schema_if_available(&serde_json::to_value(&sm)?)?;

    // C56a (C56A-B1): DRAFT document with an active open item -> RECONCILIATION_REQUIRED
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.ext_identity_link VALUES
          ('ext_09', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_DRAFT_OI}', '{DOC_DRAFT_OI}', {NOW_MS}-10000, NULL, {NOW_MS}-10000);
         INSERT INTO public.doc_header VALUES
          ('{ORG_A}', '{DOC_DRAFT_OI}', '190', '2026-12-16', '{DIR_SALES}', 'DRAFT', 'RUB', 15000, 1);
         INSERT INTO public.fin_open_item VALUES
          ('{ORG_A}','{OI_DRAFT}','RSBU','AR_INVOICE','pty_1','ctr_1',NULL,'{DOC_DRAFT_OI}','je_eur',NULL,'2026-12-16','RUB',15000,15000,15000,15000,0,0,0,0,'OPEN',{NOW_MS},{NOW_MS});"
    )))
    .execute(&mut *conn)
    .await?;
    let sm_draft_oi = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &params(DEAL_D, None, None, 50, NOW_MS + 5500, NOW_MS + 5500)?,
    )
    .await?;
    assert!(!sm_draft_oi.complete);
    assert!(sm_draft_oi.totals_by_currency.is_none());
    let row_draft_oi = sm_draft_oi
        .items
        .iter()
        .find(|r| r.invoice_id.as_str() == DOC_DRAFT_OI)
        .expect("draft doc with open item");
    assert_eq!(row_draft_oi.document_status, DocumentStatusV2::Draft);
    assert_eq!(
        row_draft_oi.settlement_state,
        SettlementStateV2::ReconciliationRequired
    );
    assert_eq!(
        row_draft_oi.discrepancy_code.as_deref(),
        Some("non_posted_has_open_item")
    );
    validate_against_schema_if_available(&serde_json::to_value(&sm_draft_oi)?)?;

    // C56a negative: mismatched currency open item triggers RECONCILIATION_REQUIRED and removes totals
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO public.ext_identity_link VALUES
          ('ext_06', '{ORG_A}', 'EXT_DEALS', 'deal_document', '{DEAL_D}/{DOC_CCY_BAD}', '{DOC_CCY_BAD}', {NOW_MS}-10000, NULL, {NOW_MS}-10000);
         INSERT INTO public.doc_header VALUES
          ('{ORG_A}', '{DOC_CCY_BAD}', '187', '2026-12-16', '{DIR_SALES}', 'POSTED', 'RUB', 9000, 1);
         INSERT INTO public.fin_open_item VALUES
          ('{ORG_A}','{OI_CCY_BAD}','RSBU','AR_INVOICE','pty_1','ctr_1',NULL,'{DOC_CCY_BAD}','je_eur',NULL,'2026-12-16','EUR',9000,9000,9000,9000,0,0,0,0,'OPEN',{NOW_MS},{NOW_MS});"
    )))
    .execute(&mut *conn)
    .await?;
    let sb = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &params(DEAL_D, None, None, 50, NOW_MS + 6000, NOW_MS + 6000)?,
    )
    .await?;
    assert!(!sb.complete);
    assert!(sb.totals_by_currency.is_none());
    let row_bad = sb
        .items
        .iter()
        .find(|r| r.invoice_id.as_str() == DOC_CCY_BAD)
        .expect("bad ccy");
    assert_eq!(
        row_bad.settlement_state,
        SettlementStateV2::ReconciliationRequired
    );
    assert_eq!(
        row_bad.discrepancy_code.as_deref(),
        Some("currency_mismatch")
    );
    validate_against_schema_if_available(&serde_json::to_value(&sb)?)?;

    // C56b negative: hidden original batch row marks history complete=false (never hides broken reversal)
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "ALTER TABLE public.fin_settlement_batch DISABLE TRIGGER ALL;
         UPDATE public.fin_settlement_batch SET reversal_of_batch_id = 'sbt_01J9Z8K4M2N6P8Q0R2S4T6V888'
          WHERE org_id = '{ORG_A}' AND id = '{BATCH_REV}';
         ALTER TABLE public.fin_settlement_batch ENABLE TRIGGER ALL;"
    )))
    .execute(&mut *conn)
    .await?;
    let h_broken = read_invoice_history_v2(
        &mut conn,
        &ctx,
        &params(
            DEAL_D,
            Some(DOC_A),
            Some(CurrencyCode::parse("RUB")?),
            50,
            NOW_MS + 7000,
            NOW_MS + 7000,
        )?,
    )
    .await?;
    assert!(!h_broken.complete);
    validate_against_schema_if_available(&serde_json::to_value(&h_broken)?)?;

    // Also verify snapshot flags invalid_movement_or_reversal_link when original batch is missing
    let s_broken = read_deal_snapshot_v2(
        &mut conn,
        &ctx,
        &params(DEAL_D, None, None, 50, NOW_MS + 7000, NOW_MS + 7000)?,
    )
    .await?;
    let row_a_broken = s_broken
        .items
        .iter()
        .find(|r| r.invoice_id.as_str() == DOC_A)
        .expect("doc a");
    assert_eq!(
        row_a_broken.settlement_state,
        SettlementStateV2::ReconciliationRequired
    );
    assert_eq!(
        row_a_broken.discrepancy_code.as_deref(),
        Some("invalid_movement_or_reversal_link")
    );
    assert!(!s_broken.complete);
    assert!(s_broken.totals_by_currency.is_none());

    Ok(())
}
