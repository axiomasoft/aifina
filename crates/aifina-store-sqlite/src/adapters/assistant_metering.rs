//! Receipt-bearing transitions on the caller's tenant transaction.
use super::assistant_local::LocalLicense;
use super::{
    agent_events::{RUN, SESSION},
    hitl::{denied, invalid},
};
use crate::licensing::credits::CreditEvent;
use aifina_core::{
    CommandReceiptId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_licensing::{CreditReserveRequest, CreditSettleRequest, Tx1LeaseBinding};
use aifina_ports::assistant_metering::ProviderDecision;
use aifina_ports::{CommandBus, CommandEnvelope, assistant_metering::MeteringIntent};
use aifina_tax::ports::{Param, TaxStorePort};
use futures_util::FutureExt;
use std::collections::BTreeMap;
type Row = BTreeMap<String, String>;
/// Credit mutation paired with a validated journal transition.
pub enum Billing {
    /// Verify the local pack before reserving a local round.
    Local(LocalLicense),
    /// Acquire a bounded hold.
    Reserve(CreditReserveRequest),
    /// Capture observed cost or release the unused hold.
    Apply(CreditSettleRequest, CreditEvent),
}
fn billing(
    row: &Row,
    ctx: &TenantCtx,
    key: &str,
    t: &Transition,
    reserve: i64,
    actual: i64,
) -> Result<Option<Billing>, ProblemDetails> {
    if row["decision"] != "cloud" {
        return Ok(None);
    }
    let field = |k: &str| row.get(k).cloned().ok_or_else(conflict);
    Ok(match t {
        Transition::Reserve => Some(Billing::Reserve(CreditReserveRequest {
            org_id: ctx.org_id.to_string(),
            tenant_account_id: String::new(),
            billing_month: field("billing_month")?,
            plan_id: field("plan_id")?,
            step: field("step")?,
            request_fingerprint: field("request_fingerprint")?,
            max_estimated_minor: reserve,
            requested_ttl_secs: 300,
            tx1_binding: Some(Tx1LeaseBinding {
                cmd_receipt_id: field("tx1_id")?,
                lease_token: field("tx1_token")?,
                deadline_epoch_secs: Some(field("deadline")?.parse().map_err(invalid)?),
            }),
        })),
        Transition::Send | Transition::Settle | Transition::Release => Some(Billing::Apply(
            CreditSettleRequest {
                tenant_account_id: String::new(),
                billing_month: field("billing_month")?,
                operation_key: key.into(),
                lease_token: format!("amt_{}", field("tx1_token")?),
                actual_minor: actual,
            },
            match t {
                Transition::Send => CreditEvent::Dispatch,
                Transition::Release if row["state"] == "sending" => CreditEvent::Cancel,
                Transition::Release => CreditEvent::Release,
                _ => CreditEvent::Settle,
            },
        )),
        _ => None,
    })
}

use serde_json::json;

macro_rules! bind { ($($v:expr),* $(,)?)=>{vec![$(Param::from($v)),*]} }
/// Internal command name, also guarded before receipt replay.
pub const WRITE: &str = "agent.meter_window";
/// An observed provider receipt is durable before capture.
#[derive(Clone)]
pub struct Change {
    key: String,
    fingerprint: String,
    transition: Transition,
}
/// Ordered transitions, including cancellation before external delivery.
#[derive(Clone, serde::Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum Transition {
    /// Immutable terms committed before dispatch.
    Open(MeteringIntent),
    /// Confirm an acquired lease.
    Reserve,
    /// Commit delivery intent before the first byte leaves the process.
    Send,
    /// Persist authenticated usage and provider reference.
    Observe {
        /// Immutable provider acknowledgement.
        provider: String,
        /// Canonical usage evidence.
        usage: String,
        /// Dictionary corresponding to the masked response.
        #[serde(skip)]
        vault: VaultUpdate,
        /// Validated cost.
        actual: i64,
    },
    /// Acknowledge capture after credit settlement.
    Settle,
    /// Cancel an unsent window.
    Release,
}
tokio::task_local! { static CHANGE: Change; }
/// Reject a direct invocation of the internal journal command.
pub fn authorize() -> Result<(), ProblemDetails> {
    CHANGE.try_with(|_| ()).map_err(|_| denied())
}
/// Compute the same key as the credit ledger.
pub fn operation(intent: &MeteringIntent) -> String {
    crate::licensing::credits::usage::operation_key(intent.plan.as_str(), &intent.step.to_string())
}
impl Transition {
    /// Apply this phase to its authorized intent.
    pub fn for_window(self, key: &str, fingerprint: &str) -> Change {
        Change {
            key: key.into(),
            fingerprint: fingerprint.into(),
            transition: self,
        }
    }
}
impl Change {
    /// Bind an opening intent to its stable operation key and fingerprint.
    pub fn open(i: MeteringIntent) -> Self {
        Self {
            key: operation(&i),
            fingerprint: i.fingerprint.clone(),
            transition: Transition::Open(i),
        }
    }

    /// Persist one phase through the configured command bus.
    pub async fn commit(
        self,
        bus: &dyn CommandBus,
        ctx: &TenantCtx,
    ) -> Result<aifina_ports::CommandReceipt, ProblemDetails> {
        let evidence = serde_json::to_value(&self.transition).map_err(invalid)?;
        let scope = (&ctx.org_id, &ctx.session_id, &ctx.actor_id);
        let cmd = CommandEnvelope {
            command_key: WRITE.into(),
            idempotency_key: jcs_sha256_hex(&(scope, &self.key, &evidence["phase"]))
                .map_err(invalid)?,
            payload: json!({"fingerprint":self.fingerprint,"terms":jcs_sha256_hex(&evidence).map_err(invalid)?}),
        };
        let mut writer = ctx.clone();
        writer.correlation_id = CommandReceiptId::generate();
        CHANGE.scope(self, bus.dispatch(&writer, cmd)).await
    }
}
fn conflict() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.idempotency.payload_mismatch",
        "Assistant intent differs or is already terminal",
    )
    .with_status(409)
}
/// Apply using the active PostgreSQL or SQLite writer.
pub async fn apply<F>(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    now: i64,
    ledger: impl FnOnce(Billing) -> F,
) -> Result<String, ProblemDetails>
where
    F: Future<Output = Result<(), ProblemDetails>>,
{
    let change = CHANGE.try_with(Clone::clone).map_err(|_| denied())?;
    aifina_tax::adapters::dispatch::verify_org(db, ctx).await?;
    let org = ctx.org_id.as_str();
    let session = ctx.session_id.as_str();
    let actor = ctx.actor_id.as_str();
    let Change {
        key,
        fingerprint,
        transition,
    } = change;
    db.lock(org, &key).await?;
    let run = match transition {
        Transition::Open(i) => {
            if i.reserve < 0 || i.expires_at_ms <= now {
                return Err(invalid("invalid metering terms"));
            }
            let run = i.run.as_str();
            db.execute(SESSION, bind![org, session, actor, now]).await?;
            let sql = format!("{RUN} ON CONFLICT(org_id,id) DO NOTHING");
            db.execute(&sql, bind![org, run, session, now, actor])
                .await?;
            let id = PrefixedUlid::generate("mtr").map_err(invalid)?;
            let inserted=db.execute("INSERT INTO cllm_metering_records(org_id,id,run_id,plan_id,step,operation_key,request_fingerprint,expires_at_ms,state,decision,reserved_microcredits,provider_terms)
              SELECT r.org_id,$2,r.id,$4,$5,$6,$7,$8,'intent',$9,$10,NULLIF($13,'') FROM agt_run r JOIN agt_session s ON (s.org_id,s.id)=(r.org_id,r.session_id)
              WHERE r.org_id=$1 AND r.id=$3 AND s.id=$11 AND s.actor_id=$12 ON CONFLICT(org_id,operation_key) DO NOTHING",
              bind![org,id.as_str(),run,i.plan.as_str(),i64::from(i.step),key.as_str(),i.fingerprint.as_str(),i.expires_at_ms,i.decision.as_str(),i.reserve,session,actor,i.provider_terms.as_deref().unwrap_or("")]).await?;
            if inserted != 1 {
                return Err(conflict());
            }
            if i.decision == ProviderDecision::Cloud {
                let tx1 = CommandReceiptId::generate();
                let token = CommandReceiptId::generate();
                let month = aifina_licensing::extract_period_ym_from_epoch_secs(now / 1000);
                db.execute("INSERT INTO cmd_receipt(org_id,id,command_type,idempotency_key,payload_sha256,status,lease_token,lease_until_epoch_secs,created_at,updated_at) VALUES($1,$2,'agent.provider_round',$3,$4,'IN_PROGRESS',$5,$6,$7,$7)",bind![org,tx1.as_str(),key.as_str(),i.fingerprint.as_str(),token.as_str(),i.expires_at_ms/1000,now]).await?;
                db.execute("UPDATE cllm_metering_records SET tx1_id=$3,billing_month=$4 WHERE org_id=$1 AND operation_key=$2",bind![org,key,tx1.as_str(),month]).await?;
            }
            i.run.to_string()
        }
        transition => {
            let rows=db.rows("SELECT m.run_id,m.state,m.plan_id,m.request_fingerprint,CAST(m.step AS TEXT) AS step,m.decision,m.billing_month,m.tx1_id,c.lease_token AS tx1_token,CAST(c.lease_until_epoch_secs AS TEXT) AS deadline,CAST(m.expires_at_ms AS TEXT) AS expires,CAST(m.reserved_microcredits AS TEXT) AS reserve,CAST(m.captured_microcredits AS TEXT) AS actual
                FROM cllm_metering_records m LEFT JOIN cmd_receipt c ON (c.org_id,c.id)=(m.org_id,m.tx1_id) JOIN agt_run r ON (r.org_id,r.id)=(m.org_id,m.run_id) JOIN agt_session s ON (s.org_id,s.id)=(r.org_id,r.session_id)
                WHERE m.org_id=$1 AND m.operation_key=$2 AND m.request_fingerprint=$3 AND s.id=$4 AND s.actor_id=$5",bind![org,key.as_str(),fingerprint,session,actor]).await?;
            let row = rows.first().ok_or_else(conflict)?;
            let reserve = row["reserve"].parse::<i64>().map_err(invalid)?;
            let actual = row["actual"].parse::<i64>().map_err(invalid)?;
            let expires = row["expires"].parse::<i64>().map_err(invalid)?;
            let (next, held, spent) = match (&transition, row["state"].as_str()) {
                (Transition::Reserve, "intent") => ("reserved", reserve, 0),
                (Transition::Send, "reserved") if expires > now => ("sending", 0, 0),
                (
                    Transition::Observe {
                        provider,
                        usage,
                        actual,
                        vault,
                    },
                    "sending",
                ) if (0..=reserve).contains(actual) => {
                    db.execute("UPDATE cllm_metering_records SET usage_jcs=$3,provider_id=$4,captured_microcredits=$5 WHERE org_id=$1 AND operation_key=$2",bind![org,key.as_str(),usage.as_str(),provider.as_str(),*actual]).await?;
                    store_vault(db, org, session, vault).await?;
                    ("observed", 0, 0)
                }
                (Transition::Settle, "observed") => ("settled", -reserve, actual),
                // Once sent, the recovery worker must still reconcile the provider receipt.
                (Transition::Release, "sending") if row["decision"] == "cloud" => ("sending", 0, 0),
                (Transition::Release, "intent") => ("released", 0, 0),
                (Transition::Release, "reserved") => ("released", -reserve, 0),
                _ => return Err(conflict()),
            };
            let action = if row["decision"] == "local" && matches!(transition, Transition::Reserve)
            {
                Some(Billing::Local(LocalLicense::load(db, org).await?))
            } else {
                billing(row, ctx, &key, &transition, reserve, spent)?
            };
            if let Some(action) = action
                && let Err(p) = ledger(action).await
                && !(next == "released" && row["state"] == "intent" && p.status == 404)
            {
                return Err(p);
            }
            if matches!(next, "released" | "settled")
                && let Some(tx1) = row.get("tx1_id")
            {
                db.execute("UPDATE cmd_receipt SET status='COMPLETED',result_json=$3,status_code=200,updated_at=$4 WHERE org_id=$1 AND id=$2 AND status='IN_PROGRESS'",
                    bind![org,tx1.as_str(),canonicalize_jcs_string(&json!({"state":next,"actual":spent.to_string()})).map_err(invalid)?,now]).await?;
            }
            db.execute("UPDATE cllm_metering_records SET state=$3,receipt_id=COALESCE(tx1_id,$4) WHERE org_id=$1 AND operation_key=$2",bind![org,key,next,ctx.correlation_id.as_str()]).await?;
            db.execute("UPDATE agt_run SET reserved_microcredits=COALESCE(reserved_microcredits,0)+$3,captured_microcredits=COALESCE(captured_microcredits,0)+$4 WHERE org_id=$1 AND id=$2",bind![org,row["run_id"].as_str(),held,spent]).await?;
            row["run_id"].clone()
        }
    };
    canonicalize_jcs_string(&json!({"aggregateId":run})).map_err(invalid)
}
/// Native adapter uses the existing immediate writer.
pub fn sqlite(
    tx: &crate::standalone_db_opener::LocalImmediateTx,
    ctx: &TenantCtx,
    now: i64,
    store: Option<&crate::licensing::SqliteEntitlementStore>,
) -> Result<String, ProblemDetails> {
    let conn = tx.conn().map_err(invalid)?;
    crate::standalone_db_opener::verify_foreign_keys_barrier(conn).map_err(invalid)?;
    let mut db = super::tax::transaction::Transaction(conn);
    let secs = now / 1000;
    apply(&mut db, ctx, now, |action| async move {
        let store = store.ok_or_else(denied)?;
        match action {
            Billing::Local(lic) => store.verify_local_pack(&lic, secs),
            Billing::Reserve(req) => store
                .reserve_ai_credits_on_conn(conn, ctx, &req, None, secs)
                .map(|_| ()),
            Billing::Apply(req, event) => store
                .apply_credit_event_on_conn(conn, ctx.org_id.as_str(), &req, event, secs)
                .map(|_| ()),
        }
    })
    .now_or_never()
    .ok_or_else(|| invalid("SQLite writer yielded"))?
}

/// Replace a session dictionary only if the caller observed its predecessor.
#[derive(Clone)]
pub struct VaultUpdate {
    /// Authenticated previous ciphertext, or empty for a new session.
    pub previous: Vec<u8>,
    /// Nonce and ciphertext of the replacement dictionary.
    pub sealed: Vec<u8>,
}
/// Co-commit the terminal evidence and dictionary with the tool event and command receipt.
pub async fn finish_report(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    e: &super::agent_events::Evidence,
) -> Result<(), ProblemDetails> {
    let org = ctx.org_id.as_str();
    let session = ctx.session_id.as_str();
    let n=db.execute("UPDATE cllm_metering_records SET state='settled',receipt_id=COALESCE((SELECT id FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$4),$3),usage_jcs='{}' WHERE org_id=$1 AND run_id=$2 AND state='intent' AND decision='deterministic' AND reserved_microcredits=0",
        bind![org,e.id.as_str(),ctx.correlation_id.as_str(),serde_json::from_str::<serde_json::Value>(&e.metadata).map_err(invalid)?["request"].as_str().ok_or_else(conflict)?]).await?;
    if n != 1 {
        return Err(conflict());
    }
    store_vault(db, org, session, &e.vault).await
}
async fn store_vault(
    db: &mut impl TaxStorePort,
    org: &str,
    session: &str,
    v: &VaultUpdate,
) -> Result<(), ProblemDetails> {
    let id = PrefixedUlid::generate("vlt").map_err(invalid)?;
    let n = db
        .execute(
            include_str!("update_session_vault.sql"),
            vec![
                org.into(),
                id.as_str().into(),
                session.into(),
                Param::Bytes(v.sealed.clone()),
                Param::Bytes(v.previous.clone()),
            ],
        )
        .await?;
    if n == 1 {
        Ok(())
    } else {
        Err(conflict().with_hint("Retry with the same request key."))
    }
}
/// Private recovery projection selected by the credit worker.
pub const PENDING: &str = "assistant.pending";
/// Only the verified service principal may enumerate another session's unfinished records.
pub async fn pending(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<aifina_ports::QueryPage, ProblemDetails> {
    let worker = ctx.actor_kind == aifina_core::ActorKind::Service
        && ctx.active_role_id == "sys.entitlement_reader";
    let rows=db.rows("SELECT m.run_id,m.operation_key,m.request_fingerprint,m.provider_terms,m.state,m.decision,s.actor_id,s.id AS session_id FROM cllm_metering_records m JOIN agt_run r ON (r.org_id,r.id)=(m.org_id,m.run_id) JOIN agt_session s ON (s.org_id,s.id)=(r.org_id,r.session_id) WHERE m.org_id=$1 AND ($2 OR (s.id=$3 AND s.actor_id=$4)) AND m.step=1 AND m.state NOT IN ('released','settled') AND m.expires_at_ms<=$5 ORDER BY m.expires_at_ms",vec![ctx.org_id.as_str().into(),Param::Bool(worker),ctx.session_id.as_str().into(),ctx.actor_id.as_str().into(),jiff::Timestamp::now().as_millisecond().into()]).await?;
    Ok(aifina_ports::QueryPage {
        data: json!(rows),
        next_cursor: None,
    })
}
