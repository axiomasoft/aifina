//! Build and validate 58n budget payment drafts and `//ВЗС//` withholding markers.

#![forbid(unsafe_code)]

use super::bic_key_515::{valid_customer_account, valid_uin};
use super::order_58n_loader::{BudgetFields, PaymentRules};
use crate::math::PackErr;
use alloc::{format, string::String};

/// Payer-controlled details. The pack supplies the recipient and tax boxes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaymentHeader {
    /// Stable draft identifier (`pay_...`).
    pub order_id: String,
    /// Number assigned by the payer.
    pub number: String,
    /// Issue date (`YYYY-MM-DD`).
    pub date_iso: String,
    /// Customer account to debit after signing at the bank.
    pub account: String,
    /// Bank routing code for checking the payer account.
    pub bic: String,
    /// Exact payment amount in minor units (`> 0`).
    pub amount_minor: i64,
    /// ISO 4217 currency code.
    pub currency: String,
    /// VAT treatment.
    pub vat_code: String,
    /// Payment queue priority (`1..=5`).
    pub priority_58n: u8,
}

/// Complete 58n budget payment draft.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BudgetPaymentOrder {
    /// Catalog payment kind.
    pub kind: String,
    /// Draft ID (`pay_...`).
    pub order_id: String,
    /// Document number.
    pub document_number: String,
    /// Document date (`YYYY-MM-DD`).
    pub document_date_iso: String,
    /// Payer 20-digit account.
    pub payer_account20: String,
    /// Payer 9-digit BIC.
    pub payer_bic: String,
    /// Payee 20-digit account.
    pub payee_account20: String,
    /// Payee 9-digit BIC.
    pub payee_bik9: String,
    /// Payee INN.
    pub payee_inn: String,
    /// Payee name.
    pub payee_name: String,
    /// Amount in minor units.
    pub amount_minor: i64,
    /// Currency code.
    pub currency: String,
    /// VAT code.
    pub vat_code: String,
    /// Payment purpose (`24`).
    pub purpose: String,
    /// Queue priority (`1..=5`).
    pub priority_58n: u8,
    /// Recipient bank account (`15`).
    pub payee_bank_account: String,
    /// Recipient KPP (`103`).
    pub payee_kpp: String,
    /// Budget requisites.
    pub fields: BudgetFields,
}

impl PaymentRules {
    /// Build a unified budget draft using only payer details and this catalog.
    pub fn build_enp(&self, payer: PaymentHeader) -> Result<BudgetPaymentOrder, PackErr> {
        let ufk = &self.enp.ufk;
        let draft = BudgetPaymentOrder {
            kind: self.enp.kind.clone(),
            order_id: payer.order_id,
            document_number: payer.number,
            document_date_iso: payer.date_iso,
            payer_account20: payer.account,
            payer_bic: payer.bic,
            payee_account20: ufk.account.clone(),
            payee_bik9: ufk.bic.clone(),
            payee_inn: ufk.inn.clone(),
            payee_name: ufk.name.clone(),
            amount_minor: payer.amount_minor,
            currency: payer.currency,
            vat_code: payer.vat_code,
            purpose: self.enp.fields.purpose.clone(),
            priority_58n: payer.priority_58n,
            payee_bank_account: ufk.bank_account.clone(),
            payee_kpp: ufk.kpp.clone(),
            fields: self.enp.fields.clone(),
        };
        self.validate_enp(&draft)?;
        Ok(draft)
    }

    /// Revalidate an edited form before using its bank projection.
    pub fn validate_enp(&self, draft: &BudgetPaymentOrder) -> Result<(), PackErr> {
        let ufk = &self.enp.ufk;
        crate::osno::parse_iso_date(&draft.document_date_iso)?;
        if draft.document_date_iso.as_str() < self.valid_from.as_str()
            || self
                .valid_to
                .as_ref()
                .is_some_and(|end| &draft.document_date_iso >= end)
            || !draft.order_id.starts_with("pay_")
            || !(1..=6).contains(&draft.document_number.len())
            || !draft.document_number.bytes().all(|b| b.is_ascii_digit())
            || draft.document_number.ends_with("000")
            || draft.vat_code.trim().is_empty()
            || !(1..=5).contains(&draft.priority_58n)
            || draft.currency != self.currency
            || !(1..=crate::math::MAX_GL_MINOR).contains(&draft.amount_minor)
        {
            return Err(PackErr::invalid("invalid order header or amount"));
        }
        if !valid_customer_account(&draft.payer_bic, &draft.payer_account20) {
            return Err(PackErr::invalid("invalid payer bank account key"));
        }
        if draft.payee_account20 != ufk.account
            || draft.payee_bank_account != ufk.bank_account
            || draft.payee_bik9 != ufk.bic
            || draft.payee_inn != ufk.inn
            || draft.payee_name != ufk.name
            || draft.payee_kpp != ufk.kpp
            || self.deprecated_payee_kpps.contains(&draft.payee_kpp)
        {
            return Err(PackErr::invalid("invalid treasury recipient"));
        }
        if draft.kind != self.enp.kind
            || !valid_uin(&draft.fields.uin)
            || draft.fields != self.enp.fields
            || draft.purpose != draft.fields.purpose
        {
            return Err(PackErr::invalid("invalid budget requisites"));
        }
        Ok(())
    }

    /// Format the withheld amount in field 24 with exactly two minor-unit digits.
    pub fn vzs(&self, withheld_minor: i64, currency: &str) -> Result<String, PackErr> {
        if currency != self.currency || !(1..=crate::math::MAX_GL_MINOR).contains(&withheld_minor) {
            return Err(PackErr::invalid("invalid withheld amount"));
        }
        Ok(format!(
            "{}{}-{:02}//",
            self.vzs_marker,
            withheld_minor / 100,
            withheld_minor % 100
        ))
    }

    /// Read one optional leading withholding marker in a payment purpose.
    pub fn withheld_amount(&self, purpose: &str) -> Result<Option<i64>, PackErr> {
        if purpose.trim().is_empty() || purpose.contains('\0') || purpose.chars().count() > 210 {
            return Err(PackErr::invalid("invalid purpose"));
        }
        let Some(rest) = purpose.strip_prefix(&self.vzs_marker) else {
            if purpose.contains("//ВЗС") {
                return Err(PackErr::invalid("misplaced withholding marker"));
            }
            return Ok(None);
        };
        let (amount, _) = rest
            .split_once("//")
            .ok_or_else(|| PackErr::invalid("unterminated withholding marker"))?;
        let (major, minor) = amount
            .split_once('-')
            .ok_or_else(|| PackErr::invalid("invalid withholding amount"))?;
        if rest[amount.len()..].contains("//ВЗС")
            || (major.starts_with('0') && major.len() > 1)
            || major.is_empty()
            || !major.bytes().all(|b| b.is_ascii_digit())
            || minor.len() != 2
            || !minor.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(PackErr::invalid("invalid withholding marker"));
        }
        let total = major
            .parse::<i64>()
            .ok()
            .and_then(|v| v.checked_mul(100))
            .and_then(|v| v.checked_add(minor.parse().ok()?))
            .filter(|n| (1..=crate::math::MAX_GL_MINOR).contains(n))
            .ok_or_else(|| PackErr::invalid("invalid withheld amount"))?;
        Ok(Some(total))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bank::bic_key_515::valid_inn;

    #[test]
    fn payment_order_58n_builder_and_vzs() {
        let rules = PaymentRules::from_catalog_jcs(include_str!(
            "../../../atcp/catalogs/payment_58n_rules.json"
        ))
        .expect("bundled 58n rules");
        let draft = rules
            .build_enp(PaymentHeader {
                order_id: "pay_01J00000000000000000000001".into(),
                number: "42".into(),
                date_iso: "2026-12-08".into(),
                account: "40702810200000000001".into(),
                bic: "044525225".into(),
                amount_minor: 1_250_050,
                currency: "RUB".into(),
                vat_code: "NONE".into(),
                priority_58n: 5,
            })
            .expect("build ENP");
        assert_eq!(draft.kind, "BUDGET_ENP_58N");
        assert_eq!(rules.vzs(1205, "RUB").expect("vzs"), "//ВЗС//12-05//");
        assert_eq!(
            rules
                .withheld_amount("//ВЗС//12-05//заработная плата")
                .expect("withheld"),
            Some(1205)
        );
        assert!(rules.withheld_amount("//ВЗС//12-5//").is_err());
        assert!(valid_inn("500100732259"));
        assert!(!valid_inn("500100732258"));
        assert!(valid_uin("10000000000000000001"));
        assert!(!valid_uin("10000000000000000002"));
        assert!(rules.is_sfr_payment("79710212000061000160", "08"));
    }
}
