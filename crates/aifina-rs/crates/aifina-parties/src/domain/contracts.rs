//! Contracts, currency clauses and public identifier scheme rules.
use super::invalid;
use aifina_core::{BusinessDate, CurrencyCode, OrgId, PartyId, PrefixedUlid, ProblemDetails};
use serde::Deserialize;
/// Contractual terms, expressed in basis points and nano-scaled rates.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Contract {
    /// Stable contract key.
    pub id: PrefixedUlid,
    /// Business partner.
    pub party_id: PartyId,
    /// Signed contract number.
    pub number: String,
    /// Signing date.
    pub signed_on: BusinessDate,
    /// Contract currency.
    pub currency: CurrencyCode,
    /// Accounting relationship.
    pub contract_kind: String,
    /// FX rate source.
    pub fx_clause_mode: String,
    /// Spread in basis points.
    pub fx_spread_bps: i64,
    /// Fixed rate, nano-scaled.
    pub fx_fixed_rate_nano: Option<i64>,
    /// Lower bound for a corridor.
    pub fx_corridor_min_nano: Option<i64>,
    /// Upper bound for a corridor.
    pub fx_corridor_max_nano: Option<i64>,
    /// Government contract identifier.
    pub igk_code: Option<String>,
    /// VAT agent operation code.
    pub vat_agent_kvo: Option<String>,
    /// Related organization in a holding.
    pub ic_partner_org_id: Option<OrgId>,
}
impl Contract {
    /// Check discriminator and mutually exclusive rate shapes.
    pub fn validate(&self) -> Result<(), ProblemDetails> {
        let shape = match self.fx_clause_mode.as_str() {
            "NONE" | "CBR_SPOT" | "CBR_PLUS_PCT" => {
                self.fx_fixed_rate_nano.is_none()
                    && self.fx_corridor_min_nano.is_none()
                    && self.fx_corridor_max_nano.is_none()
            }
            "FIXED_RATE" => {
                self.fx_fixed_rate_nano.is_some_and(|v| v > 0)
                    && self.fx_corridor_min_nano.is_none()
                    && self.fx_corridor_max_nano.is_none()
            }
            "CORRIDOR" => {
                self.fx_fixed_rate_nano.is_none()
                    && self
                        .fx_corridor_min_nano
                        .zip(self.fx_corridor_max_nano)
                        .is_some_and(|(lo, hi)| lo > 0 && hi >= lo)
            }
            _ => false,
        };
        if !shape
            || self.number.trim().is_empty()
            || !matches!(
                self.contract_kind.as_str(),
                "BUYER"
                    | "SUPPLIER"
                    | "COMMISSION_PRINCIPAL"
                    | "COMMISSION_AGENT"
                    | "LOAN_ISSUED"
                    | "LOAN_RECEIVED"
                    | "LEASE_FSBU25"
                    | "CONSTRUCTION_PBU2"
                    | "GOV_IGK_44_223"
            )
        {
            return Err(invalid("invalid contract terms"));
        }
        Ok(())
    }
}
/// Reference to an identifier issued under a registered scheme.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Identifier {
    /// Identifier record.
    pub id: PrefixedUlid,
    /// Business partner.
    pub party_id: PartyId,
    /// Registered scheme key.
    pub scheme: String,
    /// Public identifier, or opaque subject reference for a private identifier.
    pub value: String,
    /// Inclusive assignment instant.
    pub valid_from: i64,
    /// Optional exclusive revocation instant.
    pub valid_to: Option<i64>,
}
impl Identifier {
    /// Personal identifier values live in the vault.
    pub fn validate(&self, person: bool) -> Result<(), ProblemDetails> {
        if self.value.is_empty()
            || self.valid_to.is_some_and(|end| end <= self.valid_from)
            || !matches!(
                self.scheme.as_str(),
                "ru.inn"
                    | "ru.kpp"
                    | "ru.ogrn"
                    | "ru.ogrnip"
                    | "ru.snils"
                    | "ru.okpo"
                    | "1c.guid"
                    | "edo.participant_id"
            )
        {
            return Err(invalid("invalid identifier scheme or interval"));
        }
        if (person || self.scheme == "ru.snils")
            && PrefixedUlid::parse_with_prefix("sub", &self.value).is_err()
        {
            return Err(invalid("INV-PII-ZERO-LEDGER"));
        }
        Ok(())
    }
}
