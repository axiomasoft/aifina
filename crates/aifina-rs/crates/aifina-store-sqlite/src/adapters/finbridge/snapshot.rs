//! Read the scoped receipt, immutable policy and live balances after taking the claim.
use super::service::Service;
use super::*;
use aifina_bridges::finbridge::*;
use aifina_core::{BusinessDate, CurrencyCode, DateRange, DocumentId, PartyId, UnitOfWork};
use aifina_ledger::domain::settlement::{ContractLockKey, PeriodLockState};
type Read<T> = std::result::Result<T, ProjectionError>;

pub(super) struct Snapshot {
    owner: AccountingScope,
    pub(super) receipt: Option<AppliedReceipt>,
    pub original: Option<OriginalEffect>,
    pub state: Option<PostingState>,
    pub(super) missing_payment: bool,
    pub(super) discrepancy_source: Option<(String, DocumentId)>,
    advances: BTreeMap<(String, BusinessDate, Option<String>), VatRule>,
}
impl UnitOfWork for Snapshot {
    fn commit(self) -> Result<()> {
        Err(invalid("transaction belongs to command bus"))
    }
    fn rollback(self) -> Result<()> {
        Err(invalid("transaction belongs to command bus"))
    }
}
impl PostingReadPort for Snapshot {
    fn scope(&self) -> &AccountingScope {
        &self.owner
    }
    fn applied(&self, _: &str) -> Read<Option<AppliedReceipt>> {
        Ok(self.receipt.clone())
    }
    fn original(&self, _: &str) -> Read<Option<OriginalEffect>> {
        Ok(self.original.clone())
    }
    fn advance_rule(&self, a: &SettledAdvance) -> Read<Option<VatRule>> {
        Ok(self
            .advances
            .get(&(a.doc_no.clone(), a.doc_date, a.source_fact_ref.clone()))
            .cloned())
    }
    fn posting_state(&self, _: &ValidatedFact) -> Read<PostingState> {
        self.state
            .clone()
            .ok_or(ProjectionError::State("missing accounting snapshot"))
    }
}

impl<D: JournalTx> FinBridgeStore<D> {
    async fn alias(
        &mut self,
        system: &str,
        kind: &str,
        id: &str,
        date: BusinessDate,
    ) -> Result<String> {
        let rows = self
            .rows(
                include_str!("../../../sql/finbridge/resolve_identity.sql"),
                [
                    kind.into(),
                    id.into(),
                    date.to_utc_midnight_ms().map_err(invalid)?.into(),
                    system.into(),
                ],
            )
            .await?;
        let [one] = rows.as_slice() else {
            return Err(invalid(format!("missing or ambiguous dated {kind} link")));
        };
        Ok(one["internal_id"].clone())
    }
    pub(super) async fn period(&mut self, date: BusinessDate) -> Result<Period> {
        let month = &date.to_string()[..7];
        let sql = format!(
            "{}{}",
            include_str!("../../../sql/finbridge/posting_period.sql"),
            D::SHARE_ROW_LOCK
        );
        let rows = self.rows(&sql, [month.into()]).await?;
        let r = rows
            .first()
            .ok_or_else(|| invalid("missing statutory period epoch"))?;
        let start = BusinessDate::parse(&format!("{month}-01")).map_err(invalid)?;
        let end =
            BusinessDate::parse(&date.inner().last_of_month().to_string()).map_err(invalid)?;
        Ok(Period {
            lock_epoch: r["epoch"].parse().map_err(invalid)?,
            state: PeriodLockState::parse(&r["lock_status"])?,
            dates: DateRange::new(start, end).map_err(invalid)?,
        })
    }

    pub(super) async fn dated_vat_rule(
        &mut self,
        service: &Service,
        class: &str,
        date: BusinessDate,
        now: i64,
    ) -> Result<VatRule> {
        let candidates = service
            .vat_rules
            .get(class)
            .ok_or_else(|| invalid("unconfigured taxability class"))?;
        let mut matched = None;
        for (code, hints) in candidates {
            let rows = self
                .rows(
                    include_str!("../../../sql/finbridge/posting_rate.sql"),
                    [code.as_str().into(), date.to_string().into(), now.into()],
                )
                .await?;
            match rows.as_slice() {
                [] => continue,
                [r] if matched.is_none() => {
                    matched = Some(VatRule {
                        pinned: decode_rate(r, code, date)?,
                        hint_codes: hints.clone(),
                    })
                }
                _ => return Err(invalid("ambiguous signed VAT rule")),
            }
        }
        matched.ok_or_else(|| invalid("missing signed VAT rule"))
    }

    pub(super) async fn snapshot(
        &mut self,
        ctx: &TenantCtx,
        service: &Service,
        f: &ValidatedFact,
        now: i64,
    ) -> Result<Snapshot> {
        let d = f.details();
        let mut s = Snapshot {
            owner: self.scope.clone(),
            receipt: self.receipt(&d.source_fact_ref).await?,
            original: None,
            state: None,
            missing_payment: false,
            discrepancy_source: None,
            advances: BTreeMap::new(),
        };
        if s.receipt.is_some() {
            return Ok(s);
        }
        if let Some(parent) = &d.original_fact_ref {
            let Some(receipt) = self.receipt(parent).await? else {
                return Ok(s);
            };
            let rows=self.rows("SELECT f.fact_kind,CAST(g.effective_date AS TEXT) AS dated FROM finbridge_inbox_fact f JOIN fin_posting_group g ON g.org_id=f.org_id AND g.id=f.posting_group_id WHERE f.tenant_id=$1 AND f.org_id=$2 AND f.source_fact_ref=$3",[parent.as_str().into()]).await?;
            let r = rows
                .first()
                .ok_or_else(|| invalid("missing original posting"))?;
            let kind = serde_json::from_value(serde_json::Value::String(r["fact_kind"].clone()))
                .map_err(invalid)?;
            s.original = Some(match kind {
                FactType::InvoiceIssued => OriginalEffect::Invoice {
                    vat: receipt.vat_rule,
                    balance: self
                        .invoice_balance(parent)
                        .await?
                        .ok_or_else(|| invalid("missing invoice residual"))?,
                    pending_recognition: self.pending_schedule(parent).await?,
                    period: self
                        .period(BusinessDate::parse(&r["dated"]).map_err(invalid)?)
                        .await?,
                },
                FactType::AllocationApplied => OriginalEffect::Allocation(
                    self.lot_balance(BalanceKind::Allocation, parent)
                        .await?
                        .ok_or_else(|| invalid("missing allocation"))?,
                ),
                _ => OriginalEffect::Fact(kind),
            });
        } else if matches!(
            d.fact_type,
            FactType::RefundSucceeded | FactType::CreditNoteIssued | FactType::AllocationReversed
        ) {
            return Ok(s);
        }
        let date = d.economic_date;
        let buyer = PartyId::parse(
            &self
                .alias(
                    service.source.external_system(),
                    "counterparty",
                    &d.buyer_party_ref,
                    date,
                )
                .await?,
        )
        .map_err(invalid)?;
        let contract = match &d.contract_ref {
            Some(v) => Some(
                PrefixedUlid::parse_with_prefix(
                    "cnt",
                    &self
                        .alias(service.source.external_system(), "contract", v, date)
                        .await?,
                )
                .map_err(invalid)?,
            ),
            None => None,
        };
        let legal_document = match &d.external_legal_doc_id {
            Some(v) => Some(
                DocumentId::parse(
                    &self
                        .alias(service.source.external_system(), "document", v, date)
                        .await?,
                )
                .map_err(invalid)?,
            ),
            None => None,
        };
        if let Some(id) = &contract {
            self.db
                .serialize(&[ContractLockKey {
                    org_id: self.scope.org_id.clone(),
                    party_id: buyer.clone(),
                    contract_id: id.clone(),
                }
                .canonical_string()])
                .await?;
        }
        if let Some(parent) = &d.original_fact_ref {
            let matched = self
                .rows(
                    include_str!("../../../sql/finbridge/match_parent_dimensions.sql"),
                    [
                        parent.as_str().into(),
                        buyer.as_str().into(),
                        contract.as_ref().map_or("", |id| id.as_str()).into(),
                        d.money.currency.as_str().into(),
                    ],
                )
                .await?;
            if matched.is_empty() {
                return Err(invalid("original posting belongs to different dimensions"));
            }
        }
        let rows=self.rows("SELECT p.kind,o.functional_currency FROM party_party p JOIN core_organization o ON o.id=p.org_id WHERE (o.tenant_account_id=$1 OR (o.tenant_account_id IS NULL AND substr(o.id,5)=substr($1,5))) AND p.org_id=$2 AND p.id=$3 AND ($4='' OR EXISTS(SELECT 1 FROM cat_contract c WHERE c.org_id=p.org_id AND c.id=$4 AND c.party_id=p.id AND c.currency=$6)) AND ($5='' OR EXISTS(SELECT 1 FROM doc_header h WHERE h.org_id=p.org_id AND h.id=$5 AND h.party_id=p.id AND COALESCE(h.contract_id,'')=$4 AND h.currency=$6))",
            [buyer.as_str().into(),contract.as_ref().map_or("",|i|i.as_str()).into(),legal_document.as_ref().map_or("",|i|i.as_str()).into(),d.money.currency.as_str().into()]).await?;
        let r = rows
            .first()
            .ok_or_else(|| invalid("dimensions outside posting scope"))?;
        let currency = CurrencyCode::parse(&r["functional_currency"]).map_err(invalid)?;
        let mut posting_date = date;
        if d.fact_type == FactType::CreditNoteIssued
            && let Some(OriginalEffect::Invoice { period, .. }) = &s.original
            && period.state == PeriodLockState::HardClosed
        {
            // Period epochs in the live ledger are monthly. Skip all closed months,
            // including the rest of a closed quarter, under the same transaction.
            let earliest = date.max(period.dates.end().checked_add_days(1).map_err(invalid)?);
            let row = settlement::unique(
                self.rows(
                    include_str!("../../../sql/finbridge/credit_target_period.sql"),
                    [earliest.to_string()[..7].into()],
                )
                .await?,
                "open credit period",
            )?;
            posting_date = earliest
                .max(BusinessDate::parse(&format!("{}-01", row["period_id"])).map_err(invalid)?);
        }
        let target_period = self.period(posting_date).await?;
        let lot_ref = match d.fact_type {
            FactType::RefundSucceeded | FactType::ExposureOverRefund => {
                d.original_fact_ref.as_ref()
            }
            FactType::AllocationApplied | FactType::ExposureOverCapture => d
                .advance_payment_refs
                .first()
                .or(d.original_fact_ref.as_ref()),
            _ => None,
        };
        let lot = match lot_ref {
            Some(r) => self.lot_balance(BalanceKind::Lot, r).await?,
            None => None,
        };
        if matches!(
            d.fact_type,
            FactType::AllocationApplied | FactType::ExposureOverCapture
        ) && lot.is_none()
            && let Some(reference) = lot_ref
        {
            if self.receipt(reference).await?.is_some() {
                return Err(invalid("referenced fact has no advance lot"));
            }
            s.missing_payment = true;
            return Ok(s);
        }
        let vat = match (&s.original, &lot) {
            (Some(OriginalEffect::Allocation(l)), _) | (_, Some(l)) => l.rule.clone(),
            (Some(OriginalEffect::Invoice { vat, .. }), _) => vat.clone(),
            _ => {
                self.dated_vat_rule(service, &d.tax_context.taxability_class, date, now)
                    .await?
            }
        };
        let bank_sql = format!(
            "{}{}",
            include_str!("../../../sql/finbridge/settled_bank_entry.sql"),
            D::SHARE_ROW_LOCK
        );
        let bank = self
            .rows(
                &bank_sql,
                [
                    d.aggregate_ref.as_str().into(),
                    currency.as_str().into(),
                    d.ledger_money().map_err(invalid)?.minor.into(),
                ],
            )
            .await?;
        let settled = match bank.as_slice() {
            [] => None,
            [one] => Some(one),
            _ => return Err(invalid("ambiguous bank evidence")),
        };
        for a in &d.settled_advance_refs {
            let matches = self
                .rows(
                    include_str!("../../../sql/finbridge/settlement_advance.sql"),
                    [
                        a.source_fact_ref.as_deref().unwrap_or("").into(),
                        a.doc_no.as_str().into(),
                        a.doc_date.to_string().into(),
                        buyer.as_str().into(),
                        contract.as_ref().map_or("", |c| c.as_str()).into(),
                        d.money.currency.as_str().into(),
                    ],
                )
                .await?;
            if let [r] = matches.as_slice()
                && let Some(receipt) = self.receipt(&r["source_fact_ref"]).await?
            {
                s.advances.insert(
                    (a.doc_no.clone(), a.doc_date, a.source_fact_ref.clone()),
                    receipt.vat_rule,
                );
            }
        }
        let discrepancy = if d.fact_type == FactType::ExposureDiscrepancy {
            let (direction, key, doc) = self
                .discrepancy_source(f, &buyer, contract.as_ref(), ctx)
                .await?;
            if legal_document.as_ref().is_some_and(|id| id != &doc) {
                return Err(invalid("bank discrepancy document differs"));
            }
            s.discrepancy_source = Some((key, doc));
            Some(direction)
        } else {
            None
        };
        s.state = Some(PostingState {
            dimensions: PostingDimensions {
                buyer,
                contract,
                legal_document,
            },
            currency,
            vat,
            target_period,
            posting_date,
            lot,
            bank_credit_date: settled
                .filter(|r| r["side"] == "credit")
                .map(|r| BusinessDate::parse(&r["day"]))
                .transpose()
                .map_err(invalid)?,
            simplified_tax: service.simplified_tax,
            individual_buyer: r["kind"] == "person",
            use_reserve: false,
            discrepancy,
        });
        Ok(s)
    }
}

pub(super) fn decode_rate(
    r: &Row,
    code: &str,
    date: BusinessDate,
) -> Result<aifina_ledger::domain::periods::statutory_policy::PinnedTaxRate> {
    let row = (
        r["id"].clone(),
        r["num"].parse().map_err(invalid)?,
        r["den"].parse().map_err(invalid)?,
        r["rounding_mode"].clone(),
        r["content_sha256"].clone(),
        r["rule_key"].clone(),
        r["since"].clone(),
        r.get("until").cloned(),
    );
    aifina_ledger::adapters::periods::storage::decode_tax_rate(Some(row), code, date)
}
