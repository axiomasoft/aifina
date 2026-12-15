//! 6-phase document posting pipeline with per-hook `SAVEPOINT hook_<n>` isolation and
//! `ext_quarantine_backlog` degradation for non-critical extensions.
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, atomic::AtomicU8};

use aifina_core::{
    DocumentId, OrgId, PrefixedUlid, ProblemDetails, TenantId, WireMoney, canonicalize_jcs_string,
};
use aifina_ports::{BoxFuture, SqlParam};
use aifina_studio::hooks::lifecycle_runner::{Hook, HookFailure, PostingLine, ordered_hooks};
use serde_json::json;

use crate::posting_sandbox::{PostingEvent, PostingSandbox};

type Res<T> = Result<T, ProblemDetails>;
fn txt(v: impl ToString) -> SqlParam {
    SqlParam::Text(v.to_string())
}

/// Ordered names of the 6 posting lifecycle phases.
pub const POSTING_PHASES: [&str; 6] = [
    "PRE_ENRICH",
    "BEFORE_POST_HOOKS",
    "BASE_LEDGER_STAGE",
    "ON_POST_HOOKS",
    "SEAL_AND_BALANCE",
    "COMMIT_AND_OUTBOX",
];
/// Trap count within [`QUARANTINE_WINDOW_MS`] escalating a non-critical hook to `QUARANTINED`.
pub const QUARANTINE_TRAP_THRESHOLD: i64 = 3;
/// Rolling observation window for automatic non-critical hook quarantine (5 minutes).
pub const QUARANTINE_WINDOW_MS: i64 = 300_000;
const Q_PG: &str = "INSERT INTO ext_quarantine_backlog (tenant_id,id,org_id,extension_id,document_id,hook_phase,savepoint_name,error_code,error_detail,payload_jcs,failure_count,status,created_at_ms,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,CAST($10 AS jsonb),$11,$12,$13,$13)";
const Q_SQ: &str = "INSERT INTO ext_quarantine_backlog (tenant_id,id,org_id,extension_id,document_id,hook_phase,savepoint_name,error_code,error_detail,payload_jcs,failure_count,status,created_at_ms,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$13)";
const Q_CNT: &str = "SELECT COUNT(*) FROM ext_quarantine_backlog WHERE tenant_id=$1 AND extension_id=$2 AND created_at_ms>=$3";

/// Lifecycle state stored in `ext_quarantine_backlog.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuarantineStatus {
    /// Bounded non-critical failure awaiting replay.
    Pending,
    /// Escalated after `>= 3` traps inside 5 minutes.
    Quarantined,
}

/// Registered posting hook evaluated inside its own `SAVEPOINT hook_<n>`.
pub struct PostingHookRegistration<'a> {
    /// Ordering metadata (`priority ASC, extension_id ASC`).
    pub hook: Hook,
    /// `true` aborts document posting on failure; `false` quarantines into `ext_quarantine_backlog`.
    pub accounting_critical: bool,
    /// Pre-validated WIT `aifina:docs/doc-posting-hook@1.0.0` component sandbox.
    pub sandbox: &'a PostingSandbox<'a>,
    /// Live kill-switch revocation atomic shared with the host runtime.
    pub kill_state: Arc<AtomicU8>,
}

/// Immutable input envelope for the 6-phase posting pipeline.
pub struct PostingPipelineInput<'a> {
    /// Owning tenant account.
    pub tenant_id: &'a TenantId,
    /// Owning organization.
    pub org_id: &'a OrgId,
    /// Document being posted.
    pub document_id: &'a DocumentId,
    /// Aggregate document total (`WireMoney`, 0 floats).
    pub total: WireMoney,
    /// Immutable base accounting lines produced by core posting logic.
    pub base_lines: &'a [PostingLine],
    /// Deterministically injected timestamp in Unix ms.
    pub now_ms: i64,
}

/// Structured result of a completed 6-phase posting run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostingPipelineOutcome {
    /// HTTP status for successful completion (`200`).
    pub http_status: u16,
    /// Phases completed in strict order.
    pub completed_phases: [&'static str; 6],
    /// Exact SQL savepoint commands executed during posting.
    pub savepoint_trace: Vec<String>,
    /// Non-critical failures persisted to `ext_quarantine_backlog` `(qbl_id, status)`.
    pub quarantine_entries: Vec<(PrefixedUlid, QuarantineStatus)>,
}

/// Narrow Dual-DB transaction port implemented by PG 19 and SQLite 3.54+ STRICT adapters.
pub trait PostingSavepointTx {
    /// `true` for PostgreSQL (`CAST($10 AS jsonb)`), `false` for SQLite `STRICT`.
    const IS_POSTGRES: bool;
    /// Parameterized SQL staging a single posting line `(line_id, account_id, debit, credit, ccy)`.
    const STAGE_LINE_SQL: &'static str;
    /// Parameterized SQL sealing a posted document `(doc_id, line_count)`.
    const SEAL_DOC_SQL: &'static str;
    /// Executes a parameterized SQL statement or savepoint command.
    fn exec<'a>(&'a mut self, sql: &'a str, p: Vec<SqlParam>) -> BoxFuture<'a, Res<()>>;
    /// Queries a single scalar `i64` (used for rolling quarantine failure count).
    fn query_i64<'a>(&'a mut self, sql: &'a str, p: Vec<SqlParam>) -> BoxFuture<'a, Res<i64>>;
}

fn check_bal(lines: &[PostingLine]) -> Res<()> {
    let mut sum = BTreeMap::new();
    for l in lines {
        if l.debit.currency != l.credit.currency {
            return Err(
                ProblemDetails::from_code("aifina.ledger.currency_mismatch", "ccy")
                    .with_status(422),
            );
        }
        *sum.entry(l.debit.currency).or_insert(0_i128) +=
            i128::from(l.debit.minor) - i128::from(l.credit.minor);
    }
    if sum.values().any(|&n| n != 0) {
        return Err(
            ProblemDetails::from_code("aifina.ledger.rounding_drift_imbalance", "imbal")
                .with_status(422),
        );
    }
    Ok(())
}

async fn sp<T: PostingSavepointTx>(tx: &mut T, tr: &mut Vec<String>, s: String) -> Res<()> {
    tx.exec(&s, vec![]).await?;
    tr.push(s);
    Ok(())
}

async fn stage<T: PostingSavepointTx>(tx: &mut T, lines: &[PostingLine]) -> Res<()> {
    for l in lines {
        let ps = vec![
            txt(&l.line_id),
            txt(&l.account_id),
            SqlParam::Int(l.debit.minor),
            SqlParam::Int(l.credit.minor),
            txt(l.debit.currency.as_str()),
        ];
        tx.exec(T::STAGE_LINE_SQL, ps).await?;
    }
    Ok(())
}

async fn on_err<T: PostingSavepointTx>(
    tx: &mut T,
    inp: &PostingPipelineInput<'_>,
    r: &PostingHookRegistration<'_>,
    ph: &str,
    name: &str,
    p: ProblemDetails,
    tr: &mut Vec<String>,
) -> Res<(PrefixedUlid, QuarantineStatus)> {
    sp(tx, tr, format!("ROLLBACK TO SAVEPOINT {name}")).await?;
    sp(tx, tr, format!("RELEASE SAVEPOINT {name}")).await?;
    if r.accounting_critical {
        return Err(p);
    }
    let cut = SqlParam::Int(inp.now_ms.saturating_sub(QUARANTINE_WINDOW_MS));
    let n = tx
        .query_i64(
            Q_CNT,
            vec![txt(inp.tenant_id), txt(&r.hook.extension_id), cut],
        )
        .await?
        + 1;
    let (status, st) = if n >= QUARANTINE_TRAP_THRESHOLD {
        (QuarantineStatus::Quarantined, "QUARANTINED")
    } else {
        (QuarantineStatus::Pending, "PENDING")
    };
    let id = PrefixedUlid::generate("qbl").map_err(crate::invalid)?;
    let j = json!({"documentId": inp.document_id.as_str(), "extensionId": r.hook.extension_id.as_str(), "hookPhase": ph, "total": inp.total});
    let jcs = canonicalize_jcs_string(&j).map_err(crate::invalid)?;
    let ps = vec![
        txt(inp.tenant_id),
        txt(&id),
        txt(inp.org_id),
        txt(&r.hook.extension_id),
        txt(inp.document_id),
        txt(ph),
        txt(name),
        txt(&p.code),
        txt(&p.detail),
        txt(&jcs),
        SqlParam::Int(n),
        txt(st),
        SqlParam::Int(inp.now_ms),
    ];
    tx.exec(if T::IS_POSTGRES { Q_PG } else { Q_SQ }, ps)
        .await?;
    Ok((id, status))
}

fn mk_ev<'a>(
    inp: &'a PostingPipelineInput<'a>,
    r: &'a PostingHookRegistration<'a>,
) -> PostingEvent<'a> {
    PostingEvent {
        extension: &r.hook.extension_id,
        org: inp.org_id,
        document: inp.document_id,
        total: inp.total,
        kill_state: Arc::clone(&r.kill_state),
    }
}

/// Deterministic 6-phase posting orchestrator enforcing per-hook `SAVEPOINT hook_<n>` isolation.
pub struct SixPhasePostingPipeline;

impl SixPhasePostingPipeline {
    /// Executes all 6 posting phases against `tx`.
    pub async fn execute<T: PostingSavepointTx>(
        tx: &mut T,
        inp: &PostingPipelineInput<'_>,
        regs_in: &[PostingHookRegistration<'_>],
    ) -> Res<PostingPipelineOutcome> {
        let (mut tr, mut qb, mut skip) = (Vec::new(), Vec::new(), BTreeSet::new());
        let mut order: Vec<Hook> = regs_in.iter().map(|r| r.hook.clone()).collect();
        ordered_hooks(&mut order).map_err(HookFailure::problem)?;
        check_bal(inp.base_lines)?;
        let regs: Vec<_> = order
            .iter()
            .filter_map(|h| {
                regs_in
                    .iter()
                    .find(|r| r.hook.extension_id == h.extension_id)
            })
            .collect();
        for (i, r) in regs.iter().enumerate() {
            let name = format!("hook_{}", i + 1);
            sp(tx, &mut tr, format!("SAVEPOINT {name}")).await?;
            match r.sandbox.before_post(&mk_ev(inp, r)) {
                Ok(()) => sp(tx, &mut tr, format!("RELEASE SAVEPOINT {name}")).await?,
                Err(f) => {
                    qb.push(on_err(tx, inp, r, "before_post", &name, f.problem(), &mut tr).await?);
                    skip.insert(r.hook.extension_id.clone());
                }
            }
        }
        stage(tx, inp.base_lines).await?;
        let mut lines = inp.base_lines.to_vec();
        for (i, r) in regs.iter().enumerate() {
            if skip.contains(&r.hook.extension_id) {
                continue;
            }
            let name = format!("hook_{}", i + 1);
            sp(tx, &mut tr, format!("SAVEPOINT {name}")).await?;
            let res = match r.sandbox.on_post(&mk_ev(inp, r)) {
                Ok(d) => match d.validate(&lines) {
                    Ok(()) => stage(tx, &d.lines)
                        .await
                        .map(|()| d.lines)
                        .map_err(|p| ("on_post", p)),
                    Err(f) => Err(("delta_validate", f.problem())),
                },
                Err(f) => Err(("on_post", f.problem())),
            };
            match res {
                Ok(add) => {
                    sp(tx, &mut tr, format!("RELEASE SAVEPOINT {name}")).await?;
                    lines.extend(add);
                }
                Err((ph, p)) => qb.push(on_err(tx, inp, r, ph, &name, p, &mut tr).await?),
            }
        }
        check_bal(&lines)?;
        let n = SqlParam::Int(lines.len() as i64);
        tx.exec(T::SEAL_DOC_SQL, vec![txt(inp.document_id), n])
            .await?;
        Ok(PostingPipelineOutcome {
            http_status: 200,
            completed_phases: POSTING_PHASES,
            savepoint_trace: tr,
            quarantine_entries: qb,
        })
    }
}
