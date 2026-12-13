//! A frozen batch of internal statement postings, recorded in the existing receipt transaction.
use super::hitl::{denied, invalid};
use aifina_core::{
    CommandReceiptId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
};
use aifina_ports::{
    QueryPage,
    scenario::{Direction, ReviewDigestQuery, ReviewedPosting, receipt_key},
};
use aifina_tax::ports::{Param, TaxStorePort};
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
macro_rules! bind { ($($v:expr),* $(,)?)=>{vec![$(Param::from($v)),*]} }
mod admission;
mod compensation;
mod memory;
pub mod sibling;
#[cfg(test)]
mod sibling_smoke;
use admission::{Plan, Signed, Step};
use aifina_treasury::autopilot::PostingDecision;

/// Freeze a signed batch and execute its first step.
pub const START: &str = "scenario.bank.start";
/// Advance exactly the indicated forward step.
pub const EXECUTE: &str = "scenario.bank.execute";
/// Reverse exactly the indicated last committed step.
pub const RESUME: &str = "scenario.bank.resume";
/// Review automatic bank postings for the authenticated organization and date.
pub const DIGEST: &str = "scenario.bank.review_digest";

/// Confirmed categorization candidates for an account.
pub const MEMORY: &str = "scenario.bank.categorization_memory";

/// Only the three registered mutations may enter the writer.
pub fn command(key: &str) -> bool {
    matches!(key, START | EXECUTE | RESUME) || sibling::direction(key).is_some()
}

/// Required role ability on both transports.
pub fn ability(key: &str) -> Option<&'static str> {
    match key {
        START | EXECUTE => Some("bank.statement.post"),
        RESUME => Some("ledger.entry.reverse"),
        sibling::STEP | sibling::COMPENSATE => Some("doc.primary.draft"),
        sibling::SETTLEMENT => Some("treasury.calendar.read"),
        sibling::ACTS => Some("doc.primary.read"),
        DIGEST | MEMORY => Some("bank.statement.read"),
        _ => None,
    }
}

/// Use the ledger dispatcher on the same connection as saga receipts and locks.
pub trait ScenarioJournal: TaxStorePort {
    /// Whether row locks use PostgreSQL syntax.
    const PG: bool;
    /// Per-row semantic evidence in the shared account-scoped statement.
    const SIMILARITY: &'static str;
    /// Execute either the internal posting or its red reversal.
    fn journal(
        &mut self,
        ctx: &TenantCtx,
        command: &str,
        payload: &Value,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<String, ProblemDetails>> + Send;
}
impl ScenarioJournal for super::tax::transaction::Transaction<'_> {
    const PG: bool = false;
    const SIMILARITY: &'static str = "e.embedding";
    fn journal(
        &mut self,
        ctx: &TenantCtx,
        command: &str,
        payload: &Value,
        key: &str,
        now: i64,
    ) -> impl Future<Output = Result<String, ProblemDetails>> + Send {
        std::future::ready(
            super::journal::dispatch(self.0, ctx, command, payload, key, now)
                .and_then(|v| v.ok_or_else(|| invalid("missing journal handler"))),
        )
    }
}
fn one(n: u64) -> Result<(), ProblemDetails> {
    if n == 1 {
        Ok(())
    } else {
        Err(
            ProblemDetails::from_code("aifina.scenario.conflict", "Scenario state changed")
                .with_status(409),
        )
    }
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Cursor {
    run_id: PrefixedUlid,
    tx_id: PrefixedUlid,
}

/// Shared mutation inside LocalImmediateTx or TenantTx, including the step's ledger effect.
pub async fn apply(
    db: &mut impl ScenarioJournal,
    ctx: &TenantCtx,
    cmd: &str,
    raw: &str,
    key: &str,
    now: i64,
    pg: bool,
) -> Result<String, ProblemDetails> {
    use super::agent_events::{RUN, SESSION};
    aifina_tax::adapters::dispatch::authorize(ctx, ability(cmd), !pg)?;
    aifina_tax::adapters::dispatch::verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    if let Some(phase) = sibling::direction(cmd) {
        return sibling::effect(db, ctx, phase, raw, key, now).await;
    }
    let (plan, index, status, requested) = if cmd == START {
        let signed: Signed = serde_json::from_str(raw).map_err(invalid)?;
        signed.verify(ctx, now)?;
        let plan = signed.plan;
        let run = plan.run_id.as_str();
        db.execute(
            SESSION,
            bind![org, ctx.session_id.as_str(), ctx.actor_id.as_str(), now],
        )
        .await?;
        one(db
            .execute(
                RUN,
                bind![
                    org,
                    run,
                    ctx.session_id.as_str(),
                    now,
                    ctx.actor_id.as_str()
                ],
            )
            .await?)?;
        one(db.execute("INSERT INTO agt_scenario_runs(org_id,id,run_id,scenario_code,plan_jcs,total_steps,completed_steps,status) VALUES($1,$2,$2,'bank_categorization',$3,$4,0,'running')",bind![org,run,canonicalize_jcs_string(&plan).map_err(invalid)?,i64::try_from(plan.steps.len()).map_err(invalid)?]).await?)?;
        (plan, 0, "running".to_string(), None)
    } else {
        let cursor: Cursor = serde_json::from_str(raw).map_err(invalid)?;
        db.lock(org, cursor.run_id.as_str()).await?;
        let rows=db.rows("SELECT plan_jcs,CAST(completed_steps AS TEXT) AS done,status FROM agt_scenario_runs WHERE org_id=$1 AND id=$2",bind![org,cursor.run_id.as_str()]).await?;
        let r = rows.first().ok_or_else(denied)?;
        (
            serde_json::from_str::<Plan>(&r["plan_jcs"]).map_err(invalid)?,
            r["done"].parse::<usize>().map_err(invalid)?,
            r["status"].clone(),
            Some(cursor.tx_id),
        )
    };
    let run = plan.run_id.as_str();
    let reverse = cmd == RESUME;
    let result = |status: &str| {
        canonicalize_jcs_string(&json!({"aggregateId":run,"status":status})).map_err(invalid)
    };
    if reverse && status == "compensated" {
        return result(&status);
    }
    if (reverse && status != "compensating") || (!reverse && status != "running") {
        return Err(invalid("operation does not match the durable run state"));
    }
    let pos = if reverse {
        index.checked_sub(1)
    } else {
        Some(index)
    };
    let step = pos
        .and_then(|i| plan.steps.get(i))
        .ok_or_else(|| invalid("no pending step"))?;
    if requested.as_ref().is_some_and(|id| id != &step.tx_id) {
        return Err(invalid("step does not match the durable cursor"));
    }
    let direction = if reverse {
        Direction::Compensate
    } else {
        Direction::Execute
    };
    let step_key =
        receipt_key(&ctx.org_id, &plan.run_id, step.tx_id.as_str(), direction).map_err(invalid)?;
    let rows=db.rows("SELECT id FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2 AND status='IN_PROGRESS'",bind![org,key]).await?;
    let receipt =
        CommandReceiptId::parse(&rows.first().ok_or_else(denied)?["id"]).map_err(invalid)?;
    let (next, count, lease, entry, gate) = if reverse {
        let rows=db.rows("SELECT entry_id FROM agt_idempotency_records WHERE org_id=$1 AND scenario_run_id=$2 AND step_id=$3 AND lease_status='executed'",bind![org,run,step.tx_id.as_str()]).await?;
        let target = rows
            .first()
            .and_then(|r| r.get("entry_id"))
            .ok_or_else(|| invalid("missing original posting"))?;
        let day = compensation::posting_date(db, org, step).await?;
        let payload = json!({"entryId":target,"occurredOn":day,"reason":"Scenario compensation","mode":"red_negative"});
        let id = journal(db, ctx, "ledger.red_storno", &payload, &step_key, now).await?;
        (
            if index == 1 {
                "compensated"
            } else {
                "compensating"
            },
            index - 1,
            "reversed",
            Some(id),
            None,
        )
    } else {
        db.execute("SAVEPOINT scenario_post", vec![]).await?;
        let effect = match post(db, ctx, &plan, step, &step_key, &receipt, now).await {
            Ok(effect) => effect,
            Err(e) if matches!(e.status, 409 | 422) => Err(e.code),
            Err(e) => return Err(e),
        };
        match effect {
            Ok(id) => {
                db.execute("RELEASE SAVEPOINT scenario_post", vec![])
                    .await?;
                (
                    if index + 1 == plan.steps.len() {
                        "completed"
                    } else {
                        "running"
                    },
                    index + 1,
                    "executed",
                    Some(id),
                    None,
                )
            }
            Err(reason) => {
                db.execute("ROLLBACK TO SAVEPOINT scenario_post", vec![])
                    .await?;
                db.execute("RELEASE SAVEPOINT scenario_post", vec![])
                    .await?;
                (
                    if index == 0 {
                        "compensated"
                    } else {
                        "compensating"
                    },
                    index,
                    "compensated_tombstone",
                    None,
                    Some(reason),
                )
            }
        }
    };
    one(db.execute("INSERT INTO agt_idempotency_records(org_id,id,scenario_run_id,step_id,direction,idempotency_key,receipt_id,lease_status,entry_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,NULLIF($9,''))",bind![org,PrefixedUlid::generate("rec").map_err(invalid)?.as_str(),run,step.tx_id.as_str(),if reverse{"compensate"}else{"execute"},step_key,receipt.as_str(),lease,entry.as_deref().unwrap_or("")]).await?)?;
    one(db.execute("UPDATE agt_scenario_runs SET completed_steps=$3,status=$4 WHERE org_id=$1 AND id=$2 AND status=$5 AND completed_steps=$6",bind![org,run,i64::try_from(count).map_err(invalid)?,next,status,i64::try_from(index).map_err(invalid)?]).await?)?;
    canonicalize_jcs_string(
        &json!({"aggregateId":run,"status":next,"entryId":entry,"reviewReason":gate}),
    )
    .map_err(invalid)
}

async fn journal(
    db: &mut impl ScenarioJournal,
    ctx: &TenantCtx,
    command: &str,
    payload: &Value,
    key: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Posted {
        entry_id: aifina_core::JournalEntryId,
    }
    let raw = db.journal(ctx, command, payload, key, now).await?;
    Ok(serde_json::from_str::<Posted>(&raw)
        .map_err(invalid)?
        .entry_id
        .to_string())
}

async fn post<D: ScenarioJournal>(
    db: &mut D,
    ctx: &TenantCtx,
    plan: &Plan,
    step: &Step,
    key: &str,
    receipt: &CommandReceiptId,
    now: i64,
) -> Result<Result<String, String>, ProblemDetails> {
    let pg = D::PG;
    let org = ctx.org_id.as_str();
    let lock = if pg { " FOR SHARE" } else { "" };
    let sessions=db.rows(&format!("SELECT actor_id FROM agt_session WHERE org_id=$1 AND id=$2 AND actor_id=$3 AND NOT is_tainted{lock}"),bind![org,ctx.session_id.as_str(),ctx.actor_id.as_str()]).await?;
    if sessions.len() != 1 {
        return Err(denied());
    }
    match plan.admit(db, ctx, step, now, pg).await? {
        PostingDecision::Tier2(n) => return Ok(Err(format!("tier2_gate_{n}"))),
        PostingDecision::Forbidden => return Err(denied()),
        PostingDecision::Tier3 => {}
    }
    let payload = serde_json::to_value(&step.posting).map_err(invalid)?;
    let id = journal(db, ctx, "ledger.post_manual_memo", &payload, key, now).await?;
    one(db.execute("UPDATE bnk_statement_tx SET journal_entry_id=$3 WHERE org_id=$1 AND id=$2 AND journal_entry_id IS NULL AND status='POSTED_SETTLED'",bind![org,step.tx_id.as_str(),id.as_str()]).await?)?;
    let posting = ReviewedPosting {
        org_id: ctx.org_id.clone(),
        receipt_id: receipt.clone(),
        posted_on: step.posting.occurred_on,
        amount: step.amount()?,
        category: step.category.clone(),
    };
    let raw = canonicalize_jcs_string(&posting).map_err(invalid)?;
    one(db.execute("INSERT INTO agt_events(org_id,id,run_id,tool_name,created_at_ms,arguments,result,metadata) VALUES($1,$2,$3,'TIER3_AUTO_APPROVED',$4,$5,$6,$7)",bind![org,PrefixedUlid::generate("evt").map_err(invalid)?.as_str(),plan.run_id.as_str(),now,canonicalize_jcs_string(&step.tx_id).map_err(invalid)?,raw,canonicalize_jcs_string(&json!({"entryId":id})).map_err(invalid)?]).await?)?;
    Ok(Ok(id))
}
/// Return the tenant/day projection from immutable committed events.
pub async fn digest(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    pg: bool,
) -> Result<QueryPage, ProblemDetails> {
    aifina_tax::adapters::dispatch::authorize(ctx, ability(DIGEST), !pg)?;
    aifina_tax::adapters::dispatch::verify_org(db, ctx).await?;
    let q: ReviewDigestQuery = serde_json::from_str(raw).map_err(invalid)?;
    // Link the immutable event to its exact committed execution. PG enforces
    // group visibility via RLS. Native must check every line of every book.
    let (result, visible) = if pg {
        (
            "ev.result::jsonb",
            "($4='*' OR e.direction_id IS NULL OR e.direction_id=ANY(string_to_array($4,',')))",
        )
    } else {
        (
            "ev.result",
            "($4='*' OR NOT EXISTS (
            SELECT 1 FROM fin_journal_entry h JOIN fin_journal_line l
              ON (l.org_id,l.entry_id)=(h.org_id,h.id)
            WHERE h.org_id=e.org_id AND h.posting_group_id=e.posting_group_id
              AND l.direction_id IS NOT NULL AND instr(','||$4||',',','||l.direction_id||',')=0))",
        )
    };
    let sql = format!(
        "SELECT ev.result FROM agt_events ev
        JOIN agt_idempotency_records i ON (i.org_id,i.scenario_run_id,i.receipt_id)=
          (ev.org_id,ev.run_id,({result})->>'receipt_id')
        JOIN fin_journal_entry e ON (e.org_id,e.id)=(i.org_id,i.entry_id)
        JOIN fin_entry_seal s ON (s.org_id,s.entry_id)=(e.org_id,e.id)
        WHERE ev.org_id=$1 AND ev.tool_name='TIER3_AUTO_APPROVED' AND ({result})->>'posted_on'=$2
          AND i.direction='execute' AND i.lease_status='executed'
          AND (NOT e.is_sensitive_entry OR $3) AND {visible}
          AND NOT EXISTS (SELECT 1 FROM agt_idempotency_records r
              WHERE (r.org_id,r.scenario_run_id,r.step_id)=(i.org_id,i.scenario_run_id,i.step_id)
                AND r.direction='compensate' AND r.lease_status='reversed')"
    );
    let rows = db
        .rows(
            &sql,
            vec![
                ctx.org_id.as_str().into(),
                q.posted_on.to_string().into(),
                Param::Bool(ctx.read_sensitive),
                ctx.visible_direction_ids.as_str().into(),
            ],
        )
        .await?;
    let postings = rows
        .iter()
        .map(|r| serde_json::from_str(&r["result"]).map_err(invalid))
        .collect::<Result<Vec<ReviewedPosting>, _>>()?;
    let digest =
        aifina_treasury::review_digest::morning_post_hoc_review_digest(&ctx.org_id, q, postings)?;
    Ok(QueryPage {
        data: serde_json::to_value(digest).map_err(invalid)?,
        next_cursor: None,
    })
}
/// Native scoped reader.
pub fn read(
    db: &rusqlite::Connection,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<QueryPage, ProblemDetails> {
    digest(
        &mut super::tax::transaction::Transaction(db),
        ctx,
        raw,
        false,
    )
    .now_or_never()
    .ok_or_else(|| invalid("SQLite reader yielded"))?
}
/// Apply using the native command bus's immediate writer.
pub fn sqlite(
    tx: &crate::standalone_db_opener::LocalImmediateTx,
    ctx: &TenantCtx,
    cmd: &str,
    raw: &str,
    key: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let db = tx.conn().map_err(invalid)?;
    if sibling::direction(cmd).is_some() {
        return sibling::local_write(tx, ctx, cmd, raw, key, now)
            .map(|r| r.data)
            .and_then(|v| canonicalize_jcs_string(&v).map_err(invalid));
    }
    let fingerprint = aifina_core::jcs_sha256_hex(&(cmd, raw)).map_err(invalid)?;
    let envelope = aifina_ports::CommandEnvelope {
        command_key: cmd.into(),
        idempotency_key: key.into(),
        payload: json!({"fingerprint":fingerprint}),
    };
    let lease = super::hitl::lease::claim(db, ctx, &envelope, now)?;
    let result = apply(
        &mut super::tax::transaction::Transaction(db),
        ctx,
        cmd,
        raw,
        key,
        now,
        false,
    )
    .now_or_never()
    .ok_or_else(|| invalid("SQLite writer yielded"))??;
    super::hitl::lease::finish(db, ctx, key, &lease, &result, now)?;
    Ok(result)
}
