//! Statutory source data from the sealed journal and annual filing lock.
use super::mapping::StatementSpec;
use super::{Selection, full_scope, invalid};
use aifina_assets::bfo_balancer::{BalanceLine, balance_statement};
use aifina_assets::bfo_balancer::{MaturitySplit, net_reclassifier::net_capex_advance};
use aifina_core::{BusinessDate, Money, ProblemDetails, RoundingMode, TaxId, TenantCtx};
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
    /// Abbreviated presentation without supplementary statements.
    #[serde(default)]
    pub simplified: bool,
    /// Independent examiner when audit is mandatory.
    pub auditor: Option<Auditor>,
}

/// Registered examiner identity in the organization profile.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Auditor {
    /// Registered legal name.
    pub name: String,
    /// Tax identifier.
    pub tax_id: String,
    /// Company registration number.
    pub registration_id: String,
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
    /// Gross classified movements across the two reporting periods.
    pub movements: BTreeMap<String, [Money; 2]>,
    /// Current principal verified against the outstanding lease liability.
    pub current_principal: [Money; 3],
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
        let amount = |k| {
            Money::new(field(&row, k)?.parse().map_err(invalid)?, spec.currency).map_err(invalid)
        };
        balances.push((
            code.to_owned(),
            [amount("current")?, amount("prior")?, amount("opening")?],
        ));
    }
    let zero = Money::zero(spec.currency);
    let mut current_principal = [zero; 3];
    for (col, principal) in current_principal.iter_mut().enumerate() {
        let mut outstanding = zero;
        for (code, v) in &balances {
            if (spec.map_account)(code).as_deref() == Some("lease") {
                outstanding = outstanding.checked_sub(v[col]).map_err(invalid)?;
            }
        }
        if outstanding == zero {
            continue;
        }
        let date = BusinessDate::new(req.year - i16::try_from(col).map_err(invalid)?, 12, 31)
            .map_err(invalid)?;
        let mut unpaid = Vec::new();
        for row in db
            .rows(
                include_str!("principal.sql"),
                vec![org.into(), date.to_string().into()],
            )
            .await?
        {
            if field(&row, "currency_code")? != spec.currency.as_str() {
                return Err(invalid("lease currency mismatch"));
            }
            unpaid.push((
                BusinessDate::parse(field(&row, "due")?).map_err(invalid)?,
                Money::new(
                    field(&row, "principal")?.parse().map_err(invalid)?,
                    spec.currency,
                )
                .map_err(invalid)?,
            ));
        }
        *principal = MaturitySplit::from_loan(date, outstanding, &unpaid)
            .map_err(asset_problem)?
            .current;
    }
    let mut movements = BTreeMap::new();
    let rows = db
        .rows(
            include_str!("movements.sql"),
            vec![
                org.into(),
                format!("{year}-12").into(),
                format!("{}-12", req.year - 1).into(),
                format!("{}-12", req.year - 2).into(),
                spec.book_code.into(),
            ],
        )
        .await?;
    for row in rows {
        let d = field(&row, "debit")?;
        let c = field(&row, "credit")?;
        let debit = (spec.map_account)(d);
        let credit = (spec.map_account)(c);
        let incoming = debit.as_deref() == Some(spec.cash_line);
        let outgoing = credit.as_deref() == Some(spec.cash_line);
        let mut add = |line: String, negative: bool| -> Result<(), ProblemDetails> {
            let cells = movements.entry(line).or_insert([zero; 2]);
            for (cell, k) in cells.iter_mut().zip(["current", "prior"]) {
                let amount = Money::new(field(&row, k)?.parse().map_err(invalid)?, spec.currency)
                    .map_err(invalid)?;
                *cell = if negative {
                    cell.checked_sub(amount)
                } else {
                    cell.checked_add(amount)
                }
                .map_err(invalid)?;
            }
            Ok(())
        };
        if incoming != outgoing {
            let code = (spec.cash_flows)(if incoming { c } else { d }, incoming)
                .ok_or_else(|| invalid("unclassified cash movement"))?;
            add(code, outgoing)?;
        }
        for (side, peer, negative) in [(&debit, &credit, true), (&credit, &debit, false)] {
            if side.as_deref() == Some("1340") {
                add(
                    if peer.as_deref() == Some("1420") {
                        "2530"
                    } else {
                        "2510"
                    }
                    .into(),
                    negative,
                )?;
            }
            if side.as_deref() == Some("1370") && peer.as_deref() != Some("1370") {
                add("2400".into(), negative)?;
            }
        }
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
        movements,
        current_principal,
    })
}

fn asset_problem(e: aifina_assets::model::AssetError) -> ProblemDetails {
    invalid(format!("{e:?}"))
}

/// Compute balanced statement lines and rounding traces from `source` and `spec`.
pub fn statement(
    source: &Source,
    spec: &StatementSpec<'_>,
) -> Result<(Lines, Vec<String>), ProblemDetails> {
    let mut lines = Lines::new();
    let mut traces = Vec::with_capacity(3);
    let zero = Money::zero(spec.currency);
    let round = |m: Money| -> Result<i64, ProblemDetails> {
        i64::try_from(
            aifina_core::div_rounded(i128::from(m.minor), 100_000, RoundingMode::HalfUp)
                .map_err(invalid)?,
        )
        .map_err(invalid)
    };
    let mut cash = [zero; 3];
    for col in 0..3 {
        let mut totals = BTreeMap::new();
        for (code, amounts) in &source.balances {
            let mapped = (spec.map_account)(code)
                .ok_or_else(|| invalid(format!("unmapped statutory account {code}")))?;
            let target = match mapped.split_once('/') {
                Some((debit, credit)) => {
                    if amounts[col].minor < 0 {
                        credit
                    } else {
                        debit
                    }
                }
                None => &mapped,
            };
            let sum = totals.entry(target.to_owned()).or_insert(zero);
            *sum = sum.checked_add(amounts[col]).map_err(invalid)?;
        }
        let take = |map: &mut BTreeMap<String, Money>, key: &str| map.remove(key).unwrap_or(zero);
        let net = net_capex_advance(
            take(&mut totals, "advance"),
            zero.checked_sub(take(&mut totals, "advanceTax"))
                .map_err(invalid)?,
        )
        .map_err(asset_problem)?;
        let current = source.current_principal[col];
        let lease = take(&mut totals, "lease")
            .checked_add(current)
            .map_err(invalid)?;
        for (code, value) in [
            ("1150", net),
            ("1450", lease),
            ("1520", zero.checked_sub(current).map_err(invalid)?),
        ] {
            let sum = totals.entry(code.into()).or_insert(zero);
            *sum = sum.checked_add(value).map_err(invalid)?;
        }
        cash[col] = totals.get(spec.cash_line).copied().unwrap_or(zero);
        let mut leaves = |codes: &[&'static str], credit: bool| -> Result<Vec<_>, ProblemDetails> {
            codes
                .iter()
                .map(|&code| {
                    let mut amount = take(&mut totals, code);
                    if credit {
                        amount = zero.checked_sub(amount).map_err(invalid)?;
                    }
                    if amount.minor < 0 && code != "1370" {
                        return Err(invalid(format!("invalid sign for {code}")));
                    }
                    Ok(BalanceLine {
                        code,
                        amount,
                        frozen: code == spec.cash_line || code == "1370",
                        plug: code == spec.plug_line,
                    })
                })
                .collect()
        };
        let assets = leaves(
            &[
                "1110", "1150", "1170", "1210", "1220", "1230", "1250", "1260",
            ],
            false,
        )?;
        let equity = leaves(&["1310", "1340", "1370"], true)?;
        let mut liabilities = leaves(&["1410", "1420", "1450", "1510", "1520"], true)?;
        if !totals.is_empty() {
            return Err(invalid("unsupported statement mapping"));
        }
        let capital = equity
            .iter()
            .try_fold(zero, |a, b| a.checked_add(b.amount))
            .map_err(invalid)?;
        let anchor = BalanceLine {
            code: "1300",
            amount: capital,
            frozen: true,
            plug: false,
        };
        liabilities.push(anchor);
        let rounded = balance_statement(&assets, &liabilities, RoundingMode::HalfUp)
            .map_err(asset_problem)?;
        let detail =
            balance_statement(&equity, &[anchor], RoundingMode::HalfUp).map_err(asset_problem)?;
        for (code, v) in rounded
            .assets
            .into_iter()
            .chain(rounded.liabilities)
            .chain(detail.assets)
        {
            lines.entry(code).or_default()[col] = v;
        }
        for (code, v) in [
            (
                "1100",
                lines["1110"][col] + lines["1150"][col] + lines["1170"][col],
            ),
            (
                "1400",
                lines["1410"][col] + lines["1420"][col] + lines["1450"][col],
            ),
            ("1500", lines["1510"][col] + lines["1520"][col]),
            ("1600", rounded.total),
            ("1700", rounded.total),
            ("3300", detail.total),
            ("4500", round(cash[col])?),
        ] {
            lines.entry(code.into()).or_default()[col] = v;
        }
        let short = rounded.total - lines["1100"][col];
        lines.entry("1200".into()).or_default()[col] = short;
        traces.push(rounded.plug_trace_jcs);
        if detail.plug_trace_jcs != "[]" {
            traces.push(detail.plug_trace_jcs);
        }
    }
    for col in 0..2 {
        let mut net = zero;
        for code in [
            "4111", "4114", "4121", "4122", "4221", "4311", "4312", "4322", "4323", "2400", "2510",
            "2530",
        ] {
            let m = source.movements.get(code).map_or(zero, |v| v[col]);
            if code.starts_with('4') {
                net = net.checked_add(m).map_err(invalid)?;
            }
            lines.entry(code.into()).or_default()[col] = round(m)?;
        }
        if cash[col + 1].checked_add(net).map_err(invalid)? != cash[col] {
            return Err(invalid("gross flows do not reconcile to cash"));
        }
        for (code, parts) in [
            ("4100", &["4111", "4114", "4121", "4122"][..]),
            ("4200", &["4221"]),
            ("4300", &["4311", "4312", "4322", "4323"]),
            ("4400", &["4100", "4200", "4300"]),
            ("2500", &["2400", "2510", "2530"]),
        ] {
            let value = parts.iter().map(|k| lines[*k][col]).sum();
            lines.entry(code.into()).or_default()[col] = value;
        }
        if lines["4500"][col + 1] + lines["4400"][col] != lines["4500"][col] {
            return Err(invalid("rounded movements do not reconcile"));
        }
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
