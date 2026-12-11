//! Host-side batch prefetch and fail-closed `AuditReadObligation` PII hydration.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::sync::Arc;

use aifina_authz::{
    AuditReadTx, SensitivityLevel, SubjectSnapshot, execute_fail_closed_audited_read,
};
use aifina_core::{ActorId, OrgId, PrefixedUlid, ProblemDetails, SessionId, TenantCtx};
use aifina_tax::{
    domain::pack::PackData,
    ports::{Param, TaxStorePort},
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::CompileRequest;
use super::prefetch_forms::{load_6ndfl, load_efs1, load_psv, load_rsv};
use crate::support::invalid;

/// Host-decrypted statutory PII record for one person (transient in memory, never in GL/audit/snapshot).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonPii {
    /// Legal full name (FIO) decrypted on the host from `hr_pii_vault`.
    pub full_name: String,
    /// Formatted SNILS decrypted on the host from `hr_pii_vault`.
    pub snils: String,
    /// Optional 12-digit FL INN.
    #[serde(default)]
    pub inn: Option<String>,
    /// Optional ISO birth date.
    #[serde(default)]
    pub birth_date: Option<String>,
}

type PiiResolverFn =
    dyn Fn(&[String]) -> Result<BTreeMap<String, PersonPii>, ProblemDetails> + Send + Sync;

/// Scoped host PII decryptor bound to `(org_id, actor_id, session_id)` outside command JSON.
/// Invoked strictly AFTER `authz_read_audit` succeeds so audit failures release `0` PII bytes.
pub struct HostPiiScope {
    org_id: OrgId,
    actor_id: ActorId,
    session_id: SessionId,
    resolver: Arc<PiiResolverFn>,
}

tokio::task_local! { static CURRENT_PII: HostPiiScope; }

impl HostPiiScope {
    /// Binds a host-side PII resolver to the active tenant session.
    pub fn bind<F>(ctx: &TenantCtx, resolver: F) -> Self
    where
        F: Fn(&[String]) -> Result<BTreeMap<String, PersonPii>, ProblemDetails>
            + Send
            + Sync
            + 'static,
    {
        Self {
            org_id: ctx.org_id.clone(),
            actor_id: ctx.actor_id.clone(),
            session_id: ctx.session_id.clone(),
            resolver: Arc::new(resolver),
        }
    }

    /// Runs `action` with the scoped host PII decryptor available only after audit passes.
    pub async fn run<T>(self, action: impl Future<Output = T>) -> T {
        CURRENT_PII.scope(self, action).await
    }
}

/// Runs a synchronous fail-closed audited PII read via `aifina_authz::execute_fail_closed_audited_read`.
pub fn audited_pii_read<Tx: AuditReadTx, T, F>(
    tx: Tx,
    snapshot: &SubjectSnapshot,
    resource_id: &str,
    occurred_at_ms: i64,
    read_fn: F,
) -> Result<T, ProblemDetails>
where
    F: FnOnce(&mut Tx) -> Result<(T, i64), ProblemDetails>,
{
    execute_fail_closed_audited_read(
        tx,
        snapshot,
        None,
        "hr_pii_vault",
        resource_id,
        SensitivityLevel::PiiSubject,
        "statutory_compile",
        occurred_at_ms,
        read_fn,
    )
}

/// Prefetched inputs separating PII-free snapshot metadata from transient XML compilation input.
pub struct PrefetchedForm {
    /// Strictly PII-free JCS payload persisted into `tax_return_snapshot.input_snapshot_jcs`.
    pub pii_free_snapshot: Value,
    /// Transient host-hydrated JCS payload passed only to `CountryTaxPackRunner::compile_return`.
    pub wasm_input: Value,
    /// Structured `KsRuleAst` context (`cells`, `collections`, `peers`).
    pub ks_context: Value,
    /// Integer facts for Zero-Float CEL controls.
    pub cel_facts: BTreeMap<String, cel::Value>,
    /// Persisted `authz_read_audit.id` proving fail-closed audit ran before PII release.
    pub audit_id: String,
}

pub(super) fn rub(minor: i64) -> Value {
    json!({"currency": "RUB", "minor": minor.to_string()})
}
/// Person ids per `hr_pii_vault` link check statement (well below both dialects' bind limits).
const VAULT_LINK_CHUNK: usize = 500;

pub(super) fn num(r: &BTreeMap<String, String>, k: &str) -> Result<i64, ProblemDetails> {
    r.get(k).ok_or_else(|| invalid(k))?.parse().map_err(invalid)
}
pub(super) fn add(a: i64, b: i64) -> Result<i64, ProblemDetails> {
    a.checked_add(b)
        .ok_or_else(|| invalid("statutory amount overflow"))
}
pub(super) fn add_n<const N: usize>(
    dst: &mut [i64; N],
    vals: [i64; N],
) -> Result<(), ProblemDetails> {
    for (d, v) in dst.iter_mut().zip(vals) {
        *d = add(*d, v)?;
    }
    Ok(())
}
pub(super) fn cel_ints(items: &[(&str, i64)]) -> BTreeMap<String, cel::Value> {
    items
        .iter()
        .map(|&(k, v)| (k.to_owned(), cel::Value::Int(v)))
        .collect()
}
pub(super) fn parse_v(raw: String) -> Result<Value, ProblemDetails> {
    serde_json::from_str(&raw).map_err(invalid)
}
pub(super) fn with_pii(p: &PersonPii, extra: Value) -> Value {
    let mut m = extra.as_object().cloned().unwrap_or_else(Map::new);
    m.insert("person_snils".into(), json!(p.snils));
    m.insert("full_name".into(), json!(p.full_name));
    if let Some(v) = &p.inn {
        m.insert("inn".into(), json!(v));
    }
    if let Some(v) = &p.birth_date {
        m.insert("birth_date".into(), json!(v));
    }
    Value::Object(m)
}

pub(super) async fn audit_and_hydrate(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    resource_id: &str,
    pids: &[String],
    now_ms: i64,
) -> Result<(String, BTreeMap<String, PersonPii>), ProblemDetails> {
    let org = ctx.org_id.as_str();
    // Positional `IN` lists work in both `TaxStorePort` dialects; chunking keeps one statement per
    // 500 people instead of one round trip per person.
    for chunk in pids.chunks(VAULT_LINK_CHUNK) {
        let marks: Vec<String> = (2..chunk.len() + 2).map(|i| format!("${i}")).collect();
        let sql = format!(
            "SELECT p.id FROM hr_person p JOIN hr_pii_vault v ON v.org_id=p.org_id AND v.id=p.hr_pii_vault_id WHERE p.org_id=$1 AND p.id IN ({})",
            marks.join(",")
        );
        let mut args = Vec::with_capacity(chunk.len() + 1);
        args.push(Param::from(org));
        args.extend(chunk.iter().map(|pid| Param::from(pid.as_str())));
        let linked = db
            .rows(&sql, args)
            .await?
            .iter()
            .map(|r| r.get("id").cloned().ok_or_else(|| invalid("id")))
            .collect::<Result<BTreeSet<_>, _>>()?;
        if let Some(pid) = chunk.iter().find(|pid| !linked.contains(*pid)) {
            return Err(invalid(format!("person `{pid}` missing hr_pii_vault link")));
        }
    }
    let audit_id = PrefixedUlid::generate("aud").map_err(invalid)?.to_string();
    let sql = "INSERT INTO authz_read_audit (id,org_id,created_at,version,user_id,actor_kind,initiator_user_id,resource_type,resource_id,sensitivity,occurred_at,channel,row_count) VALUES ($1,$2,$3,1,$4,$5,NULL,'hr_pii_vault',$6,'SENSITIVE_HR_PAYROLL',$3,'statutory_compile',$7)";
    db.execute(
        sql,
        vec![
            Param::from(audit_id.as_str()),
            Param::from(org),
            Param::from(now_ms),
            Param::from(ctx.actor_id.as_str()),
            Param::from(format!("{:?}", ctx.actor_kind)),
            Param::from(resource_id),
            Param::from(i64::try_from(pids.len()).map_err(invalid)?),
        ],
    )
    .await
    .map_err(|e| {
        ProblemDetails::from_code(
            "aifina.authz.audit_read_obligation_failed",
            format!("fail-closed PII audit failed: {}", e.detail),
        )
        .with_status(503)
    })?;
    let pii = CURRENT_PII
        .try_with(|s| {
            if s.org_id == ctx.org_id
                && s.actor_id == ctx.actor_id
                && s.session_id == ctx.session_id
            {
                (s.resolver)(pids)
            } else {
                Err(ProblemDetails::from_code(
                    "aifina.authz.access_denied",
                    "host PII scope mismatch",
                )
                .with_status(403))
            }
        })
        .map_err(|_| {
            ProblemDetails::from_code(
                "aifina.payroll.pii_resolver_required",
                "host audited PII resolver required",
            )
            .with_status(503)
        })??;
    for pid in pids {
        let p = pii
            .get(pid)
            .ok_or_else(|| invalid(format!("missing decrypted PII for `{pid}`")))?;
        if p.full_name.trim().is_empty() || p.snils.trim().is_empty() {
            return Err(invalid(format!("incomplete PII for `{pid}`")));
        }
    }
    Ok((audit_id, pii))
}

pub(super) fn kbk_rates(data: &PackData) -> Result<BTreeMap<String, i64>, ProblemDetails> {
    let groups = data
        .catalog_attrs
        .get("payroll_pit_steps")
        .ok_or_else(|| invalid("missing payroll_pit_steps"))?;
    let mut rates = BTreeMap::new();
    for raw in groups.values().filter_map(|f| f.get("brackets")) {
        for b in serde_json::from_str::<Vec<Value>>(raw).map_err(invalid)? {
            if let (Some(k), Some(n)) = (b["kbk"].as_str(), b["rate_num"].as_i64()) {
                rates.insert(k.to_owned(), n);
            }
        }
    }
    Ok(rates)
}

/// Prefetches statutory payroll ledgers, enforces fail-closed `authz_read_audit`, and hydrates PII in memory.
pub async fn load_form(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    req: &CompileRequest,
    data: &PackData,
    now_ms: i64,
) -> Result<PrefetchedForm, ProblemDetails> {
    match req.form_code.as_str() {
        "1151100" => load_6ndfl(db, ctx, req, data, now_ms).await,
        "1151111" => load_rsv(db, ctx, req, now_ms).await,
        "1151162" => load_psv(db, ctx, req, now_ms).await,
        "EFS_1" => load_efs1(db, ctx, req, now_ms).await,
        other => Err(invalid(format!(
            "unsupported payroll statutory form `{other}`"
        ))),
    }
}
