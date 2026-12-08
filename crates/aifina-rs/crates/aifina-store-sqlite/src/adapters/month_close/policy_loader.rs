//! SQLite 3.54+ STRICT tax-pack/CoA policy resolver, org currency, license epoch, and bundle loaders.

use std::collections::BTreeMap;

use aifina_core::{
    BusinessDate, CurrencyCode, ProblemDetails, RationalRate, RoundingMode, jcs_sha256_hex,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::inputs::PayrollCloseSummary;
use aifina_ledger::domain::month_close::stages_tax::combine_rates;
use aifina_ledger::domain::periods::statutory_policy::{
    MonthCloseAccountRoles, OrgClosePolicyElections, PinnedMonthClosePolicy,
};
use aifina_ledger::ports::month_close::{LoadedCloseBundle, MonthCloseStageData};
use rusqlite::{Connection, OptionalExtension, params};

use super::db_err;
use super::ledger_facts::load_live_precheck_facts;

pub(super) const POLICY_KEY: &str = "ledger.month_close_policy";

const REQUIRED_TAX_CODES: [&str; 8] = [
    "PROFIT_TAX",
    "PROFIT_TAX_FB",
    "PROFIT_TAX_RB",
    "VAT_170_BARRIER",
    "LOSS_CARRYFORWARD_CAP",
    "FSBU10_FORCE_PERIOD_COST",
    "NORMATIVE_4PCT_FOT",
    "NORMATIVE_1PCT_REV",
];

pub(super) fn inputs_key(book: BookScope, period: &str) -> String {
    format!("ledger.month_close_inputs.{}.{period}", book.as_str())
}

pub(super) fn end_epoch_ms(d: BusinessDate) -> Result<i64, ProblemDetails> {
    d.inner()
        .at(23, 59, 59, 999_000_000)
        .in_tz("UTC")
        .map(|z| z.timestamp().as_millisecond())
        .map_err(db_err)
}

fn err_422(code: &str, msg: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, msg.into()).with_status(422)
}

fn parse_rounding(raw: &str) -> Result<RoundingMode, ProblemDetails> {
    match raw {
        "HALF_UP" => Ok(RoundingMode::HalfUp),
        "HALF_EVEN" => Ok(RoundingMode::HalfEven),
        "FLOOR" => Ok(RoundingMode::Floor),
        "CEIL" => Ok(RoundingMode::Ceil),
        "WHOLE_UNIT_HALF_UP" => Ok(RoundingMode::WholeUnitHalfUp),
        o => Err(err_422(
            "aifina.ledger.invalid_tax_pack_rule",
            format!("unsupported rounding_mode `{o}`"),
        )),
    }
}

pub(super) fn load_org_currency(
    conn: &Connection,
    org: &str,
) -> Result<CurrencyCode, ProblemDetails> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT functional_currency FROM core_organization WHERE id=?1",
            params![org],
            |r| r.get("functional_currency"),
        )
        .optional()
        .map_err(db_err)?;
    let s = raw.ok_or_else(|| {
        err_422(
            "aifina.ledger.missing_org_currency",
            format!("organization `{org}` functional_currency not found"),
        )
    })?;
    CurrencyCode::parse(&s)
        .map_err(|e| err_422("aifina.ledger.missing_org_currency", e.to_string()))
}

pub(super) fn load_license_admission_epoch(
    conn: &Connection,
    org: &str,
    admitted: Option<i64>,
) -> Result<i64, ProblemDetails> {
    if let Some(ep) = admitted {
        return Ok(ep);
    }
    let seq: Option<i64> = conn
        .query_row(
            "SELECT s.last_accepted_envelope_seq \
             FROM lic_org_scope_binding b \
             JOIN lic_scope_state s ON s.scope_key = b.scope_key \
             WHERE b.org_id = ?1 LIMIT 1",
            params![org],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    Ok(seq.unwrap_or(1))
}

pub(super) fn resolve_policy_from_pack(
    conn: &Connection,
    org: &str,
    book: BookScope,
    as_of: BusinessDate,
) -> Result<PinnedMonthClosePolicy, ProblemDetails> {
    let el_raw: Option<String> = conn
        .query_row(
            "SELECT value FROM org_setting WHERE org_id=?1 AND key=?2",
            params![org, POLICY_KEY],
            |r| r.get("value"),
        )
        .optional()
        .map_err(db_err)?;
    let el_str = el_raw.ok_or_else(|| {
        err_422(
            "aifina.ledger.missing_month_close_policy",
            "organization month-close policy elections not configured",
        )
    })?;
    let elections: OrgClosePolicyElections = serde_json::from_str(&el_str)
        .map_err(|e| err_422("aifina.ledger.invalid_month_close_policy", e.to_string()))?;
    elections.validate()?;

    let book_key = format!("coa.profile.close_roles.{}", book.as_str());
    let roles_raw: Option<String> = conn
        .query_row(
            "SELECT value FROM org_setting \
             WHERE org_id=?1 AND key IN (?2, 'coa.profile.close_roles.SHARED') \
             ORDER BY CASE WHEN key=?2 THEN 0 ELSE 1 END LIMIT 1",
            params![org, book_key],
            |r| r.get("value"),
        )
        .optional()
        .map_err(db_err)?;
    let roles_str = roles_raw.ok_or_else(|| {
        err_422(
            "aifina.ledger.missing_close_role",
            format!("installed CoA profile closeRoles not found for `{book_key}`"),
        )
    })?;
    let roles_map: BTreeMap<String, String> = serde_json::from_str(&roles_str)
        .map_err(|e| err_422("aifina.ledger.missing_close_role", e.to_string()))?;
    let roles = MonthCloseAccountRoles {
        bindings: roles_map,
    };

    let as_of_s = as_of.to_string();
    let mut stmt = conn
        .prepare(
            "SELECT tr.id, tr.tax_code, tr.valid_from, tr.rate_num, tr.rate_den, \
                    tr.rounding_mode, rp.manifest_hash \
             FROM tax_rule tr \
             JOIN regc_package rp ON rp.id = tr.content_package_id \
             WHERE tr.superseded_at IS NULL \
               AND tr.valid_from <= ?1 \
               AND (tr.valid_to IS NULL OR tr.valid_to > ?1) \
               AND tr.tax_code IN ('PROFIT_TAX','PROFIT_TAX_FB','PROFIT_TAX_RB','VAT_170_BARRIER',\
                                   'LOSS_CARRYFORWARD_CAP','FSBU10_FORCE_PERIOD_COST',\
                                   'NORMATIVE_4PCT_FOT','NORMATIVE_1PCT_REV') \
             ORDER BY tr.tax_code, tr.priority DESC, tr.valid_from DESC, tr.id DESC",
        )
        .map_err(db_err)?;
    struct RuleRow {
        id: String,
        valid_from: String,
        rate: RationalRate,
        rounding: RoundingMode,
        pack_sha256: String,
    }
    let rows = stmt
        .query_map(params![as_of_s], |r| {
            Ok((
                r.get::<_, String>("id")?,
                r.get::<_, String>("tax_code")?,
                r.get::<_, String>("valid_from")?,
                r.get::<_, i64>("rate_num")?,
                r.get::<_, i64>("rate_den")?,
                r.get::<_, String>("rounding_mode")?,
                r.get::<_, String>("manifest_hash")?,
            ))
        })
        .map_err(db_err)?;
    let mut rules: BTreeMap<String, RuleRow> = BTreeMap::new();
    for item in rows {
        let (id, code, valid_from, num, den, rnd_s, pack_sha256) = item.map_err(db_err)?;
        if rules.contains_key(&code) {
            continue;
        }
        let rate = RationalRate::new(num, den)
            .map_err(|e| err_422("aifina.ledger.invalid_tax_pack_rule", e.to_string()))?;
        rules.insert(
            code,
            RuleRow {
                id,
                valid_from,
                rate,
                rounding: parse_rounding(&rnd_s)?,
                pack_sha256,
            },
        );
    }
    for req in REQUIRED_TAX_CODES {
        if !rules.contains_key(req) {
            return Err(err_422(
                "aifina.ledger.missing_tax_pack_rule",
                format!("verified tax pack rule `{req}` missing as of {as_of_s}"),
            ));
        }
    }
    let pt = &rules["PROFIT_TAX"];
    let fb = &rules["PROFIT_TAX_FB"];
    let rb = &rules["PROFIT_TAX_RB"];
    let mut pack_sha256 = pt.pack_sha256.clone();
    if let Some(ru_sha) = crate::adapters::ru_vat::stage_6v::active_ru_pack_sha256(conn, org)? {
        pack_sha256 = jcs_sha256_hex(&(&pack_sha256, &ru_sha)).map_err(db_err)?;
    }
    let sum_r = combine_rates(fb.rate, rb.rate)?;
    if i128::from(sum_r.num) * i128::from(pt.rate.den)
        != i128::from(pt.rate.num) * i128::from(sum_r.den)
    {
        return Err(err_422(
            "aifina.ledger.invalid_tax_pack_rule",
            "PROFIT_TAX_FB + PROFIT_TAX_RB != PROFIT_TAX in verified tax pack",
        ));
    }
    let fsbu10_from = BusinessDate::parse(&rules["FSBU10_FORCE_PERIOD_COST"].valid_from)
        .map_err(|e| err_422("aifina.ledger.invalid_tax_pack_rule", e.to_string()))?;
    let snap_tuple: Vec<(&str, &str, &str, i64, i64, &str)> = rules
        .iter()
        .map(|(k, v)| {
            (
                k.as_str(),
                v.id.as_str(),
                v.valid_from.as_str(),
                v.rate.num,
                v.rate.den,
                v.pack_sha256.as_str(),
            )
        })
        .collect();
    let rule_snapshot_hash =
        jcs_sha256_hex(&(&snap_tuple, &elections, &roles.bindings)).map_err(db_err)?;
    let pol = PinnedMonthClosePolicy {
        force_period_cost_from: fsbu10_from,
        direct_costing_enabled: elections.direct_costing_enabled,
        transit_max_business_days: elections.transit_max_business_days,
        vat_barrier_threshold: rules["VAT_170_BARRIER"].rate,
        loss_carryforward_cap: rules["LOSS_CARRYFORWARD_CAP"].rate,
        profit_tax_fb_rate: fb.rate,
        profit_tax_rb_rate: rb.rate,
        normative_fot_cap_rate: rules["NORMATIVE_4PCT_FOT"].rate,
        normative_rev_cap_rate: rules["NORMATIVE_1PCT_REV"].rate,
        rounding: pt.rounding,
        special_tax_regime: elections.special_tax_regime,
        vat_5pct_rule_enabled: elections.vat_5pct_rule_enabled,
        vat_os_monthly_proportion: elections.vat_os_monthly_proportion,
        pack_sha256,
        rule_snapshot_hash,
        roles,
    };
    pol.validate()?;
    Ok(pol)
}

pub(super) fn load_close_bundle(
    conn: &Connection,
    org: &str,
    book: BookScope,
    period: &str,
    end: BusinessDate,
    admitted_epoch: Option<i64>,
) -> Result<LoadedCloseBundle, ProblemDetails> {
    let cur = load_org_currency(conn, org)?;
    let coa_sha: String = conn
        .query_row(
            "SELECT profile_sha256 FROM fin_coa_profile WHERE org_id=?1 AND book_scope IN (?2,'SHARED') ORDER BY updated_at DESC LIMIT 1",
            params![org, book.as_str()],
            |r| r.get("profile_sha256"),
        )
        .optional()
        .map_err(db_err)?
        .ok_or_else(|| {
            err_422(
                "aifina.ledger.missing_coa_profile",
                format!("CoA profile not installed for book `{}`", book.as_str()),
            )
        })?;
    let (max_seq, cnt): (i64, i64) = conn
        .query_row(
            "SELECT COALESCE(MAX(sequence), 0) AS max_seq, COUNT(*) AS cnt \
             FROM fin_journal_entry \
             WHERE org_id=?1 AND book_code=?2 AND posting_period=?3 \
               AND entry_kind NOT IN ('month_close','year_reformation') AND close_run_id IS NULL",
            params![org, book.as_str(), period],
            |r| Ok((r.get("max_seq")?, r.get("cnt")?)),
        )
        .map_err(db_err)?;
    let end_ms = end_epoch_ms(end)?;
    let mut fx_stmt = conn
        .prepare(
            "SELECT currency_from,currency_to,rate_date,rate_nano,unit_scale \
             FROM ref_exchange_rate WHERE rate_date <= ?1 \
             ORDER BY currency_from,currency_to,rate_date,created_at",
        )
        .map_err(db_err)?;
    let fx_vec: Vec<(String, String, i64, i64, i64)> = fx_stmt
        .query_map(params![end_ms], |r| {
            Ok((
                r.get("currency_from")?,
                r.get("currency_to")?,
                r.get("rate_date")?,
                r.get("rate_nano")?,
                r.get("unit_scale")?,
            ))
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)?;
    let fx_rates_digest = jcs_sha256_hex(&fx_vec).map_err(db_err)?;
    let year_prefix = format!("{}-%", &period[..4]);
    let mut p_stmt = conn
        .prepare(
            "SELECT id,in_period_month,amount_minor FROM pay_calc_register \
             WHERE org_id=?1 AND in_period_month LIKE ?2 AND in_period_month <= ?3 \
             ORDER BY in_period_month, id",
        )
        .map_err(db_err)?;
    let pay_rows: Vec<(String, String, i64)> = p_stmt
        .query_map(params![org, year_prefix, period], |r| {
            Ok((
                r.get("id")?,
                r.get("in_period_month")?,
                r.get("amount_minor")?,
            ))
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)?;
    let (mut ytd, mut per) = (0i64, 0i64);
    for (_, m, a) in &pay_rows {
        ytd = ytd.saturating_add(*a);
        if m == period {
            per = per.saturating_add(*a);
        }
    }
    let pay_digest = jcs_sha256_hex(&pay_rows).map_err(db_err)?;
    let sd_raw: Option<String> = conn
        .query_row(
            "SELECT value FROM org_setting WHERE org_id=?1 AND key=?2",
            params![org, inputs_key(book, period)],
            |r| r.get("value"),
        )
        .optional()
        .map_err(db_err)?;
    let sd_str = sd_raw.ok_or_else(|| {
        err_422(
            "aifina.ledger.missing_close_inputs",
            format!("month-close inputs missing for {}/{period}", book.as_str()),
        )
    })?;
    let stage_data: MonthCloseStageData = serde_json::from_str(&sd_str).map_err(db_err)?;
    let live_precheck = load_live_precheck_facts(conn, org, book, period, end_ms, cur)?;
    let epoch = load_license_admission_epoch(conn, org, admitted_epoch)?;
    Ok(LoadedCloseBundle {
        functional_currency: cur,
        coa_profile_sha256: coa_sha,
        regular_watermark_seq: max_seq,
        regular_entry_count: cnt,
        fx_rates_digest,
        payroll: PayrollCloseSummary {
            ytd_fot_minor: ytd,
            period_gross_minor: per,
            register_version_digest: pay_digest,
        },
        stage_data,
        live_precheck,
        license_admission_epoch: epoch,
    })
}
