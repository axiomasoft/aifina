//! Immutable OCR source binding to an extraction attempt (`B58a`).
//!
//! Separates exact same-bytes replay (same SHA-256 digest under any filename) from
//! economic near-match proposals (`ScanEdoDedupEngine`), validates org/MIME/digest,
//! keeps unconfirmed fields and source links intact across errors and response loss,
//! stores `ocr::storage::save`-compatible `facts`, enforces real `authorize` + exact
//! `policy_epoch` checks, and exposes `CommandBus` / `SemanticQuery` handlers.

use super::{Evidence, Facts};
use crate::adapters::tax::transaction::Transaction;
use crate::engines::archive::jcs;
use crate::engines::upd_503_ukd_502::invalid;
use aifina_core::{
    DocumentId, Money, PartyId, PrefixedUlid, ProblemDetails, TenantCtx, canonicalize_jcs_string,
    jcs_sha256_hex,
};
use aifina_docs::ocr::scan_edo_dedup::{
    DealIdentity, DedupAction, OriginalSource, ScanEdoDedupEngine,
};
use aifina_ports::{CustodyBlobRef, OcrExtractionResult, QueryPage};
use aifina_tax::{
    adapters::dispatch::{authorize, verify_org},
    ports::TaxStorePort,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const ALLOWED_MIMES: &[&str] = &[
    "application/pdf",
    "image/jpeg",
    "image/png",
    "image/webp",
    "image/tiff",
];

/// Input describing an immutable source file bound to one OCR attempt.
#[derive(Clone, Debug)]
pub struct SourceAttemptInput<'a> {
    /// Client/caller idempotency attempt key.
    pub attempt_key: &'a str,
    /// Content-addressed custody reference (`vault://sha256/<64 lower hex>`).
    pub blob_ref: &'a str,
    /// Declared MIME type of the uploaded source.
    pub mime_type: &'a str,
    /// Original user-facing filename (may differ on same-bytes replay).
    pub file_name: &'a str,
    /// Raw file size in bytes (must be > 0).
    pub size_bytes: u64,
    /// Optional raw bytes verified against `blob_ref` SHA-256 when available.
    pub source_bytes: Option<&'a [u8]>,
    /// Optional supplier assigned to this attempt.
    pub supplier_party_id: Option<&'a PartyId>,
    /// Optional OCR-proposed gross amount as exact `Money` (never float).
    pub proposed_total: Option<Money>,
    /// Whether the source was readable by the extractor.
    pub readable: bool,
    /// Required client contract version for Z155 compatibility checks.
    pub client_contract_version: &'a str,
    /// Unix timestamp in seconds for audit trail.
    pub now_secs: i64,
}

/// Outcome of binding a source file to an extraction attempt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceBindingResult {
    /// Single draft identifier owning this immutable source.
    pub draft_id: DocumentId,
    /// Content-addressed reference of the immutable source.
    pub blob_ref: String,
    /// Canonical SHA-256 hash of the staged proposal payload.
    pub facts_hash: String,
    /// Current draft revision after the operation.
    pub revision: i64,
    /// Last confirmed author revision (0 until an author confirms fields).
    pub last_confirmed_revision: i64,
    /// Whether this call matched previously stored identical bytes (possibly renamed).
    pub same_bytes_replay: bool,
    /// Stored filename of the initial binding.
    pub original_file_name: String,
    /// Bound or matched attempt key.
    pub attempt_key: String,
    /// Whether the source is readable or flagged for replacement.
    pub readable: bool,
}

/// Result of classifying a different-bytes upload against an existing document identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadClassification {
    /// Identical SHA-256 bytes under the same or different filename.
    SameBytesReplay,
    /// Different bytes with matching/near-matching economic identity (`POSSIBLE_DUPLICATE_HARD_BLOCK`).
    SimilarDealHardBlock {
        /// Stable block code returned to callers.
        reason: &'static str,
    },
    /// Different bytes that are economically distinct.
    DistinctNewDeal,
    /// Exact EDO original attaching to an existing scan record.
    AttachEdoOriginal(DocumentId),
}

fn conflict(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.ocr.possible_duplicate", detail).with_status(409)
}

fn version_unsupported(detail: &str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.contract.version_unsupported", detail).with_status(426)
}

/// Fail closed on policy epoch mismatch (both stale tabs and revoked `p7 -> p8` sessions).
pub(crate) fn check_policy_epoch(ctx: &TenantCtx, bound_epoch: i64) -> Result<(), ProblemDetails> {
    let bound = u64::try_from(bound_epoch.max(0)).unwrap_or(0);
    if bound > 0 && ctx.policy_epoch != bound {
        return Err(ProblemDetails::from_code(
            "aifina.auth.policy_epoch_stale",
            "policy epoch changed; access to OCR draft denied",
        )
        .with_status(403));
    }
    Ok(())
}

/// Enforce client compatibility policy (`Z155`) before any OCR operation.
pub fn check_client_compatibility(client_version: &str, write: bool) -> Result<(), ProblemDetails> {
    match client_version {
        "1.0" => Ok(()),
        "0.9" if !write => Ok(()),
        "0.9" => Err(version_unsupported(
            "legacy client may read prior OCR results but must upgrade for new writes",
        )),
        _ => Err(version_unsupported(
            "client version does not support OCR contract v1; open a supported client",
        )),
    }
}

/// Validate `vault://sha256/<64 lower hex>` and return the lowercase digest.
pub fn parse_blob_digest(blob_ref: &str) -> Result<&str, ProblemDetails> {
    blob_ref
        .strip_prefix("vault://sha256/")
        .filter(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        })
        .ok_or_else(|| invalid("invalid custody blob reference"))
}

/// Separate exact same-bytes replay from economic near-match proposals.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit source and dedup identity inputs"
)]
pub fn classify_deal_candidate(
    existing_blob_ref: &str,
    incoming_blob_ref: &str,
    incoming: &DealIdentity<'_>,
    incoming_source: OriginalSource,
    line_count: usize,
    existing: &DealIdentity<'_>,
    existing_source: OriginalSource,
    existing_doc_id: &DocumentId,
) -> UploadClassification {
    if existing_blob_ref == incoming_blob_ref {
        return UploadClassification::SameBytesReplay;
    }
    match ScanEdoDedupEngine::compare(
        incoming,
        incoming_source,
        line_count,
        existing,
        existing_source,
        existing_doc_id,
    ) {
        DedupAction::Distinct => UploadClassification::DistinctNewDeal,
        DedupAction::PossibleDuplicateHardBlock => UploadClassification::SimilarDealHardBlock {
            reason: "POSSIBLE_DUPLICATE_HARD_BLOCK",
        },
        DedupAction::AttachEdoOriginalToExistingRecord(id) => {
            UploadClassification::AttachEdoOriginal(id)
        }
    }
}

fn build_compatible_facts(input: &SourceAttemptInput<'_>, digest: &str) -> Facts {
    Facts {
        blob_ref: CustodyBlobRef(input.blob_ref.to_owned()),
        supplier_party_id: input.supplier_party_id.cloned(),
        amount: input.proposed_total,
        payee_account: None,
        bic: None,
        evidence: Evidence::Ocr(OcrExtractionResult {
            blob_ref: CustodyBlobRef(input.blob_ref.to_owned()),
            cells: Vec::new(),
            security_flags: Default::default(),
            raw_text_hash_sha256: digest.to_owned(),
        }),
        suppressed_spans: 0,
        scanner_version: [0, 0, 0],
        sanitized_pages: 0,
        confirmation: None,
    }
}

pub(crate) fn recompute_facts_hash(stored: &mut Value) -> Result<String, ProblemDetails> {
    if let Some(obj) = stored.as_object_mut() {
        obj.remove("factsHash");
    }
    let hash = jcs_sha256_hex(stored).map_err(invalid)?;
    stored["factsHash"] = json!(hash);
    Ok(hash)
}

fn attempt_matches(stored: &Value, key: &str) -> bool {
    stored["attemptKey"].as_str() == Some(key)
        || stored
            .get("attemptKeys")
            .and_then(Value::as_array)
            .is_some_and(|keys| keys.iter().any(|v| v.as_str() == Some(key)))
}

fn stored_blob_ref(stored: &Value) -> &str {
    stored["source"]["blobRef"]
        .as_str()
        .or_else(|| stored["facts"]["blobRef"].as_str())
        .unwrap_or_default()
}

fn stored_supplier_id(stored: &Value) -> Option<&str> {
    stored["supplierPartyId"]
        .as_str()
        .or_else(|| stored["facts"]["supplierPartyId"].as_str())
}

async fn write_audit(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    action: &str,
    reason: &str,
    now_secs: i64,
) -> Result<(), ProblemDetails> {
    let kind = canonicalize_jcs_string(&ctx.actor_kind).map_err(invalid)?;
    db.execute(
        "INSERT INTO sys_audit_record(org_id,id,created_at,actor_kind,actor_id,action,object_type,object_id,reason,correlation_id) \
         VALUES($1,$2,$3,$4,$5,$6,'doc_draft_entry',$7,$8,$9)",
        vec![
            ctx.org_id.as_str().into(),
            PrefixedUlid::generate("aud").map_err(invalid)?.to_string().into(),
            now_secs.into(),
            kind.trim_matches('"').into(),
            ctx.actor_id.as_str().into(),
            action.into(),
            draft_id.as_str().into(),
            reason.into(),
            ctx.correlation_id.as_str().into(),
        ],
    )
    .await?;
    Ok(())
}

/// Bind an immutable source file to an OCR extraction attempt on any `TaxStorePort`.
///
/// Writes `ocr::storage::save`-compatible `facts`, enforces real capability checks and
/// exact `policy_epoch` checks, tracks all replay `attemptKey` values, and rejects
/// `Some` vs `None` supplier mismatches.
pub async fn bind_source(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    input: &SourceAttemptInput<'_>,
    standalone: bool,
) -> Result<SourceBindingResult, ProblemDetails> {
    check_client_compatibility(input.client_contract_version, true)?;
    authorize(ctx, Some("doc.primary.draft"), standalone)?;
    verify_org(db, ctx).await?;

    let digest = parse_blob_digest(input.blob_ref)?;
    if input.attempt_key.trim().is_empty() || input.file_name.trim().is_empty() {
        return Err(invalid("attemptKey and fileName must be non-empty"));
    }
    if !ALLOWED_MIMES.contains(&input.mime_type) {
        return Err(invalid("unsupported OCR source MIME type"));
    }
    if input.size_bytes == 0 {
        return Err(invalid("OCR source file must not be empty"));
    }
    if let Some(bytes) = input.source_bytes {
        if u64::try_from(bytes.len()).ok() != Some(input.size_bytes) {
            return Err(invalid("OCR source size does not match actual byte length"));
        }
        let actual = hex::encode(Sha256::digest(bytes));
        if actual != digest {
            return Err(invalid("OCR source SHA-256 digest mismatch"));
        }
    }

    let org = ctx.org_id.as_str();
    db.lock(org, input.blob_ref).await?;

    let existing = db
        .rows(
            "SELECT id,status,CAST(revision AS TEXT) AS revision,CAST(proposed_fields AS TEXT) AS fields \
             FROM doc_draft_entry WHERE org_id=$1 AND source='OCR' AND deal_fingerprint=$2",
            vec![org.into(), input.blob_ref.into()],
        )
        .await?;

    if let Some(row) = existing.first() {
        let mut stored: Value = serde_json::from_str(&row["fields"]).map_err(invalid)?;
        check_policy_epoch(ctx, stored["policyEpoch"].as_i64().unwrap_or(0))?;
        let stored_supplier = stored_supplier_id(&stored);
        let req_supplier = input.supplier_party_id.map(PartyId::as_str);
        if stored_supplier != req_supplier {
            return Err(conflict("source bytes already bound to another supplier"));
        }
        let draft_id = DocumentId::parse(&row["id"]).map_err(invalid)?;
        let revision: i64 = row["revision"].parse().map_err(invalid)?;
        let mut facts_hash = stored["factsHash"]
            .as_str()
            .ok_or_else(|| invalid("missing stored factsHash"))?
            .to_owned();
        if !attempt_matches(&stored, input.attempt_key) && row["status"] == "DRAFT" {
            let obj = stored
                .as_object_mut()
                .ok_or_else(|| invalid("stored fields must be object"))?;
            let initial_key = obj
                .get("attemptKey")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let keys = obj
                .entry("attemptKeys")
                .or_insert_with(|| {
                    initial_key
                        .as_deref()
                        .map_or_else(|| json!([]), |k| json!([k]))
                })
                .as_array_mut()
                .ok_or_else(|| invalid("attemptKeys must be array"))?;
            keys.push(json!(input.attempt_key));
            facts_hash = recompute_facts_hash(&mut stored)?;
            let updated = db
                .execute(
                    "UPDATE doc_draft_entry SET proposed_fields=$1 \
                     WHERE org_id=$2 AND id=$3 AND source='OCR' AND status='DRAFT' AND revision=$4",
                    vec![
                        jcs(&stored)?.into(),
                        org.into(),
                        draft_id.as_str().into(),
                        revision.into(),
                    ],
                )
                .await?;
            if updated != 1 {
                return Err(conflict("concurrent modification during same-bytes replay"));
            }
            write_audit(
                db,
                ctx,
                &draft_id,
                "OCR_SOURCE_REPLAYED",
                input.attempt_key,
                input.now_secs,
            )
            .await?;
        }
        let last_confirmed_revision = stored["lastConfirmedRevision"].as_i64().unwrap_or(0);
        let original_file_name = stored["source"]["fileName"]
            .as_str()
            .unwrap_or(input.file_name)
            .to_owned();
        let readable = stored["source"]["readable"].as_bool().unwrap_or(true);
        return Ok(SourceBindingResult {
            draft_id,
            blob_ref: input.blob_ref.to_owned(),
            facts_hash,
            revision,
            last_confirmed_revision,
            same_bytes_replay: true,
            original_file_name,
            attempt_key: input.attempt_key.to_owned(),
            readable,
        });
    }

    let draft_id = DocumentId::generate();
    let facts = build_compatible_facts(input, digest);
    let mut projection = json!({
        "orgId": ctx.org_id,
        "draftId": draft_id,
        "facts": facts,
        "becQuarantineHold": false,
        "block": Value::Null,
        "attemptKey": input.attempt_key,
        "attemptKeys": [input.attempt_key],
        "actorId": ctx.actor_id,
        "policyEpoch": ctx.policy_epoch,
        "supplierPartyId": input.supplier_party_id,
        "lastConfirmedRevision": 0,
        "source": {
            "blobRef": input.blob_ref,
            "sha256": digest,
            "mimeType": input.mime_type,
            "fileName": input.file_name,
            "sizeBytes": input.size_bytes.to_string(),
            "readable": input.readable
        },
        "latestOcrProposal": {
            "total": input.proposed_total
        },
        "ocrHistory": input.proposed_total.map(|t| vec![json!({
            "attemptKey": input.attempt_key,
            "total": t,
            "recordedAt": input.now_secs
        })]).unwrap_or_default(),
        "replacedSources": []
    });
    let facts_hash = recompute_facts_hash(&mut projection)?;
    let fields = jcs(&projection)?;

    db.execute(
        "INSERT INTO doc_draft_entry(org_id,id,created_at,status,source,proposed_fields,revision,deal_fingerprint,bec_quarantine_flag) \
         VALUES($1,$2,$3,'DRAFT','OCR',$4,1,$5,FALSE)",
        vec![
            org.into(),
            draft_id.as_str().into(),
            input.now_secs.into(),
            fields.into(),
            input.blob_ref.into(),
        ],
    )
    .await?;
    write_audit(
        db,
        ctx,
        &draft_id,
        "OCR_SOURCE_BOUND",
        &facts_hash,
        input.now_secs,
    )
    .await?;

    Ok(SourceBindingResult {
        draft_id,
        blob_ref: input.blob_ref.to_owned(),
        facts_hash,
        revision: 1,
        last_confirmed_revision: 0,
        same_bytes_replay: false,
        original_file_name: input.file_name.to_owned(),
        attempt_key: input.attempt_key.to_owned(),
        readable: input.readable,
    })
}

/// Replace an unreadable source file on a draft without losing prior history or edits.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit dual-db replacement parameters"
)]
pub async fn replace_unreadable_source(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    expected_revision: i64,
    new_blob_ref: &str,
    new_mime_type: &str,
    new_file_name: &str,
    new_size_bytes: u64,
    client_contract_version: &str,
    now_secs: i64,
    standalone: bool,
) -> Result<SourceBindingResult, ProblemDetails> {
    check_client_compatibility(client_contract_version, true)?;
    authorize(ctx, Some("doc.primary.draft"), standalone)?;
    verify_org(db, ctx).await?;
    let digest = parse_blob_digest(new_blob_ref)?;
    if !ALLOWED_MIMES.contains(&new_mime_type)
        || new_file_name.trim().is_empty()
        || new_size_bytes == 0
    {
        return Err(invalid(
            "replacement source must be non-empty with valid MIME type",
        ));
    }

    let org = ctx.org_id.as_str();
    db.lock(org, draft_id.as_str()).await?;
    let row = db
        .rows(
            "SELECT status,CAST(revision AS TEXT) AS revision,CAST(proposed_fields AS TEXT) AS fields \
             FROM doc_draft_entry WHERE org_id=$1 AND id=$2 AND source='OCR'",
            vec![org.into(), draft_id.as_str().into()],
        )
        .await?
        .pop()
        .ok_or_else(|| {
            ProblemDetails::from_code("aifina.resource.not_found", "OCR draft not found")
                .with_status(404)
        })?;
    if row["status"] != "DRAFT" {
        return Err(conflict("cannot replace source on non-draft document"));
    }
    let mut stored: Value = serde_json::from_str(&row["fields"]).map_err(invalid)?;
    check_policy_epoch(ctx, stored["policyEpoch"].as_i64().unwrap_or(0))?;
    let cur_rev: i64 = row["revision"].parse().map_err(invalid)?;
    if cur_rev != expected_revision {
        return Err(conflict("draft revision changed before source replacement"));
    }

    let prev_source = stored["source"].clone();
    let history = stored
        .as_object_mut()
        .ok_or_else(|| invalid("stored fields must be object"))?
        .entry("replacedSources")
        .or_insert_with(|| json!([]));
    if let Some(arr) = history.as_array_mut() {
        arr.push(prev_source);
    }
    stored["source"] = json!({
        "blobRef": new_blob_ref,
        "sha256": digest,
        "mimeType": new_mime_type,
        "fileName": new_file_name,
        "sizeBytes": new_size_bytes.to_string(),
        "readable": true
    });
    if let Some(facts) = stored.get_mut("facts").and_then(Value::as_object_mut) {
        facts.insert("blobRef".into(), json!(new_blob_ref));
        if let Some(ocr) = facts
            .get_mut("evidence")
            .and_then(|e| e.get_mut("ocr"))
            .and_then(Value::as_object_mut)
        {
            ocr.insert("blobRef".into(), json!(new_blob_ref));
            ocr.insert("rawTextHashSha256".into(), json!(digest));
        }
    }
    let facts_hash = recompute_facts_hash(&mut stored)?;
    let next_rev = cur_rev + 1;
    let updated = db
        .execute(
            "UPDATE doc_draft_entry SET proposed_fields=$1, deal_fingerprint=$2, revision=$3 \
             WHERE org_id=$4 AND id=$5 AND source='OCR' AND status='DRAFT' AND revision=$6",
            vec![
                jcs(&stored)?.into(),
                new_blob_ref.into(),
                next_rev.into(),
                org.into(),
                draft_id.as_str().into(),
                expected_revision.into(),
            ],
        )
        .await?;
    if updated != 1 {
        return Err(conflict(
            "concurrent modification during source replacement",
        ));
    }
    write_audit(
        db,
        ctx,
        draft_id,
        "OCR_SOURCE_REPLACED",
        &facts_hash,
        now_secs,
    )
    .await?;

    Ok(SourceBindingResult {
        draft_id: draft_id.clone(),
        blob_ref: new_blob_ref.to_owned(),
        facts_hash,
        revision: next_rev,
        last_confirmed_revision: stored["lastConfirmedRevision"].as_i64().unwrap_or(0),
        same_bytes_replay: false,
        original_file_name: new_file_name.to_owned(),
        attempt_key: stored["attemptKey"].as_str().unwrap_or_default().to_owned(),
        readable: true,
    })
}

/// Recover an OCR attempt link and state after response loss under active permission.
pub async fn recover_attempt(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    attempt_key: &str,
    client_contract_version: &str,
    standalone: bool,
) -> Result<SourceBindingResult, ProblemDetails> {
    check_client_compatibility(client_contract_version, false)?;
    authorize(ctx, Some("doc.primary.read"), standalone)?;
    verify_org(db, ctx).await?;

    let rows = db
        .rows(
            "SELECT id,CAST(revision AS TEXT) AS revision,CAST(proposed_fields AS TEXT) AS fields \
             FROM doc_draft_entry WHERE org_id=$1 AND source='OCR'",
            vec![ctx.org_id.as_str().into()],
        )
        .await?;
    for row in rows {
        let stored: Value = serde_json::from_str(&row["fields"]).map_err(invalid)?;
        if attempt_matches(&stored, attempt_key) {
            check_policy_epoch(ctx, stored["policyEpoch"].as_i64().unwrap_or(0))?;
            return Ok(SourceBindingResult {
                draft_id: DocumentId::parse(&row["id"]).map_err(invalid)?,
                blob_ref: stored_blob_ref(&stored).to_owned(),
                facts_hash: stored["factsHash"].as_str().unwrap_or_default().to_owned(),
                revision: row["revision"].parse().map_err(invalid)?,
                last_confirmed_revision: stored["lastConfirmedRevision"].as_i64().unwrap_or(0),
                same_bytes_replay: true,
                original_file_name: stored["source"]["fileName"]
                    .as_str()
                    .unwrap_or_default()
                    .to_owned(),
                attempt_key: attempt_key.to_owned(),
                readable: stored["source"]["readable"].as_bool().unwrap_or(true),
            });
        }
    }
    Err(
        ProblemDetails::from_code("aifina.resource.not_found", "OCR attempt not found")
            .with_status(404),
    )
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BindSourceCommand {
    attempt_key: String,
    blob_ref: String,
    mime_type: String,
    file_name: String,
    size_bytes: Value,
    #[serde(default)]
    source_bytes_base64: Option<String>,
    #[serde(default)]
    supplier_party_id: Option<PartyId>,
    #[serde(default)]
    proposed_total: Option<Money>,
    #[serde(default = "default_true")]
    readable: bool,
    #[serde(default = "default_contract_version")]
    client_contract_version: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReplaceSourceCommand {
    draft_id: DocumentId,
    expected_revision: i64,
    new_blob_ref: String,
    new_mime_type: String,
    new_file_name: String,
    new_size_bytes: Value,
    #[serde(default = "default_contract_version")]
    client_contract_version: String,
}

fn default_true() -> bool {
    true
}

fn default_contract_version() -> String {
    "1.0".to_owned()
}

fn parse_size_bytes(val: &Value) -> Result<u64, ProblemDetails> {
    match val {
        Value::Number(n) => n
            .as_u64()
            .ok_or_else(|| invalid("sizeBytes must be an unsigned integer")),
        Value::String(s) => s
            .parse::<u64>()
            .map_err(|_| invalid("sizeBytes must be an unsigned integer")),
        _ => Err(invalid("sizeBytes must be an unsigned integer")),
    }
}

/// Shared `CommandBus` handler for `docs.ocr_bind_source`.
pub(crate) async fn command_bind_source(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    now_secs: i64,
    standalone: bool,
) -> Result<String, ProblemDetails> {
    let cmd: BindSourceCommand = serde_json::from_str(raw).map_err(invalid)?;
    let size_bytes = parse_size_bytes(&cmd.size_bytes)?;
    let decoded_bytes = cmd
        .source_bytes_base64
        .as_deref()
        .map(|b64| STANDARD.decode(b64).map_err(invalid))
        .transpose()?;
    let result = bind_source(
        db,
        ctx,
        &SourceAttemptInput {
            attempt_key: &cmd.attempt_key,
            blob_ref: &cmd.blob_ref,
            mime_type: &cmd.mime_type,
            file_name: &cmd.file_name,
            size_bytes,
            source_bytes: decoded_bytes.as_deref(),
            supplier_party_id: cmd.supplier_party_id.as_ref(),
            proposed_total: cmd.proposed_total,
            readable: cmd.readable,
            client_contract_version: &cmd.client_contract_version,
            now_secs,
        },
        standalone,
    )
    .await?;
    let mut out = serde_json::to_value(&result).map_err(invalid)?;
    out["aggregateId"] = json!(result.draft_id);
    jcs(&out)
}

/// Shared `CommandBus` handler for `docs.ocr_replace_source`.
pub(crate) async fn command_replace_source(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
    now_secs: i64,
    standalone: bool,
) -> Result<String, ProblemDetails> {
    let cmd: ReplaceSourceCommand = serde_json::from_str(raw).map_err(invalid)?;
    let size_bytes = parse_size_bytes(&cmd.new_size_bytes)?;
    let result = replace_unreadable_source(
        db,
        ctx,
        &cmd.draft_id,
        cmd.expected_revision,
        &cmd.new_blob_ref,
        &cmd.new_mime_type,
        &cmd.new_file_name,
        size_bytes,
        &cmd.client_contract_version,
        now_secs,
        standalone,
    )
    .await?;
    let mut out = serde_json::to_value(&result).map_err(invalid)?;
    out["aggregateId"] = json!(result.draft_id);
    jcs(&out)
}

/// Shared `SemanticQuery` handler for `docs.ocr_attempt`.
pub(crate) async fn query_attempt(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    filters: &Value,
    standalone: bool,
) -> Result<QueryPage, ProblemDetails> {
    let attempt_key = filters["attemptKey"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid("attemptKey filter is required"))?;
    let client_version = filters["clientContractVersion"].as_str().unwrap_or("1.0");
    let result = recover_attempt(db, ctx, attempt_key, client_version, standalone).await?;
    Ok(QueryPage {
        data: serde_json::to_value(&result).map_err(invalid)?,
        next_cursor: None,
    })
}

/// Bind an OCR source inside an active SQLite immediate transaction.
pub async fn bind_source_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    input: &SourceAttemptInput<'_>,
) -> Result<SourceBindingResult, ProblemDetails> {
    bind_source(&mut Transaction(conn), ctx, input, true).await
}

/// Replace an unreadable OCR source inside an active SQLite immediate transaction.
#[expect(
    clippy::too_many_arguments,
    reason = "explicit dual-db replacement parameters"
)]
pub async fn replace_unreadable_source_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    draft_id: &DocumentId,
    expected_revision: i64,
    new_blob_ref: &str,
    new_mime_type: &str,
    new_file_name: &str,
    new_size_bytes: u64,
    client_contract_version: &str,
    now_secs: i64,
) -> Result<SourceBindingResult, ProblemDetails> {
    replace_unreadable_source(
        &mut Transaction(conn),
        ctx,
        draft_id,
        expected_revision,
        new_blob_ref,
        new_mime_type,
        new_file_name,
        new_size_bytes,
        client_contract_version,
        now_secs,
        true,
    )
    .await
}

/// Recover an OCR attempt inside an active SQLite transaction.
pub async fn recover_attempt_sqlite(
    conn: &Connection,
    ctx: &TenantCtx,
    attempt_key: &str,
    client_contract_version: &str,
) -> Result<SourceBindingResult, ProblemDetails> {
    recover_attempt(
        &mut Transaction(conn),
        ctx,
        attempt_key,
        client_contract_version,
        true,
    )
    .await
}
