//! Transactional Sibling projections and compensable closing requests.
use super::{ScenarioJournal, denied, invalid, one};
use crate::adapters::{
    agent_events::{RUN, SESSION},
    hitl::lease,
    sibling::deals,
    tax::transaction::Transaction,
};
use crate::standalone_db_opener::{LocalImmediateTx, SqliteLifecycleHost};
use aifina_bridges::sibling::{
    advance_lock::TOPIC,
    deal,
    saga::{Plan, Step, Subject},
};
use aifina_core::{
    CommandReceiptId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_ports::{
    BoxFuture, CommandBus, CommandEnvelope, CommandReceipt, QueryPage, QueryRequest, SemanticQuery,
    scenario::Direction,
};
use aifina_tax::{
    adapters::dispatch::{authorize, verify_org},
    ports::{Param, TaxStorePort},
};
use futures_util::FutureExt;
use serde_json::{Value, json};

/// Execute an admitted external step.
pub const STEP: &str = "sibling.saga.step";
/// Compensate an admitted external step.
pub const COMPENSATE: &str = "sibling.saga.compensate";
/// Linked payments, invoice balances and signed advance events.
pub const SETTLEMENT: &str = "sibling.deal.settlement";
/// Visible acts and transfer documents for one counterparty.
pub const ACTS: &str = "sibling.party.acts";
/// Decode only registered mutation keys.
pub fn direction(cmd: &str) -> Option<Direction> {
    match cmd {
        STEP => Some(Direction::Execute),
        COMPENSATE => Some(Direction::Compensate),
        _ => None,
    }
}
/// Scenario read-side registrations on both hosts.
pub fn view(key: &str) -> bool {
    matches!(key, super::DIGEST | super::MEMORY | SETTLEMENT | ACTS)
}
tokio::task_local! { static SUBJECT: Subject; }
/// Bind the verified subject only during a trusted sibling invocation.
pub async fn admitted<F: Future>(subject: Subject, f: F) -> F::Output {
    crate::adapters::sibling::with_system(
        subject.external_system.clone(),
        SUBJECT.scope(subject, f),
    )
    .await
}
fn conflict() -> ProblemDetails {
    invalid("step already compensated or receipt changed").with_status(409)
}

const VISIBLE: &str =
    "($3='*' OR replace(',' || $3 || ',', ',' || d.direction_id || ',', '') <> ',' || $3 || ',')";

async fn owned(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &str,
    now: i64,
) -> Result<(), ProblemDetails> {
    deals::query(db, ctx, deal::BIND, &json!({"dealUuid":id}), now).await?;
    if ctx.visible_direction_ids == "*" {
        return Ok(());
    }
    let links=db.rows(&format!("SELECT l.id FROM ext_identity_link l WHERE l.org_id=$1 AND l.external_system=$5
        AND COALESCE(l.valid_from,l.created_at)<=$4 AND (l.valid_to IS NULL OR l.valid_to>$4) AND
        ((l.entity_kind='deal' AND l.external_id=$2 AND replace(',' || $3 || ',', ',' || l.internal_id || ',', '') <> ',' || $3 || ',')
        OR (l.entity_kind='deal_document' AND l.external_id=$2 || '/' || l.internal_id AND EXISTS
        (SELECT 1 FROM doc_header d WHERE d.org_id=l.org_id AND d.id=l.internal_id AND {VISIBLE}))) LIMIT 1"),
        bind![ctx.org_id.as_str(),id,ctx.visible_direction_ids.as_str(),now,crate::adapters::sibling::external_system()]).await?;
    if links.is_empty() {
        return Err(deal::hidden());
    }
    Ok(())
}
/// Read the same row-filtered projections under TenantTx or the standalone snapshot.
pub async fn query(
    db: &mut impl ScenarioJournal,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    pg: bool,
    now: i64,
) -> Result<QueryPage, ProblemDetails> {
    if key == super::DIGEST {
        return super::digest(db, ctx, raw, pg).await;
    }
    authorize(ctx, super::ability(key), !pg)?;
    verify_org(db, ctx).await?;
    if key == super::MEMORY {
        return super::memory::read(db, ctx, raw).await;
    }
    let args: Value = serde_json::from_str(raw).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let scope = ctx.visible_direction_ids.as_str();
    let data = match key {
        ACTS => {
            let party = aifina_core::PartyId::parse(args["party_id"].as_str().unwrap_or_default())
                .map_err(invalid)?;
            if db
                .rows(
                    "SELECT id FROM party_party WHERE org_id=$1 AND id=$2",
                    bind![org, party.as_str()],
                )
                .await?
                .is_empty()
            {
                return Err(deal::hidden());
            }
            let rows=db.rows(&format!("SELECT d.id,d.number,d.status,COALESCE(h.primary_kind,d.doc_type) AS kind,h.buyer_accept_code
            FROM doc_header d LEFT JOIN doc_primary_header h ON h.org_id=d.org_id AND h.id=d.id
            WHERE d.org_id=$1 AND {VISIBLE} AND COALESCE(h.primary_kind,d.doc_type) IN ('ACT','UPD_503')
            AND (d.party_id=$2 OR EXISTS (SELECT 1 FROM doc_primary_dedup_idx i WHERE i.org_id=d.org_id AND i.id=d.id AND i.supplier_party_id=$2))
            ORDER BY d.id LIMIT 50"),bind![org,party.as_str(),scope]).await?;
            json!({"documents":rows})
        }
        SETTLEMENT => {
            let deal = args["dealUuid"].as_str().ok_or_else(deal::hidden)?;
            let page = deals::query(db, ctx, deal::LIST, &args, now).await?;
            let register: deal::DealInvoices =
                serde_json::from_value(page.data).map_err(invalid)?;
            let invoices=register.invoices.into_iter().map(|r|{
                let balance=r.total_gross.minor.checked_sub(r.paid.minor).ok_or_else(||invalid("balance overflow"))?;
                Ok(json!({"invoiceId":r.invoice_id,"paid":r.paid,"balance":aifina_core::WireMoney::new(balance,r.total_gross.currency)}))
            }).collect::<Result<Vec<_>,ProblemDetails>>()?;
            let page_sql = crate::adapters::settlement::advance_lock::PAGE;
            let mut params = bind![org, ctx.tenant_id.as_str(), deal, TOPIC, 0i64, scope];
            params.extend([Param::Bool(ctx.read_sensitive), Param::Bool(false)]);
            let events = db
                .rows(
                    &format!("SELECT payload FROM ({page_sql}) events ORDER BY logical_version"),
                    params,
                )
                .await?
                .into_iter()
                .map(|r| serde_json::from_str::<Value>(&r["payload"]).map_err(invalid))
                .collect::<Result<Vec<_>, _>>()?;
            json!({"invoices":invoices,"paymentEvents":events})
        }
        _ => return Err(denied()),
    };
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}

/// Recheck immutable plan, subject, live object and opposite direction under the run lock before any lease or replay.
pub async fn replay<D: ScenarioJournal>(
    db: &mut D,
    ctx: &TenantCtx,
    cmd: &str,
    raw: &str,
    key: &str,
    now: i64,
) -> Result<Option<CommandReceipt>, ProblemDetails> {
    let subject = SUBJECT.try_with(Clone::clone).map_err(|_| denied())?;
    authorize(ctx, super::ability(cmd), !D::PG)?;
    let phase = direction(cmd).ok_or_else(denied)?;
    let step: Step = serde_json::from_str(raw).map_err(invalid)?;
    if step.key(phase)? != key {
        return Err(invalid(
            "Idempotency-Key differs from the canonical step key",
        ));
    }
    let run = step.run(&ctx.org_id)?;
    let org = ctx.org_id.as_str();
    db.lock(org, run.as_str()).await?;
    owned(db, ctx, &step.payload.deal_uuid, now).await?;
    let plans = db
        .rows(
            "SELECT plan_jcs FROM agt_scenario_runs WHERE org_id=$1 AND id=$2",
            bind![org, run.as_str()],
        )
        .await?;
    if let Some(p) = plans.first() {
        serde_json::from_str::<Plan>(&p["plan_jcs"])
            .map_err(invalid)?
            .check(&step, ctx, &subject)?;
    }
    let records=db.rows("SELECT a.direction,r.id,r.result_json FROM agt_idempotency_records a JOIN cmd_receipt r ON r.org_id=a.org_id AND r.id=a.receipt_id
        WHERE a.org_id=$1 AND a.scenario_run_id=$2 AND a.step_id=$3 AND r.status='COMPLETED' ORDER BY a.direction",bind![org,run.as_str(),step.step_id.as_str()]).await?;
    for r in records {
        if r["direction"] == "compensate" && matches!(phase, Direction::Execute) {
            return Err(conflict());
        }
        if r["direction"] == phase_name(phase) {
            return Ok(Some(CommandReceipt {
                cmd_receipt_id: CommandReceiptId::parse(&r["id"]).map_err(invalid)?,
                status_code: 200,
                idempotency_replayed: true,
                data: serde_json::from_str(&r["result_json"]).map_err(invalid)?,
            }));
        }
    }
    Ok(None)
}
fn phase_name(phase: Direction) -> &'static str {
    match phase {
        Direction::Execute => "execute",
        Direction::Compensate => "compensate",
    }
}

pub(super) async fn effect<D: ScenarioJournal>(
    db: &mut D,
    ctx: &TenantCtx,
    phase: Direction,
    raw: &str,
    key: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    let subject = SUBJECT.try_with(Clone::clone).map_err(|_| denied())?;
    let step: Step = serde_json::from_str(raw).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let run = step.run(&ctx.org_id)?;
    let run = run.as_str();
    let cmd = if matches!(phase, Direction::Execute) {
        STEP
    } else {
        COMPENSATE
    };
    if let Some(r) = replay(db, ctx, cmd, raw, key, now).await? {
        return canonicalize_jcs_string(&r.data).map_err(invalid);
    }
    let receipts=db.rows("SELECT id FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2 AND command_type=$3 AND status='IN_PROGRESS'",bind![org,key,cmd]).await?;
    let receipt = &receipts.first().ok_or_else(denied)?["id"];
    let exists = db
        .rows(
            "SELECT id FROM agt_scenario_runs WHERE org_id=$1 AND id=$2",
            bind![org, run],
        )
        .await?;
    if exists.is_empty() {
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
        let plan =
            canonicalize_jcs_string(&Plan::freeze(&step, ctx, subject.clone())).map_err(invalid)?;
        one(db.execute("INSERT INTO agt_scenario_runs(org_id,id,run_id,scenario_code,plan_jcs,total_steps,completed_steps,status) VALUES($1,$2,$2,$3,$4,$5,0,'running')",bind![org,run,step.scenario_id.as_str(),plan,i64::try_from(step.steps.len()).map_err(invalid)?]).await?)?;
    }
    let fingerprint = step.key(Direction::Execute)?;
    let (status, draft) = match phase {
        Direction::Execute => {
            let draft = PrefixedUlid::generate("doc").map_err(invalid)?.to_string();
            let fields = canonicalize_jcs_string(&step.payload).map_err(invalid)?;
            one(db.execute("INSERT INTO doc_draft_entry(org_id,id,created_at,status,source,proposed_fields,revision,deal_fingerprint,bec_quarantine_flag)
                VALUES($1,$2,$3,'PENDING_CHIEF_ACCOUNTANT',$6,$4,1,$5,FALSE)",bind![org,draft.as_str(),now,fields,fingerprint.as_str(),subject.external_system.as_str()]).await?)?;
            ("executed", Some(draft))
        }
        Direction::Compensate => {
            let rows=db.rows(&format!("SELECT id,journal_entry_id FROM doc_draft_entry WHERE org_id=$1 AND source=$3 AND deal_fingerprint=$2{}",if D::PG{" FOR UPDATE"}else{""}),bind![org,fingerprint.as_str(),subject.external_system.as_str()]).await?;
            if let Some(d) = rows.first() {
                if let Some(entry) = d.get("journal_entry_id") {
                    let rows = db
                        .rows(
                            "SELECT occurred_on FROM fin_journal_entry WHERE org_id=$1 AND id=$2",
                            bind![org, entry.as_str()],
                        )
                        .await?;
                    let date = &rows.first().ok_or_else(denied)?["occurred_on"];
                    super::journal(db,ctx,"ledger.red_storno",&json!({"entryId":entry,"occurredOn":date,"reason":"Sibling saga compensation","mode":"red_negative"}),key,now).await?;
                }
                one(db.execute("UPDATE doc_draft_entry SET status='VOIDED_BY_SAGA',revision=revision+1 WHERE org_id=$1 AND id=$2 AND source=$4 AND deal_fingerprint=$3",bind![org,d["id"].as_str(),fingerprint.as_str(),subject.external_system.as_str()]).await?)?;
                ("reversed", Some(d["id"].clone()))
            } else {
                ("compensated_tombstone", None)
            }
        }
    };
    one(db.execute("INSERT INTO agt_idempotency_records(org_id,id,scenario_run_id,step_id,direction,idempotency_key,receipt_id,lease_status) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
        bind![org,PrefixedUlid::generate("rec").map_err(invalid)?.as_str(),run,step.step_id.as_str(),phase_name(phase),key.strip_prefix("agt_step_").ok_or_else(conflict)?,receipt.as_str(),status]).await?)?;
    let delta = match status {
        "executed" => 1i64,
        "reversed" => -1,
        _ => 0,
    };
    one(db.execute("UPDATE agt_scenario_runs SET completed_steps=completed_steps+$3,status=CASE WHEN completed_steps+$3=total_steps THEN 'completed' WHEN $4='compensate' AND completed_steps+$3=0 THEN 'compensated' ELSE 'running' END WHERE org_id=$1 AND id=$2",bind![org,run,delta,phase_name(phase)]).await?)?;
    canonicalize_jcs_string(&json!({"aggregateId":run,"draftId":draft,"status":status}))
        .map_err(invalid)
}

/// Validate an admitted native retry before the host's general command receipt cache.
pub fn local_replay(
    tx: &LocalImmediateTx,
    ctx: &TenantCtx,
    cmd: &CommandEnvelope,
    raw: &str,
) -> Result<Option<CommandReceipt>, ProblemDetails> {
    let mut db = Transaction(tx.conn().map_err(invalid)?);
    let now = jiff::Timestamp::now().as_millisecond();
    replay(
        &mut db,
        ctx,
        &cmd.command_key,
        raw,
        &cmd.idempotency_key,
        now,
    )
    .now_or_never()
    .ok_or_else(|| invalid("SQLite saga yielded"))?
}

/// Run the native receipt lifecycle on the same connection as the draft and plan.
pub(super) fn local_write(
    tx: &LocalImmediateTx,
    ctx: &TenantCtx,
    cmd: &str,
    raw: &str,
    key: &str,
    now: i64,
) -> Result<CommandReceipt, ProblemDetails> {
    let conn = tx.conn().map_err(invalid)?;
    let mut db = Transaction(conn);
    async {
        if let Some(receipt) = replay(&mut db, ctx, cmd, raw, key, now).await? {
            return Ok(receipt);
        }
        let envelope = CommandEnvelope {
            command_key: cmd.into(),
            idempotency_key: key.into(),
            payload: json!({"fingerprint":jcs_sha256_hex(&(cmd,raw)).map_err(invalid)?}),
        };
        let token = lease::claim(conn, ctx, &envelope, now)?;
        let result = super::apply(&mut db, ctx, cmd, raw, key, now, false).await?;
        lease::finish(conn, ctx, key, &token, &result, now)?;
        Ok(CommandReceipt {
            cmd_receipt_id: ctx.correlation_id.clone(),
            idempotency_replayed: false,
            status_code: 200,
            data: serde_json::from_str(&result).map_err(invalid)?,
        })
    }
    .now_or_never()
    .ok_or_else(|| invalid("SQLite saga yielded"))?
}

/// Standalone sibling ports on the same file that admitted the token.
pub struct LocalSaga<'a>(pub &'a SqliteLifecycleHost, pub i64);
impl CommandBus for LocalSaga<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        cmd: CommandEnvelope,
    ) -> BoxFuture<'a, Result<CommandReceipt, ProblemDetails>> {
        Box::pin(async move {
            let tx = self.0.begin_immediate_write().await.map_err(invalid)?;
            let raw = canonicalize_jcs_string(&cmd.payload).map_err(invalid)?;
            let (kind, key) = (cmd.command_key.as_str(), cmd.idempotency_key.as_str());
            let r = local_write(&tx, ctx, kind, &raw, key, self.1)?;
            tx.commit().map_err(invalid)?;
            Ok(r)
        })
    }
}
impl SemanticQuery for LocalSaga<'_> {
    fn execute<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        q: QueryRequest,
    ) -> BoxFuture<'a, Result<QueryPage, ProblemDetails>> {
        Box::pin(async move {
            let tx = self.0.begin_immediate_write().await.map_err(invalid)?;
            let conn = tx.conn().map_err(invalid)?;
            if q.view_key == crate::adapters::legal_evidence::SUMMARY {
                return crate::adapters::legal_evidence::read(conn, ctx, q);
            }
            read(
                conn,
                ctx,
                &q.view_key,
                &canonicalize_jcs_string(&q.filters).map_err(invalid)?,
                self.1,
            )
        })
    }
}
/// Execute a native projection inside the caller's read transaction.
pub fn read(
    conn: &rusqlite::Connection,
    ctx: &TenantCtx,
    key: &str,
    raw: &str,
    now: i64,
) -> Result<QueryPage, ProblemDetails> {
    query(&mut Transaction(conn), ctx, key, raw, false, now)
        .now_or_never()
        .ok_or_else(|| invalid("SQLite projection yielded"))?
}
