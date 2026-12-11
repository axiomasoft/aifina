//! Historical RUB valuation of Sibling advances and their signed settlement event.
use super::{deal::invalid, unavailable, uuid_v7};
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, PrefixedUlid, ProblemDetails,
    RoundingMode, apply_rational_rate, canonicalize_jcs_bytes, canonicalize_jcs_string,
    money::decimal_i64,
};
use aifina_ledger::domain::{
    fx::{
        ContractFxRule, ContractUeCalculator, ExchangeQuote, FxClauseMode, FxRateResolver,
        MultimodeFxValuation,
    },
    periods::statutory_policy::{PinnedTaxRate, require_sha256_hex},
};
use aifina_ledger::ports::fx::FxValuationRepository;
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signer, SigningKey};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Outbox topic and wire schema.
pub const TOPIC: &str = "aifina.invoice.payment_settled.v1";

/// Original balances of the posted advance and its issued invoice.
#[derive(Deserialize)]
pub struct PostedAdvance {
    /// Namespace of the matched invoice link.
    pub external_system: String,
    /// Settlement journal entry, used to derive the external event ID.
    pub entry_id: JournalEntryId,
    /// Linked invoice issued for the CRM deal.
    pub invoice_id: DocumentId,
    /// Active deal UUID resolved in the posting transaction.
    pub deal: String,
    /// Organization-owned UE contract.
    pub contract_id: PrefixedUlid,
    /// Payment economic date.
    pub payment_date: BusinessDate,
    /// Currency of the historical open item.
    pub peg: CurrencyCode,
    /// Original RUB base of the advance tail.
    #[serde(with = "decimal_i64")]
    pub rub: i64,
    /// VAT in RUB minor units on the issued advance invoice.
    #[serde(with = "decimal_i64")]
    pub vat: i64,
    /// Posted foreign minor units, after direct matches were deducted.
    #[serde(with = "decimal_i64")]
    pub covered: i64,
    /// Statutory number of the issued advance invoice.
    pub number: String,
}

/// Immutable S03.02 §3.3 event. Wire amounts and rates use decimal strings.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdvanceLock {
    #[serde(skip)]
    contract_id: PrefixedUlid,
    schema: &'static str,
    /// Stable external identity of the source journal posting.
    pub event_id: PrefixedUlid,
    /// Deal stream for push and pull.
    pub deal_uuid: Uuid,
    invoice_ulid: DocumentId,
    snapshot_kind: &'static str,
    payment_date: BusinessDate,
    #[serde(with = "decimal_i64")]
    settled_rub_minor: i64,
    #[serde(with = "decimal_i64")]
    vat_advance_rub_minor: i64,
    advance_invoice_number: String,
    peg_currency: CurrencyCode,
    #[serde(with = "decimal_i64")]
    cbr_rate_nano: i64,
    contract_markup_bps: i32,
    #[serde(with = "decimal_i64")]
    effective_rate_nano: i64,
    #[serde(with = "decimal_i64")]
    covered_ue_minor: i64,
}

impl PostedAdvance {
    /// Fix the rates from the posting rule and quote, retaining the actual allocated amounts.
    pub fn lock(
        self,
        rule: &ContractFxRule,
        base: &ExchangeQuote,
    ) -> Result<AdvanceLock, ProblemDetails> {
        if self.contract_id != rule.contract_id
            || self.peg != base.currency_from
            || self.peg == CurrencyCode::RUB
            || base.currency_to != CurrencyCode::RUB
            || base.source != "CBR"
            || self.number.trim().is_empty()
            || self.rub <= 0
            || !(0..=self.rub).contains(&self.vat)
            || self.covered <= 0
            || !matches!(
                rule.clause_mode,
                FxClauseMode::None | FxClauseMode::CbrSpot | FxClauseMode::CbrPlusPct
            )
        {
            return Err(invalid(
                "inconsistent posted UE advance, official quote or VAT invoice",
            ));
        }
        let effective = MultimodeFxValuation::effective_quote(base, Some(rule))?;
        let per_unit = |rate: i64| {
            if rate % base.unit_scale != 0 {
                return Err(invalid("per-unit quote cannot be represented in rateNano"));
            }
            Ok(rate / base.unit_scale)
        };
        let body = self.entry_id.as_prefixed().ulid_body();
        Ok(AdvanceLock {
            schema: TOPIC,
            contract_id: self.contract_id,
            event_id: PrefixedUlid::parse_with_prefix("ext", &format!("ext_{body}"))
                .map_err(invalid)?,
            deal_uuid: uuid_v7(&self.deal)?,
            invoice_ulid: self.invoice_id,
            snapshot_kind: "ADVANCE_LOCK",
            payment_date: self.payment_date,
            settled_rub_minor: self.rub,
            vat_advance_rub_minor: self.vat,
            advance_invoice_number: self.number,
            peg_currency: self.peg,
            cbr_rate_nano: per_unit(base.rate_nano)?,
            contract_markup_bps: if rule.clause_mode == FxClauseMode::CbrPlusPct {
                rule.spread_bps
            } else {
                0
            },
            effective_rate_nano: per_unit(effective.rate_nano)?,
            covered_ue_minor: self.covered,
        })
    }
}

impl AdvanceLock {
    /// Canonical envelope retaining the event and detached Ed25519 proof for redelivery.
    pub fn signed(&self, key: &SigningKey) -> Result<String, ProblemDetails> {
        let bytes = canonicalize_jcs_bytes(self).map_err(invalid)?;
        let signature = key.try_sign(&bytes).map_err(unavailable)?;
        canonicalize_jcs_string(&serde_json::json!({
            "event":self, "kid":URL_SAFE_NO_PAD.encode(key.verifying_key().as_bytes()),
            "signature":URL_SAFE_NO_PAD.encode(signature.to_bytes())
        }))
        .map_err(invalid)
    }
}

/// RUB projection of the applied advance locks and unpaid shipment balance.
pub struct Shipment {
    /// Gross shipment valuation including historical advances.
    pub gross: Money,
    /// VAT from the issued advances plus VAT on the unpaid official-rate valuation.
    pub vat: Money,
    /// Revenue after shipment VAT.
    pub net: Money,
    /// Advance VAT deducted from 76.АВ at shipment.
    pub deducted: Money,
    /// Outstanding 62.31 book and tax basis.
    pub receivable: Money,
    /// Advance invoice numbers for field 5б, in application order.
    pub field_5b: Vec<String>,
}

impl Shipment {
    /// Value a shipment with the supplied applied locks and versioned shipment VAT rule.
    pub fn value(
        total: Money,
        advances: &[AdvanceLock],
        base: &ExchangeQuote,
        contract: &ContractFxRule,
        vat_rule: &PinnedTaxRate,
    ) -> Result<Self, ProblemDetails> {
        require_sha256_hex("packSha256", &vat_rule.pack_sha256)?;
        require_sha256_hex("ruleSnapshotHash", &vat_rule.rule_snapshot_hash)?;
        if base.currency_from != total.currency
            || base.currency_to != CurrencyCode::RUB
            || total.minor <= 0
            || vat_rule.rounding != RoundingMode::HalfUp
            || base.source != "CBR"
        {
            return Err(invalid("invalid UE shipment valuation"));
        }
        let mut remaining = total;
        let rub = |n| Money::new(n, CurrencyCode::RUB).map_err(invalid);
        let mut historical = rub(0)?;
        let mut deducted = rub(0)?;
        let mut field_5b = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for a in advances {
            if a.contract_id != contract.contract_id || !seen.insert(&a.event_id) {
                return Err(invalid("foreign contract or duplicate advance"));
            }
            remaining = remaining
                .checked_sub(Money::new(a.covered_ue_minor, a.peg_currency).map_err(invalid)?)
                .map_err(invalid)?;
            historical = historical
                .checked_add(rub(a.settled_rub_minor)?)
                .map_err(invalid)?;
            deducted = deducted
                .checked_add(rub(a.vat_advance_rub_minor)?)
                .map_err(invalid)?;
            field_5b.push(a.advance_invoice_number.clone());
        }
        if remaining.minor < 0 {
            return Err(invalid("applied advances exceed shipment"));
        }
        let effective = MultimodeFxValuation::effective_quote(base, Some(contract))?;
        let convert =
            |quote| FxRateResolver::convert_money_to_base(remaining, quote, RoundingMode::HalfUp);
        let receivable = convert(&effective)?;
        let gross = historical.checked_add(receivable).map_err(invalid)?;
        let unpaid_vat =
            apply_rational_rate(convert(base)?.minor, vat_rule.rate, vat_rule.rounding)
                .map_err(invalid)?;
        let vat = deducted.checked_add(rub(unpaid_vat)?).map_err(invalid)?;
        Ok(Self {
            gross,
            vat,
            net: gross.checked_sub(vat).map_err(invalid)?,
            deducted,
            receivable,
            field_5b,
        })
    }

    /// Realized gain (positive) or loss on final payment, identical for book and tax.
    pub fn realized_difference(&self, payment: Money) -> Result<Money, ProblemDetails> {
        payment.checked_sub(self.receivable).map_err(invalid)
    }
}

/// Load the same date-shifted quote and contract rule as the posting engine.
pub async fn project(
    repo: &mut impl FxValuationRepository,
    advance: PostedAdvance,
    now: i64,
) -> Result<AdvanceLock, ProblemDetails> {
    let (peg, rule) = repo
        .load_contract_fx_rule(&advance.contract_id, advance.payment_date, now)
        .await?;
    let date =
        ContractUeCalculator::quote_lookup_date(advance.payment_date, rule.rate_date_shift_days)?;
    let base = repo
        .load_exchange_quote(peg, CurrencyCode::RUB, date)
        .await?;
    advance.lock(&rule, &base)
}
