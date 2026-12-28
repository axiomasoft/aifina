//! SQLite 3.54+ STRICT tax-pack/CoA policy resolver, org currency, license epoch, and bundle loaders.

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, CurrencyCode, ProblemDetails, jcs_sha256_hex};
use aifina_ledger::adapters::month_close::policy_storage::{
    OrgPackBinding, PackRuleCandidate, assemble_pinned_close_policy,
};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::inputs::PayrollCloseSummary;
use aifina_ledger::domain::periods::statutory_policy::{
    MonthCloseAccountRoles, OrgClosePolicyElections, PinnedMonthClosePolicy,
};
use aifina_ledger::ports::month_close::{LoadedCloseBundle, MonthCloseInputs};
use rusqlite::{Connection, OptionalExtension, params};

use super::db_err;
use super::ledger_facts::load_live_precheck_facts;

pub(super) const POLICY_KEY: &str = "ledger.month_close_policy";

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

fn load_org_pack_binding(
    conn: &Connection,
    org: &str,
    as_of_s: &str,
) -> Result<OrgPackBinding, ProblemDetails> {
    let mut binding = OrgPackBinding::default();
    let fu: Option<(String, String)> = conn
        .query_row(
            "SELECT i.content_sha256, rg.code \
             FROM tax_filing_unit u \
             JOIN tax_regime rg ON rg.org_id = u.org_id AND rg.id = u.regime_id \
             JOIN tax_pack_install i ON i.org_id = u.org_id AND i.id = rg.pack_install_id \
             WHERE u.org_id = ?1 AND u.effective_from <= ?2 \
               AND (u.effective_to IS NULL OR u.effective_to > ?2) \
               AND u.superseded_at_ms IS NULL AND i.status = 'ACTIVE' \
               AND EXISTS (SELECT 1 FROM regc_package rp JOIN tax_rule tr ON tr.content_package_id = rp.id \
                           WHERE rp.manifest_hash = i.content_sha256 AND tr.tax_code = 'PROFIT_TAX') \
             ORDER BY (u.parent_filing_unit_id IS NULL) DESC, u.effective_from DESC, u.recorded_at_ms DESC, u.id DESC LIMIT 1",
            params![org, as_of_s],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_err)?;
    if let Some((sha, reg)) = fu {
        binding.pack_sha256 = Some(sha);
        binding.regime_code = Some(reg);
    }
    if binding.pack_sha256.is_none() {
        binding.pack_sha256 = conn
            .query_row(
                "SELECT i.content_sha256 FROM tax_pack_install i \
                 WHERE i.org_id = ?1 AND i.status = 'ACTIVE' \
                   AND EXISTS (SELECT 1 FROM regc_package rp JOIN tax_rule tr ON tr.content_package_id = rp.id \
                               WHERE rp.manifest_hash = i.content_sha256 AND tr.tax_code = 'PROFIT_TAX') \
                 ORDER BY i.installed_at_ms DESC, i.id DESC LIMIT 1",
                params![org],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
    }
    if binding.pack_sha256.is_none() {
        let pol_jcs: Option<String> = conn
            .query_row(
                "SELECT policy_jcs FROM fin_statutory_policy_version \
                 WHERE org_id = ?1 AND valid_from <= ?2 ORDER BY valid_from DESC, recorded_at DESC, id DESC LIMIT 1",
                params![org, as_of_s],
                |r| r.get(0),
            )
            .optional()
            .map_err(db_err)?;
        binding.apply_statutory_policy_jcs_fallback(pol_jcs.as_deref());
    }
    let settings_raw: Option<String> = conn
        .query_row(
            "SELECT CAST(settings AS TEXT) FROM core_organization WHERE id = ?1",
            params![org],
            |r| r.get(0),
        )
        .optional()
        .map_err(db_err)?;
    binding.apply_org_settings_fallback(settings_raw.as_deref());
    Ok(binding)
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
    let binding = load_org_pack_binding(conn, org, &as_of_s)?;
    let mut stmt = conn
        .prepare(
            "SELECT tr.id, tr.tax_code, tr.regime_code, tr.valid_from, tr.rate_num, tr.rate_den, \
                    tr.rounding_mode, tr.priority, (tr.org_id IS NOT NULL) AS is_org_scoped, \
                    tr.content_package_id, rp.manifest_hash \
             FROM tax_rule tr \
             JOIN regc_package rp ON rp.id = tr.content_package_id \
             WHERE (tr.org_id IS NULL OR tr.org_id = ?1) \
               AND rp.pack_kind IN ('tax_pack', 'federal_base') \
               AND tr.superseded_at IS NULL AND tr.superseded_at_ms IS NULL \
               AND tr.valid_from <= ?2 \
               AND (tr.valid_to IS NULL OR tr.valid_to > ?2) \
               AND tr.rate_num IS NOT NULL AND tr.rate_den IS NOT NULL \
               AND tr.tax_code IN ('PROFIT_TAX','PROFIT_TAX_FB','PROFIT_TAX_RB','VAT_170_BARRIER',\
                                   'LOSS_CARRYFORWARD_CAP','FSBU10_FORCE_PERIOD_COST',\
                                   'NORMATIVE_4PCT_FOT','NORMATIVE_1PCT_REV') \
             ORDER BY tr.content_package_id, tr.tax_code, (tr.org_id IS NOT NULL) DESC, tr.priority DESC, tr.valid_from DESC, tr.id DESC",
        )
        .map_err(db_err)?;
    let candidates: Vec<PackRuleCandidate> = stmt
        .query_map(params![org, as_of_s], |r| {
            Ok(PackRuleCandidate {
                id: r.get("id")?,
                tax_code: r.get("tax_code")?,
                regime_code: r.get("regime_code")?,
                valid_from: r.get("valid_from")?,
                rate_num: r.get("rate_num")?,
                rate_den: r.get("rate_den")?,
                rounding_mode: r.get("rounding_mode")?,
                priority: r.get("priority")?,
                is_org_scoped: r.get::<_, i64>("is_org_scoped")? != 0,
                content_package_id: r.get("content_package_id")?,
                pack_sha256: r.get("manifest_hash")?,
            })
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)?;
    let mut pol = assemble_pinned_close_policy(as_of, elections, roles, &binding, &candidates)?;
    if let Some(ru_sha) = crate::adapters::ru_vat::stage_6v::active_ru_pack_sha256(conn, org)? {
        pol.pack_sha256 = jcs_sha256_hex(&(&pol.pack_sha256, &ru_sha)).map_err(db_err)?;
    }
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
        ytd = ytd.checked_add(*a).ok_or_else(|| {
            err_422(
                "aifina.ledger.amount_overflow",
                "payroll register sum overflows i64",
            )
        })?;
        if m == period {
            per = per.checked_add(*a).ok_or_else(|| {
                err_422(
                    "aifina.ledger.amount_overflow",
                    "payroll register sum overflows i64",
                )
            })?;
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
    let stage_data: MonthCloseInputs = serde_json::from_str(&sd_str).map_err(db_err)?;
    let live_precheck = load_live_precheck_facts(conn, org, book, period, end_ms, cur)?;
    Ok(LoadedCloseBundle {
        functional_currency: cur,
        coa_profile_sha256: coa_sha,
        regular_watermark_seq: max_seq,
        regular_entry_count: cnt,
        quarter_vat_turnover: crate::adapters::ru_vat::stage_6v::quarter_vat_turnover(
            conn, org, book, period, cur,
        )?,
        fx_rates_digest,
        payroll: PayrollCloseSummary {
            ytd_fot_minor: ytd,
            period_gross_minor: per,
            register_version_digest: pay_digest,
        },
        stage_data,
        live_precheck,
        license_admission_epoch: admitted_epoch,
    })
}

#[cfg(test)]
#[path = "policy_loader_tests.rs"]
mod tests;
