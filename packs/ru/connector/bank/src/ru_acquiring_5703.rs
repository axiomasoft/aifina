//! Settlement of funds in transit and recognition of commission under 425-ФЗ.
use aifina_core::{BusinessDate, CurrencyCode, Money, ProblemDetails, TenantCtx};
use aifina_ports::AcquiringSlip;
use aifina_tax::{
    application::engine::TaxEngine,
    domain::{entry_kind::EntryKind, quote::Quote},
    ports::contracts::TaxContext,
};
use aifina_treasury::acquiring::{
    posting_service::{AcquiringPostingService, CashBasisSplitEvent, Posting, SettlementPosting},
    slip_net,
};

/// RU settlement policy. The fee source document carries the taxable (VAT-exclusive)
/// fee basis. The quoted tax and that basis must exactly reconstruct the withheld fee.
pub struct RuAcquiringPostingService<'a, E> {
    /// Authenticated read-only tax quote facade.
    pub tax_engine: &'a E,
    /// Filing unit and fee document for this slip (unnecessary for an exempt transfer).
    pub fee_document: Option<&'a TaxContext>,
}

fn invalid(message: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.bank.invalid_acquiring_fee", message.to_string())
        .with_status(422)
}

impl<E: TaxEngine> AcquiringPostingService for RuAcquiringPostingService<'_, E> {
    async fn settlement(
        &self,
        ctx: &TenantCtx,
        date: BusinessDate,
        slip: &AcquiringSlip,
    ) -> Result<SettlementPosting, ProblemDetails> {
        let quote = if slip.is_sbp || slip.fee_amount.minor == 0 {
            None
        } else {
            let input = self
                .fee_document
                .ok_or_else(|| invalid("missing fee tax context"))?;
            Some(self.tax_engine.quote(ctx, input).await?)
        };
        settlement(date, slip, quote.as_ref())
    }
}

pub(crate) fn settlement(
    date: BusinessDate,
    slip: &AcquiringSlip,
    quote: Option<&Quote>,
) -> Result<SettlementPosting, ProblemDetails> {
    let net = slip_net(slip).map_err(invalid)?;
    let fee = slip.fee_amount;
    let zero = Money::zero(fee.currency);
    if net.currency != CurrencyCode::RUB {
        return Err(invalid("expected ruble settlement"));
    }
    let vat = if slip.is_sbp || fee == zero {
        zero
    } else {
        let q = quote.ok_or_else(|| invalid("missing fee quote"))?;
        let mut vat = zero;
        let mut basis = zero;
        for leg in q
            .legs
            .iter()
            .filter(|l| l.entry_kind == EntryKind::TaxInput)
        {
            if leg.base.minor < 0 || leg.tax.minor < 0 {
                return Err(invalid("negative input VAT basis or tax"));
            }
            vat = vat.checked_add(leg.tax).map_err(invalid)?;
            basis = basis.checked_add(leg.base).map_err(invalid)?;
        }
        if basis != q.basis.amount || basis.checked_add(vat).map_err(invalid)? != fee {
            return Err(invalid(
                "quoted fee basis and input VAT differ from settlement fee",
            ));
        }
        vat
    };
    let expense = fee.checked_sub(vat).map_err(invalid)?;
    let entries = [("51", net), ("91.02", expense), ("19.04", vat)]
        .into_iter()
        .filter(|(_, amount)| amount.minor > 0)
        .map(|(debit, amount)| Posting {
            debit,
            credit: "57.03",
            amount,
        })
        .collect();
    Ok(SettlementPosting {
        entries,
        cash_basis: CashBasisSplitEvent {
            settlement_date: date,
            gross_income: slip.gross_amount,
            withheld_fee: fee,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::{TaxId, WireMoney, canonicalize_jcs_string};
    use aifina_tax::domain::quote::{Basis, Rule, quote};
    use std::collections::BTreeMap;

    use aifina_ports::{
        BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest,
        SemanticQuery,
    };
    use aifina_tax::application::engine::UniversalTaxEngine;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct FeeDocument<'a> {
        owner: &'a TenantCtx,
        input: &'a TaxContext,
        quote: Quote,
        reads: AtomicUsize,
    }

    impl SemanticQuery for FeeDocument<'_> {
        fn execute<'a>(
            &'a self,
            ctx: &'a TenantCtx,
            request: QueryRequest,
        ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
            Box::pin(async move {
                assert_eq!(ctx, self.owner);
                assert_eq!(request.view_key, "tax.quote");
                assert_eq!(
                    request.filters,
                    serde_json::to_value(self.input).map_err(invalid)?
                );
                self.reads.fetch_add(1, Ordering::Relaxed);
                Ok(QueryPage {
                    data: serde_json::to_value(&self.quote).map_err(invalid)?,
                    next_cursor: None,
                })
            })
        }
    }

    impl CommandBus for FeeDocument<'_> {
        fn dispatch<'a>(
            &'a self,
            _: &'a TenantCtx,
            _: CommandEnvelope,
        ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
            Box::pin(async { Err(invalid("settlement calculation attempted a write")) })
        }
    }

    #[tokio::test]
    async fn acquiring_ru_5703_vat22_vs_sbp_exempt_smoke() -> Result<(), Box<dyn std::error::Error>>
    {
        let rub = |n| Money::new(n, CurrencyCode::RUB);
        let date = BusinessDate::parse("2026-04-15")?;
        let rules: Vec<Rule> =
            serde_json::from_slice(include_bytes!("../../../atcp/rules/rules.json"))?;
        let rule = rules
            .into_iter()
            .find(|r| {
                r.entry_kind == EntryKind::TaxInput
                    && r.valid_from <= date
                    && r.valid_to.is_none_or(|d| d > date)
            })
            .ok_or("missing input VAT rule")?;
        let fee_base = rub(150_000)?;
        let basis = Basis {
            amount: fee_base,
            reporting_amount: fee_base,
            exponent: 2,
            reporting_exponent: 2,
        };
        let facts = BTreeMap::from([
            ("doc_type".into(), "vat_purchase_22".to_owned().into()),
            ("base_minor".into(), fee_base.minor.into()),
        ]);
        let tax = quote(
            basis,
            date,
            &BTreeMap::from([(TaxId::from_parts(1, 0, 1), rule)]),
            &facts,
            || || false,
        )?;
        let owner = TenantCtx {
            tenant_id: aifina_core::TenantId::from_parts(1, 0, 1),
            org_id: aifina_core::OrgId::from_parts(1, 0, 1),
            actor_id: aifina_core::ActorId::from_parts(1, 0, 1),
            actor_kind: aifina_core::ActorKind::Human,
            session_id: aifina_core::SessionId::from_parts(1, 0, 1),
            correlation_id: aifina_core::CommandReceiptId::from_parts(1, 0, 1),
            active_role_id: "accountant".into(),
            policy_epoch: 1,
            staff_epoch: 1,
            visible_direction_ids: String::new(),
            read_sensitive: false,
        };
        let input = TaxContext {
            filing_unit_id: TaxId::from_parts(1, 0, 1),
            source_doc_id: aifina_core::DocumentId::from_parts(1, 0, 1),
        };
        let document = FeeDocument {
            owner: &owner,
            input: &input,
            quote: tax,
            reads: AtomicUsize::new(0),
        };
        let engine = UniversalTaxEngine {
            commands: &document,
            queries: &document,
        };
        let service = RuAcquiringPostingService {
            tax_engine: &engine,
            fee_document: Some(&input),
        };
        let card = AcquiringSlip {
            slip_id: "card".into(),
            gross_amount: rub(10_000_000)?,
            fee_amount: rub(183_000)?,
            vat_rate_nano: 0,
            is_sbp: false,
        };
        let card_posting = service.settlement(&owner, date, &card).await?;
        let sbp = AcquiringSlip {
            slip_id: "transfer".into(),
            gross_amount: rub(5_000_000)?,
            fee_amount: rub(20_000)?,
            vat_rate_nano: 0,
            is_sbp: true,
        };
        let sbp_posting = service.settlement(&owner, date, &sbp).await?;
        assert_eq!(document.reads.load(Ordering::Relaxed), 1);
        let entries = |p: &SettlementPosting| {
            p.entries
                .iter()
                .map(|l| (l.debit, l.credit, l.amount.minor))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            entries(&card_posting),
            [
                ("51", "57.03", 9_817_000),
                ("91.02", "57.03", 150_000),
                ("19.04", "57.03", 33_000)
            ]
        );
        assert_eq!(
            entries(&sbp_posting),
            [("51", "57.03", 4_980_000), ("91.02", "57.03", 20_000)]
        );
        assert_eq!(
            canonicalize_jcs_string(&card_posting.cash_basis)?,
            r#"{"grossIncome":{"currency":"RUB","minor":"10000000"},"settlementDate":"2026-04-15","withheldFee":{"currency":"RUB","minor":"183000"}}"#
        );
        assert_eq!(card_posting.cash_basis.withheld_fee, card.fee_amount);
        assert_eq!(sbp_posting.cash_basis.withheld_fee, sbp.fee_amount);
        let gross = card_posting
            .cash_basis
            .gross_income
            .checked_add(sbp_posting.cash_basis.gross_income)?;
        assert_eq!(
            canonicalize_jcs_string(&WireMoney::from(gross))?,
            r#"{"currency":"RUB","minor":"15000000"}"#
        );
        assert!(settlement(date, &card, None).is_err());
        assert!(
            settlement(
                date,
                &AcquiringSlip {
                    fee_amount: rub(20_000)?,
                    ..card
                },
                Some(&document.quote)
            )
            .is_err()
        );
        Ok(())
    }
}
