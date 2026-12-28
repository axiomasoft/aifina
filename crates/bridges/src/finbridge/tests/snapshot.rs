//! Test-only transaction view. Receipts and originals use the org/ref key of the real port.
use aifina_core::{
    BusinessDate, CurrencyCode, DateRange, DocumentId, Money, OrgId, PartyId, PrefixedUlid,
    ProblemDetails, RationalRate, RoundingMode, TenantId, UnitOfWork,
};
use aifina_ledger::domain::settlement::PeriodLockState;
use std::collections::BTreeMap;

use super::*;

pub(super) fn day(s: &str) -> BusinessDate {
    s.parse().unwrap()
}
pub(super) fn money(n: i64) -> Money {
    Money::new(n, CurrencyCode::RUB).unwrap()
}
pub(super) fn owner() -> AccountingScope {
    AccountingScope {
        tenant_id: TenantId::parse("ten_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
        org_id: donor().org_id,
    }
}
pub(super) fn rule(code: &str, num: i64, den: i64) -> VatRule {
    VatRule {
        pinned: aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate {
            rule_version_id: PrefixedUlid::parse("tax_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
            pack_sha256: jcs_sha256_hex(&json!("offline test policy")).unwrap(),
            rule_snapshot_hash: jcs_sha256_hex(&json!([code, num, den])).unwrap(),
            rate: RationalRate::new(num, den).unwrap(),
            rounding: RoundingMode::HalfUp,
        },
        hint_codes: vec![code.into()],
    }
}
pub(super) fn period(start: &str, end: &str, state: PeriodLockState) -> Period {
    Period {
        lock_epoch: 1,
        dates: DateRange::new(day(start), day(end)).unwrap(),
        state,
    }
}
pub(super) fn lot(reference: &str, gross: i64, vat: i64, rule: VatRule) -> LotBalance {
    LotBalance {
        payment_ref: reference.into(),
        gross: money(gross),
        vat: money(vat),
        rule,
    }
}
pub(super) fn invoice_balance(credit: &ValidatedFact, gross: i64, vat: i64) -> InvoiceBalance {
    InvoiceBalance {
        invoice_ref: credit.details().original_fact_ref.clone().unwrap(),
        gross: money(gross),
        vat: money(vat),
    }
}
pub(super) fn wire(index: usize) -> Value {
    serde_json::from_str(fixtures()[index][2]).unwrap()
}

pub(super) fn signed(index: usize, amount: &str, edit: impl FnOnce(&mut Value)) -> ValidatedFact {
    let mut body = wire(index);
    body["money"]["amount"] = json!(amount);
    edit(&mut body);
    validate(&donor(), &with_digest(body)).unwrap()
}

fn advance_key(a: &SettledAdvance) -> (String, BusinessDate, Option<String>) {
    (a.doc_no.clone(), a.doc_date, a.source_fact_ref.clone())
}

pub(super) struct Snapshot {
    pub scope: AccountingScope,
    pub state: PostingState,
    pub receipts: BTreeMap<(OrgId, String), AppliedReceipt>,
    pub originals: BTreeMap<(OrgId, String), OriginalEffect>,
    pub advances: BTreeMap<(String, BusinessDate, Option<String>), VatRule>,
}

impl Snapshot {
    pub(super) fn new(fact: &ValidatedFact, vat: VatRule) -> Self {
        let d = fact.details();
        let state = PostingState {
            dimensions: PostingDimensions {
                buyer: PartyId::parse("pty_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(),
                contract: d
                    .contract_ref
                    .as_ref()
                    .map(|_| PrefixedUlid::parse("cnt_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap()),
                legal_document: d
                    .external_legal_doc_id
                    .as_ref()
                    .map(|_| DocumentId::parse("doc_01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap()),
            },
            currency: CurrencyCode::RUB,
            vat,
            target_period: period("2026-04-01", "2026-06-30", PeriodLockState::Open),
            posting_date: d.economic_date,
            bank_credit_date: Some(day("2026-04-12")),
            simplified_tax: true,
            individual_buyer: false,
            use_reserve: true,
            discrepancy: None,
            lot: None,
        };
        let mut tx = Self {
            scope: owner(),
            state,
            receipts: BTreeMap::new(),
            originals: BTreeMap::new(),
            advances: BTreeMap::new(),
        };
        for a in &d.settled_advance_refs {
            tx.advances
                .insert(advance_key(a), rule("VAT_22_122", 22, 122));
        }
        tx
    }
    pub(super) fn insert_original(&mut self, fact: &ValidatedFact, effect: OriginalEffect) {
        self.originals.insert(
            (
                self.scope.org_id.clone(),
                fact.details().original_fact_ref.clone().unwrap(),
            ),
            effect,
        );
    }
    pub(super) fn plan(&self, fact: &ValidatedFact) -> PostingPlan {
        let decision = project(fact, self).unwrap();
        assert!(
            matches!(decision, ProjectionDecision::Planned(_)),
            "{decision:?}"
        );
        match decision {
            ProjectionDecision::Planned(plan) => *plan,
            _ => unreachable!(),
        }
    }
}

impl UnitOfWork for Snapshot {
    fn commit(self) -> Result<(), ProblemDetails> {
        unreachable!("read-only test view")
    }
    fn rollback(self) -> Result<(), ProblemDetails> {
        unreachable!("read-only test view")
    }
}
impl PostingReadPort for Snapshot {
    fn scope(&self) -> &AccountingScope {
        &self.scope
    }
    fn applied(&self, reference: &str) -> Result<Option<AppliedReceipt>, ProjectionError> {
        Ok(self
            .receipts
            .get(&(self.scope.org_id.clone(), reference.into()))
            .cloned())
    }
    fn original(&self, reference: &str) -> Result<Option<OriginalEffect>, ProjectionError> {
        Ok(self
            .originals
            .get(&(self.scope.org_id.clone(), reference.into()))
            .cloned())
    }
    fn advance_rule(&self, advance: &SettledAdvance) -> Result<Option<VatRule>, ProjectionError> {
        Ok(self.advances.get(&advance_key(advance)).cloned())
    }
    fn posting_state(&self, _: &ValidatedFact) -> Result<PostingState, ProjectionError> {
        Ok(self.state.clone())
    }
}
