//! Apply a signed reduction to its sealed shipment and remaining revenue schedule.
use super::{
    advance_reclassification::partial_pair_reversal,
    capture::statutory_entry,
    settlement::{document, unique},
    settlement_books::BookOperation,
    *,
};
use aifina_bridges::finbridge::{
    InvoiceBalance, Movement, PostingPlan, ScheduleReduction, ValidatedFact, VatEntry,
};
use aifina_core::{BusinessDate, Money, MoneyAllocation, TaxId};
use aifina_ledger::domain::settlement::PeriodLockState;
use aifina_pack_ru_connector::{ports::*, vat::dispatch_dto::RuVatDispatchPort};

fn balance(p: &PostingPlan) -> Result<&InvoiceBalance> {
    p.invoice_balance
        .as_ref()
        .ok_or_else(|| invalid("missing projected invoice residual"))
}
fn book(p: &PostingPlan) -> Result<&VatEntry> {
    p.vat_entry
        .as_ref()
        .filter(|v| v.kvo == "18")
        .ok_or_else(|| invalid("missing credit VAT"))
}
fn magnitude(f: &ValidatedFact) -> Result<Money> {
    let value = f.details().ledger_money().map_err(invalid)?;
    if value.minor < 0 {
        Money::zero(value.currency)
            .checked_sub(value)
            .map_err(invalid)
    } else {
        Ok(value)
    }
}

pub(super) struct CreditSource {
    unit: TaxId,
    shipment: TaxId,
    number: String,
    issue: BusinessDate,
    gross: Money,
    pub(super) recognized_expense: Money,
}

impl<D: JournalTx> FinBridgeStore<D> {
    pub(super) async fn prepare_credit(
        &mut self,
        ctx: &TenantCtx,
        f: &ValidatedFact,
        p: &mut PostingPlan,
        now: i64,
    ) -> Result<CreditSource> {
        let invoice = &balance(p)?.invoice_ref;
        let row = unique(
            self.rows(
                include_str!("../../../sql/finbridge/credit_shipment.sql"),
                [
                    invoice.as_str().into(),
                    p.vat_rule.pinned.pack_sha256.as_str().into(),
                    p.dimensions.buyer.as_str().into(),
                    f.details().money.currency.as_str().into(),
                    f.details().installation_ref.as_str().into(),
                    f.details().environment.as_str().into(),
                    f.details().seller_ref.as_str().into(),
                ],
            )
            .await?,
            "original credit shipment",
        )?;
        self.check_source_visibility(ctx, &row["entry"]).await?;
        if BusinessDate::parse(&row["day"]).map_err(invalid)? > f.details().economic_date {
            return Err(invalid("credit predates shipment"));
        }
        let mut recognized_expense = Money::zero(f.details().money.currency);
        // In a closed period the statutory correction uses other income/expense.
        // Release only the still-deferred part into that same open-period correction.
        if p.original_period
            .as_ref()
            .is_some_and(|v| v.state == PeriodLockState::HardClosed)
            && let Some(pending) = self.pending_schedule(invoice).await?
        {
            let net = magnitude(f)?
                .checked_sub(book(p)?.amount)
                .map_err(invalid)?;
            let sum = pending
                .values()
                .try_fold(Money::zero(net.currency), |s, m| s.checked_add(*m))
                .map_err(invalid)?;
            let amount = Money::new(net.minor.min(sum.minor), net.currency).map_err(invalid)?;
            recognized_expense = net.checked_sub(amount).map_err(invalid)?;
            let mut installments = BTreeMap::new();
            if amount.minor > 0 {
                let weights = pending.values().map(|m| m.minor).collect::<Vec<_>>();
                let shares =
                    MoneyAllocation::allocate_indexed(amount, &weights).map_err(invalid)?;
                installments.extend(pending.into_keys().zip(shares).filter(|(_, m)| m.minor > 0));
            }
            p.schedule_reduction = Some(ScheduleReduction {
                invoice_ref: invoice.clone(),
                installments,
            });
            if amount.minor > 0 {
                p.movements.push(Movement {
                    debit: "98.01",
                    credit: "91.01",
                    amount,
                    is_red_storno: false,
                });
            }
        }
        let gross = magnitude(f)?;
        let vat = book(p)?.amount;
        let doc = document(p)?;
        let issue = f.details().economic_date;
        let credit = unique(
            self.rows(
                include_str!("../../../sql/finbridge/credit_document.sql"),
                [
                    doc.as_str().into(),
                    issue.to_string().into(),
                    gross.currency.as_str().into(),
                    gross.checked_sub(vat).map_err(invalid)?.minor.into(),
                    vat.minor.into(),
                    now.into(),
                ],
            )
            .await?,
            "posted credit note",
        )?;
        if ctx.visible_direction_ids != "*"
            && credit.get("direction_id").is_some_and(|id| {
                !ctx.visible_direction_ids
                    .split(',')
                    .any(|allowed| allowed.trim() == id)
            })
        {
            return Err(ProblemDetails::from_code(
                "aifina.authz.access_denied",
                "credit document outside visible directions",
            )
            .with_status(403));
        }
        Ok(CreditSource {
            unit: TaxId::parse(&row["unit"]).map_err(invalid)?,
            shipment: TaxId::parse(&row["invoice"]).map_err(invalid)?,
            number: credit["number"].clone(),
            issue,
            gross,
            recognized_expense,
        })
    }

    pub(super) async fn credit_storno(
        &mut self,
        ctx: &TenantCtx,
        p: &PostingPlan,
        now: i64,
    ) -> Result<(SealedGroup, Vec<SealedGroup>)> {
        let mut groups = Vec::new();
        // Keep receivable gross primary, VAT next, then dated recognized revenue.
        let mut movements: Vec<_> = p.movements.iter().collect();
        movements.sort_by_key(|m| {
            if m.debit == "62.01" {
                0
            } else if m.credit == "68.02" {
                1
            } else {
                2
            }
        });
        for movement in movements {
            let mut remaining = Money::zero(movement.amount.currency)
                .checked_sub(movement.amount)
                .map_err(invalid)?;
            let rows = self
                .rows(
                    include_str!("../../../sql/finbridge/credit_storno_pairs.sql"),
                    [
                        balance(p)?.invoice_ref.as_str().into(),
                        movement.debit.into(),
                        movement.credit.into(),
                    ],
                )
                .await?;
            for row in rows {
                let take = remaining
                    .minor
                    .min(row["available"].parse().map_err(invalid)?);
                let delta = Money::new(-take, remaining.currency).map_err(invalid)?;
                let mut cmd = partial_pair_reversal(p, &row, delta, &book(p)?.quarter)?;
                if movement.credit == "90.01.1" && movement.debit == "98.01" {
                    cmd.tax_period_nu = Some(p.posting_date.to_string()[..7].into());
                }
                let key = format!("{}:credit:{}", p.source_fact_ref, groups.len());
                groups.push(self.db.reverse(ctx, cmd, &key, now).await?);
                remaining = remaining.checked_add(delta).map_err(invalid)?;
                if remaining.minor == 0 {
                    break;
                }
            }
            if remaining.minor != 0 {
                return Err(invalid("insufficient original posting for credit"));
            }
        }
        let mut iter = groups.into_iter();
        Ok((
            iter.next().ok_or_else(|| invalid("empty credit storno"))?,
            iter.collect(),
        ))
    }

    pub(super) async fn credit_balance(
        &mut self,
        f: &ValidatedFact,
        p: &PostingPlan,
    ) -> Result<()> {
        let b = balance(p)?;
        let gross = magnitude(f)?;
        let vat = book(p)?.amount;
        self.replace_balance(
            BalanceKind::Invoice,
            &b.invoice_ref,
            (
                b.gross.checked_add(gross).map_err(invalid)?,
                b.vat.checked_add(vat).map_err(invalid)?,
            ),
            (b.gross, b.vat),
        )
        .await?;
        if let Some(reduction) = &p.schedule_reduction {
            self.reduce_schedule(&p.source_fact_ref, reduction).await?;
            let pending = self
                .pending_schedule(&b.invoice_ref)
                .await?
                .ok_or_else(|| invalid("missing deferred invoice"))?;
            let remaining = pending
                .values()
                .try_fold(Money::zero(gross.currency), |s, v| s.checked_add(*v))
                .map_err(invalid)?;
            let recognized = b
                .gross
                .checked_sub(b.vat)
                .and_then(|n| n.checked_sub(remaining))
                .map_err(invalid)?;
            self.update_schedule(
                &b.invoice_ref,
                recognized,
                if remaining.minor > 0 {
                    "ACTIVE"
                } else if recognized.minor == 0 {
                    "CANCELLED_STORNO"
                } else {
                    "COMPLETED"
                },
            )
            .await?;
        }
        Ok(())
    }

    pub(super) async fn credit_register(
        &mut self,
        ctx: &TenantCtx,
        p: &PostingPlan,
        source: &CreditSource,
        primary: &SealedGroup,
        additional: &[SealedGroup],
        now: i64,
    ) -> Result<()> {
        let gross = source.gross;
        let doc = document(p)?;
        let vat = book(p)?.amount;
        let entry = statutory_entry(primary)?;
        self.write(
            include_str!("../../../sql/finbridge/credit_memo_item.sql"),
            [
                PrefixedUlid::generate("oit")
                    .map_err(invalid)?
                    .to_string()
                    .into(),
                doc.as_str().into(),
                entry.as_str().into(),
                gross.minor.into(),
                now.into(),
            ],
        )
        .await?;
        self.db
            .settlement_books(
                ctx,
                &SettlementRegister {
                    op: BookOperation::Credit {
                        unit: &source.unit,
                        shipment: &source.shipment,
                        number: &source.number,
                        date: source.issue,
                    },
                    shipment_event: None,
                    plan: p,
                    gross,
                    entry: if vat.minor > 0 {
                        statutory_entry(additional.first().unwrap_or(primary))?
                    } else {
                        entry
                    },
                },
                now,
            )
            .await
    }
}

impl SettlementRegister<'_> {
    pub(super) async fn ukd(
        &self,
        repo: &mut impl RuVatDispatchPort,
        unit: &TaxId,
        shipment: &TaxId,
        number: &str,
        date: BusinessDate,
        now: i64,
    ) -> Result<()> {
        let p = self.plan;
        let b = book(p)?;
        let (original, source) = repo
            .load_invoice_with_meta(shipment)
            .await?
            .ok_or_else(|| invalid("missing original shipment invoice"))?;
        if p.ukd_version != Some("5.02")
            || original.invoice_kind != RuVatInvoiceKind::ShipmentUpd1
            || source.filing_unit_id != *unit
            || original.counterparty_id != p.dimensions.buyer
        {
            return Err(invalid("wrong UKD source"));
        }
        let ukd = RuVatInvoice {
            id: TaxId::generate(),
            invoice_kind: RuVatInvoiceKind::Ukd502,
            number: number.into(),
            invoice_date: date,
            correction_date: Some(date),
            orig_vat_invoice_id: Some(original.id.clone()),
            tax_point_date_override: Some(original.invoice_date),
            net: self.gross.checked_sub(b.amount).map_err(invalid)?,
            vat: b.amount,
            gross: self.gross,
            created_at_ms: now,
            ..original
        };
        repo.insert_invoice(&ukd).await?;
        let row = RuVatPurchaseBookRow {
            id: TaxId::generate(),
            org_id: p.scope.org_id.clone(),
            filing_unit_id: unit.clone(),
            vat_period: b.quarter.clone(),
            sheet_kind: RuVatSheetKind::Main,
            supplement_no: 0,
            kvo_code: b.kvo.into(),
            vat_invoice_id: ukd.id,
            col_7a_shipment_sf_ref: None,
            seller_party_id: p.dimensions.buyer.clone(),
            accepted_on_date: p.posting_date,
            purchase_gross: self.gross,
            deductible_vat: b.amount,
            rnpt_trace_jcs: "[]".into(),
            source_entry_id: self.entry.clone(),
            allocation_key: self.reference().into(),
            corrects_row_id: None,
            created_at_ms: now,
        };
        repo.insert_purchase_book_row(&row).await?;
        repo.insert_book_line_rates(&[self.rate(
            "PURCHASE",
            &row.id,
            &source.vat_rate_code,
            b.amount,
            now,
        )?])
        .await
    }
}
