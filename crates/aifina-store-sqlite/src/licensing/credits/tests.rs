use super::*;
use crate::{
    adapters::payroll::calendar_smoke::{Error, fixture},
    licensing::{SqliteLicensingConfig, apply_sqlite_licensing_migrations},
    standalone_db_opener::{DeviceProfile, SqliteLifecycleHost, SyncProfile},
};
use aifina_licensing::{
    TrustedKeyRing, Tx1LeaseBinding, versioned::axlic_issuer::sign_payload_value_as_axlic,
};
use aifina_testkit::license::{signed_license, test_signing_key};
use serde_json::{Value, json};

const DEC: i64 = 1_798_761_599;
const JAN: i64 = DEC + 1;
const KEY: &str = "axioma-lic-ed25519-2026-q4";

#[tokio::test]
async fn credits_year_boundary_and_debt() -> Result<(), Error> {
    let (_dir, host, ctx) = fixture().await?;
    let org = ctx.org_id.as_str();
    let key = test_signing_key();
    let mut keys = TrustedKeyRing::empty();
    keys.insert(KEY, key.verifying_key());
    let store = SqliteEntitlementStore::try_new(SqliteLicensingConfig {
        verifying_keys: keys,
        custom_schema_json: None,
        local_instance_id: None,
        local_hw_traits: None,
    })?;
    let mut ring = aifina_licensing::versioned::TrustedKeyRing::empty();
    ring.insert(KEY, key.verifying_key());
    let mut template: Value = serde_json::from_str(&signed_license(&key)?)?;
    let mut activate = |db: &Connection, seq, slot: &str, now| -> Result<(), Error> {
        let payload = &mut template["envelope"]["payload"];
        payload["accountId"] = json!(ctx.tenant_id);
        payload["envelopeSeq"] = json!(seq);
        payload["planeCTariffler"]["tarifflerPolicyEpoch"] = json!(seq);
        payload["planeCTariffler"]["activeSlots"] = json!([slot]);
        let signed = sign_payload_value_as_axlic(KEY, &key, payload, &ring)?;
        store
            .activate_axlic_on_conn(db, &ctx, &signed.envelope_jcs, now)
            .map_err(|e| format!("{e:?}"))?;
        Ok(())
    };
    let reserve =
        |db: &Connection, step: &str, now: i64| -> Result<CreditSettleRequest, ProblemDetails> {
            let hold = store.reserve_quoted_on_conn(
                db,
                &ctx,
                &CreditReserveRequest {
                    tenant_account_id: String::new(),
                    org_id: org.into(),
                    billing_month: String::new(),
                    plan_id: "pln_01J00000000000000000000001".into(),
                    step: step.into(),
                    request_fingerprint: "a".repeat(64),
                    max_estimated_minor: 50,
                    requested_ttl_secs: 60,
                    tx1_binding: Some(Tx1LeaseBinding {
                        cmd_receipt_id: "receipt".into(),
                        lease_token: "lease".into(),
                        deadline_epoch_secs: Some(now + 60),
                    }),
                },
                Some(100),
                now,
                matches!(step, "3" | "4").then_some(1_000_000),
            )?;
            Ok(CreditSettleRequest {
                operation_key: hold.operation_key_uuid,
                lease_token: hold.lease_token,
                actual_minor: 37,
                tenant_account_id: String::new(),
                billing_month: String::new(),
            })
        };
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    apply_sqlite_licensing_migrations(db)?;
    activate(db, 1, "addon:ai_subscription", DEC)?;
    let first = reserve(db, "1", DEC)?;
    assert_eq!(first.operation_key, "95fbd9e5-2169-5d8d-bb6b-63c3bec70b8a");
    let late = reserve(db, "2", DEC)?;
    let denied = reserve(db, "over", DEC).expect_err("cap exhausted");
    assert_eq!((denied.status, denied.code.as_str()), (402, "CAP_EXCEEDED"));
    for event in [CreditEvent::Dispatch, CreditEvent::Cancel] {
        let ledger = store.apply_credit_event_on_conn(db, org, &first, event, DEC)?;
        assert_eq!((ledger.reserved_minor, ledger.spent_minor), (100, 0));
    }
    let snapshot:String=db.query_row("SELECT substr(id,1,4)||period_ym||tariff||currency||rounding_mode||state FROM lic_ai_credit_reservation WHERE step_id='1'",[],|r|r.get(0))?;
    assert_eq!(
        snapshot,
        "ail_2026-12addon:ai_subscription@1RUBFloorPENDING_RECONCILIATION"
    );
    assert_eq!(
        db.execute("UPDATE lic_ai_credit_reservation SET currency='USD'", [])
            .expect_err("immutable")
            .sqlite_extended_error_code(),
        Some(1811)
    );
    activate(db, 2, "addon:ai_metered", JAN)?;
    let saved = store.settle_ai_credits_on_conn(db, org, &first, JAN)?;
    assert_eq!(
        (saved.reserved_minor, saved.spent_minor, saved.limit_minor),
        (50, 37, 100)
    );
    assert_eq!(
        SqliteEntitlementStore::expire_release_stale_on_conn(db, JAN + 60)?,
        1
    );
    store.settle_ai_credits_on_conn(db, org, &late, JAN + 61)?;
    assert_eq!(
        db.query_row(
            "SELECT debt_debit_minor FROM lic_ai_credit_reservation WHERE step_id='2'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        37
    );
    for step in ["3", "4"] {
        let req = reserve(db, step, JAN)?;
        store.apply_credit_event_on_conn(db, org, &req, CreditEvent::Dispatch, JAN)?;
        let mismatch = store
            .apply_credit_event_on_conn(
                db,
                org,
                &req,
                CreditEvent::Usage {
                    tokens: 5,
                    ticks_per_token: 2_000_000,
                    partial: true,
                },
                JAN,
            )
            .expect_err("price changed");
        assert_eq!(
            (mismatch.status, mismatch.code.as_str()),
            (409, "aifina.conflict.revision_mismatch")
        );
        store.apply_credit_event_on_conn(
            db,
            org,
            &req,
            CreditEvent::Usage {
                tokens: 5,
                ticks_per_token: 1_000_000,
                partial: true,
            },
            JAN,
        )?;
    }
    tx.commit()?;
    let path = host.db_path().to_owned();
    drop(host);
    let reopened = SqliteLifecycleHost::open(
        path,
        &[7; 32].into(),
        SyncProfile::Normal,
        DeviceProfile::Desktop,
        0,
    )?;
    let tx = reopened.begin_immediate_write().await?;
    let db = tx.conn()?;
    apply_sqlite_licensing_migrations(db)?;
    let replay = store.settle_ai_credits_on_conn(db, org, &first, JAN + 90)?;
    assert_eq!(
        (
            replay.reserved_minor,
            replay.spent_minor,
            replay.limit_minor
        ),
        (50, 37, 100)
    );
    let mut wrong_amount = first.clone();
    wrong_amount.actual_minor = 38;
    let err_409 = store
        .settle_ai_credits_on_conn(db, org, &wrong_amount, JAN + 91)
        .expect_err("mismatched replay amount must conflict");
    assert_eq!(
        (err_409.status, err_409.code.as_str()),
        (409, "aifina.conflict.revision_mismatch")
    );
    let mut foreign_token = first.clone();
    foreign_token.lease_token = "lt_foreign_0000000000000000000000".into();
    let err_404 = store
        .settle_ai_credits_on_conn(db, org, &foreign_token, JAN + 92)
        .expect_err("foreign lease token must not be found");
    assert_eq!(
        (err_404.status, err_404.code.as_str()),
        (404, "aifina.validation.not_found")
    );
    for (period, spent, carry, slot) in [
        ("2026-12", 74, 0, "addon:ai_subscription@1"),
        ("2027-01", 3, 1_000_000, "addon:ai_metered@2"),
    ] {
        let row:(i64,i64,i64,String)=db.query_row("SELECT b.reserved_minor,b.spent_minor,b.carry_ticks,r.tariff FROM lic_ai_credit_budget b JOIN lic_ai_credit_reservation r USING(org_id,period_ym) WHERE period_ym=?1",[period],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        assert_eq!(row, (0, spent, carry, slot.to_owned()));
    }
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM pragma_foreign_key_list('lic_ai_credit_reservation')",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        2
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM pragma_table_list WHERE name GLOB 'ai_chat_*' AND strict=1",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        4
    );
    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn credits_conversation_isolation() -> Result<(), Error> {
    use crate::chat_vault::DesktopChatVault;
    use aifina_authz::{PiiScrubber, pii_vault_isolated::EphemeralVault};
    use std::time::{Duration, Instant};
    let (_dir, host, ctx) = fixture().await?;
    let mut scrubber = PiiScrubber::new(ctx.session_id, &["Alice"])?;
    assert_eq!(scrubber.scrub_str("Alice").text, "[[PERSON_01]]");
    let a = PrefixedUlid::generate("thr")?;
    let b = PrefixedUlid::generate("thr")?;
    let now = Instant::now();
    let mut ram = EphemeralVault::default();
    ram.save(&a, &scrubber, now)?;
    let answer = "[[PERSON_01]] [[PERSON_99]]";
    assert_eq!(
        ram.restore(&a, answer, now + Duration::from_secs(899)),
        "Alice [скрыто]"
    );
    assert_eq!(ram.restore(&b, answer, now), "[скрыто] [скрыто]");
    assert_eq!(
        ram.restore(&a, answer, now + Duration::from_secs(900)),
        "[скрыто] [скрыто]"
    );
    let vault = DesktopChatVault::open_file(&host, &[9; 32].into()).await?;
    vault.save(&a, &scrubber).await?;
    drop(vault);
    assert!(
        DesktopChatVault::open_file(&host, &[7; 32].into())
            .await
            .is_err()
    );
    let vault = DesktopChatVault::open_file(&host, &[9; 32].into()).await?;
    assert_eq!(vault.restore(&a, answer).await?, "Alice [скрыто]");
    assert_eq!(vault.restore(&b, answer).await?, "[скрыто] [скрыто]");
    let tx = host.begin_immediate_write().await?;
    assert_eq!(
        tx.conn()?.query_row(
            "SELECT count(*) FROM sqlite_schema WHERE name='chat_surrogate'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        0
    );
    tx.commit()?;
    Ok(())
}

#[test]
fn credits_usage_boundaries() {
    assert_eq!(
        CreditEvent::Settle.charge(37).expect("valid settle"),
        ("SETTLED", 37, 0)
    );
    assert_eq!(
        CreditEvent::Release
            .charge(37)
            .expect("release ignores actual"),
        ("RELEASED", 0, 0)
    );
    for (tokens, ticks_per_token) in [(-1, 1), (1, -1), (i64::MAX, i64::MAX)] {
        let p = CreditEvent::Usage {
            tokens,
            ticks_per_token,
            partial: false,
        }
        .charge(0)
        .expect_err("invalid usage");
        assert_eq!(
            (p.status, p.code.as_str()),
            (422, "aifina.validation.invalid_payload")
        );
    }
}

#[tokio::test]
async fn credits_upgrade_preserves_existing_holds() -> Result<(), Error> {
    let (_dir, host, ctx) = fixture().await?;
    let tx = host.begin_immediate_write().await?;
    let db = tx.conn()?;
    db.execute_batch("CREATE TABLE lic_ai_credit_budget(org_id,period_ym,configured_limit_minor,limit_minor,reserved_minor,spent_minor,updated_at);
        CREATE TABLE lic_ai_credit_reservation(org_id,period_ym,operation_key_uuid,plan_id,step_id,lease_token,cmd_receipt_id,
            tx1_lease_token,request_fingerprint,reserved_minor,settled_minor,state,lease_expires_at_epoch,created_at,settled_at);")?;
    db.execute(
        "INSERT INTO lic_ai_credit_budget VALUES(?1,'2026-12',75,75,31,20,1)",
        [ctx.org_id.as_str()],
    )?;
    db.execute("INSERT INTO lic_ai_credit_reservation VALUES(?1,'2026-12','op','plan','step','token','receipt','lease','fingerprint',31,0,'RESERVED',42,1,NULL)",[ctx.org_id.as_str()])?;
    apply_sqlite_licensing_migrations(db)?;
    apply_sqlite_licensing_migrations(db)?;
    assert_eq!(
        SqliteEntitlementStore::expire_release_stale_on_conn(db, 42)?,
        1
    );
    let row: (String, String, i64, i64) = db.query_row(
        "SELECT substr(id,1,4),state,b.reserved_minor,spent_minor
        FROM lic_ai_credit_reservation JOIN lic_ai_credit_budget b USING(org_id,period_ym)",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
    )?;
    assert_eq!(row, ("ail_".into(), "EXPIRED".into(), 0, 20));
    assert_eq!(
        db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| r
            .get::<_, i64>(
            0
        ))?,
        0
    );
    tx.commit()?;
    Ok(())
}
