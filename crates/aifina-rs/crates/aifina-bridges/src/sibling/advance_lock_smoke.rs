use super::advance_lock::*;
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, JournalEntryId, Money, PrefixedUlid, RationalRate,
    RoundingMode, apply_rational_rate, canonicalize_jcs_bytes,
};
use aifina_ledger::domain::{
    fx::{
        ContractFxRule, ContractUeCalculator, ExchangeQuote, FxClauseMode, FxRateResolver,
        MultimodeFxValuation,
    },
    periods::statutory_policy::PinnedTaxRate,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use ed25519_dalek::{Signature, SigningKey};
use serde_json::Value;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn terms(bps: i32) -> Result<(ExchangeQuote, ContractFxRule, PinnedTaxRate)> {
    let date = BusinessDate::parse("2026-04-05")?;
    let quote = ExchangeQuote {
        currency_from: CurrencyCode::USD,
        currency_to: CurrencyCode::RUB,
        rate_nano: 90_000_000_000,
        unit_scale: 1,
        e_fx: 2,
        e_func: 2,
        source: "CBR".into(),
        rate_ref: "cbr-usd".into(),
        rate_date: date,
    };
    let rule = ContractFxRule {
        contract_id: PrefixedUlid::generate("cnt")?,
        valid_from: date,
        valid_to: None,
        id: None,
        rate_date_shift_days: 0,
        spread_bps: bps,
        clause_mode: FxClauseMode::CbrPlusPct,
        fixed_rate_nano: None,
        corridor_min_nano: None,
        corridor_max_nano: None,
    };
    let tax = PinnedTaxRate {
        rule_version_id: PrefixedUlid::generate("tax")?,
        rate: RationalRate::new(22, 122)?,
        rounding: RoundingMode::HalfUp,
        pack_sha256: "a".repeat(64),
        rule_snapshot_hash: "b".repeat(64),
    };
    Ok((quote, rule, tax))
}

fn advance(
    quote: &ExchangeQuote,
    rule: &ContractFxRule,
    tax: &PinnedTaxRate,
    rub: i64,
) -> Result<AdvanceLock> {
    let covered = ContractUeCalculator::convert_payment_to_ue(
        Money::new(rub, CurrencyCode::RUB)?,
        &MultimodeFxValuation::effective_quote(quote, Some(rule))?,
        None,
        false,
        RoundingMode::HalfUp,
    )?;
    Ok(PostedAdvance {
        external_system: "SIBLING".into(),
        entry_id: JournalEntryId::generate(),
        invoice_id: DocumentId::generate(),
        contract_id: rule.contract_id.clone(),
        deal: "01963a80-7c10-7000-8000-556677889900".into(),
        payment_date: quote.rate_date,
        peg: covered.currency,
        covered: covered.minor,
        rub,
        vat: apply_rational_rate(rub, tax.rate, tax.rounding)?,
        number: "АВ-418".into(),
    }
    .lock(rule, quote)?)
}

#[test]
fn signed_markup_on_posted_rubles() -> Result {
    let (quote, rule, tax) = terms(200)?;
    let event = advance(&quote, &rule, &tax, 45_900_000)?;
    let key = SigningKey::from_bytes(&[17; 32]);
    let raw = event.signed(&key)?;
    let envelope: Value = serde_json::from_str(&raw)?;
    let wire = &envelope["event"];
    assert_eq!(wire["effectiveRateNano"], "91800000000");
    assert_eq!(wire["coveredUeMinor"], "500000");
    assert_eq!(wire["settledRubMinor"], "45900000");
    assert_eq!(wire["cbrRateNano"], "90000000000");
    assert!(wire["vatAdvanceRubMinor"].is_string());
    assert_eq!(wire["contractMarkupBps"].as_i64(), Some(200));
    assert_eq!(wire["schema"], TOPIC);
    let bytes = canonicalize_jcs_bytes(wire)?;
    let signature =
        URL_SAFE_NO_PAD.decode(envelope["signature"].as_str().ok_or("missing signature")?)?;
    key.verifying_key()
        .verify_strict(&bytes, &Signature::from_slice(&signature)?)?;
    assert_eq!(canonicalize_jcs_bytes(&envelope)?, raw.as_bytes());
    Ok(())
}

#[test]
fn historical_shipment_and_final_settlement() -> Result {
    let (mut quote, rule, tax) = terms(0)?;
    let advance = advance(&quote, &rule, &tax, 45_000_000)?;
    let wire = serde_json::to_value(&advance)?;
    assert_eq!(wire["settledRubMinor"], "45000000");
    assert_eq!(wire["vatAdvanceRubMinor"], "8114754");
    quote.rate_nano = 96_000_000_000;
    let total = Money::new(1_000_000, CurrencyCode::USD)?;
    let locks = [advance];
    let ship = Shipment::value(total, &locks, &quote, &rule, &tax)?;
    assert_eq!(
        (ship.gross.minor, ship.vat.minor, ship.net.minor),
        (93_000_000, 16_770_492, 76_229_508)
    );
    assert_eq!(8_114_754 - ship.deducted.minor, 0);
    assert_eq!(ship.field_5b, ["АВ-418"]);
    assert_eq!(ship.receivable.minor, 48_000_000);
    let marked = Shipment::value(
        total,
        &locks,
        &quote,
        &ContractFxRule {
            spread_bps: 200,
            ..rule
        },
        &tax,
    )?;
    assert_eq!(marked.receivable.minor, 48_960_000);
    assert_eq!(marked.vat, ship.vat);
    quote.rate_nano = 98_000_000_000;
    let final_payment = FxRateResolver::convert_money_to_base(
        Money::new(500_000, total.currency)?,
        &quote,
        RoundingMode::HalfUp,
    )?;
    assert_eq!(ship.realized_difference(final_payment)?.minor, 1_000_000);
    Ok(())
}
