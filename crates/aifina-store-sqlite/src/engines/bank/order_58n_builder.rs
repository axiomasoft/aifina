//! Build and validate budget drafts before projecting them onto the bank port.
use aifina_core::{BusinessDate, Money, PaymentId, ProblemDetails};
use aifina_ports::ValidatedPaymentOrder58n;
use serde::{Deserialize, Serialize};

use crate::engines::bank::{
    budget_requisites::{ActualPayer, Instruction},
    order_58n_loader::{BudgetFields, PaymentRules, invalid},
};

/// Payer-controlled details. The pack supplies the recipient and tax boxes.
pub struct PaymentHeader {
    /// Stable draft identifier.
    pub id: PaymentId,
    /// Number assigned by the payer.
    pub number: String,
    /// Issue date.
    pub date: BusinessDate,
    /// Customer account to debit after signing at the bank.
    pub account: String,
    /// Bank routing code for checking the payer account.
    pub bic: String,
    /// Exact payment amount.
    pub amount: Money,
    /// VAT treatment.
    pub vat_code: String,
    /// Payment queue priority.
    pub priority: u8,
}

/// Complete form including the bank port projection and budget-only boxes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetPaymentOrder {
    /// Catalog payment kind.
    pub kind: String,
    /// Fields shared with all draft uploads.
    #[serde(flatten)]
    pub order: ValidatedPaymentOrder58n,
    /// Payer bank routing code.
    pub payer_bic: String,
    /// Recipient bank account from the treasury directory.
    #[serde(rename = "15")]
    pub payee_bank_account: String,
    /// Recipient registration code.
    #[serde(rename = "103")]
    pub payee_kpp: String,
    /// Additional budget requisites.
    #[serde(flatten)]
    pub fields: BudgetFields,
    /// Structured actual payer for third-party unified payments only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub third_party_payer_jcs: Option<ActualPayer>,
    /// Signed primary-court exception, scoped to this payment only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_court_order_id: Option<PaymentId>,
    /// Income type for a garnished payment.
    #[serde(rename = "20", skip_serializing_if = "Option::is_none")]
    pub income_code: Option<String>,
    /// Exact withholding in the payment currency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub garnished: Option<Money>,
}

impl PaymentRules {
    /// Build a unified budget draft using only payer details and this catalog.
    pub fn build_enp(&self, payer: PaymentHeader) -> Result<BudgetPaymentOrder, ProblemDetails> {
        self.build_budget(payer, Instruction::Enp)
    }

    /// Revalidate only a plain unified payment.
    pub fn validate_enp(&self, draft: &BudgetPaymentOrder) -> Result<(), ProblemDetails> {
        if draft.kind != "BUDGET_ENP_58N" {
            return Err(invalid("expected unified payment"));
        }
        self.validate_budget(draft)
    }

    /// Format the withheld amount in field 24 with exactly two minor-unit digits.
    pub fn vzs(&self, withheld: Money) -> Result<String, ProblemDetails> {
        self.0
            .vzs(withheld.minor, withheld.currency.as_str())
            .map_err(|e| invalid(&e.detail))
    }

    /// Validate the complete purpose and extract an optional leading marker.
    pub fn withheld_amount(&self, purpose: &str) -> Result<Option<Money>, ProblemDetails> {
        self.0
            .withheld_amount(purpose)
            .map_err(|e| invalid(&e.detail))?
            .map(|n| {
                Money::new(n, self.0.currency.parse().map_err(|_| invalid("currency"))?)
                    .map_err(|_| invalid("withholding"))
            })
            .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engines::bank::{
        bic_key_515::{valid_inn, valid_uin},
        ru_preflight_checks::{Destination, RegistryEvidence},
    };
    use aifina_core::{CurrencyCode, OrgId, PartyId, canonicalize_jcs_bytes};
    use aifina_treasury::payments::commands::preflight_draft;
    use serde_json::json;

    #[test]
    fn payment_order_smoke_58n_builder_and_vzs() -> Result<(), Box<dyn std::error::Error>> {
        let rules = PaymentRules::bundled()?;
        let amount = Money::new(1_250_050, CurrencyCode::RUB)?;
        let form = rules.build_enp(PaymentHeader {
            id: PaymentId::parse("pay_01J00000000000000000000001")?,
            number: "42".into(),
            date: BusinessDate::parse("2026-12-08")?,
            account: "40702810200000000001".into(),
            bic: "044525225".into(),
            amount,
            vat_code: "NONE".into(),
            priority: 5,
        })?;
        let bytes = canonicalize_jcs_bytes(&form)?;
        let wire: serde_json::Value = serde_json::from_slice(&bytes)?;
        assert_eq!(wire["kind"], "BUDGET_ENP_58N");
        for (key, value) in [
            ("101", "01"),
            ("102", "0"),
            ("105", "0"),
            ("22", "0"),
            ("24", "ЕНП"),
        ] {
            assert_eq!(wire[key], value);
        }
        assert_eq!(wire["amount"], json!({"minor":"1250050","currency":"RUB"}));
        assert_eq!(wire["orderId"], "pay_01J00000000000000000000001");
        rules.validate_enp(&form)?;
        for (key, bad) in [
            ("101", "02"),
            ("103", "770801001"),
            ("15", "00000000000000000000"),
            ("22", ""),
            ("payerAccount20", "40702810200000000002"),
        ] {
            let mut edited = serde_json::to_value(&form)?;
            edited[key] = bad.into();
            let err = rules
                .validate_enp(&serde_json::from_value(edited)?)
                .err()
                .ok_or("invalid edit accepted")?;
            assert_eq!(
                (err.status, err.code.as_str()),
                (422, "aifina.bank.payment_58n_invalid")
            );
        }
        let withheld = Money::new(1205, CurrencyCode::RUB)?;
        assert_eq!(rules.vzs(withheld)?, "//ВЗС//12-05//");
        assert_eq!(
            rules.withheld_amount("//ВЗС//12-05//заработная плата")?,
            Some(withheld)
        );
        assert!(rules.withheld_amount("//ВЗС//12-5//").is_err());
        assert!(valid_inn("500100732259"));
        assert!(!valid_inn("500100732258"));
        assert!(valid_uin("10000000000000000001"));
        assert!(!valid_uin("10000000000000000002"));
        assert!(rules.is_sfr_payment("79710212000061000160", "08"));

        let org = OrgId::from_parts(1, 0, 1);
        let payee = PartyId::from_parts(1, 0, 2);
        let order = &form.order;
        let destination = Destination {
            account: &order.payee_account20,
            bic: &order.payee_bik9,
        };
        let evidence = RegistryEvidence {
            org: &org,
            payee: &payee,
            active_inn: Some(&order.payee_inn),
            active_bic: Some(destination.bic),
            owned: destination,
            registered: Some(destination),
            confirmed: None,
        };
        preflight_draft(&org, &payee, order, &evidence)?;
        let other_org = OrgId::from_parts(1, 0, 3);
        assert!(preflight_draft(&other_org, &payee, order, &evidence).is_err());
        Ok(())
    }
}
