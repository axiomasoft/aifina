//! RU statutory tax regimes Dual-DB CQRS dispatcher, pinned-pack loader, and shared helpers.

#![forbid(unsafe_code)]

/// AUSN `8%/20%` monthly settlement and transactional outbox / post-commit `EgressPort` dispatcher.
pub mod ausn_bank_markup_outbox;
/// OSNO `25%` + FIFO `ru_tax_loss_pool` and Stage 8 `MonthCloseDAG` close hook.
pub mod osno_close_adapter;
/// PSN (`6%` PVD + cross-limit), municipal tourist tax, and corporate property coordinator.
pub mod psn_and_local_coordinator;

use aifina_core::{
    BusinessDate, OrgId, PrefixedUlid, ProblemDetails, TaxId, TenantId, canonicalize_jcs_string,
    scan_json_strict,
};
use aifina_ledger::domain::month_close::period_end_date;
use aifina_ports::OutboxEvent;
use aifina_tax::domain::pack::{Manifest, PackData};
use serde_json::{Map, Value, json};

use crate::vat::{
    codec::{err_pd, map_db_error as db_err, mk_money},
    row_codec::{SqlCell, SqlParam, SqlRow},
    sql_repo::Args,
};

/// Active DB-pinned RU tax pack loaded inside the caller's transaction.
pub struct LoadedRegimesPack {
    /// Verified manifest metadata.
    pub manifest: Manifest,
    /// Parsed `pack_data_jcs` (`catalog_attrs`, `accounts`, `coverage`, `rules`).
    pub data: PackData,
    /// Optional compiled WASI 0.2 component bytes stored on `tax_pack_install`.
    pub module_bytes: Option<Vec<u8>>,
}

/// Dual-DB transaction-bound driver port implemented by PG 19 and SQLite3MC.
#[expect(async_fn_in_trait, reason = "Workspace transaction-bound driver port")]
pub trait RuRegimesDriver {
    /// Active organization scope.
    fn org_id(&self) -> &OrgId;
    /// Active tenant scope for explicit tenant isolation predicates.
    fn tenant_id(&self) -> &TenantId;
    /// Executes a DML statement (`$1..$N` on PG; SQLite translates `$` -> `?`).
    async fn exec(&mut self, sql: &'static str, args: Vec<SqlParam>)
    -> Result<u64, ProblemDetails>;
    /// Executes a `SELECT` returning owned [`SqlRow`]s.
    async fn fetch_all(
        &mut self,
        sql: &'static str,
        args: Vec<SqlParam>,
    ) -> Result<Vec<SqlRow>, ProblemDetails>;
    /// Appends an [`OutboxEvent`] into `sys_outbox` atomically inside the active transaction.
    async fn enqueue_outbox(&mut self, event: OutboxEvent) -> Result<(), ProblemDetails>;
    /// Runs `proc_code` on a verified WASI 0.2 component returning canonical JCS delta array.
    async fn run_wasm(
        &mut self,
        wasm: &[u8],
        digest: &str,
        proc_code: &str,
        batch_jcs: &str,
        now_ms: i64,
    ) -> Result<String, ProblemDetails>;
}

/// Post-commit outbox relay port for asynchronous protocol `1.3.3` bank markup delivery.
#[expect(async_fn_in_trait, reason = "Workspace outbox relay port")]
pub trait AusnOutboxRelayStore {
    /// Loads committed `PENDING` events for `topic` scoped to `org_id`.
    async fn load_pending_events(
        &mut self,
        org_id: &OrgId,
        topic: &str,
    ) -> Result<Vec<OutboxEvent>, ProblemDetails>;
    /// Marks a delivered outbox event as `SENT` after egress succeeds.
    async fn mark_event_sent(
        &mut self,
        org_id: &OrgId,
        event_id: &PrefixedUlid,
    ) -> Result<(), ProblemDetails>;
}

const WASM_ERRS: &[(&str, &str)] = &[
    ("blocked under AUSN", "declaration_exempt_on_ausn"),
    ("AUSN authorized registry", "ausn_bank_not_authorized"),
    ("exceeds AUSN", "ausn_eligibility_violated"),
    ("exceeds PSN issuance cap", "psn_cross_limit_breached"),
    (
        "no verified regional pack coverage",
        "territory_unverified_no_pack_coverage",
    ),
    ("conditional exemption", "exemption_evidence_required"),
    (
        "PBU 18/02 3-channel conservation",
        "pbu18_conservation_violation",
    ),
];

/// Registered RBAC capability required by each RU regimes write command.
#[must_use]
pub fn command_ability(key: &str) -> Option<&'static str> {
    const CMDS: &[&str] = &[
        "ru.regimes.osno.loss_pool.record",
        "ru.regimes.osno.pbu18.evaluate",
        "ru.regimes.osno.branch_app5.allocate",
        "ru.regimes.ausn.settle",
        "ru.regimes.psn.evaluate",
        "ru.regimes.tourist.evaluate",
        "ru.regimes.property.verify",
    ];
    CMDS.contains(&key).then_some("tax.calculation.run")
}

/// Registered RBAC capability required by each RU regimes semantic query view.
#[must_use]
pub fn query_ability(key: &str) -> Option<&'static str> {
    const QS: &[&str] = &[
        "ru.regimes.loss_pool",
        "ru.regimes.ausn_settlement",
        "ru.regimes.patent_registry",
    ];
    QS.contains(&key).then_some("tax.register.read")
}

/// Dispatches a registered `ru.regimes.*` command inside the caller's active Dual-DB transaction.
pub async fn dispatch<D: RuRegimesDriver>(
    drv: &mut D,
    key: &str,
    raw: &str,
    idem: &str,
    now: i64,
) -> Result<Option<String>, ProblemDetails> {
    use ausn_bank_markup_outbox::handle_ausn_settle;
    use osno_close_adapter::handle_record_loss_pool;
    use psn_and_local_coordinator::handle_psn_evaluate;
    let val = match key {
        "ru.regimes.osno.loss_pool.record" => handle_record_loss_pool(drv, raw, now).await?,
        "ru.regimes.osno.pbu18.evaluate" => {
            eval_proc(drv, "RU_OSNO_PBU18_121N", raw, now, false).await?
        }
        "ru.regimes.osno.branch_app5.allocate" => {
            eval_proc(drv, "RU_OSNO_BRANCH_APP5", raw, now, false).await?
        }
        "ru.regimes.ausn.settle" => handle_ausn_settle(drv, raw, idem, now).await?,
        "ru.regimes.psn.evaluate" => handle_psn_evaluate(drv, raw, now).await?,
        "ru.regimes.tourist.evaluate" => eval_proc(drv, "RU_TOURIST_TAX", raw, now, true).await?,
        "ru.regimes.property.verify" => {
            eval_proc(drv, "RU_CORP_PROPERTY_VERIFY", raw, now, true).await?
        }
        _ => return Ok(None),
    };
    canonicalize_jcs_string(&val).map(Some).map_err(db_err)
}

/// Executes a registered `ru.regimes.*` semantic query inside a tenant-scoped read transaction.
pub async fn query<D: RuRegimesDriver>(
    drv: &mut D,
    key: &str,
    f: &Value,
) -> Result<Value, ProblemDetails> {
    match key {
        "ru.regimes.loss_pool" => osno_close_adapter::query_loss_pool(drv, f).await,
        "ru.regimes.ausn_settlement" => {
            ausn_bank_markup_outbox::query_ausn_settlements(drv, f).await
        }
        "ru.regimes.patent_registry" => {
            psn_and_local_coordinator::query_patent_registry(drv, f).await
        }
        _ => Err(err_pd(404, "aifina.metadata.unknown_operation", key)),
    }
}

/// Maps WASM guest detail messages to canonical RFC 9457 `aifina.tax.*` ProblemDetails codes.
#[must_use]
pub fn map_regime_wasm_err(detail: &str) -> ProblemDetails {
    let s = WASM_ERRS
        .iter()
        .find(|(k, _)| detail.contains(k))
        .map_or("pack_procedure_failed", |(_, c)| *c);
    err_pd(422, &format!("aifina.tax.{s}"), detail)
}

/// Decodes a `(event_id, org_id, topic, payload_jcs, occurred_at_ms)` row into [`OutboxEvent`].
pub fn outbox_from_tuple(
    t: (String, String, String, String, i64),
) -> Result<OutboxEvent, ProblemDetails> {
    Ok(OutboxEvent {
        event_id: PrefixedUlid::parse(&t.0).map_err(db_err)?,
        org_id: OrgId::parse(&t.1).map_err(db_err)?,
        topic: t.2,
        payload_jcs: t.3,
        occurred_at_utc_ms: t.4,
    })
}

pub(crate) fn bad_in(e: impl ToString) -> ProblemDetails {
    err_pd(422, "aifina.tax.regimes_invalid", e)
}
pub(crate) fn parse_strict(raw: &str) -> Result<Value, ProblemDetails> {
    scan_json_strict(raw.as_bytes()).map_err(bad_in)?;
    serde_json::from_str(raw).map_err(bad_in)
}
pub(crate) fn req_str<'a>(o: &'a Value, k: &str) -> Result<&'a str, ProblemDetails> {
    o.get(k).and_then(Value::as_str).ok_or_else(|| bad_in(k))
}
pub(crate) fn parse_money(o: &Value, k: &str) -> Result<i64, ProblemDetails> {
    req_str(&o[k], "minor")?.parse().map_err(bad_in)
}

pub(crate) async fn load_active_ru_pack<D: RuRegimesDriver>(
    drv: &mut D,
) -> Result<Option<LoadedRegimesPack>, ProblemDetails> {
    let sql = "SELECT i.pack_data_jcs,i.manifest_jcs,i.module_bytes FROM tax_pack_install i JOIN tax_jurisdiction j ON j.id=i.jurisdiction_id WHERE i.org_id=$1 AND i.tenant_id=$2 AND j.iso_code='RU' AND i.status='ACTIVE' ORDER BY i.installed_at_ms DESC, i.id DESC LIMIT 1";
    let args = Args::default()
        .ts(&[drv.org_id().as_str(), drv.tenant_id().as_str()])
        .0;
    let Some(r) = drv.fetch_all(sql, args).await?.into_iter().next() else {
        return Ok(None);
    };
    let manifest: Manifest = serde_json::from_str(&r.s("manifest_jcs")?).map_err(db_err)?;
    let data: PackData = serde_json::from_str(&r.s("pack_data_jcs")?).map_err(db_err)?;
    let module_bytes = match r.0.get("module_bytes") {
        Some(SqlCell::Blob(b)) if !b.is_empty() => Some(b.clone()),
        _ => None,
    };
    Ok(Some(LoadedRegimesPack {
        manifest,
        data,
        module_bytes,
    }))
}

pub(crate) async fn require_ru_pack<D: RuRegimesDriver>(
    drv: &mut D,
) -> Result<LoadedRegimesPack, ProblemDetails> {
    load_active_ru_pack(drv)
        .await?
        .ok_or_else(|| err_pd(422, "aifina.tax.pack_not_installed", "no active RU pack"))
}

pub(crate) async fn run_pinned<D: RuRegimesDriver>(
    drv: &mut D,
    pack: &LoadedRegimesPack,
    proc_code: &str,
    batch: &mut Value,
    now: i64,
) -> Result<Vec<Value>, ProblemDetails> {
    batch["catalog_attrs"] = serde_json::to_value(&pack.data.catalog_attrs).map_err(db_err)?;
    batch["coa_profile"] = serde_json::to_value(&pack.data.accounts).map_err(db_err)?;
    batch["coverage_registry"] = serde_json::to_value(&pack.data.coverage).map_err(db_err)?;
    let jcs = canonicalize_jcs_string(batch).map_err(db_err)?;
    if let (Some(w), Some(d)) = (
        pack.module_bytes.as_deref(),
        pack.manifest.wasm_module_sha256.as_deref(),
    ) {
        return serde_json::from_str(&drv.run_wasm(w, d, proc_code, &jcs, now).await?)
            .map_err(db_err);
    }
    let ds = aifina_pack_ru_wasm::dispatch_procedure(proc_code, &jcs)
        .map_err(|e| err_pd(422, &e.code, e.detail))?;
    Ok(ds.into_iter().map(|d| json!({"entryKind": d.entry_kind, "sign": d.sign, "baseMinor": d.base_minor.to_string(), "taxMinor": d.tax_minor.to_string(), "account": d.gl_account_code, "tags": d.tags, "metadata": d.metadata_json})).collect())
}

async fn eval_proc<D: RuRegimesDriver>(
    drv: &mut D,
    proc_code: &str,
    raw: &str,
    now: i64,
    single: bool,
) -> Result<Value, ProblemDetails> {
    let mut batch = parse_strict(raw)?;
    if let Some(fu) = batch.get("filing_unit_id").and_then(Value::as_str) {
        ensure_unit_and_open(drv, &TaxId::parse(fu).map_err(bad_in)?, None).await?;
    }
    let pack = require_ru_pack(drv).await?;
    let ds = run_pinned(drv, &pack, proc_code, &mut batch, now).await?;
    if !single {
        return Ok(
            json!({ "aggregateId": drv.org_id().as_str(), "procedure": proc_code, "deltas": ds }),
        );
    }
    let d = ds.first().ok_or_else(|| bad_in("empty delta"))?;
    let mut meta: Value = serde_json::from_str(req_str(d, "metadata")?).map_err(bad_in)?;
    if let Some(m) = meta.as_object_mut() {
        m.insert("aggregateId".into(), json!(drv.org_id().as_str()));
        m.insert("glAccountCode".into(), d["account"].clone());
    }
    Ok(meta)
}

pub(crate) async fn ensure_unit_and_open<D: RuRegimesDriver>(
    drv: &mut D,
    fu: &TaxId,
    period: Option<&str>,
) -> Result<(), ProblemDetails> {
    let sql = "SELECT fu.id, l.lock_status FROM tax_filing_unit fu LEFT JOIN tax_period_lock l ON l.org_id=fu.org_id AND l.filing_unit_id=fu.id AND l.reporting_period=$4 WHERE fu.org_id=$1 AND fu.tenant_id=$2 AND fu.id=$3";
    let args = Args::default()
        .ts(&[drv.org_id().as_str(), drv.tenant_id().as_str(), fu.as_str()])
        .ots(period)
        .0;
    let rows = drv.fetch_all(sql, args).await?;
    let Some(r) = rows.first() else {
        return Err(err_pd(404, "aifina.tax.filing_unit_not_found", fu.as_str()));
    };
    if period.is_some() && r.os("lock_status")?.as_deref() == Some("FILED_LOCKED") {
        return Err(err_pd(
            409,
            "aifina.tax.period_locked",
            period.unwrap_or(""),
        ));
    }
    Ok(())
}

pub(crate) async fn query_table<D: RuRegimesDriver>(
    drv: &mut D,
    sql: &'static str,
    f: &Value,
    keys: [&str; 3],
    spec: &str,
) -> Result<Value, ProblemDetails> {
    let args = Args::default()
        .ts(&[drv.org_id().as_str(), drv.tenant_id().as_str()])
        .ots(f.get(keys[0]).and_then(Value::as_str))
        .ots(f.get(keys[1]).and_then(Value::as_str))
        .0;
    let items: Vec<Value> = drv
        .fetch_all(sql, args)
        .await?
        .iter()
        .map(|r| decode_row(r, spec))
        .collect::<Result<_, _>>()?;
    Ok(json!({ keys[2]: items }))
}

fn decode_row(r: &SqlRow, spec: &str) -> Result<Value, ProblemDetails> {
    let ccy = r.s("currency_code")?;
    let mut obj = Map::new();
    for tok in spec.split_whitespace() {
        let p: Vec<&str> = tok.split(':').collect();
        let v = match p[0] {
            "T" => Value::from(r.s(p[1])?),
            "t" => r.os(p[1])?.map_or(Value::Null, Value::from),
            "I" => Value::from(r.i(p[1])?),
            "i" => r.oi(p[1])?.map_or(Value::Null, Value::from),
            "M" => serde_json::to_value(mk_money(r.i(p[1])?, &ccy)?).map_err(db_err)?,
            _ => r
                .oi(p[1])?
                .map(|n| serde_json::to_value(mk_money(n, &ccy)?).map_err(db_err))
                .transpose()?
                .unwrap_or(Value::Null),
        };
        obj.insert(p[2].to_owned(), v);
    }
    Ok(Value::Object(obj))
}

fn reporting_date(period: &str) -> Result<BusinessDate, ProblemDetails> {
    period_end_date(period).map_err(|e| bad_in(e.detail))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn capabilities_and_error_codes_resolve() {
        assert_eq!(
            command_ability("ru.regimes.ausn.settle"),
            Some("tax.calculation.run")
        );
        assert_eq!(
            query_ability("ru.regimes.ausn_settlement"),
            Some("tax.register.read")
        );
        let e1 = map_regime_wasm_err("declaration `RSV` blocked under AUSN");
        let e2 = map_regime_wasm_err("no verified regional pack coverage");
        assert_eq!(e1.code, "aifina.tax.declaration_exempt_on_ausn");
        assert_eq!(e2.code, "aifina.tax.territory_unverified_no_pack_coverage");
    }

    #[test]
    fn osno_reporting_date_requires_a_civil_month() -> Result<(), ProblemDetails> {
        assert_eq!(reporting_date("2026-02")?.to_string(), "2026-02-28");
        assert_eq!(reporting_date("2028-02")?.to_string(), "2028-02-29");
        for invalid in [
            "",
            "2026-2",
            "2026-00",
            "2026-13",
            "2026/02",
            "2026-02-01",
            "+026-02",
            "2026-+2",
            "20€-02",
        ] {
            let err = reporting_date(invalid).expect_err("invalid reporting month");
            assert_eq!(err.status, 422, "{invalid}");
            assert_eq!(err.code, "aifina.tax.regimes_invalid", "{invalid}");
        }
        Ok(())
    }
}
