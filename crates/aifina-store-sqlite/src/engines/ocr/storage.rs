//! Draft and audit writes enlisted in the admitted receipt transaction.
use super::{Confirmation, Evidence, Facts, PrintedItem, invalid};
use crate::engines::archive::jcs;
use crate::engines::bank::bic_key_515::valid_customer_account;
use aifina_core::{
    BusinessDate, CurrencyCode, DocumentId, Money, OrgId, PartyId, PrefixedUlid, ProblemDetails,
    TenantCtx, canonicalize_jcs_string,
};
use aifina_docs::ocr::{
    bec_antifraud::BecAntiFraudEngine,
    scan_edo_dedup::{DealIdentity, DedupAction, OriginalSource, ScanEdoDedupEngine},
    supplier_item_matcher::{
        ItemDescription, SupplierItem, SupplierItemMatcher, SupplierItemScope,
    },
};
use aifina_ports::{QueryPage, ocr::BankAccountValidationPort};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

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
async fn active_supplier(
    db: &mut impl TaxStorePort,
    org: &str,
    supplier: &PartyId,
) -> Result<(), ProblemDetails> {
    if db.rows("SELECT id FROM party_party WHERE org_id=$1 AND id=$2 AND is_active=TRUE AND is_folder=FALSE",
        vec![org.into(), supplier.as_str().into()]).await?.is_empty() {
        return Err(invalid("unknown supplier"));
    }
    Ok(())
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
    active_supplier(db, org, supplier).await?;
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
    let mut facts: Facts = serde_json::from_str(raw).map_err(invalid)?;
    let confirmation = facts.confirmation.take();
    let org = ctx.org_id.as_str();
    let source = &facts.blob_ref.0;
    db.lock(org, source).await?;
    let prior=db.rows("SELECT id,status,CAST(proposed_fields AS TEXT) AS fields FROM doc_draft_entry WHERE org_id=$1 AND source='OCR' AND deal_fingerprint=$2",vec![org.into(),source.as_str().into()]).await?;
    if let Some(row) = prior.first() {
        let mut stored: Value = serde_json::from_str(&row["fields"]).map_err(invalid)?;
        if stored["facts"]["supplierPartyId"] != json!(facts.supplier_party_id) {
            return Err(invalid("source already staged for another supplier"));
        }
        if let Some(c) = confirmation {
            if row["status"] != "DRAFT" {
                return Err(conflict());
            }
            let hash = stored
                .as_object_mut()
                .and_then(|o| o.remove("factsHash"))
                .ok_or_else(|| invalid("missing facts hash"))?;
            if hash != aifina_core::jcs_sha256_hex(&stored).map_err(invalid)?
                || stored["orgId"] != json!(ctx.org_id)
                || stored["draftId"] != row["id"]
                || stored["facts"]["blobRef"] != source.as_str()
            {
                return Err(invalid("stored OCR facts mismatch"));
            }
            if c.rounding_review
                .as_ref()
                .is_some_and(|r| hash != r.facts_hash)
            {
                return Err(invalid("ARITHMETIC_MISMATCH"));
            }
            stored["factsHash"] = hash;
            let original: Facts =
                serde_json::from_value(stored["facts"].take()).map_err(invalid)?;
            attach(
                db,
                ctx,
                &DocumentId::parse(&row["id"]).map_err(invalid)?,
                &original,
                c,
                now,
            )
            .await?;
        }
        return jcs(&json!({"aggregateId":row["id"],"factsHash":stored["factsHash"]}));
    }
    if confirmation
        .as_ref()
        .is_some_and(|c| c.rounding_review.is_some())
    {
        return Err(invalid("ARITHMETIC_MISMATCH"));
    }
    let held = quarantine(db, ctx, &facts).await?;
    let id = DocumentId::generate();
    let mut projection = json!({"orgId":ctx.org_id,"draftId":id,"facts":facts,"becQuarantineHold":held,
        "block":held.then_some("BEC_BANK_ACCOUNT_MISMATCH")});
    let hash = hex::encode(Sha256::digest(jcs(&projection)?.as_bytes()));
    projection["factsHash"] = json!(hash);
    let fields = jcs(&projection)?;
    db.execute("INSERT INTO doc_draft_entry(org_id,id,created_at,status,source,proposed_fields,revision,deal_fingerprint,bec_quarantine_flag) VALUES($1,$2,$3,'DRAFT','OCR',$4,1,$5,$6)",vec![org.into(),id.as_str().into(),now.into(),fields.into(),source.as_str().into(),aifina_tax::ports::Param::Bool(held)]).await?;
    if let Some(c) = confirmation {
        attach(db, ctx, &id, &facts, c, now).await?;
    }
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
    jcs(&json!({"aggregateId":id,"factsHash":hash}))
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

fn conflict() -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.ocr.possible_duplicate",
        "POSSIBLE_DUPLICATE_HARD_BLOCK",
    )
    .with_status(409)
}

#[expect(
    clippy::too_many_arguments,
    reason = "Structured comparison payload requires both document identities and sources"
)]
fn conflict_with_review(
    existing_doc_id: &DocumentId,
    candidate_doc_id: &DocumentId,
    existing_revision: Option<i64>,
    candidate_revision: i64,
    existing_source: &str,
    incoming_source: &str,
    existing: &DealIdentity<'_>,
    incoming: &DealIdentity<'_>,
    line_count: usize,
    attempt_key: &str,
    existing_envelope_id: Option<&str>,
) -> Result<ProblemDetails, ProblemDetails> {
    let instance = jcs(&json!({
        "reason": "POSSIBLE_DUPLICATE_HARD_BLOCK",
        "reviewPath": format!("/documents/compare?existing={existing_doc_id}&candidate={candidate_doc_id}"),
        "attemptKey": attempt_key,
        "existingDocumentId": existing_doc_id,
        "candidateDocumentId": candidate_doc_id,
        "existingRevision": existing_revision,
        "candidateRevision": candidate_revision,
        "existingEnvelopeId": existing_envelope_id,
        "existingSource": existing_source,
        "incomingSource": incoming_source,
        "existingDate": existing.date.to_string(),
        "incomingDate": incoming.date.to_string(),
        "existingTotal": existing.total,
        "incomingTotal": incoming.total,
        "lineCount": line_count,
    }))?;
    Ok(conflict().with_instance(instance))
}

fn missing() -> ProblemDetails {
    ProblemDetails::from_code("aifina.resource.not_found", "primary document unavailable")
        .with_status(404)
}

async fn resolve_item(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    supplier: &PartyId,
    item: &PrintedItem,
) -> Result<PrefixedUlid, ProblemDetails> {
    let alias = ItemDescription {
        sku: item.sku.as_deref(),
        gtin: item.gtin.as_deref(),
        raw_name: &item.raw_name,
    };
    let scope = || SupplierItemScope {
        org: &ctx.org_id,
        supplier,
        okei_group: &item.okei_group,
    };
    let rows = db
        .rows(
            "SELECT item_id,supplier_sku,gtin,raw_name FROM doc_supplier_item_map
         WHERE org_id=$1 AND supplier_party_id=$2 AND okei_group_code=$3
           AND (supplier_sku=$4 OR gtin=$5 OR raw_name=$6)",
            vec![
                ctx.org_id.as_str().into(),
                supplier.as_str().into(),
                item.okei_group.as_str().into(),
                alias.sku.unwrap_or_default().into(),
                alias.gtin.unwrap_or_default().into(),
                alias.raw_name.into(),
            ],
        )
        .await?;
    let ids = rows
        .iter()
        .map(|r| PrefixedUlid::parse(&r["item_id"]))
        .collect::<Result<Vec<_>, _>>()
        .map_err(invalid)?;
    let candidates = rows
        .iter()
        .zip(&ids)
        .map(|(r, id)| SupplierItem {
            scope: scope(),
            item: id,
            description: ItemDescription {
                sku: r.get("supplier_sku").map(String::as_str),
                gtin: r.get("gtin").map(String::as_str),
                raw_name: &r["raw_name"],
            },
        })
        .collect::<Vec<_>>();
    SupplierItemMatcher::resolve(&scope(), &alias, &candidates, |_, _| None)
        .cloned()
        .ok_or_else(|| invalid("missing or ambiguous supplier item in unit group"))
}

async fn attach(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft: &DocumentId,
    facts: &Facts,
    confirmation: Confirmation,
    now: i64,
) -> Result<(), ProblemDetails> {
    let org = ctx.org_id.as_str();
    let source = &facts.blob_ref.0;
    let prior = db
        .rows(
            "SELECT document_id,CAST(ocr_result AS TEXT) AS evidence FROM doc_attachment
        WHERE org_id=$1 AND draft_id=$2 AND s3_key=$3",
            vec![org.into(), draft.as_str().into(), source.as_str().into()],
        )
        .await?;
    if let Some(row) = prior.first() {
        let stored: Value =
            serde_json::from_str(row.get("evidence").ok_or_else(conflict)?).map_err(invalid)?;
        return if stored["confirmation"] == json!(confirmation) {
            Ok(())
        } else {
            Err(conflict())
        };
    }
    let supplier = facts
        .supplier_party_id
        .as_ref()
        .ok_or_else(|| invalid("supplier required"))?;
    let doc = &confirmation.document_id;
    let (_, hash) = identify(db, ctx, doc, Some(facts), None)
        .await?
        .ok_or_else(missing)?;
    super::reconcile(db, ctx, facts, &confirmation).await?;
    if let Some(review) = &confirmation.rounding_review {
        audit(
            db,
            ctx,
            draft,
            "OCR_ROUNDING_REVIEWED",
            &jcs(&json!(review))?,
            now,
        )
        .await?;
    }
    let item = match &confirmation.item {
        Some(i) => Some(resolve_item(db, ctx, supplier, i).await?),
        None => None,
    };
    let evidence =
        jcs(&json!({"confirmation":confirmation,"itemId":item,"dealFingerprintSha256":hash}))?;
    let digest = source
        .strip_prefix("vault://sha256/")
        .ok_or_else(|| invalid("invalid custody reference"))?;
    db.execute("INSERT INTO doc_attachment(org_id,id,created_at,document_id,draft_id,s3_key,sha256,ocr_result,litigation_hold)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,FALSE)",
        vec![org.into(),PrefixedUlid::generate("att").map_err(invalid)?.to_string().into(),now.into(),
             doc.as_str().into(),draft.as_str().into(),source.as_str().into(),digest.into(),evidence.into()]).await?;
    audit(db, ctx, draft, "OCR_ORIGINAL_ATTACHED", &hash, now).await
}

// EDO events with no confirmed seller identity remain ordinary mailbox records.
// Never infer a supplier, document number or line count from the upload.
pub(in crate::engines) async fn identify(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    doc: &DocumentId,
    scan: Option<&Facts>,
    linked: Option<&str>,
) -> Result<Option<(DocumentId, String)>, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let row = db.rows("SELECT h.direction_id,h.party_id,CAST(h.draft_revision AS TEXT) AS draft_revision,CAST(h.ext AS TEXT) AS ext,
        p.doc_signed_on AS document_date,p.currency_code,CAST(p.gross_minor AS TEXT) AS gross,
        CAST((SELECT COUNT(*) FROM doc_primary_line l WHERE l.org_id=p.org_id AND l.document_id=p.id) AS TEXT) AS lines
        FROM doc_primary_header p JOIN doc_header h ON h.org_id=p.org_id AND h.id=p.id
        WHERE p.org_id=$1 AND p.id=$2",vec![org.into(),doc.as_str().into()]).await?.pop().ok_or_else(missing)?;
    if ctx.visible_direction_ids != "*"
        && !ctx
            .visible_direction_ids
            .split(',')
            .any(|d| row.get("direction_id").is_some_and(|id| id == d))
    {
        return Err(missing());
    }
    let candidate_revision: i64 = row
        .get("draft_revision")
        .ok_or_else(|| invalid("missing document draft revision"))?
        .parse()
        .map_err(invalid)?;
    let ext: Value = serde_json::from_str(&row["ext"]).map_err(invalid)?;
    let party = row
        .get("party_id")
        .map(String::as_str)
        .or_else(|| ext["supplierPartyId"].as_str());
    let Some((party, number)) = party.zip(ext["sellerTitle"]["number"].as_str()) else {
        return Ok(None);
    };
    let supplier = PartyId::parse(party).map_err(invalid)?;
    let number = number.trim();
    if number.is_empty() {
        return Err(invalid("missing supplier document number"));
    }
    active_supplier(db, org, &supplier).await?;
    let currency = CurrencyCode::parse(&row["currency_code"]).map_err(invalid)?;
    let deal = DealIdentity {
        org: &ctx.org_id,
        supplier: &supplier,
        number,
        date: BusinessDate::parse(&row["document_date"]).map_err(invalid)?,
        total: Money::new(row["gross"].parse().map_err(invalid)?, currency).map_err(invalid)?,
    };
    let lines: i64 = row["lines"].parse().map_err(invalid)?;
    let n_lines = usize::try_from(lines).map_err(invalid)?;
    let (source, tag) = if let Some(f) = scan {
        if f.supplier_party_id.as_ref() != Some(&supplier) {
            return Err(invalid("scan differs from confirmed primary"));
        }
        (OriginalSource::Scan, "SCAN")
    } else {
        (OriginalSource::Edo, "EDO")
    };
    // Omit date and amount from the lock: near matches must contend too.
    db.lock(org, &jcs(&json!(["primary", supplier, number, currency]))?)
        .await?;
    // A linked mailbox original may predate the deal index.
    if scan.is_some()
        && let Some(env_row) = db
            .rows(
                "SELECT e.id FROM doc_edo_envelope e JOIN doc_edo_artifact a ON a.org_id=e.org_id AND a.id=e.id
                 WHERE e.org_id=$1 AND e.document_id=$2 AND a.edo_state <> 'QUARANTINED_BY_OPERATOR' LIMIT 1",
                vec![org.into(), doc.as_str().into()],
            )
            .await?
            .into_iter()
            .next()
    {
        return Err(conflict_with_review(
            doc,
            doc,
            Some(candidate_revision),
            candidate_revision,
            "EDO",
            "SCAN",
            &deal,
            &deal,
            n_lines,
            ctx.correlation_id.as_str(),
            Some(&env_row["id"]),
        )?);
    }
    let hash = deal.deal_fingerprint_sha256().map_err(invalid)?;
    let candidates = db.rows("SELECT i.id,i.document_date,CAST(i.gross_minor AS TEXT) AS gross,i.original_source,
        CAST(eh.draft_revision AS TEXT) AS existing_revision
        FROM doc_primary_dedup_idx i
        LEFT JOIN doc_header eh ON eh.org_id=i.org_id AND eh.id=i.id
        WHERE i.org_id=$1 AND i.supplier_party_id=$2 AND i.document_number=$3 AND i.currency_code=$4",
        vec![org.into(),party.into(),number.into(),currency.as_str().into()]).await?;
    let mut target = None;
    for r in candidates {
        let existing = DealIdentity {
            date: BusinessDate::parse(&r["document_date"]).map_err(invalid)?,
            total: Money::new(r["gross"].parse().map_err(invalid)?, currency).map_err(invalid)?,
            ..deal
        };
        let existing_revision = r
            .get("existing_revision")
            .map(|s| s.parse::<i64>())
            .transpose()
            .map_err(invalid)?;
        let id = DocumentId::parse(&r["id"]).map_err(invalid)?;
        let prior = if r["original_source"] == "SCAN" {
            OriginalSource::Scan
        } else {
            OriginalSource::Edo
        };
        match ScanEdoDedupEngine::compare(&deal, source, n_lines, &existing, prior, &id) {
            DedupAction::Distinct => continue,
            DedupAction::AttachEdoOriginalToExistingRecord(id) if target.is_none() => {
                target = Some(id)
            }
            DedupAction::PossibleDuplicateHardBlock
                if source == OriginalSource::Edo
                    && prior == source
                    && deal == existing
                    && (id == *doc || linked == Some(id.as_str()))
                    && target.is_none() =>
            {
                target = Some(id)
            }
            _ => {
                let existing_src = if prior == OriginalSource::Scan {
                    "SCAN"
                } else {
                    "EDO"
                };
                let incoming_src = if source == OriginalSource::Scan {
                    "SCAN"
                } else {
                    "EDO"
                };
                return Err(conflict_with_review(
                    &id,
                    doc,
                    existing_revision,
                    candidate_revision,
                    existing_src,
                    incoming_src,
                    &existing,
                    &deal,
                    n_lines,
                    ctx.correlation_id.as_str(),
                    None,
                )?);
            }
        }
    }
    if let Some(id) = target {
        db.execute("UPDATE doc_primary_dedup_idx SET original_source='EDO' WHERE org_id=$1 AND id=$2 AND original_source='SCAN'",
            vec![org.into(),id.as_str().into()]).await?;
        return Ok(Some((id, hash)));
    }
    db.execute("INSERT INTO doc_primary_dedup_idx(org_id,id,supplier_party_id,document_number,document_date,currency_code,gross_minor,line_count,original_source,deal_fingerprint_sha256)
        VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
        vec![org.into(),doc.as_str().into(),party.into(),number.into(),deal.date.to_string().into(),currency.as_str().into(),
             deal.total.minor.into(),lines.into(),tag.into(),hash.as_str().into()]).await?;
    Ok(Some((doc.clone(), hash)))
}

pub(crate) async fn rejection(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    now: i64,
) -> Result<String, ProblemDetails> {
    verify_org(db, ctx).await?;
    let event = super::REJECTION
        .try_with(std::cell::Cell::get)
        .ok()
        .flatten()
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.authz.access_denied", "missing rejected preflight")
                .with_status(403)
        })?;
    let reason = jcs(
        &json!({"code":event.code,"scannerVersion":event.scanner,"sanitizedPages":event.pages,"suppressedSpans":event.suppressed}),
    )?;
    let id = ctx.correlation_id.as_str();
    let kind = canonicalize_jcs_string(&ctx.actor_kind).map_err(invalid)?;
    for action in ["OCR_PREFLIGHT_REJECTED", "PROMPT_INJECTION_ATTEMPT"] {
        if action == "PROMPT_INJECTION_ATTEMPT" && event.suppressed == 0 {
            continue;
        }
        db.execute("INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,reason,correlation_id) VALUES($1,$2,$3,$4,$5,$6,'ocr_preflight',$7,$8,$7)",vec![ctx.org_id.as_str().into(),PrefixedUlid::generate("aud").map_err(invalid)?.to_string().into(),now.into(),kind.trim_matches('"').into(),ctx.actor_id.as_str().into(),action.into(),id.into(),reason.as_str().into()]).await?;
    }
    jcs(&json!({"aggregateId":id}))
}

#[cfg(test)]
#[path = "dedup_tests.rs"]
mod dedup_tests;
