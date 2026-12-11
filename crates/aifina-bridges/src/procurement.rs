//! Signed external procurement facts and their verified contract profile.
use crate::sibling::{deal::invalid, uuid_v7};
use aifina_core::{
    BusinessDate, CurrencyCode, Money, PrefixedUlid, ProblemDetails, money::decimal_i64,
    scan_json_strict,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Server-owned accounting grants and permitted contract classification.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Profile {
    mode: String,
    role: String,
    articles: BTreeMap<String, Grant>,
}
#[derive(Clone, Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Grant {
    article_id: PrefixedUlid,
    recipient_special_account: Option<String>,
    recipient_bik: Option<String>,
}
/// Identity, date and account coordinates carried by signed producer bytes.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Fact {
    schema: String,
    event_type: String,
    event_kind: String,
    /// External contract UUIDv7.
    pub contract_uuid: String,
    /// Effective date of this milestone.
    pub effective_on: BusinessDate,
    /// Signed account number for account resolution.
    pub special_account_number: Option<String>,
    /// Routing code paired with the signed account.
    pub bank_bic: Option<String>,
    law_regime: String,
    treasury_account_mode: String,
    role: Option<String>,
    eis_registry_number: String,
    igk_code: String,
    #[serde(with = "decimal_i64")]
    contract_total_minor: i64,
    #[serde(with = "decimal_i64")]
    advance_target_minor: i64,
    #[serde(with = "decimal_i64")]
    bid_security_minor: i64,
    bid_security_kind: String,
    allowed_expense_articles: Vec<String>,
    receipt: Option<Value>,
    acceptance: Option<Value>,
}
impl Fact {
    /// Decode strictly and verify the external schema, event pairing and identity.
    pub fn parse(bytes: &[u8]) -> Result<Self, ProblemDetails> {
        scan_json_strict(bytes).map_err(invalid)?;
        let f: Self = serde_json::from_slice(bytes).map_err(invalid)?;
        uuid_v7(&f.contract_uuid).map_err(invalid)?;
        if !crate::agelto::matches(&f.schema, &f.event_type, &f.event_kind)
            || !matches!(f.igk_code.len(), 20 | 25)
            || !f.igk_code.bytes().all(|b| b.is_ascii_digit())
            || f.special_account_number.is_some() != f.bank_bic.is_some()
            || (f.event_kind == "CONTRACT_AWARDED" && f.special_account_number.is_none())
        {
            return Err(invalid("invalid procurement envelope"));
        }
        Ok(f)
    }
    /// Resolve terms using the unique configured profile and the org-scoped bank account.
    pub fn normalize<T: serde::de::DeserializeOwned>(
        &self,
        p: &Profile,
        account: Option<&str>,
    ) -> Result<T, ProblemDetails> {
        let err = || invalid("contradictory procurement profile or milestone");
        let (regime, mode) = match self.law_regime.as_str() {
            "FZ_44" => ("44FZ", "TREASURY_LS_44FZ"),
            "FZ_223" => ("223FZ", "BANK_SUPPORT_223FZ"),
            "FZ_275" => ("275FZ", "SPECIAL_55_IGK_275FZ"),
            _ => return Err(err()),
        };
        if p.mode != mode
            || !(self.treasury_account_mode == mode
                || (mode == "SPECIAL_55_IGK_275FZ"
                    && self.treasury_account_mode == "SPECIAL_55_IGK"))
            || !matches!(
                p.role.as_str(),
                "HEAD_CONTRACTOR" | "SUBCONTRACTOR_BUYER" | "SUBCONTRACTOR_SUPPLIER"
            )
            || self.role.as_ref().is_some_and(|r| r != &p.role)
            || self.special_account_number.is_some() != account.is_some()
        {
            return Err(err());
        }
        let mut grants = Vec::new();
        let mut articles = BTreeSet::new();
        for code in &self.allowed_expense_articles {
            let g = p.articles.get(code).ok_or_else(err)?;
            if !articles.insert(&g.article_id) {
                return Err(err());
            }
            let mut grant = serde_json::to_value(g).map_err(invalid)?;
            grant["code"] = json!(code);
            grants.push(grant);
        }
        let rub = |v| Money::new(v, CurrencyCode::RUB).map_err(invalid);
        let terms = json!({"regime":regime,"mode":mode,"role":p.role,"registryNumber":self.eis_registry_number,
            "igk":self.igk_code,"accountId":account,"grants":grants,"total":rub(self.contract_total_minor)?,
            "bidSecurity":rub(self.bid_security_minor)?,"advanceTarget":rub(self.advance_target_minor)?});
        let security = match self.bid_security_kind.as_str() {
            "CASH" => "Cash",
            "INDEPENDENT_GUARANTEE_009" => "Issued",
            "INDEPENDENT_GUARANTEE_008" => "Received",
            _ => return Err(err()),
        };
        let event = match (&*self.event_kind, &self.receipt, &self.acceptance) {
            ("BID_SECURITY_LOCKED", None, None) => json!({"Bid":[terms,security]}),
            ("CONTRACT_AWARDED", r, None) => json!({"Award":[terms,r]}),
            ("EIS_ACCEPTANCE_SIGNED", None, Some(a)) => json!({"Acceptance":a}),
            _ => return Err(err()),
        };
        serde_json::from_value(event).map_err(invalid)
    }
}
