//! 6-phase posting pipeline with per-hook `SAVEPOINT hook_<n>` isolation and
//! `ext_quarantine_backlog` degradation for non-critical extensions.
#![forbid(unsafe_code)]
use crate::posting_sandbox::{PostingEvent, PostingSandbox};
use aifina_core::*;
use aifina_studio::hooks::lifecycle_runner::{Hook, HookFailure, PostingLine, ordered_hooks};
use aifina_tax::ports::{Param, TaxStorePort};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::{Arc, atomic::AtomicU8};
type Res<T> = Result<T, ProblemDetails>;
const Q_PG: &str = "INSERT INTO ext_quarantine_backlog (tenant_id,id,org_id,extension_id,document_id,hook_phase,savepoint_name,error_code,error_detail,payload_jcs,failure_count,status,created_at_ms,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,CAST($10 AS jsonb),$11,$12,$13,$13)";
const Q_SQ: &str = "INSERT INTO ext_quarantine_backlog (tenant_id,id,org_id,extension_id,document_id,hook_phase,savepoint_name,error_code,error_detail,payload_jcs,failure_count,status,created_at_ms,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$13)";
const Q_CNT: &str = "SELECT CAST(COUNT(*) AS TEXT) AS cnt FROM ext_quarantine_backlog WHERE tenant_id=$1 AND org_id=$2 AND extension_id=$3 AND created_at_ms>=$4";
/// Trap count within [`QUARANTINE_WINDOW_MS`] escalating a non-critical hook to `QUARANTINED`.
pub const QUARANTINE_TRAP_THRESHOLD: i64 = 3;
/// Rolling observation window for automatic non-critical hook quarantine (5 minutes).
pub const QUARANTINE_WINDOW_MS: i64 = 300_000;
/// Registered posting hook evaluated inside its own `SAVEPOINT hook_<n>`.
pub struct PostingHookRegistration<'a> {
    /// Ordering metadata (`priority ASC, extension_id ASC`).
    pub hook: Hook,
    /// `true` aborts posting on failure; `false` quarantines to `ext_quarantine_backlog`.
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
    /// Deterministically injected timestamp in Unix ms.
    pub now_ms: i64,
}
/// Structured result of a completed 6-phase posting hook run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostingPipelineOutcome {
    /// Validated additive posting lines emitted by passing hooks in deterministic order.
    pub lines: Vec<PostingLine>,
    /// Number of non-critical hook failures persisted to `ext_quarantine_backlog`.
    pub quarantined: usize,
}
/// Deterministic 6-phase posting orchestrator enforcing per-hook `SAVEPOINT hook_<n>` isolation.
pub struct SixPhasePostingPipeline;
impl SixPhasePostingPipeline {
    /// Executes ordered `before-post` and `on-post` hook phases inside individual savepoints.
    pub async fn execute_hooks<D: TaxStorePort>(
        db: &mut D,
        pg: bool,
        inp: &PostingPipelineInput<'_>,
        regs_in: &[PostingHookRegistration<'_>],
    ) -> Res<PostingPipelineOutcome> {
        let mut order: Vec<Hook> = regs_in.iter().map(|r| r.hook.clone()).collect();
        ordered_hooks(&mut order).map_err(HookFailure::problem)?;
        let regs: Vec<_> = order
            .iter()
            .filter_map(|h| {
                regs_in
                    .iter()
                    .find(|r| r.hook.extension_id == h.extension_id)
            })
            .collect();
        let (mut quarantined, mut skip, mut lines) = (0_usize, BTreeSet::new(), vec![]);
        let (ti, oi, di) = (
            inp.tenant_id.as_str(),
            inp.org_id.as_str(),
            inp.document_id.as_str(),
        );
        for phase in 0..2 {
            for (i, r) in regs.iter().enumerate() {
                if phase == 1 && skip.contains(&r.hook.extension_id) {
                    continue;
                }
                let nm = format!("hook_{}", i + 1);
                db.execute(&format!("SAVEPOINT {nm}"), vec![]).await?;
                let ev = PostingEvent {
                    extension: &r.hook.extension_id,
                    org: inp.org_id,
                    document: inp.document_id,
                    total: inp.total,
                    kill_state: Arc::clone(&r.kill_state),
                };
                let res = if phase == 0 {
                    let r0 = r.sandbox.before_post(&ev);
                    r0.map(|()| vec![])
                        .map_err(|f| ("before_post", f.problem()))
                } else {
                    let d = r.sandbox.on_post(&ev).map_err(|f| ("on_post", f.problem()));
                    d.and_then(|d| {
                        d.validate(&lines)
                            .map_err(|f| ("delta_validate", f.problem()))?;
                        let ccy = inp.total.currency;
                        let bad = d
                            .lines
                            .iter()
                            .any(|l| l.debit.currency != ccy || l.credit.currency != ccy);
                        if bad {
                            let e =
                                ProblemDetails::from_code("aifina.ledger.currency_mismatch", "ccy");
                            return Err(("delta_validate", e.with_status(422)));
                        }
                        Ok(d.lines)
                    })
                };
                match res {
                    Ok(add) => {
                        db.execute(&format!("RELEASE SAVEPOINT {nm}"), vec![])
                            .await?;
                        lines.extend(add);
                    }
                    Err((ph, p)) => {
                        db.execute(&format!("ROLLBACK TO SAVEPOINT {nm}"), vec![])
                            .await?;
                        db.execute(&format!("RELEASE SAVEPOINT {nm}"), vec![])
                            .await?;
                        if r.accounting_critical {
                            return Err(p);
                        }
                        let ei = r.hook.extension_id.as_str();
                        let cut = Param::Int(inp.now_ms.saturating_sub(QUARANTINE_WINDOW_MS));
                        let rows = db
                            .rows(Q_CNT, vec![ti.into(), oi.into(), ei.into(), cut])
                            .await?;
                        let prev = rows.first().and_then(|x| x.get("cnt"));
                        let n = prev.and_then(|s| s.parse().ok()).unwrap_or(0_i64) + 1;
                        let st = if n >= QUARANTINE_TRAP_THRESHOLD {
                            "QUARANTINED"
                        } else {
                            "PENDING"
                        };
                        let id = PrefixedUlid::generate("qbl").map_err(crate::invalid)?;
                        let j = json!({"documentId": di, "extensionId": ei, "hookPhase": ph, "total": inp.total});
                        let jcs = canonicalize_jcs_string(&j).map_err(crate::invalid)?;
                        let mut ps: Vec<Param> = [
                            ti,
                            id.as_str(),
                            oi,
                            ei,
                            di,
                            ph,
                            &nm,
                            &p.code,
                            &p.detail,
                            &jcs,
                        ]
                        .into_iter()
                        .map(Param::from)
                        .collect();
                        ps.extend([Param::Int(n), st.into(), Param::Int(inp.now_ms.max(1))]);
                        db.execute(if pg { Q_PG } else { Q_SQ }, ps).await?;
                        quarantined += 1;
                        if phase == 0 {
                            skip.insert(r.hook.extension_id.clone());
                        }
                    }
                }
            }
        }
        Ok(PostingPipelineOutcome { lines, quarantined })
    }
}
