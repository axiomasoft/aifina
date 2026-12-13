//! Typed payment inputs and reconstruction from the directory selected for this transaction.
use super::{
    order_58n_builder::{BudgetPaymentOrder, PaymentHeader},
    order_58n_loader::{BudgetFields, PaymentRules, invalid},
};
use aifina_core::{Money, PaymentId, ProblemDetails};
pub use aifina_pack_ru_wasm::bank::budget_requisites::Instruction;
use aifina_pack_ru_wasm::bank::order_58n_builder::PaymentHeader as Header;
use aifina_ports::ValidatedPaymentOrder58n;
use serde::{Deserialize, Serialize};

/// Actual payer of a third-party unified payment.
#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActualPayer {
    /// Tax identifier.
    pub actual_payer_inn: String,
    /// Zero for a unified payment.
    pub actual_payer_kpp: String,
    /// Full name as printed in the purpose.
    pub actual_payer_name: String,
}

impl PaymentRules {
    /// Compose an order from payer inputs and authenticated pack data.
    pub fn build_budget(
        &self,
        h: PaymentHeader,
        request: Instruction<'_>,
    ) -> Result<BudgetPaymentOrder, ProblemDetails> {
        let d = self
            .0
            .build_budget(
                Header {
                    order_id: h.id.as_str().into(),
                    number: h.number,
                    date_iso: h.date.to_string(),
                    account: h.account,
                    bic: h.bic,
                    amount_minor: h.amount.minor,
                    currency: h.amount.currency.as_str().into(),
                    vat_code: h.vat_code,
                    priority_58n: h.priority,
                },
                request,
            )
            .map_err(|e| invalid(&e.detail))?;
        let f = d.fields;
        let mut draft = BudgetPaymentOrder {
            kind: d.kind,
            order: ValidatedPaymentOrder58n {
                order_id: h.id.as_prefixed().clone(),
                document_number: d.document_number,
                document_date: h.date,
                payer_account20: d.payer_account20,
                payee_account20: d.payee_account20,
                payee_bik9: d.payee_bik9,
                payee_inn: d.payee_inn,
                payee_name: d.payee_name,
                amount: h.amount,
                vat_code: d.vat_code,
                purpose: d.purpose,
                priority_58n: d.priority_58n,
            },
            payer_bic: d.payer_bic,
            payee_bank_account: d.payee_bank_account,
            payee_kpp: d.payee_kpp,
            fields: BudgetFields {
                status: f.status,
                payer_kpp: f.payer_kpp,
                kbk: f.kbk,
                municipality: f.municipality,
                basis: f.basis,
                period: f.period,
                document: f.document,
                date: f.date,
                uin: f.uin,
                purpose: f.purpose,
            },
            primary_court_order_id: matches!(
                request,
                Instruction::Other("0", _) | Instruction::Garnishment("0", _, _, _)
            )
            .then_some(h.id),
            third_party_payer_jcs: None,
            income_code: None,
            garnished: None,
        };
        match request {
            Instruction::ThirdParty(inn, kpp, name) => {
                draft.third_party_payer_jcs = Some(ActualPayer {
                    actual_payer_inn: inn.into(),
                    actual_payer_kpp: kpp.into(),
                    actual_payer_name: name.into(),
                })
            }
            Instruction::Garnishment(_, code, n, _) => {
                draft.income_code = Some(code.into());
                draft.garnished =
                    Some(Money::new(n, h.amount.currency).map_err(|_| invalid("withholding"))?);
            }
            _ => {}
        }
        Ok(draft)
    }

    /// Recompute all controlled fields. No directory or exception flags come from the form.
    pub fn validate_budget(&self, d: &BudgetPaymentOrder) -> Result<(), ProblemDetails> {
        use Instruction::*;
        let o = &d.order;
        let uin = &d.fields.uin;
        let request = match d.kind.as_str() {
            "BUDGET_ENP_58N" => Enp,
            "BUDGET_THIRD_PARTY_ENP" => {
                let a = d
                    .third_party_payer_jcs
                    .as_ref()
                    .ok_or_else(|| invalid("missing actual payer"))?;
                ThirdParty(
                    &a.actual_payer_inn,
                    &a.actual_payer_kpp,
                    &a.actual_payer_name,
                )
            }
            "BUDGET_SFR_TRAUMA_6911" => SocialFund,
            "BUDGET_OTHER_UIN" => Other(uin, &o.purpose),
            "FSSP_GARNISHMENT" => {
                let amount = d.garnished.ok_or_else(|| invalid("missing withholding"))?;
                let prefix = self.vzs(amount)?;
                let body = o
                    .purpose
                    .strip_prefix(&prefix)
                    .ok_or_else(|| invalid("withholding prefix"))?;
                Garnishment(
                    uin,
                    d.income_code
                        .as_deref()
                        .ok_or_else(|| invalid("missing income code"))?,
                    amount.minor,
                    body,
                )
            }
            _ => return Err(invalid("unsupported payment kind")),
        };
        let expected = self.build_budget(
            PaymentHeader {
                id: PaymentId::parse(o.order_id.as_str()).map_err(|_| invalid("payment id"))?,
                number: o.document_number.clone(),
                date: o.document_date,
                account: o.payer_account20.clone(),
                bic: d.payer_bic.clone(),
                amount: o.amount,
                vat_code: o.vat_code.clone(),
                priority: o.priority_58n,
            },
            request,
        )?;
        if *d != expected {
            return Err(invalid("inconsistent budget requisites"));
        }
        Ok(())
    }
}
