//! Installed VAT pack reads and quarterly payable turnover shared by both stores.

use crate::engines::ports::RuVatPackConfig;
use crate::engines::vat::codec::{err_pd, map_db_error as db_err, quarter_month_bounds};
use crate::engines::vat::sql_repo::{Args, VatSqlDriver};
use crate::engines::vat::stage_6v_bridge::{
    PendingSeparateProp, finalize_stage_6v_with_rounding, installed_stage_6v_pack,
    prepare_stage_6v_wasm,
};
use aifina_core::{CurrencyCode, ProblemDetails, WireMoney};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::inputs::Vat170Input;
use aifina_ledger::domain::month_close::stages_tax::Vat170Plan;
use aifina_ledger::domain::month_close::{
    QuarterVatTurnover, is_quarter_end_period, quarter_for_period,
};
use aifina_ledger::domain::periods::statutory_policy::PinnedMonthClosePolicy;

macro_rules! pack_sql {
    ($sel:literal, $extra:literal) => {
        concat!(
            $sel,
            " FROM tax_pack_install i JOIN tax_jurisdiction j ON j.id=i.jurisdiction_id \
             WHERE i.org_id=$1 AND j.iso_code='RU' AND i.pack_code LIKE 'pack.ru.vat.%' AND i.status='ACTIVE'",
            $extra,
            " ORDER BY i.installed_at_ms DESC, i.id DESC LIMIT 1"
        )
    };
}

/// Returns the active installed RU VAT pack's `content_sha256` if present (mixed into close fingerprint).
pub async fn active_ru_pack_sha256<D: VatSqlDriver>(
    drv: &mut D,
) -> Result<Option<String>, ProblemDetails> {
    let args = Args::default().t(drv.org_id().as_str()).0;
    let Some(r) = drv
        .fetch_all(pack_sql!("SELECT i.content_sha256", ""), args)
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    r.os("content_sha256")
}

/// Loads the active installed RU VAT pack config if present (returns `None` on non-RU orgs).
pub async fn load_optional_ru_pack<D: VatSqlDriver>(
    drv: &mut D,
) -> Result<Option<RuVatPackConfig>, ProblemDetails> {
    let args = Args::default().t(drv.org_id().as_str()).0;
    let Some(r) = drv
        .fetch_all(
            pack_sql!("SELECT i.pack_data_jcs, i.manifest_jcs", ""),
            args,
        )
        .await?
        .into_iter()
        .next()
    else {
        return Ok(None);
    };
    RuVatPackConfig::from_installed_pack_data(&r.s("pack_data_jcs")?, &r.s("manifest_jcs")?)
        .map(Some)
}

/// Captures ordinary postings to the signed payable account and their watermark in one scan.
/// Reads component bytes only after a changed fingerprint requires a new run.
pub async fn quarter_vat_turnover<D: VatSqlDriver>(
    drv: &mut D,
    book: BookScope,
    period: &str,
    cur: CurrencyCode,
) -> Result<Option<QuarterVatTurnover>, ProblemDetails> {
    if book != BookScope::Rsbu || !is_quarter_end_period(period) {
        return Ok(None);
    }
    let org = drv.org_id().as_str().to_owned();
    let pack_rows = drv
        .fetch_all(
            pack_sql!(
                "SELECT i.content_sha256, i.pack_data_jcs, i.manifest_jcs",
                " AND i.module_bytes IS NOT NULL"
            ),
            Args::default().t(&org).0,
        )
        .await?;
    let Some(row) = pack_rows.first() else {
        return Ok(None);
    };
    let Some((_, pack)) =
        installed_stage_6v_pack(&row.s("pack_data_jcs")?, &row.s("manifest_jcs")?)?
    else {
        return Ok(None);
    };
    let (start, end) = quarter_month_bounds(&quarter_for_period(period)?)?;
    let args = Args::default()
        .ts(&[
            &org,
            &start,
            &end,
            pack.coa_code("vat_payable")?,
            cur.as_str(),
        ])
        .0;
    let totals = drv
        .fetch_all(
            include_str!("../sql/month_close/quarter_vat_turnover.sql"),
            args,
        )
        .await?;
    let total = totals
        .first()
        .ok_or_else(|| db_err("quarter VAT aggregate missing"))?;
    if total.i("wrong_currency")? != 0 {
        return Err(err_pd(
            422,
            "aifina.ledger.currency_mismatch",
            "VAT payable postings use different functional currencies",
        ));
    }
    Ok(Some(QuarterVatTurnover {
        pack_sha256: row.s("content_sha256")?,
        last_sequence: total.i("last_sequence")?,
        line_count: total.i("line_count")?,
        balance: WireMoney::new(total.i("balance")?, cur),
    }))
}

/// Runs the pinned VAT component and rounds the balance used for the close fingerprint.
pub async fn resolve_stage_6v_with_runner<D: VatSqlDriver>(
    drv: &mut D,
    qtr: &str,
    input: &Vat170Input,
    pol: &PinnedMonthClosePolicy,
    turnover: &QuarterVatTurnover,
    run_wasm: impl FnOnce(&[u8], &str, &str) -> Result<String, ProblemDetails>,
) -> Result<(Vat170Plan, PendingSeparateProp), ProblemDetails> {
    let args = Args::default()
        .ts(&[drv.org_id().as_str(), &turnover.pack_sha256])
        .0;
    let rows = drv
        .fetch_all(
            pack_sql!(
                "SELECT i.pack_data_jcs, i.manifest_jcs, i.module_bytes",
                " AND i.content_sha256=$2 AND i.module_bytes IS NOT NULL"
            ),
            args,
        )
        .await?;
    let r = rows.first().ok_or_else(|| {
        err_pd(
            409,
            "aifina.ledger.close_pack_changed",
            "pinned VAT pack is no longer active",
        )
    })?;
    let prep = prepare_stage_6v_wasm(
        &r.s("pack_data_jcs")?,
        &r.s("manifest_jcs")?,
        qtr,
        input,
        pol,
    )?
    .ok_or_else(|| db_err("installed VAT component has no signed digest"))?;
    let meta = run_wasm(&r.blob("module_bytes")?, &prep.digest, &prep.batch_jcs)?;
    finalize_stage_6v_with_rounding(
        qtr,
        input,
        &prep.pack,
        &prep.snap,
        &meta,
        turnover.balance.currency,
        turnover.balance.minor,
    )
}
