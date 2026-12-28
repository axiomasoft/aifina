//! Audit-backed revision lineage (`V1 -> RETURNED -> V2`), multi-member attestation lookup,
//! and full cross-party snapshot projection shared by SQLite and PG19.
use super::{
    hitl::invalid, stock::Execution, stock_reconciliation_rows::Result, stock_storage::new_id,
};
use aifina_authz::adaptive_sod::{
    AdaptiveSodEngine, SodAuditRecord, SodAuditSink, SodExecutionContext, SodGovernanceMode,
};
use aifina_config_trade::stocktake::*;
use aifina_core::*;
use aifina_tax::ports::TaxStorePort;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

/// Evaluate SOD-07 using the authenticated human and the saved recorder's principal.
pub(super) fn approval(
    ctx: &TenantCtx,
    id: &PrefixedUlid,
    recorder: String,
    mode: Option<SodGovernanceMode>,
    now: i64,
) -> Result<Option<SodAuditRecord>> {
    #[derive(Default)]
    struct Audit(Option<SodAuditRecord>);
    impl SodAuditSink for Audit {
        fn record_in_tx(&mut self, entry: SodAuditRecord) -> Result<()> {
            self.0 = Some(entry);
            Ok(())
        }
    }
    let mut execution = SodExecutionContext::new(
        ctx.org_id.clone(),
        ctx.actor_id.to_string(),
        APPROVE,
        "stocktake",
        id.to_string(),
        now / 1000,
    );
    execution.mode = mode;
    execution.prior_step_principal_id = Some(recorder);
    execution.prior_step_ability = Some(RECORD.into());
    let mut audit = Audit::default();
    AdaptiveSodEngine::default().evaluate_and_record(&execution, None, &mut audit)?;
    Ok(audit.0)
}

/// Evaluate SOD-07 against every distinct principal who attested a count for this stocktake.
pub(super) fn approval_all(
    ctx: &TenantCtx,
    id: &PrefixedUlid,
    recorders: &[String],
    mode: Option<SodGovernanceMode>,
    now: i64,
) -> Result<Option<SodAuditRecord>> {
    let mut seen = BTreeSet::new();
    let mut advisory = None;
    for recorder in recorders {
        if !seen.insert(recorder.as_str()) {
            continue;
        }
        if let Some(record) = approval(ctx, id, recorder.clone(), mode, now)?
            && advisory.is_none()
        {
            advisory = Some(record);
        }
    }
    Ok(advisory)
}

pub(super) const REVISED_FROM: &str = "inventory.stocktake.revised_from";
pub(super) const SUPERSEDED: &str = "inventory.stocktake.superseded";

#[derive(Default)]
pub(super) struct AuditState {
    pub(super) attested_members: BTreeSet<String>,
    pub(super) attested_actors: BTreeSet<String>,
    pub(super) return_reason: Option<String>,
    pub(super) returned_by: Option<String>,
    pub(super) superseded_by: Option<String>,
    pub(super) revision: u64,
    pub(super) previous_stocktake_id: Option<String>,
    pub(super) previous_return_reason: Option<String>,
}

impl AuditState {
    pub(super) fn effective_status(&self, db_status: &str) -> &'static str {
        if db_status == "CLOSED" {
            "CLOSED"
        } else if self.return_reason.is_some() {
            "RETURNED"
        } else {
            "OPEN"
        }
    }

    pub(super) fn revision_or_one(&self) -> u64 {
        if self.revision == 0 { 1 } else { self.revision }
    }
}

pub(super) async fn audit_entry(
    db: &mut impl TaxStorePort,
    run: &Execution<'_>,
    id: &PrefixedUlid,
    action: &str,
    reason: &str,
    new_json: Option<&Value>,
) -> Result<()> {
    let ctx = run.ctx;
    let payload = new_json
        .map(canonicalize_jcs_string)
        .transpose()
        .map_err(invalid)?;
    if let Some(json_str) = payload {
        db.execute(
            "INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,reason,new_json,correlation_id) VALUES($1,$2,$3,'HUMAN',$4,$5,'stocktake',$6,$7,$8,$9)",
            vec![
                ctx.org_id.as_str().into(),
                new_id("aud")?.as_str().into(),
                run.now.into(),
                ctx.actor_id.as_str().into(),
                action.into(),
                id.as_str().into(),
                reason.into(),
                json_str.into(),
                ctx.correlation_id.as_str().into(),
            ],
        )
        .await?;
    } else {
        db.execute(
            "INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,reason,correlation_id) VALUES($1,$2,$3,'HUMAN',$4,$5,'stocktake',$6,$7,$8)",
            vec![
                ctx.org_id.as_str().into(),
                new_id("aud")?.as_str().into(),
                run.now.into(),
                ctx.actor_id.as_str().into(),
                action.into(),
                id.as_str().into(),
                reason.into(),
                ctx.correlation_id.as_str().into(),
            ],
        )
        .await?;
    }
    Ok(())
}

pub(super) async fn load_state(
    db: &mut impl TaxStorePort,
    org_id: &str,
    stocktake_id: &str,
) -> Result<AuditState> {
    let rows = db
        .rows(
            "SELECT action, actor_id, reason, new_json FROM sys_audit_record WHERE org_id=$1 AND object_type='stocktake' AND object_id=$2 ORDER BY created_at ASC, id ASC",
            vec![org_id.into(), stocktake_id.into()],
        )
        .await?;
    let mut state = AuditState::default();
    for row in rows {
        match row.get("action").map(String::as_str) {
            Some(RECORD) => {
                if let Some(m) = row.get("reason") {
                    state.attested_members.insert(m.clone());
                }
                if let Some(a) = row.get("actor_id") {
                    state.attested_actors.insert(a.clone());
                }
            }
            Some(RETURN) => {
                state.return_reason = row.get("reason").cloned();
                state.returned_by = row.get("actor_id").cloned();
            }
            Some(SUPERSEDED) => {
                state.superseded_by = row.get("reason").cloned();
            }
            Some(REVISED_FROM) => {
                state.previous_stocktake_id = row.get("reason").cloned();
                if let Some(raw) = row.get("new_json")
                    && let Ok(meta) = serde_json::from_str::<Value>(raw)
                {
                    if let Some(rev) = meta.get("revision").and_then(Value::as_u64) {
                        state.revision = rev;
                    }
                    if let Some(prev_reason) = meta.get("returnReason").and_then(Value::as_str) {
                        state.previous_return_reason = Some(prev_reason.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    Ok(state)
}

pub(super) fn project_view(
    org_id: &str,
    row: &BTreeMap<String, String>,
    audit: &AuditState,
) -> Result<Value> {
    let mandate: Mandate = serde_json::from_str(&row["mandate"]).map_err(invalid)?;
    let quorum = mandate.members.len();
    let attested_members: Vec<&str> = audit.attested_members.iter().map(String::as_str).collect();
    let attested_actors: Vec<&str> = audit.attested_actors.iter().map(String::as_str).collect();
    let effective = audit.effective_status(&row["status"]);
    let members: Vec<&str> = mandate.members.iter().map(PrefixedUlid::as_str).collect();
    Ok(json!({
        "stocktakeId": row["stocktake_id"],
        "orgId": org_id,
        "status": effective,
        "revision": audit.revision_or_one(),
        "previousStocktakeId": audit.previous_stocktake_id,
        "supersededByStocktakeId": audit.superseded_by,
        "returnReason": audit.return_reason,
        "returnedBy": audit.returned_by,
        "previousReturnReason": audit.previous_return_reason,
        "itemId": row["item_id"],
        "itemVariantId": row["item_variant_id"],
        "warehouseId": row["warehouse_id"],
        "custody": row["custody"],
        "commission": {
            "members": members,
            "accountId": mandate.account_id,
            "method": mandate.method,
        },
        "quorum": quorum,
        "attestedMembers": attested_members,
        "attestedActors": attested_actors,
        "quorumMet": audit.attested_members.len() == quorum,
        "recorder": row.get("recorder"),
        "recorderMembershipId": row.get("recorder_membership_id"),
        "approverMembershipId": row.get("approver_membership_id"),
        "approverUserId": row.get("approver_user_id"),
        "postingEntryId": row.get("posting_entry_id"),
        "snapshotSeq": row["snapshot"],
        "bookQtyMicro": row["book"],
        "rawQtyMicro": row.get("raw"),
        "adjustedQtyMicro": row.get("adjusted"),
        "varianceQtyMicro": row.get("variance"),
    }))
}
