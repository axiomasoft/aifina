//! Bitemporal price register, price-list installation document, and CEL discount evaluation.
use super::*;
use aifina_core::{
    BusinessDate, CurrencyCode, RationalRate, RoundingMode, WireMoney, apply_rational_rate,
    canonicalize_jcs_string, jcs_sha256_hex,
};
use serde::Deserialize;
use serde_json::json;
use std::collections::BTreeSet;

/// Parsed and validated price-list line ready for bitemporal posting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PricedLine {
    /// Item identifier (`sku_...`).
    pub item_id: String,
    /// Base price in ISO 4217 minor units.
    pub base_minor: i64,
    /// Discounted price in ISO 4217 minor units.
    pub final_minor: i64,
    /// ISO 4217 currency code.
    pub currency: CurrencyCode,
    /// Explicit rounding mode used to compute the discount.
    pub rounding_mode: RoundingMode,
}

/// Exact bitemporal price entry returned at `(effective_date, known_at)`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BitemporalPrice {
    /// Register row identifier (`pbt_...`).
    pub id: String,
    /// Source price-list document identifier (`prc_...`).
    pub price_list_id: String,
    /// Item identifier (`sku_...`).
    pub item_id: String,
    /// ISO 4217 currency code.
    pub currency: String,
    /// Final price in ISO 4217 minor units.
    pub price_minor: i64,
    /// Explicit rounding mode name recorded at posting time.
    pub rounding_mode: String,
    /// Effective business date (`YYYY-MM-DD`).
    pub effective_date: String,
    /// Knowledge timestamp in Unix epoch milliseconds.
    pub known_at: i64,
}

fn parse_rounding_mode(v: &Value) -> Result<RoundingMode> {
    if v.is_null() {
        return Err(invalid("roundingMode is required"));
    }
    RoundingMode::deserialize(v).map_err(invalid)
}

fn parse_currency(v: &Value, field: &str) -> Result<CurrencyCode> {
    if v.is_null() {
        return Err(invalid(field));
    }
    CurrencyCode::deserialize(v).map_err(invalid)
}

fn parse_date(v: &Value, field: &str) -> Result<BusinessDate> {
    let day = BusinessDate::deserialize(v).map_err(|_| invalid(field))?;
    if !(1900..=2999).contains(&day.inner().year()) {
        return Err(invalid(field));
    }
    Ok(day)
}

fn eval_discount_cel(expr: &str, base_minor: i64, qty_micro: i64) -> Result<bool> {
    let program = cel::Program::compile(expr).map_err(invalid)?;
    let mut ctx = cel::Context::default();
    ctx.add_variable_from_value("base_minor", base_minor);
    ctx.add_variable_from_value("qty_micro", qty_micro);
    match program.execute(&ctx) {
        Ok(cel::Value::Bool(flag)) => Ok(flag),
        _ => Err(invalid("discountCel must evaluate to bool")),
    }
}

/// Compute the final minor-unit price for a single line using explicit rounding and integer math.
pub fn compute_discounted_price(
    base: &WireMoney,
    doc_currency: CurrencyCode,
    rounding: RoundingMode,
    discount_cel: Option<&str>,
    discount_rate: Option<(i64, i64)>,
    qty_micro: i64,
) -> Result<i64> {
    if base.currency != doc_currency {
        return Err(invalid("currency mismatch"));
    }
    if base.minor < 0 {
        return Err(invalid("basePrice must be non-negative"));
    }
    let Some((num, den)) = discount_rate else {
        return Ok(base.minor);
    };
    if den <= 0 || num < 0 || num > den {
        return Err(invalid("discountRate out of bounds"));
    }
    let eligible = match discount_cel {
        Some(expr) => eval_discount_cel(expr, base.minor, qty_micro)?,
        None => true,
    };
    if !eligible || num == 0 {
        return Ok(base.minor);
    }
    let rate = RationalRate::new(num, den).map_err(invalid)?;
    let discount = apply_rational_rate(base.minor, rate, rounding).map_err(invalid)?;
    base.minor
        .checked_sub(discount)
        .filter(|&p| p >= 0)
        .ok_or_else(|| invalid("discount overflow"))
}

fn parse_lines(
    v: &Value,
    doc_currency: CurrencyCode,
    rounding: RoundingMode,
) -> Result<Vec<PricedLine>> {
    let raw_lines = v["lines"]
        .as_array()
        .filter(|l| !l.is_empty() && l.len() <= 1000)
        .ok_or_else(|| invalid("lines"))?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(raw_lines.len());
    for line in raw_lines {
        let item_id = key(line, "itemId", "sku")?.to_owned();
        if !seen.insert(item_id.clone()) {
            return Err(invalid("duplicate itemId"));
        }
        let base = WireMoney::deserialize(&line["basePrice"]).map_err(invalid)?;
        let discount_cel = match line.get("discountCel") {
            None | Some(Value::Null) => None,
            Some(v) => Some(v.as_str().ok_or_else(|| invalid("discountCel"))?),
        };
        let discount_rate = match line.get("discountRate") {
            None | Some(Value::Null) => None,
            Some(v) => {
                let num = v["num"]
                    .as_i64()
                    .ok_or_else(|| invalid("discountRate.num"))?;
                let den = v["den"]
                    .as_i64()
                    .ok_or_else(|| invalid("discountRate.den"))?;
                Some((num, den))
            }
        };
        let qty_micro = match line.get("qtyMicro") {
            None | Some(Value::Null) => 1_000_000_i64,
            Some(v) => v
                .as_str()
                .ok_or_else(|| invalid("qtyMicro must be decimal string"))?
                .parse::<i64>()
                .map_err(invalid)?,
        };
        let final_minor = compute_discounted_price(
            &base,
            doc_currency,
            rounding,
            discount_cel,
            discount_rate,
            qty_micro,
        )?;
        out.push(PricedLine {
            item_id,
            base_minor: base.minor,
            final_minor,
            currency: doc_currency,
            rounding_mode: rounding,
        });
    }
    Ok(out)
}

/// Validate and idempotently post a price-list installation document into the bitemporal register.
pub(super) async fn post(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    v: &Value,
    now: i64,
    _pg: bool,
) -> Result<()> {
    let id = key(v, "id", "prc")?;
    let effective = parse_date(&v["effectiveDate"], "effectiveDate")?.to_string();
    let currency = parse_currency(&v["currency"], "currency")?;
    let rounding = parse_rounding_mode(&v["roundingMode"])?;
    let rounding_str = serde_json::to_value(rounding)
        .map_err(invalid)?
        .as_str()
        .ok_or_else(|| invalid("roundingMode"))?
        .to_owned();
    let lines = parse_lines(v, currency, rounding)?;
    let payload_jcs = canonicalize_jcs_string(v).map_err(invalid)?;
    let payload_hash = jcs_sha256_hex(v).map_err(invalid)?;

    let mut check_args = scope(ctx);
    check_args.push(id.into());
    let existing = db
        .query_rows(
            "SELECT payload_sha256 FROM ent_price_list WHERE tenant_id=$1 AND org_id=$2 AND id=$3",
            check_args,
        )
        .await?;
    if let Some(row) = existing.first() {
        if row.text("payload_sha256")? == payload_hash {
            return Ok(());
        }
        return Err(conflict("aifina.enterprise.revision"));
    }

    let mut doc_args = scope(ctx);
    doc_args.extend([
        SqlParam::from(id),
        effective.as_str().into(),
        currency.as_str().into(),
        rounding_str.as_str().into(),
        payload_jcs.as_str().into(),
        payload_hash.as_str().into(),
        now.into(),
    ]);
    db.execute(
        "INSERT INTO ent_price_list(tenant_id,org_id,id,effective_date,currency,rounding_mode,lines,payload_sha256,known_at)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)",
        doc_args,
    )
    .await?;

    for line in lines {
        let pbt = PrefixedUlid::generate("pbt").map_err(invalid)?.to_string();
        let mut row_args = scope(ctx);
        row_args.extend([
            SqlParam::from(pbt.as_str()),
            id.into(),
            line.item_id.as_str().into(),
            line.currency.as_str().into(),
            line.final_minor.into(),
            rounding_str.as_str().into(),
            effective.as_str().into(),
            now.into(),
        ]);
        db.execute(
            "INSERT INTO ent_info_price_bitemp(tenant_id,org_id,id,price_list_id,item_id,currency,price_minor,rounding_mode,effective_date,known_at)
             VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
            row_args,
        )
        .await?;
    }
    Ok(())
}

/// Exact bitemporal price lookup at `(effective_date, known_at)`.
pub(super) async fn lookup(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    filters: &Value,
) -> Result<Value> {
    let item_id = key(filters, "itemId", "sku")?;
    let currency = parse_currency(&filters["currency"], "currency")?;
    let effective = parse_date(&filters["effectiveDate"], "effectiveDate")?.to_string();
    let known_at = filters["knownAt"]
        .as_i64()
        .ok_or_else(|| invalid("knownAt"))?;

    let mut args = scope(ctx);
    args.extend([
        SqlParam::from(item_id),
        currency.as_str().into(),
        effective.as_str().into(),
        known_at.into(),
    ]);
    let rows = db
        .query_rows(
            "SELECT id,price_list_id,item_id,currency,price_minor,rounding_mode,effective_date,known_at
             FROM ent_info_price_bitemp
             WHERE tenant_id=$1 AND org_id=$2 AND item_id=$3 AND currency=$4
               AND effective_date<=$5 AND known_at<=$6
             ORDER BY effective_date DESC, known_at DESC, id DESC
             LIMIT 1",
            args,
        )
        .await?;
    let row = rows.first().ok_or_else(missing)?;
    let minor = row.i("price_minor")?;
    let cur = row.text("currency")?;
    Ok(json!({
        "id": row.text("id")?,
        "priceListId": row.text("price_list_id")?,
        "itemId": row.text("item_id")?,
        "price": { "minor": minor.to_string(), "currency": cur },
        "roundingMode": row.text("rounding_mode")?,
        "effectiveDate": row.text("effective_date")?,
        "knownAt": row.i("known_at")?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rub(minor: i64) -> WireMoney {
        WireMoney {
            minor,
            currency: CurrencyCode::RUB,
        }
    }

    #[test]
    fn rejects_currency_mismatch_before_write() {
        let err = compute_discounted_price(
            &rub(1000),
            CurrencyCode::USD,
            RoundingMode::HalfUp,
            None,
            None,
            1_000_000,
        )
        .unwrap_err();
        assert_eq!(err.status, 422);
    }

    #[test]
    fn rejects_missing_rounding_mode() {
        let err = parse_rounding_mode(&Value::Null).unwrap_err();
        assert_eq!(err.status, 422);
    }

    #[test]
    fn cel_discount_applies_with_explicit_rounding() {
        let half_up = compute_discounted_price(
            &rub(105),
            CurrencyCode::RUB,
            RoundingMode::HalfUp,
            Some("qty_micro >= 1000000"),
            Some((1, 10)),
            1_000_000,
        )
        .unwrap();
        // 10% of 105 = 10.5 -> HalfUp rounds discount to 11 -> 105 - 11 = 94
        assert_eq!(half_up, 94);

        let half_even = compute_discounted_price(
            &rub(105),
            CurrencyCode::RUB,
            RoundingMode::HalfEven,
            Some("qty_micro >= 1000000"),
            Some((1, 10)),
            1_000_000,
        )
        .unwrap();
        // 10% of 105 = 10.5 -> HalfEven rounds discount to 10 -> 105 - 10 = 95
        assert_eq!(half_even, 95);

        let ineligible = compute_discounted_price(
            &rub(105),
            CurrencyCode::RUB,
            RoundingMode::HalfUp,
            Some("qty_micro >= 5000000"),
            Some((1, 10)),
            1_000_000,
        )
        .unwrap();
        assert_eq!(ineligible, 105);
    }
}
