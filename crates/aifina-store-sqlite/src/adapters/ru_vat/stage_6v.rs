//! SQLite 3.54+ STRICT Stage 6V Art. 170 WASM execution, Section 3 rounding & `ru_vat_separate_prop` hook.

use aifina_core::{CurrencyCode, JournalEntryId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::QuarterVatTurnover;
use aifina_ledger::domain::month_close::inputs::Vat170Input;
use aifina_ledger::domain::month_close::stages_tax::Vat170Plan;
use aifina_ledger::domain::periods::statutory_policy::PinnedMonthClosePolicy;
use aifina_pack_ru_connector::ports::{RuVatPackConfig, RuVatRepository};
use aifina_pack_ru_connector::vat::codec::{err_pd, map_db_error as db_err};
use aifina_pack_ru_connector::vat::pack_storage::{
    active_ru_pack_sha256 as sql_pack_sha, load_optional_ru_pack,
    quarter_vat_turnover as load_turnover, resolve_stage_6v_with_runner,
};
use aifina_pack_ru_connector::vat::sql_repo::SqlRuVatRepo;
use aifina_pack_ru_connector::vat::stage_6v_bridge::{
    PendingSeparateProp, build_separate_prop_row, map_wasm_art170_err,
};
use aifina_wasm_host::tax_pack_host::TaxPackHost;
use futures_util::FutureExt;
use rusqlite::Connection;

use super::driver::SqliteVatDriver;

pub(crate) fn active_ru_pack_sha256(
    conn: &Connection,
    org: &str,
) -> Result<Option<String>, ProblemDetails> {
    sql_pack_sha(&mut SqliteVatDriver::read_org(conn, org)?)
        .now_or_never()
        .ok_or_else(|| db_err("async sqlite"))?
}

pub(crate) fn load_optional_ru_pack_config(
    conn: &Connection,
    org: &str,
) -> Result<Option<RuVatPackConfig>, ProblemDetails> {
    load_optional_ru_pack(&mut SqliteVatDriver::read_org(conn, org)?)
        .now_or_never()
        .ok_or_else(|| db_err("async sqlite"))?
}

pub(crate) fn quarter_vat_turnover(
    conn: &Connection,
    org: &str,
    book: BookScope,
    period: &str,
    cur: CurrencyCode,
) -> Result<Option<QuarterVatTurnover>, ProblemDetails> {
    load_turnover(
        &mut SqliteVatDriver::read_org(conn, org)?,
        book,
        period,
        cur,
    )
    .now_or_never()
    .ok_or_else(|| db_err("async sqlite"))?
}

pub(crate) fn resolve_stage_6v_wasm(
    conn: &Connection,
    org: &str,
    qtr: &str,
    input: &Vat170Input,
    pol: &PinnedMonthClosePolicy,
    turnover: &QuarterVatTurnover,
    now_ms: i64,
) -> Result<(Vat170Plan, PendingSeparateProp), ProblemDetails> {
    let mut drv = SqliteVatDriver::read_org(conn, org)?;
    resolve_stage_6v_with_runner(
        &mut drv,
        qtr,
        input,
        pol,
        turnover,
        |wasm, digest, batch| {
            let mut host = TaxPackHost::from_verified_source(wasm, digest, org, now_ms)
                .map_err(map_wasm_art170_err)?;
            let deltas = host
                .run_period_procedure("ru.vat.art170_5pct", batch)
                .map_err(map_wasm_art170_err)?;
            deltas
                .into_iter()
                .next()
                .map(|d| d.metadata_json)
                .ok_or_else(|| {
                    err_pd(
                        422,
                        "aifina.ledger.vat170_wasm_empty",
                        "empty WASM Art.170 output",
                    )
                })
        },
    )
    .now_or_never()
    .ok_or_else(|| db_err("async sqlite"))?
}

pub(crate) fn persist_pending_separate_prop(
    conn: &Connection,
    ctx: &TenantCtx,
    pending: PendingSeparateProp,
    stage_6v_snap_id: &PrefixedUlid,
    adjustment_entry_id: Option<&JournalEntryId>,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    let row = build_separate_prop_row(
        &ctx.org_id,
        &pending,
        Some(stage_6v_snap_id.clone()),
        adjustment_entry_id.cloned(),
        now_ms,
    )?;
    SqlRuVatRepo(SqliteVatDriver::with_ctx(conn, ctx, ""))
        .insert_separate_prop(&row)
        .now_or_never()
        .ok_or_else(|| db_err("async sqlite"))?
}
