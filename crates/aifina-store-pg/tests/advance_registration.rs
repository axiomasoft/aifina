//! Signed advance policy, statutory registration and gross allocation under PostgreSQL RLS.
#![forbid(unsafe_code)]
#[path = "support/finbridge_host.rs"]
mod finbridge_host;
pub mod support;
use support::metadata_database;
use support::metadata_database as database;
const DB: &str = "settle";
#[expect(
    dead_code,
    reason = "Only placement and command are needed for the test entitlement"
)]
#[path = "../../aifina-api/tests/support/journal_host.rs"]
mod journal_host;
#[path = "../../aifina-api/tests/support/licensed_bus.rs"]
mod licensed_bus;
#[path = "support/signed_setup.rs"]
mod signed_setup;

use aifina_core::{
    ActorKind, BusinessDate, CommandReceiptId, CurrencyCode, DocumentId, Money, OrgId,
    ProblemDetails, RoundingMode, TaxId, TenantCtx, TenantId, jcs_sha256_hex,
};
use aifina_store_pg::{
    TenantPrologueCtx, TenantTx,
    adapters::{ru_vat, settlement},
    begin_write_tx,
};
use aifina_store_sqlite::adapters::finbridge::{
    fixtures::{Case, Database, facts::*, service},
    service::INGEST,
};
use aifina_testkit::{
    finbridge::{AccountingSetup, SettlementSetup},
    vat_scenario::fixtures::{BUYER_CONTRACT, BUYER_PARTY},
};
use ed25519_dalek::SigningKey;
use finbridge_host::{FixtureDb, Host};
use serde_json::{Value, json};
use signed_setup::{SetupBus, licensed, seed};
use std::collections::BTreeMap;

#[path = "advance_registration/clearing.rs"]
mod clearing;
#[path = "advance_registration/isolation.rs"]
mod isolation;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const MISMATCH: &str = "aifina.tax.settlement_allocation_mismatch";
const DAY: &str = "2026-04-05";

async fn write<'a>(host: &'a Host, ctx: &TenantCtx) -> TestResult<TenantTx<'a>> {
    Ok(begin_write_tx(
        &host.runtime,
        &TenantPrologueCtx::from_verified_tenant_ctx(ctx, 1, false)?,
    )
    .await?)
}

fn now() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}

async fn state(host: &Host) -> TestResult<BTreeMap<&'static str, Vec<String>>> {
    let db = FixtureDb::new(&host.owner, &host.ctx);
    let mut rows = BTreeMap::new();
    for table in [
        "fin_open_item",
        "fin_settlement_batch",
        "fin_settlement_leg",
        "fin_posting_group",
        "fin_entry_seal",
        "fin_journal_entry",
        "fin_journal_line",
        "fin_journal_corr_pair",
        "fin_journal_sequence",
        "finbridge_inbox_fact",
        "finbridge_fact_posting_group",
        "finbridge_balance",
        "tax_event",
        "tax_ledger_entry",
        "tax_entry_tag",
        "ru_vat_invoice",
        "ru_vat_sales_book",
        "ru_vat_purchase_book",
        "ru_vat_book_line_rate",
        "ru_vat_advance_clear",
        "ru_vat_advance_ledger",
        "ru_vat_deduction_cap",
    ] {
        rows.insert(table, db.snapshot(table).await?);
    }
    Ok(rows)
}

fn subscriber(host: &Host) -> TenantCtx {
    TenantCtx {
        actor_kind: ActorKind::Service,
        correlation_id: CommandReceiptId::generate(),
        ..host.ctx.clone()
    }
}

// Use new signed cursors for duplicate deliveries so the writer must revalidate
// the historical capture chain instead of returning the cached command receipt.
async fn captures(host: &Host, replay: bool) -> TestResult {
    let signer = SigningKey::from_bytes(&[13; 32]);
    let svc = service(&subscriber(host), &signer);
    let start = if replay { 10403 } else { 0 };
    let first = if replay { 10404 } else { 10401 };
    let cent = delivery(&signer, start, |f| {
        f["cursorSeq"] = json!(first.to_string());
        f["money"]["amount"] = json!("0.01");
    });
    let full = delivery(&signer, first, |f| {
        change_identity(f, "pay_01JEF901A2B3C4D5E6F7G8H9JB");
        f["cursorSeq"] = json!((first + 1).to_string());
        f["externalLegalDocId"] = json!("9007199254741214");
    });
    for payload in [cent, full] {
        let r = svc
            .dispatch(&host.bus, &subscriber(host), INGEST, payload)
            .await?;
        assert!(!r.idempotency_replayed);
        assert_eq!(
            r.data["outcome"],
            if replay { "DUPLICATE" } else { "POSTED" },
            "{}",
            r.data
        );
    }
    if !replay {
        let r = svc
            .dispatch(
                &host.bus,
                &subscriber(host),
                INGEST,
                second_capture(&signer, 10402),
            )
            .await?;
        assert_eq!(r.data["outcome"], "POSTED", "{}", r.data);
    }
    let view = svc
        .inspect(&host.query, &subscriber(host), json!({}))
        .await?;
    assert_eq!(view.data["openings"], json!([]));
    Ok(())
}

async fn registered(name: &'static str) -> TestResult<(Host, String, i64)> {
    let (host, digest, signed_at) = seed(name, Case::Osno).await?;
    captures(&host, false).await?;
    verify(&host, &digest).await?;
    Ok((host, digest, signed_at))
}

async fn verify(host: &Host, digest: &str) -> TestResult {
    let db = FixtureDb::new(&host.owner, &host.ctx);
    db.expect("SELECT concat_ws('|',d.number,i.currency,i.orig_amount_minor,i.open_amount_minor,
        i.orig_vat_minor,i.open_vat_minor,a.orig_vat_minor,a.open_vat_minor,
        i.vat_rate_num,i.vat_rate_den,i.vat_rounding_mode,r.vat_rate_code,r.base_minor,r.vat_minor,
        CASE WHEN i.vat_entry_id IS NULL THEN 'cash' WHEN i.vat_entry_id=j.id THEN 'combined' END,
        dr.code,cr.code,c.base_amount_minor)
        FROM fin_open_item i JOIN doc_header d ON d.id=i.source_document_id AND d.org_id=i.org_id
        JOIN fin_journal_entry j ON j.id=i.source_entry_id AND j.org_id=i.org_id AND j.document_id=d.id
        JOIN fin_entry_seal z ON z.org_id=j.org_id AND z.entry_id=j.id
        JOIN fin_journal_corr_pair c ON c.org_id=j.org_id AND c.entry_id=j.id
        JOIN fin_account_version dr ON dr.org_id=c.org_id AND dr.id=c.debit_account_ver_id
        JOIN fin_account_version cr ON cr.org_id=c.org_id AND cr.id=c.credit_account_ver_id AND cr.code='62.02'
        JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id AND a.party_id=i.party_id
        JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id AND v.number=d.number
        JOIN tax_event t ON t.org_id=v.org_id AND t.id=v.tax_event_id AND t.source_doc_id=d.id
        JOIN ru_vat_sales_book b ON b.org_id=v.org_id AND b.vat_invoice_id=v.id AND b.filing_unit_id=t.filing_unit_id
        JOIN ru_vat_book_line_rate r ON r.org_id=b.org_id AND r.sales_book_id=b.id
        WHERE i.item_kind='AR_ADVANCE' AND i.book_code='RSBU' AND j.book_code='RSBU'
        AND b.source_entry_id=coalesce(i.vat_entry_id,i.source_entry_id) AND b.kvo_code='02'
        AND b.sales_gross_minor=i.orig_amount_minor AND b.base_22_minor=r.base_minor AND b.vat_22_minor=r.vat_minor
        AND v.invoice_kind='ADVANCE_ASCHF' AND v.gross_minor=i.orig_amount_minor AND v.vat_minor=i.orig_vat_minor
        AND v.currency_code=i.currency AND b.currency_code=i.currency AND a.currency_code=i.currency
        AND v.net_minor=r.base_minor AND t.taxability_reason='TAXABLE' AND t.event_status='COMMITTED'
        AND t.idempotency_key=j.idempotency_key||':tax' AND i.vat_rate_code='22/122'
        AND (i.vat_entry_id IS NOT NULL OR (b.allocation_key=j.idempotency_key
          AND v.line_5_payment_docs_jcs::jsonb=jsonb_build_array(jsonb_build_object(
            'documentId',d.id,'number','FB-1','date','2026-04-02','sourceFactRef',j.idempotency_key))))
        ORDER BY d.number", &[
        "FB-1|RUB|1|1|0|0|0|0|22|122|HALF_UP|22/122|1|0|cash|51|62.02|1",
        "FB-2|RUB|122|122|22|22|22|22|22|122|HALF_UP|22/122|100|22|combined|57.03|62.02|122",
        "FB-ORD|RUB|7320000|7320000|1320000|1320000|1320000|1320000|22|122|HALF_UP|22/122|6000000|1320000|combined|51|62.02|7320000"
    ]).await?;
    db.expect("SELECT v.number||'/'||l.base_amount_minor||'/'||l.tax_amount_minor
        FROM tax_ledger_entry l JOIN ru_vat_invoice v ON v.org_id=l.org_id AND v.tax_event_id=l.event_id
        WHERE l.entry_kind='TAX_ADVANCE' AND l.sign=1 AND l.currency_code='RUB' ORDER BY 1",
        &["FB-2/122/22","FB-ORD/7320000/1320000"]).await?;
    db.expect("SELECT v.number||'/'||dr.code||'/'||cr.code||'/'||c.base_amount_minor
        FROM fin_open_item i JOIN ru_vat_advance_ledger a ON a.org_id=i.org_id AND a.open_item_id=i.id
        JOIN ru_vat_invoice v ON v.org_id=a.org_id AND v.id=a.vat_invoice_id
        JOIN fin_journal_corr_pair c ON c.org_id=i.org_id AND c.entry_id=i.vat_entry_id
        JOIN fin_account_version dr ON dr.org_id=c.org_id AND dr.id=c.debit_account_ver_id
        JOIN fin_account_version cr ON cr.org_id=c.org_id AND cr.id=c.credit_account_ver_id
        WHERE dr.code='76.АВ' ORDER BY 1",
        &["FB-2/76.АВ/68.02/22","FB-ORD/76.АВ/68.02/1320000"]).await?;
    verify_policy(host, digest).await
}

async fn verify_policy(host: &Host, digest: &str) -> TestResult {
    use aifina_tax::domain::{pack::PackData, quote::rule_hash};
    let (data, id, key, since, until): (String, String, String, String, Option<String>) = sqlx::query_as(
        "SELECT p.pack_data_jcs,r.id,r.rule_key,r.valid_from::text,r.valid_to::text FROM tax_pack_install p
        JOIN tax_rule r ON r.org_id=p.org_id AND r.pack_install_id=p.id
        WHERE p.content_sha256=$1 AND r.rule_code='ru.vat.22_122.advance' AND r.rate_num=22
        AND r.rate_den=122 AND r.rounding_mode='HALF_UP'")
        .bind(digest).fetch_one(&host.owner).await?;
    let pack: PackData = serde_json::from_str(&data)?;
    let day = BusinessDate::parse("2026-04-02")?;
    let event_hash = rule_hash(
        pack.rules
            .iter()
            .filter(|r| r.valid_from <= day && r.valid_to.is_none_or(|end| day < end)),
    )?;
    let pin_hash = jcs_sha256_hex(&json!({"packSha256":digest,"rateDen":"122","rateNum":"22",
        "roundingMode":"HALF_UP","ruleId":id,"ruleKey":key,"taxCode":"ru.vat.22_122.advance",
        "validFrom":since,"validTo":until}))?;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT v.number,e.context_snapshot_jcs FROM tax_event e
        JOIN ru_vat_invoice v ON v.org_id=e.org_id AND v.tax_event_id=e.id
        JOIN finbridge_inbox_fact f ON f.org_id=e.org_id AND e.idempotency_key=f.source_fact_ref||':tax'
        JOIN tax_period_lock p ON p.org_id=e.org_id AND p.filing_unit_id=e.filing_unit_id AND p.reporting_period='2026-Q2'
        WHERE v.invoice_kind='ADVANCE_ASCHF' AND e.pack_sha256=$1 AND e.rule_snapshot_hash=$2 AND f.vat_rule_jcs::jsonb->>'packSha256'=$1
        AND f.vat_rule_jcs::jsonb->>'ruleSnapshotHash'=$3 AND f.vat_rule_jcs::jsonb->>'ruleVersionId'=$4
        ORDER BY v.number")
        .bind(digest).bind(event_hash).bind(pin_hash).bind(&id).fetch_all(&host.owner).await?;
    assert_eq!(rows.len(), 3);
    for ((number, raw), (name, gross, vat)) in rows.into_iter().zip([
        ("FB-1", 1, 0),
        ("FB-2", 122, 22),
        ("FB-ORD", 7_320_000, 1_320_000),
    ]) {
        assert_eq!(number, name);
        let (rules, q) = aifina_tax::adapters::events::read_committed_quote(&raw)?;
        let [leg] = q.legs.as_slice() else {
            return Err("expected one taxable leg".into());
        };
        let rule = &rules[&leg.rule_id];
        assert_eq!(leg.rule_id.as_str(), id);
        assert_eq!(
            (rule.rate_num, rule.rate_den, rule.rounding_mode),
            (22, 122, RoundingMode::HalfUp)
        );
        assert_eq!(leg.base, Money::new(gross, CurrencyCode::RUB)?);
        assert_eq!(leg.tax, Money::new(vat, CurrencyCode::RUB)?);
        assert_eq!(leg.reporting_tax, Money::new(vat, CurrencyCode::RUB)?);
    }
    Ok(())
}

#[tokio::test]
async fn superseded_policy_still_verifies_signed_advances_after_reopen() -> TestResult {
    let (host, old, signed_at) = registered("advance_history").await?;
    let before = state(&host).await?;
    let next = SettlementSetup
        .install_rounding(
            &FixtureDb::new(&host.owner, &host.ctx),
            &SetupBus(&host.bus),
            &host.ctx,
            // Unchanged TUF targets retain their original version and expiry.
            signed_at,
            &old,
            "HALF_EVEN",
        )
        .await?;
    let host = licensed(host.reopen().await?)?;
    let installs: Vec<String> = sqlx::query_scalar(
        "SELECT status FROM tax_pack_install WHERE content_sha256 IN ($1,$2) ORDER BY content_sha256=$2")
        .bind(&old).bind(next).fetch_all(&host.owner).await?;
    assert_eq!(installs, ["SUPERSEDED", "ACTIVE"]);
    captures(&host, true).await?;
    verify(&host, &old).await?;
    assert_eq!(state(&host).await?, before);
    Ok(())
}
