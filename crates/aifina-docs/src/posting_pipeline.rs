//! 6-phase posting pipeline with per-hook `SAVEPOINT hook_<n>` isolation and
//! `ext_quarantine_backlog` degradation for non-critical extensions.
#![forbid(unsafe_code)]
use crate::posting_sandbox::{PostingEvent, PostingSandbox};
use aifina_core::*;
use aifina_ledger::domain::{coa::BookScope, dimensions::SubkontoSchema};
use aifina_studio::hooks::lifecycle_runner::{
    Hook, HookFailure, PostingDelta, PostingLine, ordered_hooks,
};
use aifina_tax::ports::{Param, TaxStorePort};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, atomic::AtomicU8};
type Res<T> = Result<T, ProblemDetails>;
const Q_PG: &str = "INSERT INTO ext_quarantine_backlog (tenant_id,id,org_id,extension_id,document_id,hook_phase,savepoint_name,error_code,error_detail,payload_jcs,failure_count,status,created_at_ms,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,CAST($10 AS jsonb),$11,$12,$13,$13)";
const Q_SQ: &str = "INSERT INTO ext_quarantine_backlog (tenant_id,id,org_id,extension_id,document_id,hook_phase,savepoint_name,error_code,error_detail,payload_jcs,failure_count,status,created_at_ms,updated_at_ms) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$13)";
const Q_CNT: &str = "SELECT CAST(COUNT(*) AS TEXT) AS cnt FROM ext_quarantine_backlog WHERE tenant_id=$1 AND org_id=$2 AND extension_id=$3 AND created_at_ms>=$4";
const Q_ACC: &str = "SELECT v.id,v.account_id,a.book_scope,v.account_class,v.subkonto_schema FROM fin_account_version v JOIN fin_account a ON a.org_id=v.org_id AND a.id=v.account_id WHERE v.org_id=$1 AND v.valid_from<=$2 AND (v.valid_to IS NULL OR v.valid_to>$2) AND v.superseded_by_id IS NULL AND a.closed_on IS NULL AND v.is_postable AND v.recorded_at<=$3 AND v.account_id IN (";
const M0: &str = "SELECT value FROM json_each($4)";
const M1: &str = "SELECT jsonb_array_elements_text(CAST($4 AS jsonb))";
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
    /// Effective document economic date for historical account resolution.
    pub economic_date: BusinessDate,
    /// Target journal book scopes that must accept every emitted hook account.
    pub books: &'a [BookScope],
    /// Maximum line count already present in the base posting group.
    pub base_lines: usize,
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
    /// Effective `account_id -> account_version_id` map resolved inside each hook savepoint.
    pub account_versions: BTreeMap<String, PrefixedUlid>,
    /// Number of non-critical hook failures persisted to `ext_quarantine_backlog`.
    pub quarantined: usize,
}
enum StepErr {
    Hook(&'static str, ProblemDetails),
    Infra(ProblemDetails),
}
fn ie(e: impl ToString) -> StepErr {
    StepErr::Infra(crate::invalid(e))
}
async fn validate_delta<D: TaxStorePort>(
    db: &mut D,
    pg: bool,
    inp: &PostingPipelineInput<'_>,
    acc: &[PostingLine],
    d: PostingDelta,
) -> Result<(Vec<PostingLine>, BTreeMap<String, PrefixedUlid>), StepErr> {
    let hk = |p| StepErr::Hook("delta_validate", p);
    let inv = |m: &str| hk(crate::invalid(m).with_status(422));
    d.validate(acc).map_err(|f| hk(f.problem()))?;
    let ccy = inp.total.currency;
    for l in &d.lines {
        let (dm, cm) = (l.debit.minor, l.credit.minor);
        if (dm > 0) == (cm > 0) || dm < 0 || cm < 0 {
            let m = "Each posting leg needs exactly one positive amount".into();
            return Err(hk(HookFailure::Domain(m).problem()));
        }
        if l.debit.currency != ccy || l.credit.currency != ccy {
            let e = ProblemDetails::from_code("aifina.ledger.currency_mismatch", "ccy");
            return Err(hk(e.with_status(422)));
        }
    }
    if inp.base_lines + acc.len() + d.lines.len() > 9000 {
        return Err(inv("line number exceeds 9000"));
    }
    if d.lines.is_empty() {
        return Ok((vec![], BTreeMap::new()));
    }
    let ids: Vec<_> = d.lines.iter().map(|l| &l.account_id).collect();
    let jcs = canonicalize_jcs_string(&ids).map_err(ie)?;
    let (oi, dt) = (inp.org_id.as_str(), inp.economic_date.to_string());
    let t = Param::Int(inp.now_ms);
    let ps = vec![oi.into(), dt.as_str().into(), t, jcs.as_str().into()];
    let q = format!("{Q_ACC}{})", if pg { M1 } else { M0 });
    let mut map = BTreeMap::new();
    for r in db.rows(&q, ps).await.map_err(StepErr::Infra)? {
        let g = |k| r.get(k).map(String::as_str).ok_or_else(|| ie(k));
        let sc = BookScope::parse(g("book_scope")?).map_err(StepErr::Infra)?;
        let sb = SubkontoSchema::parse_json(g("subkonto_schema")?).map_err(StepErr::Infra)?;
        let ok = inp.books.iter().all(|b| sc.compatible_with_entry_book(*b));
        if ok && sb.required_dims.is_empty() {
            let vid = PrefixedUlid::parse(g("id")?).map_err(ie)?;
            let (aid, ac) = (g("account_id")?.to_owned(), g("account_class")?.to_owned());
            map.insert(aid, (vid, ac));
        }
    }
    let (mut dc, mut cc) = (VecDeque::new(), VecDeque::new());
    for l in &d.lines {
        let Some((_, c)) = map.get(l.account_id.as_str()) else {
            return Err(inv("Unknown hook account"));
        };
        let dm = l.debit.minor;
        let (q, v) = if dm > 0 {
            (&mut dc, dm)
        } else {
            (&mut cc, l.credit.minor)
        };
        q.push_back((c.as_str(), i128::from(v)));
    }
    while let (Some((a, da)), Some((b, ca))) = (dc.front_mut(), cc.front_mut()) {
        if *a != *b {
            return Err(inv("Hook correspondence mixes account classes"));
        }
        let m = (*da).min(*ca);
        (*da, *ca) = (*da - m, *ca - m);
        let _ = (*da == 0).then(|| dc.pop_front());
        let _ = (*ca == 0).then(|| cc.pop_front());
    }
    Ok((d.lines, map.into_iter().map(|(k, (v, _))| (k, v)).collect()))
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
        let find = |h: &Hook| {
            regs_in
                .iter()
                .find(|r| r.hook.extension_id == h.extension_id)
        };
        let regs: Vec<_> = order.iter().filter_map(find).collect();
        let (mut quarantined, mut skip, mut lines) = (0_usize, BTreeSet::new(), vec![]);
        let mut account_versions = BTreeMap::new();
        let ti = inp.tenant_id.as_str();
        let (oi, di) = (inp.org_id.as_str(), inp.document_id.as_str());
        for phase in 0..2 {
            for (i, r) in regs.iter().enumerate() {
                if phase == 1 && skip.contains(&r.hook.extension_id) {
                    continue;
                }
                let nm = format!("hook_{}", i + 1);
                let rel = format!("RELEASE SAVEPOINT {nm}");
                let rb = format!("ROLLBACK TO SAVEPOINT {nm}");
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
                    let m = |f: HookFailure| StepErr::Hook("before_post", f.problem());
                    r0.map(|()| (vec![], BTreeMap::new())).map_err(m)
                } else {
                    match r.sandbox.on_post(&ev) {
                        Ok(d) => validate_delta(db, pg, inp, &lines, d).await,
                        Err(f) => Err(StepErr::Hook("on_post", f.problem())),
                    }
                };
                match res {
                    Ok((add, vers)) => {
                        db.execute(&rel, vec![]).await?;
                        lines.extend(add);
                        account_versions.extend(vers);
                    }
                    Err(StepErr::Infra(e)) => {
                        let _ = db.execute(&rb, vec![]).await;
                        let _ = db.execute(&rel, vec![]).await;
                        return Err(e);
                    }
                    Err(StepErr::Hook(ph, p)) => {
                        db.execute(&rb, vec![]).await?;
                        db.execute(&rel, vec![]).await?;
                        if r.accounting_critical {
                            return Err(p);
                        }
                        let ei = r.hook.extension_id.as_str();
                        let cut = Param::Int(inp.now_ms.saturating_sub(QUARANTINE_WINDOW_MS));
                        let qp = vec![ti.into(), oi.into(), ei.into(), cut];
                        let rows = db.rows(Q_CNT, qp).await?;
                        let c = rows.first().and_then(|x| x.get("cnt"));
                        let n = c.and_then(|s| s.parse().ok()).unwrap_or(0_i64) + 1;
                        const THR: i64 = QUARANTINE_TRAP_THRESHOLD;
                        let st = if n >= THR { "QUARANTINED" } else { "PENDING" };
                        let id = PrefixedUlid::generate("qbl").map_err(crate::invalid)?;
                        let j = json!({"documentId": di, "extensionId": ei, "hookPhase": ph, "total": inp.total});
                        let jcs = canonicalize_jcs_string(&j).map_err(crate::invalid)?;
                        let a1 = [ti, id.as_str(), oi, ei, di];
                        let a2 = [ph, &nm, &p.code, &p.detail, &jcs];
                        let mut ps: Vec<Param> =
                            a1.into_iter().chain(a2).map(Param::from).collect();
                        ps.extend([Param::Int(n), st.into(), Param::Int(inp.now_ms.max(1))]);
                        db.execute(if pg { Q_PG } else { Q_SQ }, ps).await?;
                        quarantined += 1;
                        let _ = (phase == 0).then(|| skip.insert(r.hook.extension_id.clone()));
                    }
                }
            }
        }
        Ok(PostingPipelineOutcome {
            lines,
            account_versions,
            quarantined,
        })
    }
}
