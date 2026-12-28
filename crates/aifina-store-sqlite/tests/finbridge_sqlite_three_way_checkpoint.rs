//! Isolated encrypted SQLite tests for versioned three-way reconciliation receipts (H13c):
//! legacy two-check receipt immutability, J19 (-1 exposure drift with matching 62.01/62.02),
//! J20 (+1/-1 offsetting diffs at zero aggregate), rule approval gate, pre-commit abort rollback,
//! and post-commit reopen durability.
#![forbid(unsafe_code)]

use aifina_bridges::finbridge::{
    AccountingScope, BalanceCheckpoint, DonorExposureBasis, ExposureKind, Reconciliation,
    ReconciliationRuleVersion, ThreeWayStatus,
};
use aifina_core::{
    ActorId, ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, OrgId, PrefixedUlid,
    SessionId, TenantCtx, TenantId, WireMoney, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_ports::{BoxFuture, QueryPage, QueryRequest, SemanticQuery};
use aifina_store_sqlite::{
    adapters::{
        apply_data_plane_migrations,
        finbridge::{
            LEGACY_TWO_OF_THREE_LABEL, StoredReconciliationReceipt, StreamBinding,
            THREE_WAY_SCHEMA_VERSION, read_local,
            service::{
                Admission, CheckpointRoute, FinBridgeProducerProfile, Service, SubscriptionSource,
                TrustedSource,
            },
            storage,
        },
    },
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_testkit::journal_fixture::JournalFixture;
use ed25519_dalek::SigningKey;
use rusqlite::{Connection, params};
use serde_json::json;
use std::{path::Path, sync::Arc};
use zeroize::Zeroizing;

type TestResult<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const DB_KEY: [u8; 32] = [73; 32];

fn open_host(path: &Path) -> TestResult<SqliteLifecycleHost> {
    Ok(SqliteLifecycleHost::open(
        path,
        &Zeroizing::new(DB_KEY),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?)
}

fn owner_ctx(tenant_id: TenantId, org_id: OrgId) -> TenantCtx {
    TenantCtx {
        tenant_id,
        org_id,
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

fn test_service(ctx: &TenantCtx, seller: &str) -> TestResult<Arc<Service>> {
    let donor_key = SigningKey::from_bytes(&[11; 32]);
    let sub_key = SigningKey::from_bytes(&[22; 32]);
    Ok(Arc::new(Service {
        admission: Admission::default(),
        checkpoint_route: Some(CheckpointRoute {
            opening: None,
            earliest_date: BusinessDate::new(2026, 1, 1)?,
            currencies: [CurrencyCode::RUB].into(),
            origin: "https://billium.test".into(),
            pin: "ab".repeat(32),
            kid: "sub".into(),
            key: sub_key.verifying_key(),
        }),
        awaiting_storage: Default::default(),
        vat_rules: Default::default(),
        simplified_tax: false,
        actor: ctx.actor_id.clone(),
        role: ctx.active_role_id.clone(),
        source: SubscriptionSource {
            profile: FinBridgeProducerProfile::generic(),
            tenant_id: ctx.tenant_id.clone(),
            tenant_ref: "ten_ref".into(),
            subscriber_ref: "books".into(),
            source: TrustedSource {
                org_id: ctx.org_id.clone(),
                installation_ref: "inst_cloud".into(),
                environment: "test".into(),
                seller_ref: seller.into(),
                keys: [("donor".into(), donor_key.verifying_key())].into(),
            },
        },
    }))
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

fn seed_org(conn: &Connection, ctx: &TenantCtx, name: &str) -> TestResult {
    conn.execute(
        "INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES (?1,?2,1,?3,'RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",
        params![ctx.org_id.as_str(), ctx.tenant_id.as_str(), name],
    )?;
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
        conn.execute(
            "INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on) VALUES (?1,?2,1000,?3,'SHARED',?4,'RUB','2026-01-01')",
            params![ctx.org_id.as_str(), acc_id, code, kind],
        )?;
        conn.execute(
            "INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,is_postable,name_i18n,parent_path,valid_from,recorded_at) VALUES (?1,?2,1000,?3,?4,'balance',?5,1,'{\"en\":\"Acc\"}','/','2026-01-01',1000)",
            params![ctx.org_id.as_str(), ver_id, acc_id, code, kind],
        )?;
    }
    Ok(())
}

struct SealedFactSpec<'a> {
    stream: &'a str,
    cursor: i64,
    version: i64,
    fact_ref: &'a str,
    fact_kind: &'a str,
    legs: &'a [(&'a str, &'a str, i64)],
}

/// Insert a real sealed dual-book FinBridge fact via `JournalFixture` with provenance.
fn seed_sealed_fact(conn: &Connection, ctx: &TenantCtx, spec: SealedFactSpec<'_>) -> TestResult {
    let SealedFactSpec {
        stream,
        cursor,
        version,
        fact_ref,
        fact_kind,
        legs,
    } = spec;
    let org = ctx.org_id.as_str();
    let tenant = ctx.tenant_id.as_str();
    let (debit_code, _, amount) = legs
        .iter()
        .find(|(_, s, _)| *s == "debit")
        .copied()
        .ok_or("missing debit leg")?;
    let (credit_code, _, _) = legs
        .iter()
        .find(|(_, s, _)| *s == "credit")
        .copied()
        .ok_or("missing credit leg")?;
    let ver = |code: &str| -> TestResult<String> {
        Ok(conn.query_row(
            "SELECT id FROM fin_account_version WHERE org_id=?1 AND code=?2 LIMIT 1",
            params![org, code],
            |r| r.get(0),
        )?)
    };
    let debit_ver = ver(debit_code)?;
    let credit_ver = ver(credit_code)?;
    let entry_id = aifina_core::JournalEntryId::generate();
    let mut fixture = JournalFixture::new(
        org,
        ctx.actor_id.as_str(),
        entry_id.as_str(),
        "2026-04-06",
        &debit_ver,
        &credit_ver,
    );
    fixture.amount = amount;
    fixture.statutory = true;
    conn.execute_batch(&fixture.sql()?.complete())?;
    let group_id: String = conn.query_row(
        "SELECT posting_group_id FROM fin_journal_entry WHERE org_id=?1 AND id=?2 AND book_code='RSBU'",
        params![org, entry_id.as_str()],
        |r| r.get(0),
    )?;
    let digest = format!(
        "sha256:{}",
        jcs_sha256_hex(&json!([fact_ref, cursor, legs]))?
    );
    let env_raw = canonicalize_jcs_string(&json!({
        "sourceFactRef": fact_ref,
        "factType": fact_kind,
        "cursorSeq": cursor.to_string(),
        "currency": "RUB"
    }))?;
    conn.execute(
        "INSERT INTO finbridge_delivery(tenant_id,org_id,id,stream_id,cursor_seq,source_fact_ref,raw_envelope_jcs,signature_evidence_jcs,outcome) VALUES (?1,?2,?3,?4,?5,?6,?7,'{}','POSTED')",
        params![tenant, org, ulid("ext")?, stream, cursor, fact_ref, env_raw],
    )?;
    conn.execute(
        "INSERT INTO finbridge_inbox_fact(tenant_id,org_id,id,stream_id,cursor_seq,source_fact_ref,economic_content_sha256,spec_revision,fact_kind,schema_version,payload_jcs,currency,posting_group_id,processing_state,received_at_utc_ms,vat_rule_jcs,hint_codes_jcs,advance_vat_hints_jcs) VALUES (?1,?2,?3,?4,?5,?6,?7,'2026-10',?8,'billium.accounting.fact.v1',?9,'RUB',?10,'POSTED_GL',1,'{}','[]','[]')",
        params![tenant, org, ulid("ext")?, stream, cursor, fact_ref, digest, fact_kind, env_raw, group_id],
    )?;
    conn.execute(
        "INSERT INTO finbridge_fact_posting_group(tenant_id,org_id,id,source_fact_ref,posting_group_id) VALUES (?1,?2,?3,?4,?5)",
        params![tenant, org, ulid("ext")?, fact_ref, group_id],
    )?;
    let mut stmt = conn.prepare(
        "SELECT id FROM fin_journal_line WHERE org_id=?1 AND entry_id=?2 AND book_code='RSBU' ORDER BY line_no",
    )?;
    let line_ids: Vec<String> = stmt
        .query_map(params![org, entry_id.as_str()], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for line_id in line_ids {
        conn.execute(
            "INSERT INTO finbridge_posting_provenance(tenant_id,org_id,id,source_fact_ref,cursor_seq,effect_version,posting_group_id,entry_id,line_id) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![tenant, org, ulid("ext")?, fact_ref, cursor, version, group_id, entry_id.as_str(), line_id],
        )?;
    }
    Ok(())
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

struct SqliteQuery(Arc<SqliteLifecycleHost>);

impl SemanticQuery for SqliteQuery {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        req: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, aifina_core::ProblemDetails>> {
        Box::pin(async move { read_local(&self.0, ctx, req.filters).await })
    }
}

#[tokio::test]
async fn legacy_two_check_receipt_and_versioned_j19_j20_survive_abort_and_reopen() -> TestResult {
    let dir = tempfile::tempdir()?;
    let db_path = dir.path().join("three_way.db");
    let tenant = TenantId::generate();
    let owner = owner_ctx(tenant.clone(), OrgId::generate());
    let foreign = owner_ctx(tenant, OrgId::generate());
    let host = open_host(&db_path)?;

    // Initialize schema and two isolated orgs.
    let tx = host.begin_immediate_write().await?;
    apply_data_plane_migrations(tx.conn()?)?;
    seed_org(tx.conn()?, &owner, "Owner LLC")?;
    seed_org(tx.conn()?, &foreign, "Foreign LLC")?;
    let mut store = storage(&tx, &owner).await?;
    let excess_stream = store.subscription(&binding("seller_excess")).await?;
    let disputes_stream = store.subscription(&binding("seller_disputes")).await?;
    drop(store);

    // Seed J19 excess stream: payment 10000 + local over_capture 499 (donor expects 500).
    seed_sealed_fact(
        tx.conn()?,
        &owner,
        SealedFactSpec {
            stream: &excess_stream,
            cursor: 1,
            version: 1,
            fact_ref: "pay-excess-1",
            fact_kind: "payment.captured",
            legs: &[("51", "debit", 10_000), ("62.02", "credit", 10_000)],
        },
    )?;
    seed_sealed_fact(
        tx.conn()?,
        &owner,
        SealedFactSpec {
            stream: &excess_stream,
            cursor: 2,
            version: 2,
            fact_ref: "exp-excess-1",
            fact_kind: "exposure.over_capture",
            legs: &[("62.02", "debit", 499), ("76.09", "credit", 499)],
        },
    )?;

    // Seed J20 disputes stream: local over_refund 201 (donor 200) + shortage 299 (donor 300).
    seed_sealed_fact(
        tx.conn()?,
        &owner,
        SealedFactSpec {
            stream: &disputes_stream,
            cursor: 1,
            version: 1,
            fact_ref: "exp-disp-refund",
            fact_kind: "exposure.over_refund",
            legs: &[("76.02", "debit", 201), ("62.02", "credit", 201)],
        },
    )?;
    seed_sealed_fact(
        tx.conn()?,
        &owner,
        SealedFactSpec {
            stream: &disputes_stream,
            cursor: 2,
            version: 2,
            fact_ref: "exp-disp-short",
            fact_kind: "exposure.discrepancy",
            legs: &[("76.19", "debit", 299), ("62.01", "credit", 299)],
        },
    )?;

    let mut store = storage(&tx, &owner).await?;
    let init = store.progress(&excess_stream).await?.unwrap();
    store.set_progress(&excess_stream, &init, 2, 2, 2).await?;
    let d_init = store.progress(&disputes_stream).await?.unwrap();
    store
        .set_progress(&disputes_stream, &d_init, 2, 2, 2)
        .await?;

    // Legacy 2/3 receipt at (cursor=2, version=2) on excess_stream — NO three_way record.
    let legacy_recon = Reconciliation {
        checkpoint: BalanceCheckpoint {
            scope: scope(&owner),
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
            &legacy_recon,
            rub(500),
            r#"{"legacy":true}"#,
            100,
        )
        .await?;
    let legacy_id: String = tx.conn()?.query_row(
        "SELECT id FROM finbridge_acc62_recon WHERE stream_id=?1 AND cursor_seq=2 AND effect_version=2",
        params![excess_stream],
        |r| r.get(0),
    )?;
    tx.conn()?.execute(
        "INSERT INTO org_setting(id,org_id,created_at,key,value,value_type,declaration_version,updated_at) VALUES (?1,?2,100,?3,'true','json',1,100)",
        params![ulid("ost")?, owner.org_id.as_str(), format!("finbridge.checkpoint.{legacy_id}")],
    )?;

    // 1. Legacy receipt reads back as IncompleteTwoOfThree and rejects overwrite with 409.
    let legacy_loaded = store
        .reconciliation_three_way(&excess_stream, CurrencyCode::RUB, 2, 2)
        .await?
        .expect("legacy receipt present");
    assert!(!legacy_loaded.cutover_allowed());
    assert_eq!(legacy_loaded.label(), LEGACY_TWO_OF_THREE_LABEL);
    assert!(matches!(
        legacy_loaded,
        StoredReconciliationReceipt::LegacyTwoOfThree {
            status: ThreeWayStatus::IncompleteTwoOfThree,
            ..
        }
    ));
    let overwrite_err = store
        .record_three_way_reconciliation(
            &excess_stream,
            2,
            BalanceCheckpoint {
                scope: scope(&owner),
                cursor: 2,
                open_ar: rub(0),
                unapplied_cash: rub(10_000),
            },
            ReconciliationRuleVersion {
                version: "v1".into(),
                methodologist_approved: true,
            },
            Some(rub(500)),
            Some(&[DonorExposureBasis {
                source_fact_ref: "exp-excess-1".into(),
                kind: ExposureKind::OverCapture,
                amount: rub(500),
            }]),
            r#"{"new":true}"#,
            110,
        )
        .await
        .expect_err("must not overwrite legacy receipt");
    assert_eq!(overwrite_err.status, 409);
    drop(store);
    tx.commit()?;

    // 2. Abort BEFORE commit on J19 three-way write — verify complete rollback.
    let tx = host.begin_immediate_write().await?;
    tx.conn()?.execute_batch(
        "CREATE TRIGGER abort_three_way BEFORE INSERT ON org_setting \
         WHEN NEW.key LIKE 'finbridge.three_way.%' \
         BEGIN SELECT RAISE(ABORT, 'simulated pre-commit crash'); END;",
    )?;
    let mut store = storage(&tx, &owner).await?;
    let p_ex = store.progress(&excess_stream).await?.unwrap();
    store.set_progress(&excess_stream, &p_ex, 2, 2, 3).await?;
    let j19_donor = [DonorExposureBasis {
        source_fact_ref: "exp-excess-1".into(),
        kind: ExposureKind::OverCapture,
        amount: rub(500),
    }];
    let abort_err = store
        .record_three_way_reconciliation(
            &excess_stream,
            3,
            BalanceCheckpoint {
                scope: scope(&owner),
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
        .expect_err("trigger must abort before commit");
    assert!(abort_err.detail.contains("simulated pre-commit crash"));
    drop(store);
    drop(tx); // implicit rollback

    // Verify rollback left 0 new rows and kept legacy row untouched.
    let tx = host.begin_immediate_write().await?;
    let recon_count: i64 = tx.conn()?.query_row(
        "SELECT count(*) FROM finbridge_acc62_recon WHERE stream_id=?1",
        params![excess_stream],
        |r| r.get(0),
    )?;
    let tw_count: i64 = tx.conn()?.query_row(
        "SELECT count(*) FROM org_setting WHERE org_id=?1 AND key LIKE 'finbridge.three_way.%'",
        params![owner.org_id.as_str()],
        |r| r.get(0),
    )?;
    assert_eq!(recon_count, 1);
    assert_eq!(tw_count, 0);
    tx.conn()?
        .execute_batch("DROP TRIGGER IF EXISTS abort_three_way;")?;

    // 3. Commit J19 (delta_exposures = -1, DriftDetected, cutover blocked).
    let mut store = storage(&tx, &owner).await?;
    let p_ex = store.progress(&excess_stream).await?.unwrap();
    store.set_progress(&excess_stream, &p_ex, 2, 2, 3).await?;
    let j19 = store
        .record_three_way_reconciliation(
            &excess_stream,
            3,
            BalanceCheckpoint {
                scope: scope(&owner),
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
    if let StoredReconciliationReceipt::ThreeWay { record, .. } = &j19 {
        assert_eq!(record.schema_version, THREE_WAY_SCHEMA_VERSION);
        assert_eq!(record.delta_receivables, "0");
        assert_eq!(record.delta_unapplied_cash, "0");
        assert_eq!(record.delta_exposures.as_deref(), Some("-1"));
        assert_eq!(record.local_open_exposures_total, "499");
        assert_eq!(record.donor_open_exposures_total.as_deref(), Some("500"));
        assert_eq!(record.exposure_diffs.len(), 1);
        assert_eq!(record.exposure_diffs[0].delta, "-1");
        assert_eq!(record.exposure_diffs[0].source_fact_ref, "exp-excess-1");
        assert_eq!(record.adjustments.len(), 1);
        assert_eq!(record.adjustments[0].amount, "499");
        assert_eq!(record.status, "DRIFT_DETECTED");
    } else {
        panic!("expected versioned three-way receipt for J19");
    }
    // Idempotent retry succeeds; conflicting retry fails 409.
    let retry = store
        .record_three_way_reconciliation(
            &excess_stream,
            3,
            BalanceCheckpoint {
                scope: scope(&owner),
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
                scope: scope(&owner),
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
        .expect_err("conflicting donor total must fail");
    assert_eq!(conflict.status, 409);

    // 4. Commit J20 (total exposure delta = 0, itemized diffs +1 and -1, cutover blocked).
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
                scope: scope(&owner),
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
    assert_eq!(j20.label(), "Есть расхождения");
    if let StoredReconciliationReceipt::ThreeWay { record, .. } = &j20 {
        assert_eq!(record.delta_receivables, "0");
        assert_eq!(record.delta_unapplied_cash, "0");
        assert_eq!(record.delta_exposures.as_deref(), Some("0"));
        assert!(record.itemized_checked);
        assert_eq!(record.exposure_diffs.len(), 2);
        assert_eq!(record.exposure_diffs[0].source_fact_ref, "exp-disp-refund");
        assert_eq!(record.exposure_diffs[0].delta, "1");
        assert_eq!(record.exposure_diffs[1].source_fact_ref, "exp-disp-short");
        assert_eq!(record.exposure_diffs[1].delta, "-1");
        assert_eq!(record.status, "DRIFT_DETECTED");
    } else {
        panic!("expected versioned three-way receipt for J20");
    }

    // 5. Commit unapproved vs approved rule check on a clean third stream (excess 500 == 500).
    let clean_stream = store.subscription(&binding("seller_clean")).await?;
    seed_sealed_fact(
        tx.conn()?,
        &owner,
        SealedFactSpec {
            stream: &clean_stream,
            cursor: 1,
            version: 1,
            fact_ref: "pay-clean-1",
            fact_kind: "payment.captured",
            legs: &[("51", "debit", 10_000), ("62.02", "credit", 10_000)],
        },
    )?;
    seed_sealed_fact(
        tx.conn()?,
        &owner,
        SealedFactSpec {
            stream: &clean_stream,
            cursor: 2,
            version: 2,
            fact_ref: "exp-clean-1",
            fact_kind: "exposure.over_capture",
            legs: &[("62.02", "debit", 500), ("76.09", "credit", 500)],
        },
    )?;
    let c_init = store.progress(&clean_stream).await?.unwrap();
    store.set_progress(&clean_stream, &c_init, 2, 2, 2).await?;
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
                scope: scope(&owner),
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
    assert_eq!(pending.label(), "Не проверено");
    let c_p2 = store.progress(&clean_stream).await?.unwrap();
    store.set_progress(&clean_stream, &c_p2, 2, 2, 3).await?;
    let verified = store
        .record_three_way_reconciliation(
            &clean_stream,
            3,
            BalanceCheckpoint {
                scope: scope(&owner),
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
            r#"{"clean":"approved"}"#,
            145,
        )
        .await?;
    assert!(verified.cutover_allowed());
    assert_eq!(verified.label(), "Сверено");

    // Record incomplete 2/3 versioned receipt explicitly (donor_open_exposures = None).
    let c_p3 = store.progress(&clean_stream).await?.unwrap();
    store.set_progress(&clean_stream, &c_p3, 2, 2, 4).await?;
    let incomplete = store
        .record_three_way_reconciliation(
            &clean_stream,
            4,
            BalanceCheckpoint {
                scope: scope(&owner),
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

    // 6. Foreign org cannot read any receipt.
    drop(store);
    let mut foreign_store = storage(&tx, &foreign).await?;
    assert!(
        foreign_store
            .reconciliation_three_way(&excess_stream, CurrencyCode::RUB, 2, 3)
            .await?
            .is_none()
    );
    drop(foreign_store);
    tx.commit()?;
    drop(host);

    // 7. Reopen encrypted SQLite file (simulates crash after commit) and inspect read-only.
    let reopened = Arc::new(open_host(&db_path)?);
    let query = SqliteQuery(reopened.clone());
    let excess_svc = test_service(&owner, "seller_excess")?;
    let disputes_svc = test_service(&owner, "seller_disputes")?;
    let clean_svc = test_service(&owner, "seller_clean")?;

    // Old 2/3 receipt remains immutable and disallows cutover.
    let old_view = excess_svc
        .inspect(
            &query,
            &owner,
            json!({"currency": "RUB", "cursor": "2", "effectVersion": "2"}),
        )
        .await?
        .data;
    assert_eq!(old_view["threeWay"]["status"], "INCOMPLETE_TWO_OF_THREE");
    assert_eq!(
        old_view["threeWay"]["completenessLabel"],
        LEGACY_TWO_OF_THREE_LABEL
    );
    assert_eq!(old_view["threeWay"]["cutoverAllowed"], false);

    // J19 survives reopen as DRIFT_DETECTED with delta -1.
    let j19_view = excess_svc
        .inspect(
            &query,
            &owner,
            json!({"currency": "RUB", "cursor": "2", "effectVersion": "3"}),
        )
        .await?
        .data;
    assert_eq!(j19_view["syncStatus"], "DRIFT_DETECTED");
    assert_eq!(j19_view["threeWay"]["deltaExposures"], "-1");
    assert_eq!(j19_view["threeWay"]["cutoverAllowed"], false);

    // J20 survives reopen as DRIFT_DETECTED with zero aggregate delta and +1/-1 diffs.
    let j20_view = disputes_svc
        .inspect(
            &query,
            &owner,
            json!({"currency": "RUB", "cursor": "2", "effectVersion": "2"}),
        )
        .await?
        .data;
    assert_eq!(j20_view["syncStatus"], "DRIFT_DETECTED");
    assert_eq!(j20_view["threeWay"]["deltaExposures"], "0");
    assert_eq!(j20_view["threeWay"]["cutoverAllowed"], false);
    assert_eq!(
        j20_view["threeWay"]["exposureDiffs"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    // Clean stream: pending (2), verified (3), incomplete 2/3 (4).
    let pending_view = clean_svc
        .inspect(
            &query,
            &owner,
            json!({"currency": "RUB", "cursor": "2", "effectVersion": "2"}),
        )
        .await?
        .data;
    assert_eq!(pending_view["syncStatus"], "SUBLEDGER_SYNC_STALE");
    assert_eq!(pending_view["threeWay"]["cutoverAllowed"], false);
    let verified_view = clean_svc
        .inspect(
            &query,
            &owner,
            json!({"currency": "RUB", "cursor": "2", "effectVersion": "3"}),
        )
        .await?
        .data;
    assert_eq!(verified_view["syncStatus"], "VERIFIED");
    assert_eq!(verified_view["threeWay"]["cutoverAllowed"], true);
    let inc_view = clean_svc
        .inspect(
            &query,
            &owner,
            json!({"currency": "RUB", "cursor": "2", "effectVersion": "4"}),
        )
        .await?
        .data;
    assert_eq!(inc_view["syncStatus"], "SUBLEDGER_SYNC_STALE");
    assert_eq!(inc_view["threeWay"]["cutoverAllowed"], false);

    // Verify FK integrity after reopen.
    let tx = reopened.begin_immediate_write().await?;
    let fk_errors: i64 =
        tx.conn()?
            .query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
                r.get(0)
            })?;
    assert_eq!(fk_errors, 0);
    // Verify legacy row is still untouched with original JSON.
    let legacy_jcs: String = tx.conn()?.query_row(
        "SELECT signed_checkpoint_jcs FROM finbridge_acc62_recon WHERE id=?1",
        params![legacy_id],
        |r| r.get(0),
    )?;
    assert_eq!(legacy_jcs, r#"{"legacy":true}"#);
    // Verify read-only inspect performed zero writes.
    let final_count: i64 =
        tx.conn()?
            .query_row("SELECT count(*) FROM finbridge_acc62_recon", [], |r| {
                r.get(0)
            })?;
    assert_eq!(final_count, 6);
    Ok(())
}
