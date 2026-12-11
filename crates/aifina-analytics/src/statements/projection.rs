//! Statutory source data from the sealed journal and annual filing lock.
use super::mapping::StatementSpec;
use super::{Selection, full_scope, invalid};
use aifina_assets::bfo_balancer::{BalanceLine, balance_statement};
use aifina_core::{Money, ProblemDetails, RoundingMode, TaxId, TenantCtx};
use aifina_tax::domain::cel::{Predicate, RuleError};
use aifina_tax::ports::TaxStorePort;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Computed statement line values across `[current, prior, opening]` columns.
pub type Lines = BTreeMap<String, [i64; 3]>;

/// Organization signatory and statutory profile embedded in the annual statement.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Identity {
    /// Taxpayer identification number.
    pub inn: String,
    /// Tax registration reason code.
    pub kpp: String,
    /// Registered legal address.
    pub address: String,
    /// Four-digit tax authority code.
    pub authority: String,
    /// Legal form classifier code.
    pub okopf: String,
    /// Ownership classifier code.
    pub okfs: String,
    /// Signatory surname.
    pub surname: String,
    /// Signatory given name.
    pub given_name: String,
    /// Whether mandatory statutory audit applies.
    pub mandatory_audit: bool,
}

/// Complete authoritative source facts for annual statement generation.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    /// Organization display name.
    pub name: String,
    /// Signatory and registration identity.
    pub identity: Identity,
    /// Installed tax pack identifier.
    pub pack_id: TaxId,
    /// Installed tax pack SHA-256 digest.
    pub pack_hash: String,
    /// Active rule snapshot SHA-256 digest.
    pub rule_hash: String,
    /// Account balances across `[current, prior, opening]` columns.
    pub balances: Vec<(String, [Money; 3])>,
}

fn field<'a>(row: &'a BTreeMap<String, String>, name: &str) -> Result<&'a str, ProblemDetails> {
    row.get(name)
        .map(String::as_str)
        .ok_or_else(|| invalid(format!("missing {name}")))
}

/// Load the sealed annual source facts for `req` under `spec`.
pub async fn source(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &Selection,
    spec: &StatementSpec<'_>,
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
                spec.iso_code.into(),
                spec.currency.as_str().into(),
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
                spec.book_code.into(),
                spec.currency.as_str().into(),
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
            && (spec.map_account)(code).as_deref() == Some(spec.cash_line)
        {
            return Err(invalid(
                "cash payment requires a gross cash-flow classification",
            ));
        }
        let amount = |k| {
            Money::new(field(&row, k)?.parse().map_err(invalid)?, spec.currency).map_err(invalid)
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

/// Compute balanced statement lines and rounding traces from `source` and `spec`.
pub fn statement(
    source: &Source,
    spec: &StatementSpec<'_>,
) -> Result<(Lines, Vec<String>), ProblemDetails> {
    let mut lines = Lines::new();
    let mut traces = Vec::with_capacity(3);
    for col in 0..3 {
        let mut totals = BTreeMap::new();
        for (code, amounts) in &source.balances {
            let mapped = (spec.map_account)(code)
                .ok_or_else(|| invalid(format!("unmapped statutory account {code}")))?;
            let sum = totals.entry(mapped).or_insert(Money::zero(spec.currency));
            *sum = sum.checked_add(amounts[col]).map_err(invalid)?;
        }
        let line = |code: &'static str, credit: bool| -> Result<_, ProblemDetails> {
            let mut amount = totals
                .get(code)
                .copied()
                .unwrap_or(Money::zero(spec.currency));
            if credit {
                amount = Money::zero(spec.currency)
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
                plug: code == spec.plug_line,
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
    controls(&lines, &spec.controls)?;
    Ok((lines, traces))
}

/// Evaluate CEL control predicates across all three statement columns.
pub fn controls(lines: &Lines, rules: &[String]) -> Result<(), ProblemDetails> {
    let facts: [_; 3] = std::array::from_fn(|col| {
        lines
            .iter()
            .map(|(k, v)| (format!("l{k}"), cel::Value::Int(v[col])))
            .collect()
    });
    for rule in rules {
        let predicate = Predicate::compile(rule).map_err(RuleError::problem)?;
        for column in &facts {
            if !predicate
                .evaluate(column, Default::default(), 0, || || false)
                .map_err(RuleError::problem)?
            {
                return Err(invalid(format!(
                    "critical statement control failed: {rule}"
                )));
            }
        }
    }
    Ok(())
}
