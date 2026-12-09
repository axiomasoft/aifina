//! Statutory source data from the sealed RSBU journal and annual filing lock.
use super::*;
use aifina_assets::bfo_balancer::{BalanceLine, balance_statement};
use aifina_core::{CurrencyCode, Money, RoundingMode};
use aifina_tax::domain::cel::{Predicate, RuleError};
use std::collections::BTreeMap;

pub(super) const CONTROLS: &str =
    include_str!("../../../atcp/forms/fns/0710099_511/ks_girbo_511.json");
pub(super) type Lines = BTreeMap<String, [i64; 3]>;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Identity {
    pub inn: String,
    pub kpp: String,
    pub address: String,
    pub authority: String,
    pub okopf: String,
    pub okfs: String,
    pub surname: String,
    pub given_name: String,
    pub mandatory_audit: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Source {
    pub name: String,
    pub identity: Identity,
    pub pack_id: TaxId,
    pub pack_hash: String,
    pub rule_hash: String,
    pub balances: Vec<(String, [Money; 3])>,
}

fn field<'a>(row: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str, ProblemDetails> {
    row.get(name)
        .map(String::as_str)
        .ok_or_else(|| invalid(format!("missing {name}")))
}
pub(super) async fn source(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &Selection,
) -> Result<Source, ProblemDetails> {
    full_scope(ctx)?;
    if !(2026..=9999).contains(&req.year) {
        return Err(invalid("invalid reporting year"));
    }
    aifina_tax::adapters::dispatch::verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    let year = req.year.to_string();
    let rows = db
        .rows(
            include_str!("filing_profile.sql"),
            vec![
                org.into(),
                ctx.tenant_id.as_str().into(),
                req.filing_unit_id.as_str().into(),
                year.as_str().into(),
                format!("{year}-01-01").into(),
                format!("{year}-12-31").into(),
            ],
        )
        .await?;
    let [profile] = rows.as_slice() else {
        return Err(invalid(
            "annual filing lock and organization profile required",
        ));
    };
    let rows = db
        .rows(
            include_str!("balances.sql"),
            vec![
                org.into(),
                format!("{year}-12").into(),
                format!("{}-12", req.year - 1).into(),
                format!("{}-12", req.year - 2).into(),
            ],
        )
        .await?;
    let mut balances = Vec::with_capacity(rows.len());
    for row in rows {
        let code = field(&row, "code")?;
        if field(&row, "currency_mismatch")? != "0" {
            return Err(invalid("ledger functional currency mismatch"));
        }
        if field(&row, "has_decrease")? != "0"
            && aifina_pack_ru_wasm::bfo_fsbu4::mapped_line(code).as_deref() == Some("1250")
        {
            return Err(invalid(
                "cash payment requires a gross cash-flow classification",
            ));
        }
        let amount = |k| {
            Money::new(field(&row, k)?.parse().map_err(invalid)?, CurrencyCode::RUB)
                .map_err(invalid)
        };
        balances.push((
            code.to_owned(),
            [amount("current")?, amount("prior")?, amount("opening")?],
        ));
    }
    #[derive(Deserialize)]
    struct Settings {
        bfo: Identity,
    }
    let settings: Settings = serde_json::from_str(field(profile, "settings")?).map_err(invalid)?;
    Ok(Source {
        name: field(profile, "name")?.into(),
        identity: settings.bfo,
        pack_id: TaxId::parse(field(profile, "id")?).map_err(invalid)?,
        pack_hash: field(profile, "content_sha256")?.into(),
        rule_hash: field(profile, "rule_snapshot_hash")?.into(),
        balances,
    })
}

pub(super) fn statement(source: &Source) -> Result<(Lines, Vec<String>), ProblemDetails> {
    let mut lines = Lines::new();
    let mut traces = Vec::with_capacity(3);
    for col in 0..3 {
        let mut totals = BTreeMap::new();
        for (code, amounts) in &source.balances {
            let code = aifina_pack_ru_wasm::bfo_fsbu4::mapped_line(code)
                .ok_or_else(|| invalid(format!("unmapped statutory account {code}")))?;
            let sum = totals.entry(code).or_insert(Money::zero(CurrencyCode::RUB));
            *sum = sum.checked_add(amounts[col]).map_err(invalid)?;
        }
        let line = |code: &'static str, credit: bool| -> Result<_, ProblemDetails> {
            let mut amount = totals
                .get(code)
                .copied()
                .unwrap_or(Money::zero(CurrencyCode::RUB));
            if credit {
                amount = Money::zero(CurrencyCode::RUB)
                    .checked_sub(amount)
                    .map_err(invalid)?;
            }
            if amount.minor < 0 {
                return Err(invalid("account requires a different presentation profile"));
            }
            Ok(BalanceLine {
                code,
                amount,
                frozen: credit,
                plug: code == "1230",
            })
        };
        let cash = line("1250", false)?;
        let capital = line("1310", true)?;
        let rounded = balance_statement(
            &[cash, line("1230", false)?],
            &[capital],
            RoundingMode::HalfUp,
        )
        .map_err(|e| invalid(format!("{e:?}")))?;
        let anchor = |m: Money| -> Result<i64, ProblemDetails> {
            i64::try_from(
                aifina_core::div_rounded(i128::from(m.minor), 100_000, RoundingMode::HalfUp)
                    .map_err(invalid)?,
            )
            .map_err(invalid)
        };
        for (code, v) in rounded.assets.into_iter().chain(rounded.liabilities) {
            lines.entry(code).or_default()[col] = v;
        }
        for (code, v) in [
            ("1200", rounded.total),
            ("1600", rounded.total),
            ("1700", rounded.total),
            ("1300", anchor(capital.amount)?),
            ("3300", anchor(capital.amount)?),
            ("4500", anchor(cash.amount)?),
        ] {
            lines.entry(code.into()).or_default()[col] = v;
        }
        traces.push(rounded.plug_trace_jcs);
    }
    controls(&lines)?;
    Ok((lines, traces))
}
fn controls(lines: &Lines) -> Result<(), ProblemDetails> {
    let facts: [_; 3] = std::array::from_fn(|col| {
        lines
            .iter()
            .map(|(k, v)| (format!("l{k}"), cel::Value::Int(v[col])))
            .collect()
    });
    for rule in serde_json::from_str::<Vec<String>>(CONTROLS).map_err(invalid)? {
        let predicate = Predicate::compile(&rule).map_err(RuleError::problem)?;
        for column in &facts {
            if !predicate
                .evaluate(column, Default::default(), 0, || || false)
                .map_err(RuleError::problem)?
            {
                return Err(invalid(format!("critical BFO control failed: {rule}")));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn bfo_critical_finding_blocks_statement() {
        let mut lines = super::Lines::new();
        for code in [
            "1200", "1230", "1250", "1300", "1310", "1600", "1700", "3300", "4500",
        ] {
            lines.insert(code.into(), [0; 3]);
        }
        lines.get_mut("4500").expect("cash flow")[1] = 1;
        assert!(super::controls(&lines).is_err());
    }
}
