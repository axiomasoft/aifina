//! SQLite 3.54+ STRICT Stage 6V Art. 170 WASM execution & `ru_vat_separate_prop` persistence hook.

use aifina_core::{CurrencyCode, JournalEntryId, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::domain::month_close::inputs::Vat170Input;
use aifina_ledger::domain::month_close::stages_tax::Vat170Plan;
use aifina_pack_ru_connector::ports::{RuVatPackConfig, RuVatRepository};
use aifina_pack_ru_connector::vat::stage_6v_bridge::{
    Art170Outcome, SeparatePropParams, build_art170_batch_from_close_input,
    build_separate_prop_row, decode_wasm_art170_plan,
};
use aifina_wasm_host::tax_pack_host::TaxPackHost;
use futures_util::FutureExt;
use rusqlite::{Connection, OptionalExtension, params};

use super::books::{SqliteRuVatRepo, db_err};

fn wasm_err(e: impl ToString) -> ProblemDetails {
    let d = e.to_string();
    let code = if d.contains("vat170_missing_base") {
        "aifina.ledger.vat170_missing_base"
    } else {
        "aifina.ledger.vat170_wasm_failed"
    };
    ProblemDetails::from_code(code, d).with_status(422)
}

/// Transaction-local Stage 6V Art. 170 outcome queued for atomic `ru_vat_separate_prop` write.
pub(crate) struct PendingSeparateProp {
    pub(crate) vat_period: String,
    pub(crate) exp_total_minor: i64,
    pub(crate) exp_exempt_minor: i64,
    pub(crate) cur: CurrencyCode,
    pub(crate) outcome: Art170Outcome,
}

/// Returns the active installed RU VAT pack's `content_sha256` if present (mixed into close fingerprint).
pub(crate) fn active_ru_pack_sha256(
    conn: &Connection,
    org: &str,
) -> Result<Option<String>, ProblemDetails> {
    conn.query_row(
        "SELECT i.content_sha256 FROM tax_pack_install i \
         JOIN tax_jurisdiction j ON j.id = i.jurisdiction_id \
         WHERE i.org_id=?1 AND j.iso_code='RU' AND i.pack_code LIKE 'pack.ru.vat.%' AND i.status='ACTIVE' \
         ORDER BY i.installed_at_ms DESC, i.id DESC LIMIT 1",
        params![org],
        |r| r.get("content_sha256"),
    )
    .optional()
    .map_err(db_err)
}

/// Loads the active installed RU VAT pack config if present (returns `None` on non-RU orgs).
pub(crate) fn load_optional_ru_pack_config(
    conn: &Connection,
    org: &str,
) -> Result<Option<RuVatPackConfig>, ProblemDetails> {
    let row = conn
        .query_row(
            "SELECT i.pack_data_jcs, i.manifest_jcs FROM tax_pack_install i \
             JOIN tax_jurisdiction j ON j.id = i.jurisdiction_id \
             WHERE i.org_id=?1 AND j.iso_code='RU' AND i.pack_code LIKE 'pack.ru.vat.%' AND i.status='ACTIVE' \
             ORDER BY i.installed_at_ms DESC, i.id DESC LIMIT 1",
            params![org],
            |r| {
                Ok((
                    r.get::<_, String>("pack_data_jcs")?,
                    r.get::<_, String>("manifest_jcs")?,
                ))
            },
        )
        .optional()
        .map_err(db_err)?;
    let Some((pd, mj)) = row else { return Ok(None) };
    RuVatPackConfig::from_installed_pack_data(&pd, &mj).map(Some)
}

/// Evaluates Stage 6V via the installed compiled `packs/ru.wasm` component when an active RU pack is installed.
pub(crate) fn try_resolve_stage_6v_wasm(
    conn: &Connection,
    org: &str,
    qtr: &str,
    input: &Vat170Input,
    cur: CurrencyCode,
    now_ms: i64,
) -> Result<Option<(Vat170Plan, PendingSeparateProp)>, ProblemDetails> {
    let row = conn
        .query_row(
            "SELECT i.pack_data_jcs, i.manifest_jcs, i.module_bytes \
             FROM tax_pack_install i \
             JOIN tax_jurisdiction j ON j.id = i.jurisdiction_id \
             WHERE i.org_id = ?1 AND j.iso_code = 'RU' AND i.pack_code LIKE 'pack.ru.vat.%' \
               AND i.status = 'ACTIVE' AND i.module_bytes IS NOT NULL \
             ORDER BY i.installed_at_ms DESC, i.id DESC LIMIT 1",
            params![org],
            |r| {
                Ok((
                    r.get::<_, String>("pack_data_jcs")?,
                    r.get::<_, String>("manifest_jcs")?,
                    r.get::<_, Vec<u8>>("module_bytes")?,
                ))
            },
        )
        .optional()
        .map_err(db_err)?;
    let Some((pd, mj, wasm)) = row else {
        return Ok(None);
    };
    let manifest: aifina_tax::domain::pack::Manifest = serde_json::from_str(&mj).map_err(db_err)?;
    let Some(digest) = manifest.wasm_module_sha256.as_deref() else {
        return Ok(None);
    };
    let pack = RuVatPackConfig::from_installed_pack_data(&pd, &mj)?;
    let (snap, batch_jcs) = build_art170_batch_from_close_input(qtr, input, &pack)?;
    let mut host =
        TaxPackHost::from_verified_source(&wasm, digest, org, now_ms).map_err(wasm_err)?;
    let deltas = host
        .run_period_procedure("ru.vat.art170_5pct", &batch_jcs)
        .map_err(wasm_err)?;
    let meta = deltas
        .first()
        .map(|d| d.metadata_json.as_str())
        .ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.ledger.vat170_wasm_empty",
                "empty WASM Art.170 output",
            )
            .with_status(422)
        })?;
    let (plan, outcome) = decode_wasm_art170_plan(
        &pack,
        &snap,
        meta,
        cur,
        input.allocated_ohr_exempt_minor,
        input.direct_exempt_cost_minor,
    )?;
    let exp_exempt = input
        .direct_exempt_cost_minor
        .checked_add(input.allocated_ohr_exempt_minor)
        .ok_or_else(|| db_err("exp_exempt overflow"))?;
    Ok(Some((
        plan,
        PendingSeparateProp {
            vat_period: qtr.to_owned(),
            exp_total_minor: input.total_aggregate_cost_minor,
            exp_exempt_minor: exp_exempt,
            cur,
            outcome,
        },
    )))
}

/// Persists `ru_vat_separate_prop` atomically inside the month-close TX right after Stage 6V snapshot write.
pub(crate) fn persist_pending_separate_prop(
    conn: &Connection,
    ctx: &TenantCtx,
    pending: PendingSeparateProp,
    stage_6v_snap_id: &PrefixedUlid,
    adjustment_entry_id: Option<&JournalEntryId>,
    now_ms: i64,
) -> Result<(), ProblemDetails> {
    let row = build_separate_prop_row(SeparatePropParams {
        org_id: &ctx.org_id,
        vat_period: &pending.vat_period,
        exp_total_minor: pending.exp_total_minor,
        exp_exempt_minor: pending.exp_exempt_minor,
        outcome: &pending.outcome,
        cur: pending.cur,
        stage_6v_snap_id: Some(stage_6v_snap_id.clone()),
        adjustment_entry_id: adjustment_entry_id.cloned(),
        now_ms,
    })?;
    let mut repo = SqliteRuVatRepo { conn, ctx };
    repo.insert_separate_prop(&row)
        .now_or_never()
        .ok_or_else(|| db_err("unexpected async sqlite separate_prop insert"))?
}
