//! Exercise the transaction-bound VAT register against real signed rules and settlement history.
use super::*;
use crate::adapters::ru_vat;
use aifina_bridges::finbridge::{AppliedReceipt, VatRule};
use aifina_ledger::adapters::periods::storage::decode_tax_rate;
use aifina_pack_ru_connector::vat::rounded_advance::{RegisteredAdvance, RoundedAdvanceCapture};
use fixtures::{BUYER_CONTRACT, BUYER_PARTY};
mod clearing;
mod rejections;

const DATE: &str = "2026-04-02";
const AR: &str = "acv_01J00000000000000000000071";
const REVENUE: &str = "acv_01J00000000000000000000072";

fn signed_cent(org: &OrgId) -> TestResult<ValidatedFact> {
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
    let mut wire: Value = serde_json::from_str(CAPTURE.lines().nth(1).unwrap())?;
    wire["money"]["amount"] = json!("0.01");
    wire.as_object_mut().unwrap().remove("digest");
    wire["digest"] = json!(format!("sha256:{}", jcs_sha256_hex(&wire)?));
    Ok(FactValidator::new()?.validate(&source, &canonicalize_jcs_bytes(&wire)?, CENT_SIGNATURE)?)
}

// Signature over the complete donor fixture with amount 0.01 and its recomputed digest.
const CENT_SIGNATURE: &str = "ed25519;kid=billing;sig=SPJ4uxvAaTqIvXI5X8aPT_7-JfZCGp3DqDnYRu9Jv48ahGJVQabheqBulPReEyXMQknFkv8emBkx64fHadoHCg";

struct Capture {
    case: Case,
    fact: ValidatedFact,
    receipt: AppliedReceipt,
    doc: DocumentId,
    item: PrefixedUlid,
    cash: SealedGroup,
}

fn document(
    case: &Case,
    kind: &str,
    number: &str,
    amount: i64,
    vat: i64,
) -> TestResult<DocumentId> {
    let id = DocumentId::generate();
    case.db.execute("INSERT INTO doc_header(id,org_id,created_at,doc_type,number,doc_date,economic_date,status,currency,total_minor,total_tax_minor,origin,ext,posted_at,posted_by,draft_revision,party_id,contract_id)
        VALUES(?1,?2,1,?3,?4,1,?5,'POSTED','RUB',?6,?7,'manual','{}',1,'operator',1,?8,?9)",
        params![id.as_str(),case.ctx.org_id.as_str(),kind,number,DATE,amount,vat,BUYER_PARTY,BUYER_CONTRACT])?;
    Ok(id)
}

async fn journal(
    case: &Case,
    doc: &DocumentId,
    accounts: [&str; 2],
    amount: i64,
    key: &str,
) -> TestResult<SealedGroup> {
    post(
        &case.db,
        &case.ctx,
        journal_group(case, doc, accounts, amount)?,
        key,
        case.now,
    )
    .await
}

fn journal_group(
    case: &Case,
    doc: &DocumentId,
    accounts: [&str; 2],
    amount: i64,
) -> TestResult<PostingGroup> {
    let entry = JournalEntryId::generate();
    let mut group = fixture(&case.ctx.org_id, &entry, doc, DATE, accounts, amount).posting()?;
    for book in &mut group.entries {
        for line in &mut book.lines {
            line.leg.hot_slots.party_id = Some(PartyId::parse(BUYER_PARTY)?);
            line.leg.hot_slots.contract_id = Some(BUYER_CONTRACT.parse()?);
        }
    }
    Ok(group)
}

fn item(
    case: &Case,
    kind: &str,
    doc: &DocumentId,
    entry: &JournalEntryId,
    gross: i64,
    vat: i64,
    vat_entry: Option<&JournalEntryId>,
) -> TestResult<PrefixedUlid> {
    let id = PrefixedUlid::generate("oit")?;
    case.db.execute("INSERT INTO fin_open_item(id,org_id,book_code,item_kind,party_id,contract_id,source_document_id,
        source_entry_id,vat_entry_id,economic_date,currency,orig_amount_minor,open_amount_minor,orig_bu_base_minor,open_bu_base_minor,
        orig_nu_base_minor,open_nu_base_minor,orig_vat_minor,open_vat_minor,vat_rate_num,vat_rate_den,vat_rounding_mode,vat_subaccount_code,created_at,updated_at)
        VALUES(?1,?2,'RSBU',?3,?4,?5,?6,?7,?8,?9,'RUB',?10,?10,?10,?10,?10,?10,?11,?11,22,122,'HALF_UP',?12,1,1)",
        params![id.as_str(),case.ctx.org_id.as_str(),kind,BUYER_PARTY,BUYER_CONTRACT,doc.as_str(),entry.as_str(),
            vat_entry.map(JournalEntryId::as_str),DATE,gross,vat,(kind=="AR_ADVANCE").then_some("76.АВ")])?;
    Ok(id)
}

impl Capture {
    async fn new() -> TestResult<Self> {
        Self::with_cash("vat_advance_22", CASH_VERSION, true, true).await
    }

    async fn with_cash(
        doc_type: &str,
        debit: &str,
        signed_ref: bool,
        seal: bool,
    ) -> TestResult<Self> {
        let case = Case::new(true, false).await?;
        let org = &case.ctx.org_id;
        let fact = signed_cent(org)?;
        let f = fact.details();
        let db = &case.db;
        let doc = document(&case, doc_type, "ADV-1", 1, 0)?;
        for (kind, external, internal) in [
            (
                "document",
                f.external_legal_doc_id.as_deref().unwrap(),
                doc.as_str(),
            ),
            (
                "contract",
                f.contract_ref.as_deref().unwrap(),
                BUYER_CONTRACT,
            ),
            ("counterparty", &f.buyer_party_ref, BUYER_PARTY),
        ] {
            db.execute("INSERT INTO ext_identity_link(id,org_id,created_at,external_system,external_id,entity_kind,internal_id)
                VALUES(?1,?2,0,'SUBLEDGER',?3,?4,?5)",params![PrefixedUlid::generate("ext")?.as_str(),org.as_str(),external,kind,internal])?;
        }
        let accounts =
            aifina_testkit::journal_fixture::cash_and_receivable_accounts(org.as_str(), "RUB");
        db.execute_batch(
            &accounts
                .replace("000051", "000071")
                .replace("000062", "000072")
                .replace("'51'", "'62.01'")
                .replace("'62'", "'90.01.1'"),
        )?;
        if !seal {
            db.execute_batch("CREATE TEMP TRIGGER before_seal BEFORE INSERT ON fin_entry_seal BEGIN SELECT RAISE(IGNORE); END;")?;
        }
        let cash = journal(
            &case,
            &doc,
            [debit, RECEIVABLE_VERSION],
            1,
            if signed_ref {
                &f.source_fact_ref
            } else {
                "different-payment"
            },
        )
        .await?;
        let pos = item(
            &case,
            "AR_ADVANCE",
            &doc,
            &statutory_entry(&cash),
            1,
            0,
            None,
        )?;
        let rate=db.query_row("SELECT r.id,r.rate_num,r.rate_den,r.rounding_mode,p.content_sha256,r.rule_key,r.valid_from,r.valid_to
            FROM tax_rule r JOIN tax_pack_install p ON p.org_id=r.org_id AND p.id=r.pack_install_id WHERE r.id=?1",
            [case.cash.policy.rule_version_id.as_str()],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?,r.get(7)?)))?;
        let receipt = AppliedReceipt {
            economic_digest: fact.economic_content_sha256().into(),
            vat_rule: VatRule {
                pinned: decode_tax_rate(Some(rate), "ru.vat.22_122.advance", f.economic_date)?,
                hint_codes: vec!["VAT_22_122".into()],
            },
            advance_vat_hints: Default::default(),
        };
        Ok(Self {
            case,
            fact,
            receipt,
            doc,
            item: pos,
            cash,
        })
    }
    fn capture<'a>(&'a self, entry: &'a JournalEntryId) -> RoundedAdvanceCapture<'a> {
        RoundedAdvanceCapture {
            fact: &self.fact,
            receipt: &self.receipt,
            unit: &self.case.cash.filing_unit,
            item: &self.item,
            group: &self.cash.id,
            entry,
        }
    }
    async fn open(&self) -> TestResult<RegisteredAdvance> {
        let entry = statutory_entry(&self.cash);
        Ok(ru_vat::register_rounded_advance(
            &self.case.db,
            &self.case.ctx,
            &self.capture(&entry),
            self.case.now,
        )
        .await?)
    }
    fn count(&self, table: &str) -> i64 {
        self.case
            .db
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }
    fn balances(&self) -> TestResult<(i64, i64)> {
        Ok(self.case.db.query_row(
            "SELECT open_amount_minor,open_vat_minor FROM fin_open_item WHERE id=?1",
            [self.item.as_str()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?)
    }
}

#[tokio::test]
async fn rounded_cash_income_replays_from_the_committed_quote() -> TestResult {
    let _host = PACK_TEST.lock().await;
    let c = Capture::new().await?;
    let case = &c.case;
    let selected = SelectedCash {
        document: c.doc.clone(),
        entry: statutory_entry(&c.cash),
        group: c.cash.id.clone(),
        income: c.fact.details().ledger_money()?,
        ..case.cash.clone()
    };
    let first = case.book(&case.ctx, &selected).await?;
    let effects = case.effects()?;
    assert_eq!(
        case.book(&case.ctx, &selected).await?["aggregateId"],
        first["aggregateId"]
    );
    assert_eq!(case.effects()?, effects);
    assert_eq!(effects.0, 1);
    assert_eq!(c.count("tax_ledger_entry"), 0);
    Ok(())
}

#[tokio::test]
async fn authenticated_cent_keeps_policy_without_tax_movement() -> TestResult {
    let _host = PACK_TEST.lock().await;
    let c = Capture::new().await?;
    let db = &c.case.db;
    let groups = c.count("fin_posting_group");
    let registered = c.open().await?;
    assert_eq!(registered, c.open().await?);
    assert_eq!(registered.source_entry_id, statutory_entry(&c.cash));
    assert_eq!(c.balances()?, (1, 0));
    for (table, n) in [
        ("ru_vat_invoice", 1),
        ("ru_vat_advance_ledger", 1),
        ("ru_vat_sales_book", 1),
        ("ru_vat_book_line_rate", 1),
        ("tax_event", 1),
        ("tax_ledger_entry", 0),
        ("tax_entry_tag", 0),
        ("ru_vat_deduction_cap", 0),
        ("fin_posting_group", groups),
    ] {
        assert_eq!(c.count(table), n, "{table}");
    }
    let snapshot:String=db.query_row("SELECT context_snapshot_jcs FROM tax_event WHERE id=?1 AND taxability_reason='TAXABLE' AND event_status='COMMITTED'",[registered.tax_event_id.as_str()],|r|r.get(0))?;
    let (rules, q) = aifina_tax::adapters::events::read_committed_quote(&snapshot)?;
    assert_eq!(q.legs.len(), 1);
    let r = &rules[&q.legs[0].rule_id];
    assert_eq!(
        (r.rate_num, r.rate_den, r.rounding_mode),
        (22, 122, RoundingMode::HalfUp)
    );
    assert_eq!(
        (
            q.legs[0].base.minor,
            q.legs[0].tax.minor,
            q.legs[0].reporting_tax.minor
        ),
        (1, 0, 0)
    );
    assert_eq!(db.query_row("SELECT COUNT(*) FROM ru_vat_sales_book WHERE kvo_code='02' AND base_22_minor=1 AND vat_22_minor=0 AND source_entry_id=?1",
        [registered.source_entry_id.as_str()],|r|r.get::<_,i64>(0))?,1);
    // A later effective release cannot be substituted for the historical capture.
    db.execute(
        "UPDATE tax_pack_install SET status='SUPERSEDED' WHERE content_sha256=?1",
        [&c.receipt.vat_rule.pinned.pack_sha256],
    )?;
    assert_eq!(registered, c.open().await?);
    Ok(())
}
