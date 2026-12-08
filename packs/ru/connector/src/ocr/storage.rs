//! Draft and audit writes enlisted in the admitted receipt transaction.
use super::{Evidence, Facts, invalid};
use aifina_core::{
    DocumentId, OrgId, PartyId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_docs::ocr::bec_antifraud::BecAntiFraudEngine;
use aifina_pack_ru_bank::bic_key_515::valid_customer_account;
use aifina_ports::{QueryPage, ocr::BankAccountValidationPort};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use serde_json::{Value, json};

struct AccountEvidence<'a> {
    org: &'a OrgId,
    supplier: &'a PartyId,
    account: &'a str,
    verified: bool,
}
impl BankAccountValidationPort for AccountEvidence<'_> {
    fn is_registered(
        &self,
        org: &OrgId,
        supplier: &PartyId,
        account: &str,
    ) -> Result<bool, ProblemDetails> {
        Ok(
            self.verified
                && self.org == org
                && self.supplier == supplier
                && self.account == account,
        )
    }
}
async fn quarantine(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    f: &Facts,
) -> Result<bool, ProblemDetails> {
    let Some(supplier) = &f.supplier_party_id else {
        return Ok(f.payee_account.is_some() || !matches!(f.evidence, Evidence::Qr(_)));
    };
    let org = ctx.org_id.as_str();
    if db
        .rows(
            "SELECT id FROM party_party WHERE org_id=$1 AND id=$2 AND is_active=TRUE",
            vec![org.into(), supplier.as_str().into()],
        )
        .await?
        .is_empty()
    {
        return Err(invalid("unknown supplier"));
    }
    let (Some(account), Some(bic)) = (&f.payee_account, &f.bic) else {
        return Ok(true);
    };
    let verified=valid_customer_account(bic,account) && !db.rows(
        "SELECT r.id FROM trs_payment_request r JOIN bnk_payment_order_58n o ON o.org_id=r.org_id AND o.id=r.id AND o.payee_party_id=r.payee_id AND o.payee_account=r.payee_account WHERE r.org_id=$1 AND r.payee_id=$2 AND r.payee_account=$3 AND o.payee_bic=$4 AND r.paid_minor>0 LIMIT 1",
        vec![org.into(),supplier.as_str().into(),account.as_str().into(),bic.as_str().into()]
    ).await?.is_empty();
    let catalog = AccountEvidence {
        org: &ctx.org_id,
        supplier,
        account,
        verified,
    };
    Ok(BecAntiFraudEngine::check(&catalog, &ctx.org_id, supplier, account).is_err())
}

async fn audit(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &DocumentId,
    action: &str,
    reason: &str,
    now: i64,
) -> Result<(), ProblemDetails> {
    let kind = canonicalize_jcs_string(&ctx.actor_kind).map_err(invalid)?;
    db.execute("INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,reason,correlation_id) VALUES($1,$2,$3,$4,$5,$6,'doc_draft_entry',$7,$8,$9)",vec![ctx.org_id.as_str().into(),PrefixedUlid::generate("aud").map_err(invalid)?.to_string().into(),now.into(),kind.trim_matches('"').into(),ctx.actor_id.as_str().into(),action.into(),id.as_str().into(),reason.into(),ctx.correlation_id.as_str().into()]).await?;
    Ok(())
}

/// Persist extracted facts. Only the transport's custody preparation can supply this projection.
pub async fn save(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    verify_org(db, ctx).await?;
    let facts: Facts = serde_json::from_str(raw).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let source = &facts.blob_ref.0;
    db.lock(org, source).await?;
    let prior=db.rows("SELECT id,CAST(proposed_fields AS TEXT) AS fields FROM doc_draft_entry WHERE org_id=$1 AND source='OCR' AND deal_fingerprint=$2",vec![org.into(),source.as_str().into()]).await?;
    if let Some(row) = prior.first() {
        let stored: Value = serde_json::from_str(&row["fields"]).map_err(invalid)?;
        if stored["facts"]["supplierPartyId"] != json!(facts.supplier_party_id) {
            return Err(invalid("source already staged for another supplier"));
        }
        return canonicalize_jcs_string(
            &json!({"aggregateId":row["id"],"factsHash":stored["factsHash"]}),
        )
        .map_err(invalid);
    }
    let held = quarantine(db, ctx, &facts).await?;
    let id = DocumentId::generate();
    let mut projection = json!({"orgId":ctx.org_id,"draftId":id,"facts":facts,"becQuarantineHold":held,
        "block":held.then_some("BEC_BANK_ACCOUNT_MISMATCH")});
    let hash = jcs_sha256_hex(&projection).map_err(invalid)?;
    projection["factsHash"] = json!(hash);
    let fields = canonicalize_jcs_string(&projection).map_err(invalid)?;
    db.execute("INSERT INTO doc_draft_entry(org_id,id,created_at,status,source,proposed_fields,revision,deal_fingerprint,bec_quarantine_flag) VALUES($1,$2,$3,'DRAFT','OCR',$4,1,$5,$6)",vec![org.into(),id.as_str().into(),now.into(),fields.into(),source.as_str().into(),aifina_tax::ports::Param::Bool(held)]).await?;
    audit(db, ctx, &id, "OCR_DRAFT_STAGED", &hash, now).await?;
    if facts.suppressed_spans > 0 {
        audit(
            db,
            ctx,
            &id,
            "PROMPT_INJECTION_ATTEMPT",
            &facts.suppressed_spans.to_string(),
            now,
        )
        .await?;
    }
    canonicalize_jcs_string(&json!({"aggregateId":id,"factsHash":hash})).map_err(invalid)
}

/// Fetch one draft inside the tenant's authorized semantic query snapshot.
pub async fn get(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: Option<&str>,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let id = DocumentId::parse(id.unwrap_or_default()).map_err(invalid)?;
    let row=db.rows("SELECT CAST(proposed_fields AS TEXT) AS fields FROM doc_draft_entry WHERE org_id=$1 AND id=$2 AND source='OCR'",vec![ctx.org_id.as_str().into(),id.as_str().into()]).await?.pop().ok_or_else(||ProblemDetails::from_code("aifina.resource.not_found","OCR draft unavailable").with_status(404))?;
    Ok(QueryPage {
        data: serde_json::from_str(&row["fields"]).map_err(invalid)?,
        next_cursor: None,
    })
}
