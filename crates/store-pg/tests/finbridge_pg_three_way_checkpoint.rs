//! Isolated PostgreSQL 19 tests for versioned three-way reconciliation receipts (H13d):
//! legacy two-check receipt immutability, J19 (-1 exposure drift with matching 62.01/62.02),
//! J20 (+1/-1 offsetting diffs at zero aggregate), rule approval gate, pre-commit trigger abort
//! rollback, post-commit pool reopen durability, and concurrent two-org Paired FORCE RLS reads.
#![forbid(unsafe_code)]

#[path = "support/pg_databases.rs"]
mod pg_databases;
pub mod support;
use support::metadata_database;

use aifina_bridges::finbridge::{
    AccountingScope, BalanceCheckpoint, DonorExposureBasis, ExposureKind, Reconciliation,
    ReconciliationRuleVersion, ThreeWayStatus,
};
use aifina_core::{
    ActorId, ActorKind, CommandReceiptId, CurrencyCode, JournalEntryId, OrgId, PrefixedUlid,
    SessionId, TenantCtx, TenantId, WireMoney, canonicalize_jcs_string, jcs_sha256_hex,
};
use pg_databases::TestDatabases;
use serde_json::json;
use sqlx::{AssertSqlSafe, postgres::PgPoolOptions};
use aifina_store_pg::{
    PgPool, TenantPrologueCtx,
    adapters::finbridge::{
        LEGACY_TWO_OF_THREE_LABEL, StoredReconciliationReceipt, StreamBinding,
        THREE_WAY_SCHEMA_VERSION, install_storage, storage,
    },
    begin_read_tx, begin_write_tx,
};
use aifina_testkit::journal_fixture::JournalFixture;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DB_NAME: &str = "finbridge_three_way_pg";

fn ctx_for(tenant_id: TenantId, org_id: OrgId) -> TenantCtx {
    TenantCtx {
        org_id,
        tenant_id,
        actor_id: ActorId::generate(),
        actor_kind: ActorKind::Service,
        session_id: SessionId::generate(),
        active_role_id: "chief_accountant".into(),
        policy_epoch: 1,
        staff_epoch: 1,
        correlation_id: CommandReceiptId::generate(),
        visible_direction_ids: "*".into(),
        read_sensitive: true,
        operational_unit_id: None,
        scope_attrs: Default::default(),
    }
}

fn scope(ctx: &TenantCtx) -> AccountingScope {
    AccountingScope {
        tenant_id: ctx.tenant_id.clone(),
        org_id: ctx.org_id.clone(),
    }
}

fn rub(minor: i64) -> WireMoney {
    WireMoney::new(minor, CurrencyCode::RUB)
}

fn binding(seller: &str) -> StreamBinding<'_> {
    StreamBinding {
        tenant_ref: "ten_ref",
        installation: "inst_cloud",
        environment: "test",
        seller,
        subscriber: "books",
    }
}

fn ulid(prefix: &str) -> TestResult<String> {
    Ok(PrefixedUlid::generate(prefix)?.to_string())
}

async fn seed_accounts(rt: &PgPool, ctx: &TenantCtx) -> TestResult {
    let mut tx = begin_write_tx(rt, &prologue(ctx)?).await?;
    let org = ctx.org_id.as_str();
    for (code, kind) in [
        ("51", "active"),
        ("62.01", "active_passive"),
        ("62.02", "active_passive"),
        ("76.02", "active_passive"),
        ("76.09", "active_passive"),
        ("76.19", "active_passive"),
    ] {
        let acc_id = ulid("acc")?;
        let ver_id = ulid("acv")?;
        sqlx::query(
            "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) \
             VALUES ($1,$2,1000,$3,'SHARED',$4,'RUB','2026-01-01')",
        )
        .bind(org)
        .bind(&acc_id)
        .bind(code)
        .bind(kind)
        .execute(tx.conn())
        .await?;
        sqlx::query(
            "INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) \
             VALUES ($1,$2,1000,$3,$4,'balance',$5,TRUE,'{\"en\":\"Acc\"}'::jsonb,'/','2026-01-01',1000)",
        )
        .bind(org)
        .bind(&ver_id)
        .bind(&acc_id)
        .bind(code)
        .bind(kind)
        .execute(tx.conn())
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

struct SealedFactSpec<'a> {
    stream: &'a str,
    cursor: i64,
    version: i64,
    fact_ref: &'a str,
    fact_kind: &'a str,
    debit_code: &'a str,
    credit_code: &'a str,
    amount: i64,
}

/// Seed a real sealed dual-book entry via `JournalFixture` and link FinBridge provenance.
async fn seed_sealed_fact(rt: &PgPool, ctx: &TenantCtx, spec: SealedFactSpec<'_>) -> TestResult {
    let mut tx = begin_write_tx(rt, &prologue(ctx)?).await?;
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    let debit_ver: String = sqlx::query_scalar(
        "SELECT id FROM fin_account_version WHERE org_id=$1 AND code=$2 LIMIT 1",
    )
    .bind(org)
    .bind(spec.debit_code)
    .fetch_one(tx.conn())
    .await?;
    let credit_ver: String = sqlx::query_scalar(
        "SELECT id FROM fin_account_version WHERE org_id=$1 AND code=$2 LIMIT 1",
    )
    .bind(org)
    .bind(spec.credit_code)
    .fetch_one(tx.conn())
    .await?;
    let entry_id = JournalEntryId::generate();
    let mut fixture = JournalFixture::new(
        org,
        ctx.actor_id.as_str(),
        entry_id.as_str(),
        "2026-04-06",
        &debit_ver,
        &credit_ver,
    );
    fixture.amount = spec.amount;
    fixture.statutory = true;
    let sql = fixture.sql()?.complete();
    sqlx::raw_sql(AssertSqlSafe(sql)).execute(tx.conn()).await?;

    let group_id: String = sqlx::query_scalar(
        "SELECT posting_group_id FROM fin_journal_entry WHERE org_id=$1 AND id=$2 AND book_code='RSBU'",
    )
    .bind(org)
    .bind(entry_id.as_str())
    .fetch_one(tx.conn())
    .await?;
    let digest = format!(
        "sha256:{}",
        jcs_sha256_hex(&json!([
            spec.fact_ref,
            spec.cursor,
            spec.debit_code,
            spec.credit_code,
            spec.amount
        ]))?
    );
    let env_raw = canonicalize_jcs_string(&json!({
        "sourceFactRef": spec.fact_ref,
        "factType": spec.fact_kind,
        "cursorSeq": spec.cursor.to_string(),
        "currency": "RUB"
    }))?;
    sqlx::query(
        "INSERT INTO finbridge_delivery(tenant_id,org_id,id,stream_id,cursor_seq,source_fact_ref,raw_envelope_jcs,signature_evidence_jcs,outcome) \
         VALUES ($1,$2,$3,$4,$5,$6,$7::jsonb,'{}'::jsonb,'POSTED')",
    )
    .bind(tenant)
    .bind(org)
    .bind(ulid("ext")?)
    .bind(spec.stream)
    .bind(spec.cursor)
    .bind(spec.fact_ref)
    .bind(&env_raw)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO finbridge_inbox_fact(tenant_id,org_id,id,stream_id,cursor_seq,source_fact_ref,economic_content_sha256,spec_revision,fact_kind,schema_version,payload_jcs,currency,posting_group_id,processing_state,received_at_utc_ms,vat_rule_jcs,hint_codes_jcs,advance_vat_hints_jcs) \
         VALUES ($1,$2,$3,$4,$5,$6,$7,'2026-10',$8,'billium.accounting.fact.v1',$9::jsonb,'RUB',$10,'POSTED_GL',1,'{}'::jsonb,'[]'::jsonb,'[]'::jsonb)",
    )
    .bind(tenant)
    .bind(org)
    .bind(ulid("ext")?)
    .bind(spec.stream)
    .bind(spec.cursor)
    .bind(spec.fact_ref)
    .bind(&digest)
    .bind(spec.fact_kind)
    .bind(&env_raw)
    .bind(&group_id)
    .execute(tx.conn())
    .await?;
    sqlx::query(
        "INSERT INTO finbridge_fact_posting_group(tenant_id,org_id,id,source_fact_ref,posting_group_id) \
         VALUES ($1,$2,$3,$4,$5)",
    )
    .bind(tenant)
    .bind(org)
    .bind(ulid("ext")?)
    .bind(spec.fact_ref)
    .bind(&group_id)
    .execute(tx.conn())
    .await?;
    let line_ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM fin_journal_line WHERE org_id=$1 AND entry_id=$2 AND book_code='RSBU' ORDER BY line_no",
    )
    .bind(org)
    .bind(entry_id.as_str())
    .fetch_all(tx.conn())
    .await?;
    for line_id in line_ids {
        sqlx::query(
            "INSERT INTO finbridge_posting_provenance(tenant_id,org_id,id,source_fact_ref,cursor_seq,effect_version,posting_group_id,entry_id,line_id) \
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        )
        .bind(tenant)
        .bind(org)
        .bind(ulid("ext")?)
        .bind(spec.fact_ref)
        .bind(spec.cursor)
        .bind(spec.version)
        .bind(&group_id)
        .bind(entry_id.as_str())
        .bind(&line_id)
        .execute(tx.conn())
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

async fn connect_runtime(pg: &TestDatabases) -> TestResult<PgPool> {
    Ok(PgPoolOptions::new()
        .max_connections(8)
        .connect(&pg.dsn(pg.src_db, "aifina_runtime", "aifina_rt_pw"))
        .await?)
}

fn prologue(ctx: &TenantCtx) -> TestResult<TenantPrologueCtx> {
    Ok(TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)?)
}

#[tokio::test]
async fn pg19_legacy_receipt_j19_j20_crash_reopen_and_concurrent_rls_reads() -> TestResult {
    let pg = TestDatabases::create("finbridge_three_way", DB_NAME, None, async |_| Ok(())).await?;
    let owner_pool = pg.superuser(pg.src_db).await?;
    metadata_database::apply_dp_ddl(&owner_pool).await?;
    install_storage(&owner_pool).await?;

    let tenant = TenantId::generate();
    let org_a = ctx_for(tenant.clone(), OrgId::generate());
    let org_b = ctx_for(tenant, OrgId::generate());
    let rt = connect_runtime(&pg).await?;
    for ctx in [&org_a, &org_b] {
        metadata_database::seed_pg_org_and_accounts(
            &owner_pool,
            ctx.tenant_id.as_str(),
            ctx.org_id.as_str(),
            1,
            "ACTIVE",
            false,
        )
        .await?;
        seed_accounts(&rt, ctx).await?;
    }
    sqlx::query(
        "INSERT INTO ref_currency(id,code,numeric_code,minor_exponent,rounding_mode_amount,rounding_mode_price,created_at) \
         VALUES ('cur_01J00000000000000000000643','RUB','643',2,'HALF_UP','HALF_UP',1) \
         ON CONFLICT(code) DO NOTHING",
    )
    .execute(&owner_pool)
    .await?;

    // Create streams under Paired FORCE RLS runtime role.
    let (excess_stream, disputes_stream, clean_stream, org_b_stream) = {
        let mut tx = begin_write_tx(&rt, &prologue(&org_a)?).await?;
        let mut store = storage(&mut tx, &org_a).await?;
        let ex = store.subscription(&binding("seller_excess")).await?;
        let di = store.subscription(&binding("seller_disputes")).await?;
        let cl = store.subscription(&binding("seller_clean")).await?;
        drop(store);
        tx.commit().await?;

        let mut tx_b = begin_write_tx(&rt, &prologue(&org_b)?).await?;
        let mut store_b = storage(&mut tx_b, &org_b).await?;
        let ob = store_b.subscription(&binding("seller_b")).await?;
        drop(store_b);
        tx_b.commit().await?;
        (ex, di, cl, ob)
    };

    // Seed real sealed dual-book facts.
    seed_sealed_fact(
        &rt,
        &org_a,
        SealedFactSpec {
            stream: &excess_stream,
            cursor: 1,
            version: 1,
            fact_ref: "pay-excess-1",
            fact_kind: "payment.captured",
            debit_code: "51",
            credit_code: "62.02",
            amount: 10_000,
        },
    )
    .await?;
    seed_sealed_fact(
        &rt,
        &org_a,
        SealedFactSpec {
            stream: &excess_stream,
            cursor: 2,
            version: 2,
            fact_ref: "exp-excess-1",
            fact_kind: "exposure.over_capture",
            debit_code: "62.02",
            credit_code: "76.09",
            amount: 499,
        },
    )
    .await?;
    seed_sealed_fact(
        &rt,
        &org_a,
        SealedFactSpec {
            stream: &disputes_stream,
            cursor: 1,
            version: 1,
            fact_ref: "exp-disp-refund",
            fact_kind: "exposure.over_refund",
            debit_code: "76.02",
            credit_code: "62.02",
            amount: 201,
        },
    )
    .await?;
    seed_sealed_fact(
        &rt,
        &org_a,
        SealedFactSpec {
            stream: &disputes_stream,
            cursor: 2,
            version: 2,
            fact_ref: "exp-disp-short",
            fact_kind: "exposure.discrepancy",
            debit_code: "76.19",
            credit_code: "62.01",
            amount: 299,
        },
    )
    .await?;
    seed_sealed_fact(
        &rt,
        &org_a,
        SealedFactSpec {
            stream: &clean_stream,
            cursor: 1,
            version: 1,
            fact_ref: "pay-clean-1",
            fact_kind: "payment.captured",
            debit_code: "51",
            credit_code: "62.02",
            amount: 10_000,
        },
    )
    .await?;
    seed_sealed_fact(
        &rt,
        &org_a,
        SealedFactSpec {
            stream: &clean_stream,
            cursor: 2,
            version: 2,
            fact_ref: "exp-clean-1",
            fact_kind: "exposure.over_capture",
            debit_code: "62.02",
            credit_code: "76.09",
            amount: 500,
        },
    )
    .await?;
    seed_sealed_fact(
        &rt,
        &org_b,
        SealedFactSpec {
            stream: &org_b_stream,
            cursor: 1,
            version: 1,
            fact_ref: "pay-org-b-1",
            fact_kind: "payment.captured",
            debit_code: "51",
            credit_code: "62.02",
            amount: 7_000,
        },
    )
    .await?;

    // 1. Insert legacy 2/3 receipt on org_a excess_stream (cursor=2, version=2).
    let legacy_id = {
        let mut tx = begin_write_tx(&rt, &prologue(&org_a)?).await?;
        let mut store = storage(&mut tx, &org_a).await?;
        for s in [&excess_stream, &disputes_stream, &clean_stream] {
            let p = store.progress(s).await?.ok_or("missing progress")?;
            store.set_progress(s, &p, 2, 2, 2).await?;
        }
        let legacy = Reconciliation {
            checkpoint: BalanceCheckpoint {
                scope: scope(&org_a),
                cursor: 2,
                open_ar: rub(0),
                unapplied_cash: rub(10_000),
            },
            gl_ar: 0,
            net_fx: 0,
            gl_cash: 10_000,
            quarantine_ar: 0,
            quarantine_cash: 0,
            delta_6201: 0,
            delta_6202: 0,
        };
        store
            .record_reconciliation(
                &excess_stream,
                2,
                &legacy,
                rub(500),
                r#"{"legacy":true}"#,
                100,
            )
            .await?;
        let loaded = store
            .reconciliation_three_way(&excess_stream, CurrencyCode::RUB, 2, 2)
            .await?
            .ok_or("missing legacy receipt")?;
        assert!(!loaded.cutover_allowed());
        assert_eq!(loaded.label(), LEGACY_TWO_OF_THREE_LABEL);
        assert!(matches!(
            loaded,
            StoredReconciliationReceipt::LegacyTwoOfThree {
                status: ThreeWayStatus::IncompleteTwoOfThree,
                ..
            }
        ));
        let recon_id = match loaded {
            StoredReconciliationReceipt::LegacyTwoOfThree { recon_id, .. } => recon_id,
            StoredReconciliationReceipt::ThreeWay { recon_id, .. } => recon_id,
        };
        // Attempt to overwrite the legacy 2/3 receipt -> 409!
        let err = store
            .record_three_way_reconciliation(
                &excess_stream,
                2,
                BalanceCheckpoint {
                    scope: scope(&org_a),
                    cursor: 2,
                    open_ar: rub(0),
                    unapplied_cash: rub(10_000),
                },
                ReconciliationRuleVersion {
                    version: "finbridge-basis-v1".into(),
                    methodologist_approved: true,
                },
                Some(rub(500)),
                Some(&[DonorExposureBasis {
                    source_fact_ref: "exp-excess-1".into(),
                    kind: ExposureKind::OverCapture,
                    amount: rub(500),
                }]),
                r#"{"new":true}"#,
                105,
            )
            .await
            .expect_err("legacy receipt must reject overwrite");
        assert_eq!(err.status, 409);
        drop(store);
        tx.commit().await?;
        let mut stamp_tx = begin_write_tx(&rt, &prologue(&org_a)?).await?;
        sqlx::query(
            "INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) \
             VALUES ($1,$2,100,$3,'true','json',1,100)",
        )
        .bind(ulid("ost")?)
        .bind(org_a.org_id.as_str())
        .bind(format!("finbridge.checkpoint.{recon_id}"))
        .execute(stamp_tx.conn())
        .await?;
        stamp_tx.commit().await?;
        recon_id
    };

    // 2. Abort BEFORE commit via PG19 trigger on org_setting -> verify complete rollback.
    sqlx::raw_sql(
        "CREATE OR REPLACE FUNCTION fn_abort_three_way() RETURNS trigger LANGUAGE plpgsql AS $$ \
         BEGIN IF NEW.key LIKE 'finbridge.three_way.%' THEN \
         RAISE EXCEPTION 'simulated pg pre-commit crash'; END IF; RETURN NEW; END; $$; \
         CREATE TRIGGER trg_abort_three_way BEFORE INSERT ON org_setting \
         FOR EACH ROW EXECUTE FUNCTION fn_abort_three_way();",
    )
    .execute(&owner_pool)
    .await?;

    let j19_donor = [DonorExposureBasis {
        source_fact_ref: "exp-excess-1".into(),
        kind: ExposureKind::OverCapture,
        amount: rub(500),
    }];
    {
        let mut tx = begin_write_tx(&rt, &prologue(&org_a)?).await?;
        let mut store = storage(&mut tx, &org_a).await?;
        let p = store
            .progress(&excess_stream)
            .await?
            .ok_or("missing progress")?;
        store.set_progress(&excess_stream, &p, 2, 2, 3).await?;
        let err = store
            .record_three_way_reconciliation(
                &excess_stream,
                3,
                BalanceCheckpoint {
                    scope: scope(&org_a),
                    cursor: 2,
                    open_ar: rub(0),
                    unapplied_cash: rub(10_000),
                },
                ReconciliationRuleVersion {
                    version: "finbridge-basis-v1".into(),
                    methodologist_approved: true,
                },
                Some(rub(500)),
                Some(&j19_donor),
                r#"{"j19":true}"#,
                120,
            )
            .await
            .expect_err("trigger must abort write");
        assert!(err.detail.contains("simulated pg pre-commit crash"));
        drop(store);
        // Drop without commit -> full PostgreSQL rollback.
    }
    let recon_after_abort: i64 =
        sqlx::query_scalar("SELECT count(*) FROM finbridge_acc62_recon WHERE stream_id=$1")
            .bind(&excess_stream)
            .fetch_one(&owner_pool)
            .await?;
    let tw_after_abort: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM org_setting WHERE org_id=$1 AND key LIKE 'finbridge.three_way.%'",
    )
    .bind(org_a.org_id.as_str())
    .fetch_one(&owner_pool)
    .await?;
    assert_eq!(recon_after_abort, 1);
    assert_eq!(tw_after_abort, 0);

    sqlx::raw_sql(
        "DROP TRIGGER IF EXISTS trg_abort_three_way ON org_setting; \
         DROP FUNCTION IF EXISTS fn_abort_three_way();",
    )
    .execute(&owner_pool)
    .await?;

    // 3. Commit J19, J20, clean (pending / verified / incomplete 2/3), and org_b verified receipt.
    {
        let mut tx = begin_write_tx(&rt, &prologue(&org_a)?).await?;
        let mut store = storage(&mut tx, &org_a).await?;
        let p_ex = store
            .progress(&excess_stream)
            .await?
            .ok_or("missing progress")?;
        store.set_progress(&excess_stream, &p_ex, 2, 2, 3).await?;
        let j19 = store
            .record_three_way_reconciliation(
                &excess_stream,
                3,
                BalanceCheckpoint {
                    scope: scope(&org_a),
                    cursor: 2,
                    open_ar: rub(0),
                    unapplied_cash: rub(10_000),
                },
                ReconciliationRuleVersion {
                    version: "finbridge-basis-v1".into(),
                    methodologist_approved: true,
                },
                Some(rub(500)),
                Some(&j19_donor),
                r#"{"j19":true}"#,
                125,
            )
            .await?;
        assert!(!j19.cutover_allowed());
        assert_eq!(j19.label(), "Есть расхождения");
        let StoredReconciliationReceipt::ThreeWay { record, .. } = &j19 else {
            return Err("expected three-way J19".into());
        };
        assert_eq!(record.schema_version, THREE_WAY_SCHEMA_VERSION);
        assert_eq!(record.delta_receivables, "0");
        assert_eq!(record.delta_unapplied_cash, "0");
        assert_eq!(record.delta_exposures.as_deref(), Some("-1"));
        assert_eq!(record.exposure_diffs.len(), 1);
        assert_eq!(record.exposure_diffs[0].delta, "-1");

        // Idempotent retry succeeds; conflicting retry fails 409.
        let retry = store
            .record_three_way_reconciliation(
                &excess_stream,
                3,
                BalanceCheckpoint {
                    scope: scope(&org_a),
                    cursor: 2,
                    open_ar: rub(0),
                    unapplied_cash: rub(10_000),
                },
                ReconciliationRuleVersion {
                    version: "finbridge-basis-v1".into(),
                    methodologist_approved: true,
                },
                Some(rub(500)),
                Some(&j19_donor),
                r#"{"j19":true}"#,
                126,
            )
            .await?;
        assert!(!retry.cutover_allowed());
        let conflict = store
            .record_three_way_reconciliation(
                &excess_stream,
                3,
                BalanceCheckpoint {
                    scope: scope(&org_a),
                    cursor: 2,
                    open_ar: rub(0),
                    unapplied_cash: rub(10_000),
                },
                ReconciliationRuleVersion {
                    version: "finbridge-basis-v1".into(),
                    methodologist_approved: true,
                },
                Some(rub(499)),
                None,
                r#"{"j19":true}"#,
                127,
            )
            .await
            .expect_err("conflicting retry must return 409");
        assert_eq!(conflict.status, 409);

        // J20: total delta = 0, itemized diffs +1 and -1.
        let j20_donor = [
            DonorExposureBasis {
                source_fact_ref: "exp-disp-refund".into(),
                kind: ExposureKind::OverRefund,
                amount: rub(200),
            },
            DonorExposureBasis {
                source_fact_ref: "exp-disp-short".into(),
                kind: ExposureKind::DiscrepancyShortage,
                amount: rub(300),
            },
        ];
        let j20 = store
            .record_three_way_reconciliation(
                &disputes_stream,
                2,
                BalanceCheckpoint {
                    scope: scope(&org_a),
                    cursor: 2,
                    open_ar: rub(0),
                    unapplied_cash: rub(0),
                },
                ReconciliationRuleVersion {
                    version: "finbridge-basis-v1".into(),
                    methodologist_approved: true,
                },
                Some(rub(500)),
                Some(&j20_donor),
                r#"{"j20":true}"#,
                130,
            )
            .await?;
        assert!(!j20.cutover_allowed());
        let StoredReconciliationReceipt::ThreeWay { record, .. } = &j20 else {
            return Err("expected three-way J20".into());
        };
        assert_eq!(record.delta_exposures.as_deref(), Some("0"));
        assert!(record.itemized_checked);
        assert_eq!(record.exposure_diffs.len(), 2);
        assert_eq!(record.exposure_diffs[0].delta, "1");
        assert_eq!(record.exposure_diffs[1].delta, "-1");

        // Clean stream: pending (2), verified (3), incomplete 2/3 (4).
        let clean_donor = [DonorExposureBasis {
            source_fact_ref: "exp-clean-1".into(),
            kind: ExposureKind::OverCapture,
            amount: rub(500),
        }];
        let pending = store
            .record_three_way_reconciliation(
                &clean_stream,
                2,
                BalanceCheckpoint {
                    scope: scope(&org_a),
                    cursor: 2,
                    open_ar: rub(0),
                    unapplied_cash: rub(10_000),
                },
                ReconciliationRuleVersion {
                    version: "finbridge-basis-v1".into(),
                    methodologist_approved: false,
                },
                Some(rub(500)),
                Some(&clean_donor),
                r#"{"clean":"pending"}"#,
                140,
            )
            .await?;
        assert!(!pending.cutover_allowed());
        let c_p2 = store
            .progress(&clean_stream)
            .await?
            .ok_or("missing progress")?;
        store.set_progress(&clean_stream, &c_p2, 2, 2, 3).await?;
        let verified = store
            .record_three_way_reconciliation(
                &clean_stream,
                3,
                BalanceCheckpoint {
                    scope: scope(&org_a),
                    cursor: 2,
                    open_ar: rub(0),
                    unapplied_cash: rub(10_000),
                },
                ReconciliationRuleVersion {
                    version: "finbridge-basis-v1".into(),
                    methodologist_approved: true,
                },
                Some(rub(500)),
                Some(&clean_donor),
                r#"{"clean":"verified"}"#,
                145,
            )
            .await?;
        assert!(verified.cutover_allowed());
        let c_p3 = store
            .progress(&clean_stream)
            .await?
            .ok_or("missing progress")?;
        store.set_progress(&clean_stream, &c_p3, 2, 2, 4).await?;
        let incomplete = store
            .record_three_way_reconciliation(
                &clean_stream,
                4,
                BalanceCheckpoint {
                    scope: scope(&org_a),
                    cursor: 2,
                    open_ar: rub(0),
                    unapplied_cash: rub(10_000),
                },
                ReconciliationRuleVersion {
                    version: "finbridge-basis-v1".into(),
                    methodologist_approved: true,
                },
                None,
                None,
                r#"{"clean":"two_of_three"}"#,
                150,
            )
            .await?;
        assert!(!incomplete.cutover_allowed());
        assert_eq!(incomplete.label(), LEGACY_TWO_OF_THREE_LABEL);
        drop(store);
        tx.commit().await?;

        // Seed independent verified receipt in org_b.
        let mut tx_b = begin_write_tx(&rt, &prologue(&org_b)?).await?;
        let mut store_b = storage(&mut tx_b, &org_b).await?;
        let pb = store_b
            .progress(&org_b_stream)
            .await?
            .ok_or("missing progress")?;
        store_b.set_progress(&org_b_stream, &pb, 1, 1, 1).await?;
        let ok_b = store_b
            .record_three_way_reconciliation(
                &org_b_stream,
                1,
                BalanceCheckpoint {
                    scope: scope(&org_b),
                    cursor: 1,
                    open_ar: rub(0),
                    unapplied_cash: rub(7_000),
                },
                ReconciliationRuleVersion {
                    version: "finbridge-basis-v1".into(),
                    methodologist_approved: true,
                },
                Some(rub(0)),
                Some(&[]),
                r#"{"orgB":true}"#,
                155,
            )
            .await?;
        assert!(ok_b.cutover_allowed());
        drop(store_b);
        tx_b.commit().await?;
    }

    // 4. Close pool completely and reopen (simulates restart after commit).
    rt.close().await;
    let reopened = connect_runtime(&pg).await?;

    // 5. Concurrent reads across TWO isolated orgs under Paired FORCE RLS.
    let read_a = async {
        let mut tx = begin_read_tx(&reopened, &prologue(&org_a)?).await?;
        let mut store = storage(&mut tx, &org_a).await?;
        let old = store
            .reconciliation_three_way(&excess_stream, CurrencyCode::RUB, 2, 2)
            .await?
            .ok_or("missing legacy in org_a")?;
        let j19 = store
            .reconciliation_three_way(&excess_stream, CurrencyCode::RUB, 2, 3)
            .await?
            .ok_or("missing J19 in org_a")?;
        let j20 = store
            .reconciliation_three_way(&disputes_stream, CurrencyCode::RUB, 2, 2)
            .await?
            .ok_or("missing J20 in org_a")?;
        let verified = store
            .reconciliation_three_way(&clean_stream, CurrencyCode::RUB, 2, 3)
            .await?
            .ok_or("missing verified in org_a")?;
        let foreign_leak = store
            .reconciliation_three_way(&org_b_stream, CurrencyCode::RUB, 1, 1)
            .await?;
        assert!(!old.cutover_allowed());
        assert!(!j19.cutover_allowed());
        assert!(!j20.cutover_allowed());
        assert!(verified.cutover_allowed());
        assert!(foreign_leak.is_none());
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    let read_b = async {
        let mut tx = begin_read_tx(&reopened, &prologue(&org_b)?).await?;
        let mut store = storage(&mut tx, &org_b).await?;
        let own = store
            .reconciliation_three_way(&org_b_stream, CurrencyCode::RUB, 1, 1)
            .await?
            .ok_or("missing own receipt in org_b")?;
        let leaked_j19 = store
            .reconciliation_three_way(&excess_stream, CurrencyCode::RUB, 2, 3)
            .await?;
        let leaked_legacy = store
            .reconciliation_three_way(&excess_stream, CurrencyCode::RUB, 2, 2)
            .await?;
        assert!(own.cutover_allowed());
        assert!(leaked_j19.is_none());
        assert!(leaked_legacy.is_none());
        Ok::<(), Box<dyn std::error::Error>>(())
    };
    let (res_a, res_b) = tokio::join!(read_a, read_b);
    res_a?;
    res_b?;

    // Verify legacy row bytes remain completely immutable after all operations.
    let legacy_jcs: String = sqlx::query_scalar(
        "SELECT signed_checkpoint_jcs::text FROM finbridge_acc62_recon WHERE id=$1",
    )
    .bind(&legacy_id)
    .fetch_one(&owner_pool)
    .await?;
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&legacy_jcs)?,
        json!({"legacy": true})
    );
    let total_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM finbridge_acc62_recon")
        .fetch_one(&owner_pool)
        .await?;
    assert_eq!(total_rows, 7);

    reopened.close().await;
    owner_pool.close().await;
    Ok(())
}
