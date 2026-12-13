use super::*;
use aifina_core::JournalEntryId;
use aifina_testkit::journal_fixture::{
    CASH_VERSION, JournalFixture, RECEIVABLE_VERSION, cash_and_receivable_accounts,
};
const STEP: &str = "/api/v1/seams/sibling/sagas/step";
const UNDO: &str = "/api/v1/seams/sibling/sagas/compensate";
const INVALID: &str = "aifina.validation.invalid_payload";
fn plan(run: &str) -> Value {
    json!({"run_id":run,"scenario_id":"settle","steps":["draft","review"],"step_id":"draft","payload":{"dealUuid":DEAL}})
}
fn key(run: &str, phase: &str) -> Result<String> {
    let digest = aifina_core::jcs_sha256_hex(
        &json!({"phase":phase,"run_id":run,"scenario_id":"settle","spec_rev":"v1","step_id":"draft"}),
    )?;
    Ok(format!("agt_step_{digest}"))
}
async fn race(f: &Cluster, run: &str, path: &str, status: &str) -> Result<Reply> {
    let phase = if path == STEP {
        "execute"
    } else {
        "compensate"
    };
    let mut replies = f
        .race(
            path,
            &key(run, phase)?,
            &plan(run),
            [token(|_| {})?, token(|_| {})?],
        )
        .await?;
    replies.sort_by_key(|r| r.replayed);
    let [first, replay] = replies;
    first.check(200, "");
    replay.check(200, "");
    assert!(!first.replayed && replay.replayed);
    assert_eq!(first.value["data"]["status"], status);
    assert_eq!(first.value["data"], replay.value["data"]);
    assert_eq!(first.receipt()?, replay.receipt()?);
    Ok(first)
}
async fn fail(f: &Cluster, path: &str, key: &str, run: &str) -> Result {
    let (install, remove) = if f.host.is_some() {
        (
            "CREATE TRIGGER stop_record BEFORE INSERT ON agt_idempotency_records BEGIN SELECT RAISE(ABORT,'late_record'); END;",
            "DROP TRIGGER stop_record",
        )
    } else {
        (
            "ALTER TABLE agt_idempotency_records ADD CONSTRAINT late_record CHECK (false) NOT VALID",
            "ALTER TABLE agt_idempotency_records DROP CONSTRAINT late_record",
        )
    };
    let snapshot = format!(
        "SELECT CAST(count(*) AS TEXT) FROM cmd_receipt WHERE org_id='{ORG}'
 UNION ALL SELECT CAST(count(*) AS TEXT) FROM agt_scenario_runs WHERE org_id='{ORG}'
 UNION ALL SELECT CAST(count(*) AS TEXT) FROM agt_idempotency_records WHERE org_id='{ORG}'
 UNION ALL SELECT id||status||revision FROM doc_draft_entry WHERE org_id='{ORG}'
 UNION ALL SELECT id FROM fin_journal_entry WHERE org_id='{ORG}'
 UNION ALL SELECT id FROM sync_outbox WHERE org_id='{ORG}' ORDER BY 1"
    );
    let before = f.rows(&snapshot).await?;
    f.fixture(install).await?;
    let failed = f.a.call(path, key, &plan(run)).await?;
    failed.check(500, "aifina.tax.storage_error");
    assert_eq!(failed.value["detail"], "Internal server error");
    assert_eq!(f.rows(&snapshot).await?, before);
    f.fixture(remove).await
}
async fn post_entry(f: &Cluster, key: &str, amount: i64) -> Result<JournalEntryId> {
    let id = JournalEntryId::generate();
    let mut posting = JournalFixture::new(
        ORG,
        USER,
        id.as_str(),
        "2026-04-05",
        CASH_VERSION,
        RECEIVABLE_VERSION,
    );
    posting.amount = amount;
    let payload = json!(posting.posting()?);
    let c = ctx()?;
    let cmd = "ledger.post_manual_memo";
    let entry = if let Some(h) = &f.host {
        let tx = h.begin_immediate_write().await?;
        let raw = local::journal::dispatch(tx.conn()?, &c, cmd, &payload, key, NOW * 1000)?
            .ok_or("journal")?;
        tx.commit()?;
        serde_json::from_str::<Value>(&raw)?["entryId"].to_owned()
    } else {
        let receipt =
            f.a.state
                .command_bus
                .dispatch(
                    &c,
                    aifina_ports::CommandEnvelope {
                        command_key: cmd.into(),
                        idempotency_key: key.into(),
                        payload,
                    },
                )
                .await?;
        receipt.data["entryId"].to_owned()
    };
    let entry = JournalEntryId::parse(entry.as_str().ok_or("entry id")?)?;
    Ok(entry)
}
async fn post(f: &Cluster, draft: &str) -> Result {
    f.fixture(
        &cash_and_receivable_accounts(ORG, "RUB")
            .replace("'51'", "'51.X'")
            .replace("'62'", "'62.32.X'"),
    )
    .await?;
    let entry = post_entry(f, "post-draft", 10_000).await?;
    let draft = aifina_core::DocumentId::parse(draft)?;
    f.fixture(&format!("UPDATE doc_draft_entry SET status='POSTED',journal_entry_id='{entry}' WHERE org_id='{ORG}' AND id='{draft}'")).await?;
    Ok(())
}
pub(super) async fn execute(f: &Cluster) -> Result<Reply> {
    let key = key("posted", "execute")?;
    fail(f, STEP, &key, "posted").await?;
    let first = race(f, "posted", STEP, "executed").await?;
    post(f, first.value["data"]["draftId"].as_str().ok_or("draft")?).await?;
    Ok(first)
}
pub(super) async fn compensate(f: &Cluster, first: &Reply) -> Result {
    let k = key("posted", "execute")?;
    let body = plan("posted");
    let replay =
        f.b.send(
            STEP,
            &k,
            &body,
            &launch::sign("old", 7, &launch::claims("renewed", NOW))?,
        )
        .await?;
    replay.check(200, "");
    assert!(replay.replayed);
    assert_eq!(first.receipt()?, replay.receipt()?);
    let mut reordered = plan("posted");
    reordered["steps"] = json!(["review", "draft"]);
    f.a.call(STEP, &k, &reordered).await?.check(409, INVALID);
    let changed = token(|c| c["subject_id"] = json!("01963a80-7c10-7000-8000-000000000002"))?;
    f.a.send(STEP, &k, &body, &changed)
        .await?
        .check(403, "axioma.auth.permission_denied");
    f.a.send(STEP, &k, &body, &token(claims::other)?)
        .await?
        .check(404, "aifina.resource.not_found");
    let undo = key("posted", "compensate")?;
    f.a.call(UNDO, &k, &body).await?.check(422, INVALID);
    fail(f, UNDO, &undo, "posted").await?;
    let reversed = race(f, "posted", UNDO, "reversed").await?;
    assert_eq!(
        reversed.value["data"]["draftId"],
        first.value["data"]["draftId"]
    );
    let tomb = race(f, "early", UNDO, "compensated_tombstone").await?;
    assert!(tomb.value["data"]["draftId"].is_null());
    race(f, "unposted", STEP, "executed").await?;
    race(f, "unposted", UNDO, "reversed").await?;
    verify(f).await
}
pub(super) async fn verify(f: &Cluster) -> Result {
    for run in ["early", "posted", "unposted"] {
        f.a.call(STEP, &key(run, "execute")?, &plan(run))
            .await?
            .check(409, INVALID);
        let r = f.b.call(UNDO, &key(run, "compensate")?, &plan(run)).await?;
        r.check(200, "");
        assert!(r.replayed);
    }
    assert_eq!(
        f.rows(&format!(
            "SELECT status||':'||revision FROM doc_draft_entry WHERE org_id='{ORG}'"
        ))
        .await?,
        ["VOIDED_BY_SAGA:2"; 2]
    );
    assert_eq!(f.rows(&format!("SELECT s.status||':'||s.completed_steps||':'||a.lease_status FROM agt_idempotency_records a
 JOIN agt_scenario_runs s ON s.id=a.scenario_run_id AND s.org_id=a.org_id
 JOIN cmd_receipt r ON r.org_id=a.org_id AND r.id=a.receipt_id AND r.idempotency_key='agt_step_'||a.idempotency_key
 WHERE r.org_id='{ORG}' AND r.status='COMPLETED' ORDER BY 1")).await?,["compensated:0:compensated_tombstone","compensated:0:executed","compensated:0:executed","compensated:0:reversed","compensated:0:reversed"]);
    let rows=f.rows(&format!("SELECT COALESCE(j.storno_mode,'original')||':'||l.side||':'||l.amount_minor||':'||l.currency FROM fin_journal_entry j JOIN fin_journal_line l ON l.org_id=j.org_id AND l.entry_id=j.id
 JOIN doc_draft_entry d ON d.org_id=j.org_id AND d.journal_entry_id=COALESCE(j.reversal_of_id,j.id)
 WHERE j.org_id='{ORG}' AND j.seal_entry_id=j.id ORDER BY 1")).await?;
    assert_eq!(
        rows,
        [
            "original:credit:10000:RUB",
            "original:debit:10000:RUB",
            "red_negative:credit:-10000:RUB",
            "red_negative:debit:-10000:RUB"
        ]
    );
    Ok(())
}

use aifina_bridges::sibling::advance_lock::{AdvanceLock, PostedAdvance, Shipment, TOPIC};
use aifina_core::{BusinessDate, CurrencyCode, Money, PrefixedUlid, RationalRate, RoundingMode};
use aifina_ledger::domain::{
    fx::{ContractFxRule, ExchangeQuote, FxClauseMode, FxRateResolver},
    periods::statutory_policy::PinnedTaxRate,
};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use local::settlement::advance_lock as stream;

fn quote(day: &str, rate_nano: i64) -> Result<ExchangeQuote> {
    Ok(ExchangeQuote {
        currency_from: CurrencyCode::USD,
        currency_to: CurrencyCode::RUB,
        rate_nano,
        unit_scale: 1,
        e_fx: 2,
        e_func: 2,
        source: "CBR".into(),
        rate_ref: format!("CBR:USD:{day}"),
        rate_date: BusinessDate::parse(day)?,
    })
}
fn terms() -> Result<ContractFxRule> {
    Ok(ContractFxRule {
        contract_id: PrefixedUlid::parse(aifina_testkit::vat_scenario::fixtures::BUYER_CONTRACT)?,
        valid_from: BusinessDate::parse("2026-04-05")?,
        valid_to: None,
        id: None,
        rate_date_shift_days: 0,
        spread_bps: 0,
        clause_mode: FxClauseMode::CbrSpot,
        fixed_rate_nano: None,
        corridor_min_nano: None,
        corridor_max_nano: None,
    })
}
fn payment(
    entry_id: JournalEntryId,
    number: &str,
    covered: i64,
    rub: i64,
    vat: i64,
) -> Result<PostedAdvance> {
    Ok(PostedAdvance {
        external_system: "EXT_DEALS".into(),
        entry_id,
        invoice_id: aifina_core::DocumentId::parse(invoices::ID)?,
        contract_id: terms()?.contract_id,
        deal: DEAL.into(),
        payment_date: BusinessDate::parse("2026-04-05")?,
        peg: CurrencyCode::USD,
        covered,
        rub,
        vat,
        number: number.into(),
    })
}
fn shipment(locks: &[AdvanceLock], rule: &ContractFxRule, minor: i64) -> Result<Shipment> {
    let tax = PinnedTaxRate {
        rule_version_id: PrefixedUlid::generate("tax")?,
        rate: RationalRate::new(22, 122)?,
        rounding: RoundingMode::HalfUp,
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
    };
    Ok(Shipment::value(
        Money::new(minor, CurrencyCode::USD)?,
        locks,
        &quote("2026-04-20", 96_000_000_000)?,
        rule,
        &tax,
    )?)
}
#[test]
fn split_advances_exclude_historical_value_from_revaluation() -> Result {
    let mut rule = terms()?;
    let base = quote("2026-04-05", 90_000_000_000)?;
    let locks = [
        payment(
            JournalEntryId::generate(),
            "A",
            200_000,
            18_000_000,
            3_245_902,
        )?
        .lock(&rule, &base)?,
        payment(
            JournalEntryId::generate(),
            "B",
            300_000,
            27_000_000,
            4_868_852,
        )?
        .lock(&rule, &base)?,
    ];
    for (mode, bps, fixed, unpaid) in [
        (FxClauseMode::CbrSpot, 0, None, 48_000_000),
        (FxClauseMode::CbrPlusPct, 200, None, 48_960_000),
        (FxClauseMode::FixedRate, 0, Some(91_000_000_000), 45_500_000),
    ] {
        rule.clause_mode = mode;
        rule.spread_bps = bps;
        rule.fixed_rate_nano = fixed;
        let s = shipment(&locks, &rule, 1_000_000)?;
        assert_eq!(s.receivable.minor, unpaid);
        assert_eq!(s.gross.minor, 45_000_000 + unpaid);
        assert_eq!(s.vat.minor, 16_770_492);
        assert_eq!(s.field_5b, ["A", "B"]);
        let paid = shipment(&locks, &rule, 500_000)?;
        assert_eq!(
            (paid.gross.minor, paid.vat.minor, paid.receivable.minor),
            (45_000_000, 8_114_754, 0)
        );
    }
    let e = payment(
        JournalEntryId::generate(),
        "C",
        500_000,
        45_500_000,
        8_204_918,
    )?
    .lock(&rule, &base)
    .err()
    .ok_or("fixed advance must fail closed")?;
    assert_eq!((e.status, e.code.as_str()), (422, INVALID));
    Ok(())
}

async fn bind_alias(f: &Cluster, payment: &mut PostedAdvance) -> Result {
    use local::sibling::identity::LINK_SQL;
    const ALIAS: &str = "01963a80-7c10-7000-8000-0000000000dc";
    let at = payment.payment_date.to_utc_midnight_ms()?;
    f.fixture(&format!("INSERT INTO ext_identity_alias(id,org_id,external_system,entity_kind,alias_external_id,canonical_link_id,canonical_internal_ulid,merged_at,created_at)
 VALUES('ext_01J00000000000000000000009','{ORG}','EXT_DEALS','deal','{ALIAS}','ext_01J00000000000000000000005','{DIR}',{at},{at})")).await?;
    payment.deal = ALIAS.into();
    let c = ctx()?;
    for instant in [at - 1, at] {
        let rows = if let Some(h) = &f.host {
            let tx = h.begin_immediate_write().await?;
            tx.conn()?
                .prepare(LINK_SQL)?
                .query_map(
                    rusqlite::named_params! {
                        "$1":ORG,"$2":"deal","$3":ALIAS,"$4":instant,"$5":"EXT_DEALS","$6":TEN
                    },
                    |r| r.try_into(),
                )?
                .collect::<rusqlite::Result<_>>()?
        } else {
            let pool = f.router()?.rw_pool_for_pod("sibling").ok_or("pool")?;
            let mut tx = pg::begin_read_tx(
                &pool,
                &TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?,
            )
            .await?;
            sqlx::query_as(LINK_SQL)
                .bind(ORG)
                .bind("deal")
                .bind(ALIAS)
                .bind(instant)
                .bind("EXT_DEALS")
                .bind(TEN)
                .fetch_all(tx.conn())
                .await?
        };
        let bound = stream::bind_deal(&c, payment, rows, instant);
        if instant < at {
            let e = bound.err().ok_or("alias resolved before merge")?;
            assert_eq!((e.status, e.code.as_str()), (422, INVALID));
            assert_eq!(payment.deal, ALIAS);
        } else {
            bound?;
            assert_eq!(payment.deal, DEAL);
        }
    }
    Ok(())
}

pub(super) async fn publish(f: &Cluster) -> Result<String> {
    let entry = post_entry(f, "incoming-advance", 45_000_000).await?;
    let rule = terms()?;
    let mut advance = payment(entry, "АВ-418", 500_000, 45_000_000, 8_114_754)?;
    bind_alias(f, &mut advance).await?;
    let lock = advance.lock(&rule, &quote("2026-04-05", 90_000_000_000)?)?;
    let s = shipment(std::slice::from_ref(&lock), &rule, 1_000_000)?;
    assert_eq!(
        (s.gross.minor, s.vat.minor, s.net.minor),
        (93_000_000, 16_770_492, 76_229_508)
    );
    assert_eq!(
        (s.deducted.minor, s.receivable.minor),
        (8_114_754, 48_000_000)
    );
    assert_eq!(s.field_5b, ["АВ-418"]);
    let paid = FxRateResolver::convert_money_to_base(
        Money::new(500_000, CurrencyCode::USD)?,
        &quote("2026-05-06", 98_000_000_000)?,
        RoundingMode::HalfUp,
    )?;
    assert_eq!(paid.minor, 49_000_000);
    assert_eq!(s.realized_difference(paid)?.minor, 1_000_000);
    let raw = lock.signed(&SigningKey::from_bytes(&[11; 32]))?;
    let id = lock.event_id.as_str();
    if let Some(h) = &f.host {
        let tx = h.begin_immediate_write().await?;
        assert_eq!(tx.conn()?.execute(stream::APPEND,rusqlite::named_params!{"$1":ORG,"$2":TEN,"$3":id,"$4":NOW*1000,"$5":TOPIC,"$6":DEAL,"$7":raw})?,1);
        tx.commit()?;
    } else {
        let pool = f.router()?.rw_pool_for_pod("sibling").ok_or("pool")?;
        let mut tx = pg::begin_write_tx(
            &pool,
            &TenantPrologueCtx::from_verified_tenant_ctx(&ctx()?, 1, false)?,
        )
        .await?;
        assert_eq!(
            sqlx::query(stream::APPEND)
                .bind(ORG)
                .bind(TEN)
                .bind(id)
                .bind(NOW * 1000)
                .bind(TOPIC)
                .bind(DEAL)
                .bind(&raw)
                .execute(tx.conn())
                .await?
                .rows_affected(),
            1
        );
        tx.commit().await?;
    }
    read_event(f, &raw).await?;
    Ok(raw)
}
pub(super) async fn read_event(f: &Cluster, expected: &str) -> Result {
    let mut c = ctx()?;
    for (scope, after, visible) in [("*", 0, true), ("*", 1, false), ("", 0, false)] {
        c.visible_direction_ids = scope.into();
        let rows = if let Some(h) = &f.host {
            let tx = h.begin_immediate_write().await?;
            stream::page(&tx, &c, DEAL, after, false)?
        } else {
            let pool = f.router()?.rw_pool_for_pod("sibling").ok_or("pool")?;
            let mut tx = pg::begin_read_tx(
                &pool,
                &TenantPrologueCtx::from_verified_tenant_ctx(&c, 1, false)?,
            )
            .await?;
            pg::adapters::settlement::advance_lock::page(&mut tx, &c, DEAL, after, false).await?
        };
        if !visible {
            assert!(rows.is_empty());
            continue;
        }
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].0, rows[0].1.as_str()), (1, expected));
        let envelope: Value = serde_json::from_str(&rows[0].1)?;
        let event = &envelope["event"];
        let signature =
            URL_SAFE_NO_PAD.decode(envelope["signature"].as_str().ok_or("signature")?)?;
        SigningKey::from_bytes(&[11; 32])
            .verifying_key()
            .verify_strict(
                &canonicalize_jcs_bytes(event)?,
                &ed25519_dalek::Signature::from_slice(&signature)?,
            )?;
        for (field, want) in [
            ("snapshotKind", "ADVANCE_LOCK"),
            ("coveredUeMinor", "500000"),
            ("settledRubMinor", "45000000"),
            ("vatAdvanceRubMinor", "8114754"),
            ("effectiveRateNano", "90000000000"),
            ("invoiceUlid", invoices::ID),
            ("dealUuid", DEAL),
        ] {
            assert_eq!(event[field], want, "{event}");
        }
    }
    Ok(())
}
