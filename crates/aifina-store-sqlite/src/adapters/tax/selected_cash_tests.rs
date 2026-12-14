//! Signed capture and tax evidence on the transaction shared by both writers.
use super::transaction::Transaction;
use crate::engines::usn::{self, SelectedCash};
use crate::{adapters::journal::Repository, licensing};
use aifina_bridges::finbridge::{FactValidator, TrustedSource, ValidatedFact};
use aifina_core::*;
use aifina_ledger::{
    application::posting_pipeline::PostingPipeline,
    domain::{
        coa::BookScope,
        journal::{PostingGroup, sealed::SealedGroup},
        periods::statutory_policy::PinnedTaxRate,
    },
};
use aifina_tax_host::CountryPackHost;
use aifina_testkit::{
    journal_fixture::{CASH_VERSION, JournalFixture, RECEIVABLE_VERSION},
    license, usn_scenario,
    vat_scenario::fixtures,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::collections::BTreeMap;

// The shared host admits two component instances, including the quarter-close smoke test.
static PACK_TEST: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
type Effects = (i64, i64, i64, i64, String, Option<i64>);
type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
const CAPTURE: &str = aifina_bridges::finbridge::fixtures::facts::SUBLEDGER_FACTS;
const MAX_SIG: &str = "ed25519;kid=billing;sig=9SKPH7wjhtC3A03USgDPtTmtxP_2MlvtKjhHD0GRwhXv_gzSpUB7QaUbXjYCeoGkG9bxo1Dn-SbQU2WT6xDpDQ";
const NUMBER: &str = "ADV-10401";
const VAT_DR: &str = "acv_01J00000000000000000000076";
const VAT_CR: &str = "acv_01J00000000000000000000068";

fn capture(org: &OrgId, combined: bool) -> TestResult<ValidatedFact> {
    let source = TrustedSource {
        org_id: org.clone(),
        installation_ref: "inst_cloud_ru1".into(),
        environment: "prod".into(),
        seller_ref: "seller_example_ooo".into(),
        keys: BTreeMap::from([(
            "billing".into(),
            ed25519_dalek::SigningKey::from_bytes(&[13; 32]).verifying_key(),
        )]),
    };
    let mut lines = CAPTURE.lines();
    let signature = lines.next().unwrap();
    let body = lines.next().unwrap();
    let validator = FactValidator::new()?;
    if combined {
        return Ok(validator.validate(&source, body.as_bytes(), signature)?);
    }
    let mut wire: Value = serde_json::from_str(body)?;
    wire["money"]["amount"] = json!("9999999999999.99");
    wire.as_object_mut().unwrap().remove("digest");
    wire["digest"] = json!(format!("sha256:{}", jcs_sha256_hex(&wire)?));
    Ok(validator.validate(&source, &canonicalize_jcs_bytes(&wire)?, MAX_SIG)?)
}

async fn command(
    db: &Connection,
    ctx: &TenantCtx,
    key: &str,
    body: Value,
    now: i64,
) -> Result<Value, ProblemDetails> {
    let payload = canonicalize_jcs_string(&body).unwrap();
    let mut tx = Transaction(db);
    let raw = usn::command(&mut tx, &CountryPackHost, ctx, key, &payload, key, now).await?;
    Ok(serde_json::from_str(&raw).unwrap())
}

fn license(db: &Connection, ctx: &TenantCtx, now: i64) -> TestResult {
    licensing::apply_sqlite_licensing_migrations(db)?;
    let key = license::test_signing_key();
    let mut keys = aifina_licensing::TrustedKeyRing::empty();
    keys.insert("axioma-lic-ed25519-2026-q4", key.verifying_key());
    let store = licensing::SqliteEntitlementStore::try_new(licensing::SqliteLicensingConfig {
        verifying_keys: keys,
        custom_schema_json: None,
        local_instance_id: None,
        local_hw_traits: None,
    })?;
    let signed: Value = serde_json::from_str(&license::signed_license(&key)?)?;
    store
        .activate_axlic_on_conn(db, ctx, &canonicalize_jcs_string(&signed["envelope"])?, now)
        .map_err(|e| format!("{e:?}"))?;
    Ok(())
}

async fn provision(db: &Connection, ctx: &TenantCtx, now: i64) -> TestResult<TaxId> {
    let receipt = command(db,ctx,"tax.provision_filing_unit",
        json!({"packCode":"pack.ru.vat.2026","preset":"ru_usn_vat_general","period":"2026-Q2","start":"2026-04-01","end":"2026-06-30"}),now).await?;
    Ok(TaxId::parse(receipt["aggregateId"].as_str().unwrap())?)
}

struct Case {
    db: Connection,
    ctx: TenantCtx,
    now: i64,
    cash: SelectedCash,
    vat: SealedGroup,
}

fn statutory_entry(group: &SealedGroup) -> JournalEntryId {
    let books = &group.posting.entries;
    let index = books
        .iter()
        .position(|e| e.book_code == BookScope::Rsbu)
        .unwrap();
    group.identities[index].id.clone()
}

fn fixture<'a>(
    org: &'a OrgId,
    id: &'a JournalEntryId,
    doc: &DocumentId,
    date: &'a str,
    accounts: [&'a str; 2],
    amount: i64,
) -> JournalFixture<'a> {
    let [dr, cr] = accounts;
    let mut posting = JournalFixture::new(org.as_str(), "operator", id.as_str(), date, dr, cr);
    posting.document = Some(doc.clone());
    posting.statutory = true;
    posting.amount = amount;
    posting
}

async fn post(
    db: &Connection,
    ctx: &TenantCtx,
    posting: PostingGroup,
    key: &str,
    now: i64,
) -> TestResult<SealedGroup> {
    let mut repo = Repository {
        conn: db,
        ctx,
        now,
        key,
        soft_override: false,
        request_hash: jcs_sha256_hex(&posting)?,
    };
    Ok(PostingPipeline::commit_posting_group(&mut repo, posting, now).await?)
}

impl Case {
    async fn new(combined: bool, vat_first: bool) -> TestResult<Self> {
        let db = Connection::open_in_memory()?;
        db.execute_batch("PRAGMA foreign_keys=ON; BEGIN IMMEDIATE;")?;
        db.execute_batch(include_str!(
            "../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
        ))?;
        crate::adapters::journal::apply_journal_migration(&db)?;
        let ctx = TenantCtx {
            tenant_id: TenantId::generate(),
            org_id: OrgId::generate(),
            actor_id: ActorId::generate(),
            actor_kind: ActorKind::Human,
            session_id: SessionId::generate(),
            active_role_id: "standalone_owner".into(),
            visible_direction_ids: "*".into(),
            read_sensitive: true,
            correlation_id: CommandReceiptId::generate(),
            policy_epoch: 1,
            staff_epoch: 1,
        };
        let org = &ctx.org_id;
        db.execute("INSERT INTO core_organization(id,tenant_account_id,created_at,name,country_jurisdiction_id,functional_currency,org_kind,placement_epoch,write_fence_state,settings) VALUES(?1,?2,1,'Company','RU','RUB','LEGAL_ENTITY',1,'ACTIVE','{}')",params![org.as_str(),ctx.tenant_id.as_str()])?;
        let release = fixtures::build_ru_vat_release(jiff::Timestamp::now().as_second())?;
        db.execute_batch(&fixtures::seed_ru_vat_sql(org, &release, false)?)?;
        let (seed, _) = usn_scenario::seed(org)?;
        db.execute_batch(&seed.replace("'62'", "'62.02'"))?;
        let accounts =
            aifina_testkit::journal_fixture::cash_and_receivable_accounts(org.as_str(), "RUB");
        db.execute_batch(
            &accounts
                .replace("000051", "000076")
                .replace("000062", "000068")
                .replace("'51'", "'76.АВ'")
                .replace("'62'", "'68.02'"),
        )?;
        let now = jiff::Timestamp::now().as_millisecond();
        license(&db, &ctx, now / 1000)?;
        command(&db, &ctx, "tax.install_pack", release.request, now).await?;
        let unit = provision(&db, &ctx, now).await?;
        let fact = capture(org, combined)?;
        let f = fact.details();
        let gross = f.ledger_money()?;
        let (vat_minor, net) = if combined {
            (1_320_000, 6_000_000)
        } else {
            (180_327_868_852_459, 819_672_131_147_540)
        };
        let date = f.economic_date.to_string();
        let doc = DocumentId::generate();
        db.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision)
            VALUES(?1,?2,1,'vat_advance_22',?3,1,?4,'POSTED','RUB',?5,?6,'manual','{}',1,'operator',1)",
            params![doc.as_str(),org.as_str(),NUMBER,date,gross.minor,vat_minor])?;
        let fixture_id = JournalEntryId::generate();
        let make =
            |accounts, amount| fixture(org, &fixture_id, &doc, &date, accounts, amount).posting();
        let mut cash_group = make([CASH_VERSION, RECEIVABLE_VERSION], gross.minor)?;
        let vat_group = make([VAT_DR, VAT_CR], vat_minor)?;
        let (cash, vat) = if combined {
            for (book, vat_book) in cash_group.entries.iter_mut().zip(vat_group.entries) {
                for mut pair in vat_book.pairs {
                    let offset = u16::try_from(book.lines.len())?;
                    pair.debit_line_no += offset;
                    pair.credit_line_no += offset;
                    book.pairs.push(pair);
                }
                book.lines.extend(vat_book.lines);
            }
            let group = post(&db, &ctx, cash_group, "combined", now).await?;
            (group.clone(), group)
        } else if vat_first {
            let vat = post(&db, &ctx, vat_group, "vat", now).await?;
            (post(&db, &ctx, cash_group, "cash", now).await?, vat)
        } else {
            let cash = post(&db, &ctx, cash_group, "cash", now).await?;
            (cash, post(&db, &ctx, vat_group, "vat", now).await?)
        };
        let (rule, hash):(String,String) = db.query_row("SELECT r.id,p.rule_snapshot_hash FROM tax_rule r JOIN tax_period_lock p ON p.org_id=r.org_id WHERE r.rule_code='ru.vat.22_122.advance' AND r.org_id=?1 AND p.filing_unit_id=?2",params![org.as_str(),unit.as_str()],|r|Ok((r.get(0)?,r.get(1)?)))?;
        let cash = SelectedCash {
            filing_unit: unit,
            document: doc,
            entry: statutory_entry(&cash),
            group: cash.id,
            settlement_channel: f.settlement_channel.clone().unwrap(),
            bank_date: f.economic_date,
            income: Money::new(net, gross.currency)?,
            policy: PinnedTaxRate {
                rule_version_id: PrefixedUlid::parse(&rule)?,
                rate: RationalRate::new(22, 122)?,
                rounding: RoundingMode::HalfUp,
                pack_sha256: release.digest,
                rule_snapshot_hash: hash,
            },
        };
        db.execute_batch("COMMIT; BEGIN IMMEDIATE;")?;
        Ok(Self {
            db,
            ctx,
            now,
            cash,
            vat,
        })
    }

    async fn book(&self, ctx: &TenantCtx, cash: &SelectedCash) -> Result<Value, ProblemDetails> {
        let mut tx = Transaction(&self.db);
        let host = CountryPackHost;
        let raw =
            usn::commit_selected_cash(&mut tx, &host, ctx, cash, "capture", self.now, true).await?;
        Ok(serde_json::from_str(&raw).unwrap())
    }

    async fn legacy(
        &self,
        doc: &DocumentId,
        selector: Option<&JournalEntryId>,
    ) -> Result<Value, ProblemDetails> {
        let mut body = json!({"filingUnitId":self.cash.filing_unit,"sourceDocId":doc});
        if let Some(id) = selector {
            body["sourceEntryId"] = json!(id);
        }
        command(&self.db, &self.ctx, "tax.commit", body, self.now).await
    }

    fn effects(&self) -> TestResult<Effects> {
        Ok(self.db.query_row("SELECT (SELECT COUNT(*) FROM ru_usn_kudir_entry),(SELECT COUNT(*) FROM tax_event),
            tx_count,gross_amount_minor,status,breached_at_ms FROM tax_threshold_state WHERE filing_unit_id=?1",
            [self.cash.filing_unit.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?)))?)
    }
}

#[tokio::test]
async fn split_capture_books_cash_entry() -> TestResult {
    let _host = PACK_TEST.lock().await;
    for (combined, vat_first) in [(false, false), (false, true), (true, false)] {
        let case = Case::new(combined, vat_first).await?;
        let before = case.effects()?;
        let result = case.book(&case.ctx, &case.cash).await?;
        let cash = &case.cash;
        let filters = json!({"filingUnitId": cash.filing_unit, "period":"2026-Q2"}).to_string();
        let mut tx = Transaction(&case.db);
        let raw = usn::query(&mut tx, &case.ctx, "tax.usn.kudir", &filters, case.now).await?;
        let rows: Vec<Value> = serde_json::from_str(&raw)?;
        let [row] = rows.as_slice() else {
            return Err("expected one register row".into());
        };
        assert_eq!(row["primaryDocRef"], NUMBER);
        assert_eq!(row["operationDate"], "2026-04-02");
        assert_eq!(row["sourceEntryId"], json!(cash.entry));
        assert_eq!(row["incomeGr4"], json!(cash.income));
        assert_eq!(row["expenseGr5"], json!({"minor":"0","currency":"RUB"}));
        assert_eq!(row["taxEventId"], result["aggregateId"]);
        assert_eq!(row["packSha256"], cash.policy.pack_sha256);
        assert_eq!(row["ruleSnapshotHash"], cash.policy.rule_snapshot_hash);
        let after = case.effects()?;
        assert_eq!(
            (after.0, after.1, after.2, after.3),
            (1, 1, before.2 + 1, before.3 + cash.income.minor)
        );
        let staged: i64 = case.db.query_row("SELECT COUNT(*) FROM tax_amendment_proposal p JOIN tax_filing_unit u ON u.org_id=p.org_id AND u.id=?2 WHERE p.event_id=?1 AND u.superseded_by_id IS NULL",
            params![result["aggregateId"].as_str().ok_or("missing event")?,cash.filing_unit.as_str()], |r|r.get(0))?;
        assert_eq!(staged, i64::from(!combined));
        if !combined {
            assert_eq!((after.4.as_str(), after.5), ("BREACHED", Some(case.now)));
        }
    }
    Ok(())
}

#[tokio::test]
async fn invalid_cash_selection_has_no_effects() -> TestResult {
    let _host = PACK_TEST.lock().await;
    let mut case = Case::new(false, false).await?;
    let before = case.effects()?;
    let base = &case.cash;
    let mut foreign_tenant = case.ctx.clone();
    foreign_tenant.tenant_id = TenantId::generate();
    let mut foreign_org = case.ctx.clone();
    foreign_org.org_id = OrgId::generate();
    let mut viewer = case.ctx.clone();
    viewer.active_role_id = "unprivileged".into();
    for ctx in [foreign_tenant, foreign_org, viewer] {
        assert_eq!(case.book(&ctx, base).await.unwrap_err().status, 403);
        assert_eq!(case.effects()?, before);
    }
    let reject = async |cash: SelectedCash| -> TestResult {
        assert!(
            case.book(&case.ctx, &cash).await.is_err(),
            "accepted {cash:?}"
        );
        assert_eq!(case.effects()?, before);
        Ok(())
    };
    let changes: &[fn(&mut SelectedCash)] = &[
        |c| c.settlement_channel = "sbp".into(),
        |c| c.income.minor -= 1,
        |c| c.income.currency = CurrencyCode::USD,
        |c| c.bank_date = BusinessDate::parse("2026-04-03").unwrap(),
        |c| c.policy.rule_version_id = PrefixedUlid::generate("tax").unwrap(),
        |c| c.policy.pack_sha256 = "0".repeat(64),
        |c| c.policy.rule_snapshot_hash = "0".repeat(64),
        |c| c.policy.rate = RationalRate::new(22, 100).unwrap(),
        |c| c.policy.rounding = RoundingMode::Floor,
    ];
    for change in changes {
        let mut cash = base.clone();
        change(&mut cash);
        reject(cash).await?;
    }
    let mut sibling = base.clone();
    sibling.group = case.vat.id.clone();
    reject(sibling.clone()).await?;
    sibling.entry = statutory_entry(&case.vat);
    reject(sibling).await?;
    for kind in ["vat_advance_22", "CUSTOMER_SALE"] {
        let mut wrong_doc = base.clone();
        wrong_doc.document = DocumentId::generate();
        case.db.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision)
            SELECT ?1,org_id,created_at,?2,'OTHER',doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision FROM doc_header WHERE id=?3",
            params![wrong_doc.document.as_str(),kind,base.document.as_str()])?;
        reject(wrong_doc).await?;
    }
    // Each altered journal has only one discrepancy from a bookable cash entry.
    let org = &case.ctx.org_id;
    let doc = &case.cash.document;
    for (fault, cutoff, seal) in [
        ("book", 1, Some(0)),
        ("kind", 1, Some(0)),
        ("unsealed", 1, None),
        ("later seal", 1, Some(2)),
        ("later posting", -1, Some(-1)),
        ("non-cash", 1, Some(0)),
        ("gross", 1, Some(0)),
    ] {
        case.db.execute_batch("SAVEPOINT journal_source")?;
        let mut cash = case.cash.clone();
        let id = JournalEntryId::generate();
        let debit = if fault == "non-cash" {
            VAT_DR
        } else {
            CASH_VERSION
        };
        let accounts = [debit, RECEIVABLE_VERSION];
        let mut f = fixture(org, &id, doc, "2026-04-02", accounts, MAX_GL_MINOR);
        if fault == "gross" {
            f.amount -= 1;
        }
        f.statutory = fault != "book";
        let book = if f.statutory { "RSBU" } else { "MGMT" };
        let kind = if fault == "kind" {
            "settlement_clearing"
        } else {
            "regular"
        };
        let sql = f.sql()?;
        case.db
            .execute_batch(&sql.headers.replace("'regular'", &format!("'{kind}'")))?;
        case.db.execute_batch(&sql.lines)?;
        case.db.execute_batch(&sql.pairs)?;
        let (entry_id,group,posted):(String,String,i64) = case.db.query_row("SELECT id,posting_group_id,posted_at FROM fin_journal_entry WHERE org_id=?1 AND posting_group_id=(SELECT posting_group_id FROM fin_journal_entry WHERE org_id=?1 AND id=?2) AND book_code=?3",
            params![org.as_str(),id.as_str(),book],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
        cash.group = JournalEntryId::parse(&group)?;
        cash.entry = JournalEntryId::parse(&entry_id)?;
        case.now = posted + cutoff;
        if let Some(offset) = seal {
            let sealed_at = posted + offset;
            case.db.execute("INSERT INTO fin_entry_seal(org_id,entry_id,sealed_at,sealed_by) SELECT org_id,id,?2,'operator' FROM fin_journal_entry WHERE posting_group_id=?1",params![group,sealed_at])?;
        }
        assert_eq!(
            case.book(&case.ctx, &cash).await.expect_err(fault).detail,
            "expected one scoped record",
            "{fault}"
        );
        assert_eq!(case.effects()?, before, "{fault}");
        case.db
            .execute_batch("ROLLBACK TO journal_source; RELEASE journal_source")?;
    }
    let public = case
        .legacy(&case.cash.document, Some(&case.cash.entry))
        .await
        .unwrap_err();
    assert!(public.detail.contains("unknown field"));
    assert!(super::command_ability("tax.commit_selected_cash").is_none());
    case.db.execute("UPDATE tax_period_lock SET lock_status='FILED_LOCKED',locked_at_ms=?1 WHERE filing_unit_id=?2", params![case.now,case.cash.filing_unit.as_str()])?;
    assert_eq!(
        case.book(&case.ctx, &case.cash).await.unwrap_err().status,
        409
    );
    assert_eq!(case.effects()?, before);
    Ok(())
}

#[tokio::test]
async fn cash_replay_singleton_and_rollback() -> TestResult {
    let _host = PACK_TEST.lock().await;
    let mut case = Case::new(false, false).await?;
    let before = case.effects()?;
    case.now += 1;
    let other = provision(&case.db, &case.ctx, case.now).await?;
    let ambiguous = case.legacy(&case.cash.document, None).await.unwrap_err();
    assert_eq!(ambiguous.detail, "expected one scoped record");
    assert_eq!(case.effects()?, before);
    let first = case.book(&case.ctx, &case.cash).await?;
    let booked = case.effects()?;
    let replay = case.book(&case.ctx, &case.cash).await?;
    assert_eq!(first["aggregateId"], replay["aggregateId"]);
    let mut wrong = case.cash.clone();
    wrong.income.minor -= 1;
    assert!(case.book(&case.ctx, &wrong).await.is_err());
    wrong = case.cash.clone();
    wrong.filing_unit = other;
    assert_eq!(
        case.book(&case.ctx, &wrong).await.unwrap_err().detail,
        "cash already booked by another filing unit"
    );
    assert_eq!(case.effects()?, booked);
    case.db.execute_batch("ROLLBACK; BEGIN IMMEDIATE;")?;
    assert_eq!(case.effects()?, before);

    // Refuse the final YTD update after universal event and register insertion.
    case.db.execute_batch("CREATE TEMP TRIGGER fail_ytd BEFORE UPDATE ON tax_threshold_state WHEN NEW.tx_count=OLD.tx_count BEGIN SELECT RAISE(ABORT,'fail final threshold'); END;")?;
    let failure = case.book(&case.ctx, &case.cash).await.unwrap_err();
    assert!(failure.detail.contains("fail final threshold"));
    case.db.execute_batch("ROLLBACK; BEGIN IMMEDIATE;")?;
    assert_eq!(case.effects()?, before);
    let single = Case::new(true, false).await?;
    single.legacy(&single.cash.document, None).await?;
    assert_eq!(single.effects()?.0, 1);
    Ok(())
}

mod backdated_cash;
mod rounded_capture;
