//! Tax registration facts and bitemporal document quotes.
use super::storage::{Row, amount, field, missing, one};
use crate::{
    domain::quote::{Basis, Quote, Rule, quote_lines},
    ports::TaxStorePort,
};
use aifina_core::{BusinessDate, CurrencyCode, Money, ProblemDetails, TaxId, TenantCtx};
use std::collections::BTreeMap;

pub use crate::ports::contracts::TaxContext;
pub(super) struct Resolved {
    pub quote: Quote,
    pub rules: BTreeMap<TaxId, Rule>,
    pub posting_accounts: BTreeMap<TaxId, String>,
    pub document: Row,
    pub unit: Row,
    pub date: BusinessDate,
    pub rate: aifina_core::RationalRate,
}
pub(super) async fn resolve(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    input: &TaxContext,
    now: i64,
) -> Result<Resolved, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let mut document=one(db,"SELECT doc_type,economic_date,currency,CAST(total_minor AS TEXT) AS amount FROM doc_header WHERE org_id=$1 AND id=$2 AND status='POSTED' AND posted_at<=$3",vec![org.into(),input.source_doc_id.as_str().into(),now.into()]).await?;
    let date = BusinessDate::parse(field(&document, "economic_date")?).map_err(missing)?;
    let unit=one(db,"SELECT u.jurisdiction_id,u.regime_id,u.reporting_currency,CAST(u.reporting_exponent AS TEXT) AS exponent,r.pack_install_id,i.pack_code FROM tax_filing_unit u JOIN tax_regime r ON r.org_id=u.org_id AND r.id=u.regime_id JOIN tax_pack_install i ON i.org_id=r.org_id AND i.id=r.pack_install_id WHERE u.org_id=$1 AND u.tenant_id=$2 AND u.id=$3 AND u.effective_from <= $4 AND (u.effective_to IS NULL OR u.effective_to > $4) AND u.recorded_at_ms <= $5 AND (u.superseded_at_ms IS NULL OR u.superseded_at_ms > $5 OR u.effective_to IS NOT NULL)",vec![org.into(),ctx.tenant_id.as_str().into(),input.filing_unit_id.as_str().into(),date.to_string().into(),now.into()]).await?;
    let cur = CurrencyCode::parse(field(&document, "currency")?).map_err(missing)?;
    let base = Money::new(amount(&document, "amount")?, cur).map_err(missing)?;
    let reporting = CurrencyCode::parse(field(&unit, "reporting_currency")?).map_err(missing)?;
    let exp = u8::try_from(amount(&unit, "exponent")?).map_err(missing)?;
    let (reporting_amount, exponent, rate) = if cur == reporting {
        (
            base,
            exp,
            aifina_core::RationalRate::new(1, 1).map_err(missing)?,
        )
    } else {
        // The GL already applied the contractual clause, spread and unit scale to this posting.
        let pinned=one(db,"SELECT x.id,x.rate_ref,x.currency,x.functional_currency,CAST(x.foreign_amount_minor AS TEXT) AS original,CAST(x.new_bu_base_minor AS TEXT) AS functional,CAST(x.new_rate_nano AS TEXT) AS numerator,CAST(x.unit_scale AS TEXT) AS scale,CAST(c.minor_exponent AS TEXT) AS exponent FROM fin_fx_revaluation x JOIN ref_currency c ON c.code=x.currency WHERE x.org_id=$1 AND x.source_id=$2 AND x.eval_date=$3 AND x.created_at_ms<=$4 AND x.currency=$5 AND x.functional_currency=$6 AND x.reversal_of_id IS NULL ORDER BY x.id",vec![org.into(),input.source_doc_id.as_str().into(),date.to_string().into(),now.into(),cur.as_str().into(),reporting.as_str().into()]).await?;
        if amount(&pinned, "original")? != base.minor.abs() {
            return Err(missing("document differs from pinned valuation"));
        }
        let denominator = amount(&pinned, "scale")?
            .checked_mul(1_000_000_000)
            .ok_or_else(|| missing("rate scale overflow"))?;
        let rate = aifina_core::RationalRate::new(amount(&pinned, "numerator")?, denominator)
            .map_err(missing)?;
        if rate.num() <= 0 {
            return Err(missing("invalid pinned rate"));
        }
        let functional = Money::new(
            amount(&pinned, "functional")? * base.minor.signum(),
            reporting,
        )
        .map_err(missing)?;
        document.insert("valuation_id".into(), field(&pinned, "id")?.into());
        document.insert("rate_ref".into(), field(&pinned, "rate_ref")?.into());
        (
            functional,
            u8::try_from(amount(&pinned, "exponent")?).map_err(missing)?,
            rate,
        )
    };
    let rows = db
        .rows(
            include_str!("../../sql/effective_document_rules.sql"),
            vec![
                org.into(),
                ctx.tenant_id.as_str().into(),
                field(&unit, "pack_code")?.into(),
                field(&unit, "jurisdiction_id")?.into(),
                date.to_string().into(),
                now.into(),
            ],
        )
        .await?;
    let mut rules = BTreeMap::new();
    let mut posting_accounts = BTreeMap::new();
    let mut unit = unit;
    for mut row in rows {
        for k in ["content_sha256", "semver"] {
            let v = field(&row, k)?;
            if unit.insert(k.into(), v.into()).is_some_and(|p| p != v) {
                return Err(missing("mixed pack versions in one quote"));
            }
        }
        let rule: Rule = serde_json::from_str(field(&row, "rule")?).map_err(missing)?;
        let id = TaxId::parse(field(&row, "id")?).map_err(missing)?;
        if let Some(code) = row.remove("posting_account") {
            posting_accounts.insert(id.clone(), code);
        }
        rules.insert(id, rule);
    }
    let facts = BTreeMap::from([
        ("base_minor".into(), cel::Value::Int(base.minor)),
        (
            "doc_type".into(),
            field(&document, "doc_type")?.to_owned().into(),
        ),
        ("currency".into(), cur.to_string().into()),
    ]);
    // Legacy PostgreSQL quantities are NUMERIC(28,0). Both adapters consume text.
    let rows = db
        .rows(
            include_str!("../../sql/document_lines.sql"),
            vec![org.into(), input.source_doc_id.as_str().into()],
        )
        .await?;
    let mut lines = Vec::with_capacity(rows.len());
    for row in rows {
        lines.push(line_facts(row, cur, &facts)?);
    }
    if lines.is_empty() {
        lines.push((base, facts));
    }
    let quote = quote_lines(
        Basis {
            amount: base,
            reporting_amount,
            exponent,
            reporting_exponent: exp,
        },
        date,
        &rules,
        &lines,
        super::live_deadline,
    )?;
    Ok(Resolved {
        quote,
        rules,
        posting_accounts,
        document,
        unit,
        date,
        rate,
    })
}

/// Quote a document using only the facts visible in the verified tenant transaction.
pub async fn quote_document(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    input: &TaxContext,
    now: i64,
) -> Result<Quote, ProblemDetails> {
    Ok(resolve(db, ctx, input, now).await?.quote)
}

type Facts = BTreeMap<String, cel::Value>;

fn line_facts(
    mut row: Row,
    currency: CurrencyCode,
    common: &Facts,
) -> Result<(Money, Facts), ProblemDetails> {
    let value = Money::new(amount(&row, "amount")?, currency).map_err(missing)?;
    let mut line = common.clone();
    line.insert("base_minor".into(), cel::Value::Int(value.minor));
    line.insert("line_no".into(), cel::Value::Int(amount(&row, "line_no")?));
    let quantity = row
        .remove("qty_scaled11")
        .ok_or_else(|| missing("qty_scaled11"))?;
    line.insert("qty_scaled11".into(), quantity.into());
    if let Some(product) = row.remove("product_ref") {
        line.insert("product_ref".into(), product.into());
    }
    Ok((value, line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_quantity_stays_decimal_text_beyond_i64() -> Result<(), Box<dyn std::error::Error>> {
        let cur = CurrencyCode::parse("USD")?;
        let mut row = Row::from([
            ("amount".into(), "73".into()),
            ("line_no".into(), "2".into()),
        ]);
        let common = Facts::from([("base_minor".into(), cel::Value::Int(100))]);
        let err = line_facts(row.clone(), cur, &common).unwrap_err();
        assert_eq!((err.status, err.detail.as_str()), (422, "qty_scaled11"));
        let quantity = "1234567890123456789012345678";
        row.insert("qty_scaled11".into(), quantity.into());
        let (amount, facts) = line_facts(row, cur, &common)?;
        assert_eq!(amount.minor, 73);
        assert_eq!(facts["base_minor"], cel::Value::Int(73));
        assert_eq!(facts["qty_scaled11"], cel::Value::from(quantity.to_owned()));
        assert!(!facts.contains_key("product_ref"));
        Ok(())
    }
}
