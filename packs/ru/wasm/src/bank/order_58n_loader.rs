//! Typed 58n payment rules parsed from canonical RFC 8785 JCS catalog bytes.

#![forbid(unsafe_code)]

use super::bic_key_515::digits;
use crate::json::{JObj, JVal, parse_json, req_arr, req_obj, req_str, to_jcs_string};
use crate::math::PackErr;
use alloc::{
    string::{String, ToString},
    vec::Vec,
};

/// Payment form boxes retaining leading zeroes on the wire (Order 58n).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BudgetFields {
    /// Payer status (`101`).
    pub status: String,
    /// Payer registration code (`102`).
    pub payer_kpp: String,
    /// Budget classification (`104`).
    pub kbk: String,
    /// Municipality (`105`).
    pub municipality: String,
    /// Payment basis (`106`).
    pub basis: String,
    /// Tax period (`107`).
    pub period: String,
    /// Basis document number (`108`).
    pub document: String,
    /// Basis document date (`109`).
    pub date: String,
    /// Unique accrual identifier (`22`).
    pub uin: String,
    /// Payment purpose (`24`).
    pub purpose: String,
}

/// Treasury payee directory record.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TreasuryPayee {
    /// Treasury ledger account.
    pub account: String,
    /// Receiving bank BIC.
    pub bic: String,
    /// Receiving bank correspondent account (`15`).
    pub bank_account: String,
    /// Treasury INN.
    pub inn: String,
    /// Treasury KPP (`103`).
    pub kpp: String,
    /// Treasury name.
    pub name: String,
}

/// Unified tax payment (ENP) catalog template.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EnpTemplate {
    /// Catalog payment kind (`BUDGET_ENP_58N`).
    pub kind: String,
    /// Budget fields.
    pub fields: BudgetFields,
    /// Treasury payee.
    pub ufk: TreasuryPayee,
}

/// Active 58n payment rules loaded from `catalogs/payment_58n_rules.json`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaymentRules {
    pub(super) profiles: Vec<super::budget_requisites::Profile>,
    /// Inclusive first day of this catalog.
    pub valid_from: String,
    /// Exclusive end of this catalog, if superseded.
    pub valid_to: Option<String>,
    /// Currency code (`RUB`).
    pub currency: String,
    /// ENP template.
    pub enp: EnpTemplate,
    /// Social fund KBK administrator prefix.
    pub sfr_administrator: String,
    /// Social fund payer status.
    pub sfr_payer_status: String,
    /// Deprecated treasury KPPs rejected on build/validate.
    pub deprecated_payee_kpps: Vec<String>,
    /// Withholding marker (`//ВЗС//`).
    pub vzs_marker: String,
}

fn parse_budget_fields(obj: &JObj) -> Result<BudgetFields, PackErr> {
    Ok(BudgetFields {
        status: req_str(obj, "101")?.to_string(),
        payer_kpp: req_str(obj, "102")?.to_string(),
        kbk: req_str(obj, "104")?.to_string(),
        municipality: req_str(obj, "105")?.to_string(),
        basis: req_str(obj, "106")?.to_string(),
        period: req_str(obj, "107")?.to_string(),
        document: req_str(obj, "108")?.to_string(),
        date: req_str(obj, "109")?.to_string(),
        uin: req_str(obj, "22")?.to_string(),
        purpose: req_str(obj, "24")?.to_string(),
    })
}

impl PaymentRules {
    /// Immutable base catalog for hosts without an installed regional directory.
    pub const BUNDLED: &'static str = include_str!("../../../atcp/catalogs/payment_58n_rules.json");

    /// Decode and validate the 58n payment catalog from canonical JCS text.
    pub fn from_catalog_jcs(raw: &str) -> Result<Self, PackErr> {
        let val = parse_json(raw)?;
        if to_jcs_string(&val) != raw {
            return Err(PackErr::invalid("noncanonical payment catalog"));
        }
        let JVal::Object(root) = &val else {
            return Err(PackErr::invalid("payment catalog must be an object"));
        };
        let enp_obj = req_obj(root, "enp")?;
        let ufk_obj = req_obj(enp_obj, "ufk")?;
        let sfr_obj = req_obj(root, "sfr")?;
        let mut deprecated_payee_kpps = Vec::new();
        for item in req_arr(root, "deprecated_payee_kpps")? {
            let JVal::Str(s) = item else {
                return Err(PackErr::invalid("deprecated_payee_kpps must be strings"));
            };
            deprecated_payee_kpps.push(s.clone());
        }
        let ufk = super::budget_requisites::payee(ufk_obj)?;
        let boxes = req_obj(enp_obj, "fields")?;
        let fields = parse_budget_fields(boxes)?;
        let vzs_marker = req_str(root, "vzs_marker")?.to_string();
        if root.keys().any(|k| {
            !matches!(
                k.as_str(),
                "validFrom"
                    | "validTo"
                    | "currency"
                    | "deprecated_payee_kpps"
                    | "enp"
                    | "sfr"
                    | "vzs_marker"
                    | "profiles"
            )
        }) || enp_obj.len() != 3
            || boxes.len() != 10
            || sfr_obj.len() != 2
            || req_str(enp_obj, "kind")? != "BUDGET_ENP_58N"
            || req_str(root, "currency")? != "RUB"
            || deprecated_payee_kpps.contains(&ufk.kpp)
            || ufk.kpp != "770701001"
            || fields.status != "01"
            || !digits(&fields.kbk, 20)
            || fields.purpose != "ЕНП"
            || ["102", "105", "106", "107", "108", "109", "22"]
                .iter()
                .any(|k| req_str(boxes, k).ok() != Some("0"))
            || !digits(req_str(sfr_obj, "administrator")?, 3)
            || req_str(sfr_obj, "payer_status")? != "08"
            || vzs_marker != "//ВЗС//"
        {
            return Err(PackErr::invalid("invalid payment catalog requisites"));
        }
        let valid_from = crate::json::opt_str(root, "validFrom")?.unwrap_or("2026-04-01");
        let valid_to = crate::json::opt_str(root, "validTo")?;
        crate::osno::parse_iso_date(valid_from)?;
        if let Some(end) = valid_to {
            crate::osno::parse_iso_date(end)?;
            if end <= valid_from {
                return Err(PackErr::invalid("empty payment catalog interval"));
            }
        }
        Ok(Self {
            profiles: super::budget_requisites::profiles(root)?,
            valid_from: valid_from.into(),
            valid_to: valid_to.map(String::from),
            currency: req_str(root, "currency")?.to_string(),
            enp: EnpTemplate {
                kind: req_str(enp_obj, "kind")?.to_string(),
                fields,
                ufk,
            },
            sfr_administrator: req_str(sfr_obj, "administrator")?.to_string(),
            sfr_payer_status: req_str(sfr_obj, "payer_status")?.to_string(),
            deprecated_payee_kpps,
            vzs_marker,
        })
    }

    /// Identify regional fund payments from the catalog's administrator and payer status.
    #[must_use]
    pub fn is_sfr_payment(&self, kbk: &str, payer_status: &str) -> bool {
        digits(kbk, 20)
            && kbk.starts_with(&self.sfr_administrator)
            && payer_status == self.sfr_payer_status
    }
}
