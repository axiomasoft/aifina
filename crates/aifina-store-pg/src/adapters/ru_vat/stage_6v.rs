//! PostgreSQL 19 Stage 6V Art. 170 WASM execution, Section 3 rounding & `ru_vat_separate_prop` hook.

use aifina_core::{CurrencyCode, JournalEntryId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::domain::coa::BookScope;
use aifina_ledger::domain::month_close::QuarterVatTurnover;
use aifina_ledger::domain::month_close::inputs::Vat170Input;
use aifina_ledger::domain::month_close::stages_tax::Vat170Plan;
use aifina_ledger::domain::periods::statutory_policy::PinnedMonthClosePolicy;
use aifina_store_sqlite::engines::ports::{RuVatPackConfig, RuVatRepository};
use aifina_store_sqlite::engines::vat::codec::err_pd;
use aifina_store_sqlite::engines::vat::pack_storage::{
    active_ru_pack_sha256 as sql_pack_sha, load_optional_ru_pack,
    quarter_vat_turnover as load_turnover, resolve_stage_6v_with_runner,
};
use aifina_store_sqlite::engines::vat::sql_repo::SqlRuVatRepo;
use aifina_store_sqlite::engines::vat::stage_6v_bridge::{
    PendingSeparateProp, build_separate_prop_row, map_wasm_art170_err,
};
use aifina_tax_host::tax_pack_host::TaxPackHost;
use sqlx::PgConnection;

use super::driver::PgVatDriver;

pub(crate) async fn active_ru_pack_sha256(
    conn: &mut PgConnection,
    org: &str,
) -> Result<Option<String>, ProblemDetails> {
    sql_pack_sha(&mut PgVatDriver::read_org(conn, org)?).await
}

pub(crate) async fn load_optional_ru_pack_config(
    conn: &mut PgConnection,
    org: &str,
) -> Result<Option<RuVatPackConfig>, ProblemDetails> {
    load_optional_ru_pack(&mut PgVatDriver::read_org(conn, org)?).await
}

pub(crate) async fn quarter_vat_turnover(
    conn: &mut PgConnection,
    org: &str,
    book: BookScope,
    period: &str,
    cur: CurrencyCode,
) -> Result<Option<QuarterVatTurnover>, ProblemDetails> {
    load_turnover(&mut PgVatDriver::read_org(conn, org)?, book, period, cur).await
}

pub(crate) async fn resolve_stage_6v_wasm(
    conn: &mut PgConnection,
    org: &str,
    qtr: &str,
    input: &Vat170Input,
    pol: &PinnedMonthClosePolicy,
    turnover: &QuarterVatTurnover,
    now_ms: i64,
) -> Result<(Vat170Plan, PendingSeparateProp), ProblemDetails> {
    let mut drv = PgVatDriver::read_org(conn, org)?;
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
    .await
}

pub(crate) async fn persist_pending_separate_prop(
    conn: &mut PgConnection,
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
    SqlRuVatRepo(PgVatDriver::with_ctx(conn, ctx, ""))
        .insert_separate_prop(&row)
        .await
}
