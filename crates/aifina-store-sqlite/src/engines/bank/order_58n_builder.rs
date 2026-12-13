//! Build and validate budget drafts before projecting them onto the bank port.
use aifina_core::{BusinessDate, Money, PaymentId, ProblemDetails};
use aifina_ports::ValidatedPaymentOrder58n;
use serde::{Deserialize, Serialize};

use crate::engines::bank::{
    bic_key_515::{valid_customer_account, valid_uin},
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
#[derive(Clone, Debug, Serialize, Deserialize)]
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
}

impl PaymentRules {
    /// Build a unified budget draft using only payer details and this catalog.
    pub fn build_enp(&self, payer: PaymentHeader) -> Result<BudgetPaymentOrder, ProblemDetails> {
        let ufk = &self.enp.ufk;
        let draft = BudgetPaymentOrder {
            kind: self.enp.kind.clone(),
            order: ValidatedPaymentOrder58n {
                order_id: payer.id.as_prefixed().clone(),
                document_number: payer.number,
                document_date: payer.date,
                payer_account20: payer.account,
                payee_account20: ufk.account.clone(),
                payee_bik9: ufk.bic.clone(),
                payee_inn: ufk.inn.clone(),
                payee_name: ufk.name.clone(),
                amount: payer.amount,
                vat_code: payer.vat_code,
                purpose: self.enp.fields.purpose.clone(),
                priority_58n: payer.priority,
            },
            payer_bic: payer.bic,
            payee_bank_account: ufk.bank_account.clone(),
            payee_kpp: ufk.kpp.clone(),
            fields: self.enp.fields.clone(),
        };
        self.validate_enp(&draft)?;
        Ok(draft)
    }

    /// Revalidate an edited form before using its bank projection.
    pub fn validate_enp(&self, draft: &BudgetPaymentOrder) -> Result<(), ProblemDetails> {
        let order = &draft.order;
        let ufk = &self.enp.ufk;
        if order.document_date < self.valid_from
            || self.valid_to.is_some_and(|end| order.document_date >= end)
            || order.order_id.prefix() != PaymentId::PREFIX
            || order.document_number.trim().is_empty()
            || order.vat_code.trim().is_empty()
            || !(1..=5).contains(&order.priority_58n)
            || order.amount.currency != self.currency
            || order.amount.minor <= 0
            || Money::new(order.amount.minor, self.currency).is_err()
        {
            return Err(invalid("invalid order header or amount"));
        }
        if !valid_customer_account(&draft.payer_bic, &order.payer_account20) {
            return Err(invalid("invalid payer bank account key"));
        }
        // Treasury ledger accounts use directory binding. Field 15 carries the bank account.
        if order.payee_account20 != ufk.account
            || draft.payee_bank_account != ufk.bank_account
            || order.payee_bik9 != ufk.bic
            || order.payee_inn != ufk.inn
            || order.payee_name != ufk.name
            || draft.payee_kpp != ufk.kpp
            || self.deprecated_payee_kpps.contains(&draft.payee_kpp)
        {
            return Err(invalid("invalid treasury recipient"));
        }
        if draft.kind != self.enp.kind
            || !valid_uin(&draft.fields.uin)
            || draft.fields != self.enp.fields
            || order.purpose != draft.fields.purpose
        {
            return Err(invalid("invalid budget requisites"));
        }
        Ok(())
    }

    /// Format the withheld amount in field 24 with exactly two minor-unit digits.
    pub fn vzs(&self, withheld: Money) -> Result<String, ProblemDetails> {
        if withheld.currency != self.currency
            || withheld.minor <= 0
            || Money::new(withheld.minor, self.currency).is_err()
        {
            return Err(invalid("invalid withheld amount"));
        }
        Ok(format!(
            "{}{}-{:02}//",
            self.vzs_marker,
            withheld.minor / 100,
            withheld.minor % 100
        ))
    }

    /// Read a single withholding marker inside a payment purpose.
    pub fn withheld_amount(&self, purpose: &str) -> Result<Option<Money>, ProblemDetails> {
        let Some((_, rest)) = purpose.split_once(&self.vzs_marker) else {
            return Ok(None);
        };
        let (amount, suffix) = rest
            .split_once("//")
            .ok_or_else(|| invalid("unterminated withholding marker"))?;
        let (major, minor) = amount
            .split_once('-')
            .ok_or_else(|| invalid("invalid withholding amount"))?;
        if suffix.contains(&self.vzs_marker)
            || major.is_empty()
            || !major.bytes().all(|b| b.is_ascii_digit())
            || minor.len() != 2
            || !minor.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(invalid("invalid withholding marker"));
        }
        let total = major
            .parse::<i64>()
            .ok()
            .and_then(|v| v.checked_mul(100))
            .and_then(|v| v.checked_add(minor.parse().ok()?))
            .filter(|n| *n > 0)
            .ok_or_else(|| invalid("invalid withheld amount"))?;
        Money::new(total, self.currency)
            .map(Some)
            .map_err(|_| invalid("withheld amount out of range"))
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
            id: PaymentId::from_parts(1, 0, 1),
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
        assert!(form.order.order_id.as_str().starts_with("pay_"));
        assert_eq!(wire["orderId"], form.order.order_id.as_str());
        assert_eq!(bytes, canonicalize_jcs_bytes(&wire)?);
        rules.validate_enp(&serde_json::from_slice(&bytes)?)?;
        for (key, bad) in [
            ("101", "02"),
            ("103", "770801001"),
            ("15", "00000000000000000000"),
            ("22", ""),
            ("payerAccount20", "40702810200000000002"),
        ] {
            let mut edited = wire.clone();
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
            rules.withheld_amount("заработная плата //ВЗС//12-05//")?,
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
