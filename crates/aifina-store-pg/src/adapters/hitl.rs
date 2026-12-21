//! Durable TX1 followed by an independently fenced TX2 on the selected pod.
use crate::{PgCommandBus, PgStoreError, outbox::IdempotentClaimOutcome as Claim};
use aifina_core::{
    CommandReceiptId, ProblemDetails, TenantCtx, canonicalize_jcs_string, jcs_sha256_hex,
};
use aifina_docs::adapters::hitl::{self, Action, COMMAND, denied, invalid};
use aifina_ports::{CommandEnvelope, CommandReceipt, HitlDecision, OutboxEvent};
impl PgCommandBus {
    pub(crate) async fn confirm(
        &self,
        ctx: &TenantCtx,
        cmd: &CommandEnvelope,
    ) -> Result<CommandReceipt, ProblemDetails> {
        let action = Action::current()?;
        if crate::current_pg_sandbox_mode() {
            return Err(denied());
        }
        let ts = jiff::Timestamp::now();
        let key = &cmd.idempotency_key;
        let now = ts.as_second();
        let hash = jcs_sha256_hex(&cmd.payload).map_err(invalid)?;
        let router = &self.router;
        let admitted = self.pre_admitted_shared;
        let limit = &self.admission;
        let claim = router
            .claim_idempotency_lease_tx1(ctx, limit, admitted, COMMAND, key, &hash, now, 30)
            .await
            .map_err(|e| e.to_problem_details())?;
        let (id, raw, replayed) = match claim {
            Claim::AlreadyCompleted {
                cmd_receipt_id,
                cached_response_jcs,
                ..
            } => (cmd_receipt_id, cached_response_jcs, true),
            Claim::AlreadyInProgress => {
                return Err(PgStoreError::IdempotencyInProgress(key.clone()).to_problem_details());
            }
            Claim::ClaimedFresh { lease_token, .. } | Claim::StolenExpired { lease_token, .. } => {
                let result = action.receipt()?;
                let event = OutboxEvent {
                    event_id: CommandReceiptId::generate().into(),
                    org_id: ctx.org_id.clone(),
                    topic: COMMAND.into(),
                    payload_jcs: canonicalize_jcs_string(&cmd.payload).map_err(invalid)?,
                    occurred_at_utc_ms: ts.as_millisecond(),
                };
                let context = ctx.clone();
                let idem = key.clone();
                let token = lease_token.clone();
                let period = action
                    .source
                    .postings
                    .get(&action.account)
                    .filter(|_| !matches!(action.choice, Some((HitlDecision::Reject, _, _))))
                    .map(|g| g.occurred_on);
                let write=router.execute_atomic_idempotent_write(ctx,limit,admitted,key,&lease_token,200,&result,event,move|tx|{
                    let (action,ctx,key,token)=(action.clone(),context.clone(),idem.clone(),token.clone());
                    Box::pin(async move{
                        let now=jiff::Timestamp::now().as_millisecond();
                        crate::licensing::seat_lease_repo::verify_write_admission(tx,&ctx).await?;
                        let conn=tx.conn();
                        let posting=hitl::apply(&mut crate::adapters::tax::transaction::Transaction(conn),&ctx,&action,now,&key,true).await.map_err(PgStoreError::Metadata)?;
                        let owned:Option<String>=sqlx::query_scalar("SELECT id FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2 AND lease_token=$3 AND lease_until_epoch_secs>$4 AND status='IN_PROGRESS' FOR UPDATE").bind(ctx.org_id.as_str()).bind(&key).bind(token).bind(now/1000).fetch_optional(&mut *conn).await.map_err(|e|PgStoreError::Backend(e.to_string()))?;
                        if owned.is_none(){return Err(PgStoreError::IdempotencyRevisionMismatch(key))}
                        if let Some(payload)=posting{
                            let payload_value: serde_json::Value = serde_json::from_str(&payload).map_err(|e| PgStoreError::Backend(e.to_string()))?;
                            crate::adapters::metadata::dispatch(conn,&ctx,"doc.primary.post",&payload_value,&key,now,false).await.map_err(PgStoreError::Metadata)?;
                        }
                        Ok(())
                    })
                });
                match crate::tenant_tx::DOCUMENT_PERIOD.scope(period, write).await {
                    Ok((id, _)) => (id, result, false),
                    Err(e) => {
                        router
                            .release_idempotency_lease_tx1(ctx, limit, admitted, key, &lease_token)
                            .await
                            .map_err(|e| e.to_problem_details())?;
                        return Err(e.to_problem_details());
                    }
                }
            }
        };
        Ok(CommandReceipt {
            cmd_receipt_id: CommandReceiptId::parse(&id).map_err(invalid)?,
            status_code: 200,
            data: serde_json::from_str(&raw).map_err(invalid)?,
            idempotency_replayed: replayed,
        })
    }
}
