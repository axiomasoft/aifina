use super::*;
use aifina_testkit::journal_fixture::{CASH_VERSION, JournalFixture};
use sqlx::AssertSqlSafe;

const NO_MATCH: &str = "expected one scoped record";
const PINS: &str = "capture date, currency or policy pins differ";
const TERMS: &str = "selected VAT terms differ from the signed document rule";

async fn reject(
    tx: &mut TenantTx<'_>,
    ctx: &TenantCtx,
    cash: &SelectedCash,
    now: i64,
    detail: &str,
) -> TestResult {
    let e = book(tx, ctx, cash, "invalid", now)
        .await
        .err()
        .ok_or("accepted invalid cash")?;
    assert_eq!(
        (e.status, e.code.as_str(), e.detail.as_str()),
        (422, "aifina.tax.invalid_context", detail),
        "{cash:?}"
    );
    // Observe the writer itself, before rolling back any staged source fixtures.
    let actual:(i64,i64,i64,i64,i64,String,bool)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM tax_event),(SELECT count(*) FROM tax_ledger_entry),
         (SELECT count(*) FROM ru_usn_kudir_entry),tx_count,gross_amount_minor,status,breached_at_ms IS NULL
         FROM tax_threshold_state").fetch_one(tx.conn()).await?;
    assert_eq!(actual, (0, 0, 0, 0, 28_400_020_000, "BELOW".into(), true));
    Ok(())
}

pub(super) async fn exercise(host: &Host, base: &SelectedCash) -> TestResult {
    let before = state(host).await?;
    let ctx = &host.ctx;
    let now = jiff::Timestamp::now().as_millisecond();
    let mut tx = write(host).await?;
    let (vat,vat_group):(String,String)=sqlx::query_as(
        "SELECT id,posting_group_id FROM fin_journal_entry WHERE document_id=$1 AND book_code='RSBU' AND id<>$2")
        .bind(base.document.as_str()).bind(base.entry.as_str()).fetch_one(tx.conn()).await?;
    let other_doc: String = sqlx::query_scalar("SELECT id FROM doc_header WHERE number='FB-ORD'")
        .fetch_one(tx.conn())
        .await?;
    for (fault, detail) in [
        ("document", NO_MATCH),
        ("entry", NO_MATCH),
        ("group", NO_MATCH),
        ("vat pair", NO_MATCH),
        ("channel", NO_MATCH),
        ("unknown channel", "unknown capture settlement channel"),
        ("currency", PINS),
        ("day", PINS),
        ("pack", PINS),
        ("snapshot", PINS),
        ("rule", NO_MATCH),
        ("rate", TERMS),
        ("rounding", TERMS),
        (
            "net",
            "projected cash income differs from signed assessment",
        ),
    ] {
        let mut cash = base.clone();
        match fault {
            "document" => cash.document = DocumentId::parse(&other_doc)?,
            "entry" => cash.entry = JournalEntryId::parse(&vat)?,
            "group" => cash.group = JournalEntryId::parse(&vat_group)?,
            "vat pair" => {
                cash.entry = JournalEntryId::parse(&vat)?;
                cash.group = JournalEntryId::parse(&vat_group)?;
            }
            "channel" => cash.settlement_channel = "sbp".into(),
            "unknown channel" => cash.settlement_channel = "unknown".into(),
            "currency" => cash.income.currency = CurrencyCode::USD,
            "day" => cash.bank_date = BusinessDate::parse("2026-04-03")?,
            "net" => cash.income.minor -= 1,
            "pack" => cash.policy.pack_sha256 = "0".repeat(64),
            "snapshot" => cash.policy.rule_snapshot_hash = "0".repeat(64),
            "rule" => cash.policy.rule_version_id = PrefixedUlid::generate("tax")?,
            "rate" => cash.policy.rate = RationalRate::new(22, 100)?,
            "rounding" => cash.policy.rounding = RoundingMode::Floor,
            _ => return Err(fault.into()),
        }
        reject(&mut tx, ctx, &cash, now, detail).await?;
    }
    tx.commit().await?;
    assert_eq!(state(host).await?, before);
    journal(host, base).await?;
    rules(host, base, now).await?;
    let mut tx = write(host).await?;
    sqlx::query("UPDATE tax_period_lock SET lock_status='FILED_LOCKED',locked_at_ms=$1 WHERE filing_unit_id=$2")
        .bind(now).bind(base.filing_unit.as_str()).execute(tx.conn()).await?;
    let bad = SelectedCash {
        entry: JournalEntryId::generate(),
        ..base.clone()
    };
    let e = book(&mut tx, ctx, &bad, "locked", now)
        .await
        .err()
        .ok_or("ignored period lock")?;
    assert_eq!(
        (e.status, e.code.as_str()),
        (409, "aifina.tax.period_locked")
    );
    tx.rollback().await?;
    assert_eq!(state(host).await?, before);
    Ok(())
}

// Keep the signed rule bytes unchanged. The selector must reject the catalog
// row itself before re-quoting the document, including the exclusive end date.
async fn rules(host: &Host, base: &SelectedCash, now: i64) -> TestResult {
    let mut tx = write(host).await?;
    let install = TaxId::generate();
    sqlx::query(
        "INSERT INTO tax_pack_install SELECT (jsonb_populate_record(p,
            jsonb_build_object('id',$1::text,'semver','2026.9.1-test.2','status','STAGED'))).*
            FROM tax_pack_install p WHERE p.status='ACTIVE'",
    )
    .bind(install.as_str())
    .execute(tx.conn())
    .await?;
    for patch in [
        json!({"valid_from":"2026-04-03"}),
        json!({"valid_to":"2026-04-02"}),
        json!({"recorded_at":now+1}),
        json!({"pack_install_id":install}),
        json!({"superseded_by_id":base.policy.rule_version_id,"superseded_at":now}),
    ] {
        let rule = PrefixedUlid::generate("tax")?;
        let affected = sqlx::query(
            "INSERT INTO tax_rule SELECT (jsonb_populate_record(r,
            jsonb_build_object('id',$1::text,'rule_key',$1::text)||$2::jsonb)).*
            FROM tax_rule r WHERE r.id=$3",
        )
        .bind(rule.as_str())
        .bind(canonicalize_jcs_string(&patch)?)
        .bind(base.policy.rule_version_id.as_str())
        .execute(tx.conn())
        .await?;
        assert_eq!(affected.rows_affected(), 1);
        let mut cash = base.clone();
        cash.policy.rule_version_id = rule;
        reject(&mut tx, &host.ctx, &cash, now, NO_MATCH).await?;
    }
    tx.rollback().await?;
    Ok(())
}

async fn journal(host: &Host, base: &SelectedCash) -> TestResult {
    let ctx = &host.ctx;
    let org = ctx.org_id.as_str();
    let mut tx = write(host).await?;
    // A SHARED advance account keeps the management-only control identical
    // to the statutory control apart from the book.
    let credit = PrefixedUlid::generate("acv")?;
    sqlx::query("WITH account AS (
        INSERT INTO fin_account(org_id,id,created_at,code,book_scope,kind,currency,opened_on)
        VALUES($1,$2,1000,'62.02','SHARED','active_passive','RUB','2026-01-01') RETURNING *)
        INSERT INTO fin_account_version(org_id,id,created_at,account_id,code,account_class,account_kind,
          is_postable,name_i18n,parent_path,valid_from,recorded_at)
        SELECT org_id,$3,created_at,id,code,'balance',kind,true,'{}','/',opened_on,created_at FROM account")
        .bind(org).bind(PrefixedUlid::generate("acc")?.as_str()).bind(credit.as_str()).execute(tx.conn()).await?;
    // The pair guard rejects an internally inconsistent debit side immediately.
    // Reverse the account sides together for a well-formed but ineligible pair.
    for fault in [
        "book",
        "kind",
        "missing seal",
        "late seal",
        "late posting",
        "side",
        "amount",
        "currency",
        "eligible",
    ] {
        let id = JournalEntryId::generate();
        let (dr, cr) = if fault == "side" {
            (credit.as_str(), CASH_VERSION)
        } else {
            (CASH_VERSION, credit.as_str())
        };
        let mut source = JournalFixture::new(
            org,
            ctx.actor_id.as_str(),
            id.as_str(),
            "2026-04-02",
            dr,
            cr,
        );
        source.document = Some(base.document.clone());
        source.amount = if fault == "amount" {
            SPLIT.gross - 1
        } else {
            SPLIT.gross
        };
        source.statutory = fault != "book";
        if fault == "currency" {
            source.currency = "USD";
        }
        let mut sql = source.sql()?;
        if fault == "kind" {
            sql.headers = sql.headers.replace("'regular'", "'settlement_clearing'");
        }
        let body = sql.headers + &sql.lines + &sql.pairs;
        sqlx::raw_sql(AssertSqlSafe(body))
            .execute(tx.conn())
            .await?;
        let book_code = if source.statutory { "RSBU" } else { "MGMT" };
        let (entry, group, posted): (String, String, i64) = sqlx::query_as(
            "SELECT id,posting_group_id,posted_at FROM fin_journal_entry WHERE posting_group_id=(
             SELECT posting_group_id FROM fin_journal_entry WHERE id=$1) AND book_code=$2",
        )
        .bind(id.as_str())
        .bind(book_code)
        .fetch_one(tx.conn())
        .await?;
        if fault != "missing seal" {
            let at = match fault {
                "late seal" => posted + 1,
                "late posting" => posted - 1,
                _ => posted,
            };
            sqlx::query(
                "INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by)
                SELECT org_id,id,$1,posted_by FROM fin_journal_entry WHERE posting_group_id=$2",
            )
            .bind(at)
            .bind(&group)
            .execute(tx.conn())
            .await?;
        }
        let cash = SelectedCash {
            entry: JournalEntryId::parse(&entry)?,
            group: JournalEntryId::parse(&group)?,
            ..base.clone()
        };
        let now = if fault == "late posting" {
            posted - 1
        } else {
            posted
        };
        if fault == "eligible" {
            // Same staged journal with no defect, at the exact posting and seal instant.
            let raw = book(&mut tx, ctx, &cash, "control", now).await?;
            let (event, net): (String, i64) = sqlx::query_as(
                "SELECT tax_event_id,income_gr4_minor FROM ru_usn_kudir_entry WHERE source_entry_id=$1",
            )
            .bind(cash.entry.as_str())
            .fetch_one(tx.conn())
            .await?;
            assert_eq!(net, 819_672_131_147_540);
            assert_eq!(serde_json::from_str::<Value>(&raw)?["aggregateId"], event);
        } else {
            reject(&mut tx, ctx, &cash, now, NO_MATCH).await?;
        }
    }
    tx.rollback().await?;
    let mut tx = write(host).await?;
    let now = jiff::Timestamp::now().as_millisecond();
    let reversal = aifina_store_pg::adapters::journal::dispatch(
        tx.conn(),
        ctx,
        "ledger.red_storno",
        &json!({"entryId":base.entry,"occurredOn":"2026-04-03","reason":"duplicate"}),
        "reverse-cash",
        now,
    )
    .await?
    .ok_or("missing reversal")?;
    let mut reply: Value = serde_json::from_str(&reversal)?;
    let reversed = SelectedCash {
        entry: serde_json::from_value(reply["stornoEntryId"].take())?,
        group: serde_json::from_value(reply["postingGroupId"].take())?,
        ..base.clone()
    };
    reject(&mut tx, ctx, &reversed, now, NO_MATCH).await?;
    tx.rollback().await?;
    Ok(())
}

pub(super) async fn after_replay(host: &Host, base: &SelectedCash) -> TestResult {
    let mut tx = write(host).await?;
    let now = jiff::Timestamp::now().as_millisecond();
    let mut changed = base.clone();
    changed.income.minor -= 1;
    let error = book(&mut tx, &host.ctx, &changed, "changed", now)
        .await
        .err()
        .ok_or("accepted different income")?;
    assert_eq!(
        (error.status, error.code.as_str(), error.detail.as_str()),
        (422, "aifina.tax.invalid_context", NO_MATCH)
    );
    let raw = aifina_store_pg::adapters::tax::command(
        tx.conn(),
        &host.ctx,
        "tax.provision_filing_unit",
        &json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_general","period":"2026-Q2",
                "start":"2026-04-01","end":"2026-06-30"}),
        "other-filing-unit",
        now,
    )
    .await?;
    let mut other = base.clone();
    other.filing_unit =
        serde_json::from_value(serde_json::from_str::<Value>(&raw)?["aggregateId"].take())?;
    assert_ne!(other.filing_unit, base.filing_unit);
    let error = book(&mut tx, &host.ctx, &other, "other", now)
        .await
        .err()
        .ok_or("reused entry across filing units")?;
    assert_eq!(
        (error.status, error.code.as_str(), error.detail.as_str()),
        (
            409,
            "aifina.tax.conflict",
            "cash already booked by another filing unit"
        )
    );
    let effects:(i64,i64,i64)=sqlx::query_as(
        "SELECT (SELECT count(*) FROM tax_event),(SELECT count(*) FROM ru_usn_kudir_entry),tx_count FROM tax_threshold_state WHERE filing_unit_id=$1")
        .bind(other.filing_unit.as_str()).fetch_one(tx.conn()).await?;
    assert_eq!(effects, (1, 1, 0));
    tx.rollback().await?;
    Ok(())
}
