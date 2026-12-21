use super::*;
use aifina_ports::{DualDbSqlTx, SqlParam as Param};

macro_rules! bind { ($($value:expr),* $(,)?) => {vec![$(Param::from($value)),*]} }
fn conflict(field: &str) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.tx2.revision_mismatch",
        format!("RevisionMismatch: changed_fields=[{field}]"),
    )
    .with_status(409)
    .with_hint("Refresh the document and request a new proposal.")
}
/// A consumed or expired decision cannot acquire another lease or change the journal.
pub fn require_single_decision(count: u64) -> Result<(), ProblemDetails> {
    if count == 1 {
        Ok(())
    } else {
        Err(ProblemDetails::from_code(
            "aifina.tx2.plan_terminal",
            "Confirmation consumed or expired",
        )
        .with_status(410)
        .with_hint("Request a new confirmation."))
    }
}
/// Lock and validate both accounting calendars before placement admission.
pub async fn lock_periods(
    db: &mut impl DualDbSqlTx,
    org: &str,
    day: aifina_core::BusinessDate,
    pg: bool,
) -> Result<(), ProblemDetails> {
    let period = day.to_string();
    let share = if pg { " FOR SHARE" } else { "" };
    let mut rows=db.query_rows(&format!("SELECT lock_status FROM fin_period_lock WHERE org_id=$1 AND period_id=$2 AND book_code IN ('MGMT','RSBU') ORDER BY book_code{share}"),vec![org.into(),period.get(..7).ok_or_else(denied)?.into()]).await?;
    rows.extend(db.query_rows(&format!("SELECT lock_status FROM tax_period_lock WHERE org_id=$1 AND period_start<=$2 AND period_end>=$2 ORDER BY id{share}"),bind![org,period]).await?);
    if rows.iter().any(|r| r.text("lock_status") != Ok("OPEN")) {
        return Err(conflict("period_lock"));
    }
    Ok(())
}
const INSERT: &str = "INSERT INTO agt_confirmation_tokens(org_id,id,run_id,plan_id,revision,initiator_actor_id,plan_sha256,token_digest,expires_at_ms,status) VALUES($1,$2,$3,$3,$4,$5,$6,$7,$8,$9)";
/// Compare stored facts and consume the exact token on the caller's receipt transaction.
/// A returned primary posting is executed before that same transaction commits.
pub async fn apply(
    db: &mut impl DualDbSqlTx,
    ctx: &TenantCtx,
    a: &Action,
    now: i64,
    key: &str,
    pg: bool,
) -> Result<Option<String>, ProblemDetails> {
    let p = &a.proposal;
    let org = ctx.org_id.as_str();
    if p.org_id != ctx.org_id
        || a.source.org_id != ctx.org_id
        || p.ability_key != "doc.primary.post"
    {
        return Err(denied());
    }
    aifina_tax::adapters::dispatch::authorize(ctx, Some(&p.ability_key), false)?;
    (a.authorize)(ctx, now)?;
    let frozen = FrozenPlanBounds::freeze(p.clone())?;
    let group = a.source.postings.get(&a.account).ok_or_else(denied)?;
    if group.document_id.as_ref().map(|d| d.as_str()) != Some(p.target_id.as_str()) {
        return Err(denied());
    }
    for book in &group.entries {
        let mut debits = book
            .lines
            .iter()
            .filter(|l| l.leg.side == aifina_ledger::domain::coa::LegSide::Debit);
        let gross = debits
            .try_fold(Money::zero(a.source.gross.currency), |total, line| {
                total.checked_add(line.leg.amount)
            })
            .map_err(invalid)?;
        if gross != a.source.gross {
            return Err(conflict("journal_gross"));
        }
    }
    let share = if pg { " FOR SHARE" } else { "" };
    let lock = if pg { " FOR UPDATE" } else { "" };
    let rejecting = matches!(a.choice, Some((HitlDecision::Reject, _, _)));
    if !pg && !rejecting {
        lock_periods(db, org, group.occurred_on, false).await?;
    }
    db.verify_org(ctx).await?;
    let placement=db.query_rows(&format!("SELECT id FROM core_organization WHERE id=$1 AND placement_epoch=$2 AND write_fence_state='ACTIVE'{share}"),vec![org.into(),a.source.placement_epoch.into()]).await?;
    if placement.len() != 1 {
        return Err(conflict("placement_epoch"));
    }
    if !rejecting {
        let facts=db.query_rows(&format!("SELECT currency,CAST(total_minor AS TEXT) AS gross,CAST(total_tax_minor AS TEXT) AS vat,CAST(draft_revision AS TEXT) AS revision,CAST(economic_date AS TEXT) AS economic FROM doc_header WHERE org_id=$1 AND id=$2 AND status='DRAFT'{lock}"),vec![org.into(),p.target_id.as_str().into()]).await?;
        let row = facts.first().ok_or_else(|| conflict("doc_id"))?;
        for (field, expected) in [
            ("gross", a.source.gross.minor.to_string()),
            ("vat", a.source.vat.minor.to_string()),
            ("currency", a.source.gross.currency.to_string()),
            ("revision", a.source.revision.to_string()),
            ("economic", group.economic_date.to_string()),
        ] {
            if row.text(field)? != expected {
                return Err(conflict(field));
            }
        }
    }
    if a.choice.is_some() && !rejecting {
        let debited=db.execute("UPDATE agt_autonomy_grants SET used_minor=used_minor+$5 WHERE org_id=$1 AND id=$2 AND tenant_id=$3 AND engagement_epoch=$4 AND $5>0 AND used_minor<=cap_minor-$5 AND currency=$6 AND status='ACTIVE' AND issuer_identity_id=$7",vec![org.into(),a.source.grant_id.as_str().into(),ctx.tenant_id.as_str().into(),a.source.engagement_epoch.into(),a.source.gross.minor.into(),a.source.gross.currency.to_string().into(),p.initiator_actor_id.as_str().into()]).await?;
        if debited != 1 {
            return Err(conflict("autonomy_limit"));
        }
    }
    let id = p.plan_id.as_str();
    let sha = Param::Bytes(frozen.plan_digest()?);
    let actor = ctx.actor_id.as_str();
    let session_id = ctx.session_id.as_str();
    let insert = |confirm: &str, rev: u32, sha: Param, token: Vec<u8>, status: &str| {
        bind![
            org,
            confirm,
            id,
            i64::from(rev),
            p.initiator_actor_id.as_str(),
            sha,
            Param::Bytes(token),
            a.expires,
            status
        ]
    };
    db.execute(SESSION, bind![org, session_id, actor, now])
        .await?;
    let session=db.query_rows(&format!("SELECT CASE WHEN is_tainted THEN 'y' ELSE 'n' END AS taint FROM agt_session WHERE org_id=$1 AND id=$2 AND actor_id=$3{lock}"),vec![org.into(),ctx.session_id.as_str().into(),ctx.actor_id.as_str().into()]).await?;
    let taint = session.first().ok_or_else(denied)?.text("taint")?;
    if taint != "n" {
        return Err(denied());
    }
    let Some(input) = &a.choice else {
        if p.initiator_actor_id != ctx.actor_id
            || p.source_session_id != ctx.session_id
            || now >= a.expires
        {
            return Err(denied());
        }
        let run = bind![org, id, session_id, now, actor];
        require_single_decision(db.execute(RUN, run).await?)?;
        let row = insert(id, 1, sha, a.token_digest.to_vec(), "pending");
        require_single_decision(db.execute(INSERT, row).await?)?;
        return Ok(None);
    };
    let (verified, challenge) = a.verify_choice(ctx, now, &frozen, input)?;
    let choice = &input.0;
    let (status, decision) = match choice {
        HitlDecision::Reject => ("rejected", "reject"),
        HitlDecision::Approve => ("committed", "approve"),
        HitlDecision::EditAndCommit { .. } => ("superseded", "edit_and_commit"),
    };
    require_single_decision(db.execute("UPDATE agt_confirmation_tokens SET status=$7 WHERE org_id=$1 AND id=$2 AND plan_id=$2 AND revision=1 AND plan_sha256=$3 AND token_digest=$4 AND expires_at_ms>$5 AND initiator_actor_id=$6 AND status='pending'",vec![org.into(),id.into(),sha,Param::Bytes(a.token_digest.to_vec()),now.into(),p.initiator_actor_id.as_str().into(),status.into()]).await?)?;
    let mut confirmation = p.plan_id.clone();
    let edited = matches!(choice, HitlDecision::EditAndCommit { .. });
    if edited {
        use sha2::{Digest, Sha256};
        confirmation = PrefixedUlid::generate("cnf").map_err(invalid)?;
        let ConfirmedDecision::Commit(next) = verified else {
            return Err(denied());
        };
        let digest = Param::Bytes(next.plan_digest()?);
        let token = Sha256::digest(confirmation.as_str().as_bytes()).to_vec();
        let row = insert(
            confirmation.as_str(),
            next.proposal().revision,
            digest,
            token,
            "committed",
        );
        require_single_decision(db.execute(INSERT, row).await?)?;
        db.execute("UPDATE org_categorization_memory SET confirmed_count=0 WHERE org_id=$1 AND party_id=(SELECT party_id FROM doc_header WHERE org_id=$1 AND id=$2) AND category=$3",bind![org,p.target_id.as_str(),a.initial_account.as_str()]).await?;
    }
    let terminal = if rejecting {
        "ACTION_REJECTED"
    } else {
        "ACTION_COMMITTED"
    };
    let events = edited
        .then_some("PROPOSAL_EDITED_BY_HUMAN")
        .into_iter()
        .chain([terminal]);
    let receipts=db.query_rows("SELECT id FROM cmd_receipt WHERE org_id=$1 AND idempotency_key=$2 AND status='IN_PROGRESS'",bind![org,key]).await?;
    let receipt_id = receipts.first().ok_or_else(denied)?.text("id")?;
    for event in events {
        let meta=canonicalize_jcs_string(&json!({"event":event,"cmdReceiptId":receipt_id,"actor":ctx.actor_id,"previousAccount":a.initial_account,"account":a.account,"challenge":challenge})).map_err(invalid)?;
        require_single_decision(db.execute("INSERT INTO agt_events(org_id,id,run_id,tool_name,confirmation_id,hitl_decision,created_at_ms,arguments,result,metadata) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",vec![org.into(),PrefixedUlid::generate("evt").map_err(invalid)?.as_str().into(),id.into(),TOOL.into(),confirmation.as_str().into(),decision.into(),now.into(),"{}".into(),a.response.clone().into(),meta.into()]).await?)?;
    }
    if rejecting {
        Ok(None)
    } else {
        let payload =
            json!({"docId":p.target_id,"expectedDraftRevision":a.source.revision,"journal":group});
        Ok(Some(canonicalize_jcs_string(&payload).map_err(invalid)?))
    }
}
