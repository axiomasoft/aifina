//! Visible primary drafts and receipt reconciliation for the chief workbench.
mod intent;
pub mod target_search;
pub(crate) use self::intent::create_binding;
use self::intent::{
    CheckpointEnvelope, compute_scope_digest, parse_checkpoint, verify_legacy_post_against_owner,
};
pub use self::intent::{CreateIntent, IntentScope, create_field_error};
pub use self::target_search::{
    SEARCH_SCHEMA_V1, TARGETS, TargetField, TargetItem, TargetKind, TargetSearchRequest,
    TargetSearchResponse, TargetSearchScope, TargetStatus, search_targets,
};
use crate::invalid;
use aifina_core::{
    CommandReceiptId, DocumentId, OrgId, PrefixedUlid, ProblemDetails, ProblemViolation, TenantCtx,
    canonicalize_jcs_string, jcs_sha256_hex, scan_json_strict,
};
use aifina_ports::{CommandEnvelope, CommandReceipt, QueryPage};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};

pub(crate) const DRAFTS: &str = "docs.workbench.drafts";
pub(crate) const SEARCH: &str = "docs.workbench.search";
pub(crate) const JOURNAL_GROUP: &str = "docs.workbench.journal_group";
pub(crate) const POSTED_SNAPSHOT: &str = "docs.workbench.posted_snapshot";

pub(crate) async fn page(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    key: &str,
    term: &str,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    if term.len() > 160 {
        return Err(invalid("workbench filter too long"));
    }
    let search = key == SEARCH;
    let predicate = if search {
        "(d.id LIKE $3 OR jsonb(d.ext) -> 'sellerTitle' ->> 'number' LIKE $3)"
    } else if term.starts_with('=') {
        "d.id >= $3"
    } else {
        "d.id > $3"
    };
    let filter = if search {
        format!("%{term}%")
    } else {
        term.trim_start_matches('=').to_owned()
    };
    let fetch_limit = if search { 3 } else { 4 };
    let sql=format!("SELECT d.id,d.economic_date,CAST(d.draft_revision AS TEXT) AS revision,CAST(d.ext AS TEXT) AS ext
      FROM doc_header d JOIN doc_primary_header h ON h.org_id=d.org_id AND h.id=d.id
      WHERE d.org_id=$1 AND d.status='DRAFT' AND ($2='*' OR replace(',' || $2 || ',', ',' || d.direction_id || ',', '') <> ',' || $2 || ',')
        AND {predicate} ORDER BY d.id LIMIT {fetch_limit}");
    let mut rows = db
        .rows(
            &sql,
            vec![
                ctx.org_id.as_str().into(),
                ctx.visible_direction_ids.clone().into(),
                filter.clone().into(),
            ],
        )
        .await?;
    let has_more = !search && rows.len() > 3;
    if has_more {
        rows.truncate(3);
    }
    let mut items = Vec::new();
    for row in rows {
        let get = |key: &str| row.get(key).ok_or_else(|| invalid(key));
        let id = DocumentId::parse(get("id")?).map_err(invalid)?;
        let ext: Value = serde_json::from_str(get("ext")?).map_err(invalid)?;
        let number = ext
            .pointer("/sellerTitle/number")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if search {
            items.push(json!({"id":id,"label":if number.is_empty(){id.as_str()}else{number}}));
            continue;
        }
        let revision: i64 = get("revision")?.parse().map_err(invalid)?;

        let doc = crate::storage::load(db, ctx, &id).await?;
        let lines: Vec<_> = doc
            .lines
            .iter()
            .map(|l| json!({"id":l.id,"amount":l.totals.gross}))
            .collect();
        let cmd = CommandReceiptId::generate();
        items.push(
            json!({"id":id,"orgId":ctx.org_id,"date":get("economic_date")?,
          "number":number,
          "ocrBoxes":ext["ocr_bbox_json"].as_array().cloned().unwrap_or_default(),
          "lines":lines,"resources":ext["resources"].as_object().cloned().unwrap_or_default(),
          "revision":revision,"cmdId":cmd,"idempotencyKey":format!("post-{cmd}")}),
        );
    }
    if search {
        return Ok(QueryPage {
            data: json!({"items":items}),
            next_cursor: None,
        });
    }
    let unfiltered = term.is_empty();
    let mut data = json!({"items": items});
    if unfiltered {
        let count_rows = db
            .rows(
                "SELECT CAST(COUNT(*) AS TEXT) AS total
                 FROM doc_header d JOIN doc_primary_header h ON h.org_id=d.org_id AND h.id=d.id
                 WHERE d.org_id=$1 AND d.status='DRAFT'
                   AND ($2='*' OR replace(',' || $2 || ',', ',' || d.direction_id || ',', '') <> ',' || $2 || ',')",
                vec![
                    ctx.org_id.as_str().into(),
                    ctx.visible_direction_ids.clone().into(),
                ],
            )
            .await?;
        let total: i64 = count_rows
            .first()
            .and_then(|r| r.get("total"))
            .ok_or_else(|| invalid("draft count missing"))?
            .parse()
            .map_err(invalid)?;
        let total_u64 = u64::try_from(total).map_err(invalid)?;
        let complete = !has_more && usize::try_from(total_u64).ok() == Some(items.len());
        let empty_confirmed = complete && total_u64 == 0 && items.is_empty();
        if let Some(obj) = data.as_object_mut() {
            obj.insert("queueCount".into(), json!(total_u64));
            obj.insert("queueComplete".into(), json!(complete));
            obj.insert("queueEmptyConfirmed".into(), json!(empty_confirmed));
        }
    } else if let Some(obj) = data.as_object_mut() {
        obj.insert("queueComplete".into(), json!(false));
        obj.insert("queueEmptyConfirmed".into(), json!(false));
    }
    let next_cursor = if has_more {
        items
            .last()
            .and_then(|item| item["id"].as_str())
            .map(str::to_owned)
    } else {
        None
    };
    Ok(QueryPage { data, next_cursor })
}

/// Look up a committed ledger reference for the visible, posted aggregate.
pub(crate) async fn journal(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &DocumentId,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let rows=db.rows("SELECT e.id FROM doc_header d JOIN fin_journal_entry e ON e.org_id=d.org_id AND e.document_id=d.id
      JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
      WHERE d.org_id=$1 AND d.id=$2 AND d.status='POSTED' AND $3='*' AND (NOT e.is_sensitive_entry OR $4=1)
      ORDER BY e.id LIMIT 1",vec![ctx.org_id.as_str().into(),id.as_str().into(),ctx.visible_direction_ids.clone().into(),i64::from(ctx.read_sensitive).into()]).await?;
    Ok(QueryPage {
        data: json!({"journalEntryId":rows.first().and_then(|r|r.get("id"))}),
        next_cursor: None,
    })
}

/// Look up every sealed ledger entry (all linked books) for the visible, posted aggregate,
/// enriching each row with exact minor-unit amounts, kind, reason, and reversal/replacement links.
pub(crate) async fn journal_group(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &DocumentId,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let rows = db
        .rows(
            "SELECT e.id, e.book_code, e.posting_group_id, e.entry_kind, e.reversal_of_id,
                    COALESCE(e.description, '') AS description,
                    COALESCE(e.functional_currency, d.currency, 'RUB') AS currency,
                    CAST(COALESCE((
                        SELECT SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE 0 END)
                        FROM fin_journal_line l
                        WHERE l.org_id = e.org_id AND l.entry_id = e.id
                    ), 0) AS TEXT) AS amount_minor,
                    CAST(d.ext AS TEXT) AS doc_ext
             FROM doc_header d
             JOIN fin_journal_entry e ON e.org_id=d.org_id AND e.document_id=d.id
             JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
             WHERE d.org_id=$1 AND d.id=$2 AND d.status IN ('POSTED','REVERSED','SUPERSEDED_BY_ADJUSTMENT')
               AND $3='*' AND (NOT e.is_sensitive_entry OR $4=1)
             ORDER BY e.id",
            vec![
                ctx.org_id.as_str().into(),
                id.as_str().into(),
                ctx.visible_direction_ids.clone().into(),
                i64::from(ctx.read_sensitive).into(),
            ],
        )
        .await?;
    let map_entry = |r: &std::collections::BTreeMap<String, String>,
                     replaces_entry_id: Option<&str>| {
        let entry_id = r.get("id")?.as_str();
        let book_code = r.get("book_code");
        let posting_group_id = r.get("posting_group_id");
        let entry_kind = r.get("entry_kind").map(String::as_str).unwrap_or("regular");
        let reverses_id = r
            .get("reversal_of_id")
            .map(String::as_str)
            .filter(|s| !s.is_empty());
        let kind = if entry_kind == "storno" || reverses_id.is_some() {
            "reversal"
        } else if replaces_entry_id.is_some() {
            "replacement"
        } else if entry_kind == "regular" {
            "original"
        } else {
            entry_kind
        };
        let amount_minor = r
            .get("amount_minor")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("0");
        let currency = r
            .get("currency")
            .map(String::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("RUB");
        let reason = r.get("description").map(String::as_str).unwrap_or("");
        let mut obj = serde_json::Map::new();
        obj.insert("journalEntryId".into(), json!(entry_id));
        obj.insert("entryId".into(), json!(entry_id));
        obj.insert("bookCode".into(), json!(book_code));
        obj.insert("postingGroupId".into(), json!(posting_group_id));
        obj.insert("orgId".into(), json!(ctx.org_id));
        obj.insert("kind".into(), json!(kind));
        obj.insert(
            "amount".into(),
            json!({ "minor": amount_minor, "currency": currency }),
        );
        obj.insert("reason".into(), json!(reason));
        if let Some(rev) = reverses_id {
            obj.insert("reversesEntryId".into(), json!(rev));
        }
        if let Some(rep) = replaces_entry_id {
            obj.insert("replacesEntryId".into(), json!(rep));
        }
        Some(Value::Object(obj))
    };

    // If this document is a replacement linking to an original document in `ext`, resolve the
    // original sealed entry id per book_code so `replacesEntryId` stays strictly server-derived.
    let replaced_doc_id = rows
        .first()
        .and_then(|r| r.get("doc_ext"))
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
        .and_then(|ext| {
            ext.get("replacesDocumentId")
                .or_else(|| ext.get("originalDocId"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .filter(|s| DocumentId::parse(s).is_ok());
    let mut replaced_by_book: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    if let Some(ref orig_doc) = replaced_doc_id {
        let orig_rows = db
            .rows(
                "SELECT e.id, e.book_code
                 FROM fin_journal_entry e
                 JOIN fin_entry_seal s ON s.org_id = e.org_id AND s.entry_id = e.id
                 WHERE e.org_id = $1 AND e.document_id = $2
                   AND $3 = '*' AND (NOT e.is_sensitive_entry OR $4 = 1)
                 ORDER BY e.id",
                vec![
                    ctx.org_id.as_str().into(),
                    orig_doc.clone().into(),
                    ctx.visible_direction_ids.clone().into(),
                    i64::from(ctx.read_sensitive).into(),
                ],
            )
            .await?;
        for r in orig_rows {
            if let (Some(eid), Some(book)) = (r.get("id"), r.get("book_code")) {
                replaced_by_book
                    .entry(book.clone())
                    .or_insert_with(|| eid.clone());
            }
        }
    }

    let entries: Vec<Value> = rows
        .iter()
        .filter_map(|r| {
            let rep = r
                .get("book_code")
                .and_then(|b| replaced_by_book.get(b))
                .map(String::as_str);
            map_entry(r, rep)
        })
        .collect();

    // Build full correction chain (`original` -> linked `reversal` entries) without altering
    // the document-scoped `entries` count expected by existing callers.
    let mut chain: Vec<Value> = entries.clone();
    let mut seen_ids: std::collections::BTreeSet<String> = entries
        .iter()
        .filter_map(|v| v.get("journalEntryId").and_then(Value::as_str))
        .map(str::to_owned)
        .collect();
    for r in &rows {
        let Some(orig_id) = r.get("id") else {
            continue;
        };
        let rev_rows = db
            .rows(
                "SELECT e.id, e.book_code, e.posting_group_id, e.entry_kind, e.reversal_of_id,
                        COALESCE(e.description, '') AS description,
                        COALESCE(e.functional_currency, 'RUB') AS currency,
                        CAST(COALESCE((
                            SELECT SUM(CASE WHEN l.side = 'debit' THEN l.base_amount_minor ELSE 0 END)
                            FROM fin_journal_line l
                            WHERE l.org_id = e.org_id AND l.entry_id = e.id
                        ), 0) AS TEXT) AS amount_minor
                 FROM fin_journal_entry e
                 JOIN fin_entry_seal s ON s.org_id = e.org_id AND s.entry_id = e.id
                 WHERE e.org_id = $1 AND e.reversal_of_id = $2
                   AND $3 = '*' AND (NOT e.is_sensitive_entry OR $4 = 1)
                 ORDER BY e.id",
                vec![
                    ctx.org_id.as_str().into(),
                    orig_id.clone().into(),
                    ctx.visible_direction_ids.clone().into(),
                    i64::from(ctx.read_sensitive).into(),
                ],
            )
            .await?;
        for rev in &rev_rows {
            if let Some(rid) = rev.get("id")
                && seen_ids.insert(rid.clone())
                && let Some(val) = map_entry(rev, None)
            {
                chain.push(val);
            }
        }
    }
    let first_entry_id = entries
        .first()
        .and_then(|v| v.get("journalEntryId"))
        .and_then(Value::as_str);
    let posting_group_id = entries
        .first()
        .and_then(|v| v.get("postingGroupId"))
        .and_then(Value::as_str);
    Ok(QueryPage {
        data: json!({
            "orgId": ctx.org_id,
            "postingGroupId": posting_group_id,
            "journalEntryId": first_entry_id,
            "entries": entries,
            "chain": chain,
        }),
        next_cursor: None,
    })
}

/// Read a posted document with safe reconciliation metadata (`resources`, `sellerTitle`)
/// without invoking `primary_print` or changing the strict `GET /api/v1/docs/primary/{docId}` contract.
pub(crate) async fn posted_snapshot(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &DocumentId,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let rows = db
        .rows(
            "SELECT direction_id, CAST(draft_revision AS TEXT) AS revision, CAST(ext AS TEXT) AS ext \
             FROM doc_header WHERE org_id=$1 AND id=$2 AND status='POSTED'",
            vec![ctx.org_id.as_str().into(), id.as_str().into()],
        )
        .await?;
    let row = rows
        .first()
        .filter(|r| crate::storage::visible(ctx, r.get("direction_id").map_or("", String::as_str)))
        .ok_or_else(crate::storage::hidden)?;
    let revision: i64 = crate::storage::field(row, "revision")?
        .parse()
        .map_err(invalid)?;
    let ext: Value = serde_json::from_str(crate::storage::field(row, "ext")?).map_err(invalid)?;
    let doc = crate::storage::load(db, ctx, id).await?;
    let mut data = serde_json::to_value(doc).map_err(invalid)?;
    if let Some(obj) = data.as_object_mut() {
        obj.insert("orgId".into(), json!(ctx.org_id));
        obj.insert("revision".into(), json!(revision));
        if let Some(ext_obj) = ext.as_object() {
            let mut projected = serde_json::Map::new();
            if let Some(res) = ext_obj.get("resources").filter(|v| v.is_object()) {
                projected.insert("resources".into(), res.clone());
            }
            if let Some(seller) = ext_obj.get("sellerTitle").filter(|v| v.is_object()) {
                projected.insert("sellerTitle".into(), seller.clone());
            }
            if !projected.is_empty() {
                obj.insert("ext".into(), Value::Object(projected));
            }
        }
    }
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}

/// Page the stock dimensions that can be assigned to primary lines.
pub(crate) async fn dimensions(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let items = db.rows("SELECT DISTINCT warehouse_id AS warehouse,item_variant_id AS variant FROM inv_availability_slot
        WHERE org_id=$1 AND scope_kind='STOCK_SKU' AND $2='*' ORDER BY warehouse_id,item_variant_id LIMIT 50",
        vec![ctx.org_id.as_str().into(),ctx.visible_direction_ids.clone().into()]).await?;
    Ok(QueryPage {
        data: json!({"items":items}),
        next_cursor: None,
    })
}

pub(crate) async fn preview(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &DocumentId,
    book: &str,
) -> Result<QueryPage, ProblemDetails> {
    crate::storage::posting_preview(db, ctx, id, book).await
}

pub(crate) async fn posted_preview(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    id: &DocumentId,
    book: &str,
) -> Result<QueryPage, ProblemDetails> {
    verify_org(db, ctx).await?;
    let rows=db.rows("SELECT d.code AS debit,c.code AS credit,CAST(p.base_amount_minor AS TEXT) AS amount,e.functional_currency AS currency
      FROM fin_journal_corr_pair p JOIN fin_journal_entry e ON e.org_id=p.org_id AND e.id=p.entry_id
      JOIN fin_account_version d ON d.org_id=p.org_id AND d.id=p.debit_account_ver_id
      JOIN fin_account_version c ON c.org_id=p.org_id AND c.id=p.credit_account_ver_id
      WHERE e.org_id=$1 AND e.document_id=$2 AND p.book_code=$3 AND $4='*' AND $5=1
      ORDER BY e.id,p.debit_line_no,p.credit_line_no,p.id LIMIT 80",vec![ctx.org_id.as_str().into(),
        id.as_str().into(),book.into(),ctx.visible_direction_ids.clone().into(),i64::from(ctx.read_sensitive).into()]).await?;
    let mut items = Vec::new();
    for row in rows {
        let field = |k: &str| row.get(k).ok_or_else(|| invalid(k));
        let amount = aifina_core::WireMoney::new(
            field("amount")?.parse().map_err(invalid)?,
            field("currency")?.parse().map_err(invalid)?,
        );
        items.push(json!({"debit_account":field("debit")?,"credit_account":field("credit")?,"amount":amount}));
    }
    Ok(QueryPage {
        data: json!({"items":items}),
        next_cursor: None,
    })
}

pub(crate) fn dimension_error(line: &PrefixedUlid, message: &str) -> ProblemDetails {
    invalid(message)
        .with_status(422)
        .with_violations(vec![ProblemViolation {
            field: format!("/resources/{line}"),
            code: "invalid_dimension".into(),
            message: message.into(),
        }])
}

// Both hosts persist this result inside the posting transaction. Never echo the
// idempotency key or infer the command from the currently focused document.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PostBinding {
    aggregate_id: DocumentId,
    org_id: OrgId,
    revision: i64,
    request_digest: String,
}
impl PostBinding {
    pub(crate) fn new(
        org: &OrgId,
        key: &str,
        body_jcs: &str,
        post: &crate::storage::Post,
    ) -> Result<Self, ProblemDetails> {
        Ok(Self {
            aggregate_id: post.doc_id.clone(),
            org_id: org.clone(),
            revision: post.expected_draft_revision,
            request_digest: jcs_sha256_hex(&(crate::storage::POST, org, key, body_jcs))
                .map_err(invalid)?,
        })
    }

    fn matches(&self, receipt: &CommandReceipt) -> bool {
        Self::deserialize(&receipt.data).is_ok_and(|actual| actual == *self)
    }

    fn instance(&self) -> String {
        format!("urn:sha256:{}", self.request_digest)
    }

    pub(crate) fn field_error(&self, problem: ProblemDetails) -> ProblemDetails {
        if problem.status == 422 && !problem.violations.is_empty() {
            problem.with_instance(self.instance()).with_retryable(false)
        } else {
            problem
        }
    }
}

/// Check a persisted primary posting before the native bridge projects away its
/// request binding. Older receipts have only the aggregate and the host has
/// already verified the full payload, version, organization and key.
pub fn verify_post_replay(
    org: &OrgId,
    key: &str,
    payload_jcs: &str,
    receipt: &CommandReceipt,
) -> Result<(), ProblemDetails> {
    let post: crate::storage::Post = serde_json::from_str(payload_jcs).map_err(invalid)?;
    let legacy = receipt.data.get("requestDigest").is_none() && !key.starts_with("post-cmd_");
    if receipt.data["aggregateId"] != post.doc_id.as_str()
        || (!legacy && !PostBinding::new(org, key, payload_jcs, &post)?.matches(receipt))
    {
        return Err(ProblemDetails::from_code(
            "aifina.idempotency.payload_mismatch",
            "Stored posting receipt does not match the requested draft",
        )
        .with_status(409));
    }
    Ok(())
}

/// The page item as the server rendered it. It stays untyped JSON because the client edits
/// arbitrary item fields, but it is crate-private so no public signature exposes the Value.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(transparent)]
struct Item(Value);

/// Frozen editor state, including the OCR boxes and the selected line dimensions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Edit {
    draft: Item,
    /// Active OCR box in the draft snapshot.
    pub ocr_index: Option<u32>,
    /// Selection anchor and extent in the focused field.
    pub selection: [u32; 2],
}

impl Edit {
    /// Capture after the last edit and before optimistic navigation.
    pub fn capture(draft: Value, ocr_index: Option<u32>, selection: [u32; 2]) -> Self {
        Self {
            draft: Item(draft),
            ocr_index,
            selection,
        }
    }

    /// The original page item with edits and a fresh attempt identity after rejection.
    pub fn draft(&self) -> &Value {
        &self.draft.0
    }

    fn request(&self, org: &OrgId) -> Result<(PostBinding, CommandEnvelope), ProblemDetails> {
        let d = &self.draft.0;
        if d["orgId"] != org.as_str() {
            return Err(
                ProblemDetails::from_code("aifina.auth.org_mismatch", "Foreign draft")
                    .with_status(403),
            );
        }
        let cmd =
            CommandReceiptId::parse(d["cmdId"].as_str().unwrap_or_default()).map_err(invalid)?;
        let key = format!("post-{cmd}");
        if d["idempotencyKey"] != key {
            return Err(invalid("wrong workbench key"));
        }
        let mut payload = json!({"docId":d["id"], "expectedDraftRevision":d["revision"],"resources":d["resources"]});
        if let Some(tok) = d
            .get("previewToken")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            && let Some(obj) = payload.as_object_mut()
        {
            obj.insert("previewToken".into(), json!(tok));
        }
        let body = canonicalize_jcs_string(&payload).map_err(invalid)?;
        let post: crate::storage::Post = serde_json::from_str(&body).map_err(invalid)?;
        if post.expected_draft_revision < 0 {
            return Err(invalid("negative draft revision"));
        }
        let binding = PostBinding::new(org, &key, &body, &post)?;
        Ok((
            binding,
            CommandEnvelope {
                command_key: crate::storage::POST.into(),
                idempotency_key: key,
                payload,
            },
        ))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pending {
    binding: PostBinding,
    edit: Edit,
    /// Optional tamper-detection digest over the frozen draft and cursor state.
    /// Absent in legacy checkpoints, which load compatibly but require owner
    /// reconciliation before replay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    intent_digest: Option<String>,
    #[serde(skip)]
    needs_reconciliation: bool,
}

fn intent_digest(
    org: &OrgId,
    scope: Option<&IntentScope>,
    binding: &PostBinding,
    edit: &Edit,
) -> Result<String, ProblemDetails> {
    match scope {
        Some(s) => jcs_sha256_hex(&(crate::storage::POST, org, s, &binding.request_digest, edit))
            .map_err(invalid),
        None => jcs_sha256_hex(&(crate::storage::POST, org, &binding.request_digest, edit))
            .map_err(invalid),
    }
}

/// Distinct domain-tagged digest for newly emitted unscoped v2 checkpoints so
/// they cannot be confused with stripped legacy `c6da9e8d` scoped v2 checkpoints.
fn intent_digest_unscoped_v2(
    org: &OrgId,
    binding: &PostBinding,
    edit: &Edit,
) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(&(
        "aifina.post.unscoped.v3",
        org,
        &binding.request_digest,
        edit,
    ))
    .map_err(invalid)
}

fn key_conflict(detail: &'static str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.idempotency.payload_mismatch", detail).with_status(409)
}

/// Pending work is independent of page eviction, focus and delivery order.
/// Save the checkpoint in scoped client storage before sending any command.
#[derive(Debug)]
pub struct PendingPosts {
    org: OrgId,
    scope: Option<IntentScope>,
    pending: BTreeMap<DocumentId, Pending>,
    create_intents: BTreeMap<DocumentId, CreateIntent>,
    // Completed drafts disappear from the server page on reload. Retain their
    // receipt IDs to suppress clicks from stale page loads.
    posted: BTreeMap<DocumentId, CommandReceiptId>,
    created: BTreeMap<DocumentId, CommandReceiptId>,
    // Persisted map of retired (rejected or acknowledged) idempotency keys ->
    // request digests so a changed amount never reuses an old key across restarts.
    retired_keys: BTreeMap<String, String>,
    // Active, acknowledged, and rejected keys seen across both create and post intents.
    used_keys: BTreeSet<String>,
}

impl PendingPosts {
    /// One queue belongs to one authenticated organization.
    pub fn new(org: &OrgId) -> Self {
        Self {
            org: org.clone(),
            scope: None,
            pending: BTreeMap::new(),
            create_intents: BTreeMap::new(),
            posted: BTreeMap::new(),
            created: BTreeMap::new(),
            retired_keys: BTreeMap::new(),
            used_keys: BTreeSet::new(),
        }
    }

    /// Construct a queue isolated by profile, database, organization, and actor.
    pub fn new_scoped(scope: IntentScope) -> Result<Self, ProblemDetails> {
        scope.validate()?;
        Ok(Self {
            org: scope.org_id.clone(),
            scope: Some(scope),
            pending: BTreeMap::new(),
            create_intents: BTreeMap::new(),
            posted: BTreeMap::new(),
            created: BTreeMap::new(),
            retired_keys: BTreeMap::new(),
            used_keys: BTreeSet::new(),
        })
    }

    /// Execution scope attached to this queue, if any.
    pub fn scope(&self) -> Option<&IntentScope> {
        self.scope.as_ref()
    }

    /// Only a new submission advances the ring. Retry and duplicate clicks never advance it.
    pub fn submit(&mut self, edit: Edit) -> Result<bool, ProblemDetails> {
        let (binding, env) = edit.request(&self.org)?;
        let digest = intent_digest(&self.org, self.scope.as_ref(), &binding, &edit)?;
        if self.posted.contains_key(&binding.aggregate_id) {
            if let Some(bound_digest) = self.retired_keys.get(&env.idempotency_key)
                && *bound_digest != digest
            {
                return Err(key_conflict(
                    "Idempotency key is already bound to another attempt",
                ));
            }
            return Ok(false);
        }
        let std::collections::btree_map::Entry::Vacant(slot) =
            self.pending.entry(binding.aggregate_id.clone())
        else {
            return Ok(false);
        };
        if self.used_keys.contains(&env.idempotency_key) {
            return Err(key_conflict(
                "Idempotency key is already bound to another attempt",
            ));
        }
        self.used_keys.insert(env.idempotency_key);
        slot.insert(Pending {
            binding,
            edit,
            intent_digest: Some(digest),
            needs_reconciliation: false,
        });
        Ok(true)
    }

    /// Freeze a first-save (`docs.create_primary`) intent with exact payload and key.
    pub fn submit_create(
        &mut self,
        idempotency_key: &str,
        payload: &Value,
        ocr_index: Option<u32>,
        selection: [u32; 2],
    ) -> Result<bool, ProblemDetails> {
        let intent = CreateIntent::capture(
            &self.org,
            self.scope.as_ref(),
            idempotency_key,
            payload,
            ocr_index,
            selection,
        )?;
        if self.created.contains_key(&intent.aggregate_id) {
            if let Some(bound_digest) = self.retired_keys.get(&intent.idempotency_key)
                && *bound_digest != intent.request_digest
            {
                return Err(key_conflict(
                    "Idempotency key is already bound to a different create payload",
                ));
            }
            return Ok(false);
        }
        if let Some(existing) = self.create_intents.get(&intent.aggregate_id) {
            if existing.idempotency_key == intent.idempotency_key
                && existing.request_digest != intent.request_digest
            {
                return Err(key_conflict(
                    "Idempotency key is already bound to a different create payload",
                ));
            }
            return Ok(false);
        }
        if self.used_keys.contains(&intent.idempotency_key) {
            return Err(key_conflict(
                "Idempotency key is already bound to another attempt",
            ));
        }
        self.used_keys.insert(intent.idempotency_key.clone());
        self.create_intents
            .insert(intent.aggregate_id.clone(), intent);
        Ok(true)
    }

    /// Serialize outstanding attempts, scope, create intents, and retired keys.
    /// Emits the legacy top-level map when no v2-only state is present.
    pub fn checkpoint(&self) -> Result<String, ProblemDetails> {
        if self.scope.is_none()
            && self.retired_keys.is_empty()
            && self.create_intents.is_empty()
            && self.posted.is_empty()
            && self.created.is_empty()
        {
            return canonicalize_jcs_string(&self.pending).map_err(invalid);
        }
        let mut pending = self.pending.clone();
        let mut create_intents = self.create_intents.clone();
        if self.scope.is_none() {
            for p in pending.values_mut() {
                if p.intent_digest.is_some() && !p.needs_reconciliation {
                    p.intent_digest =
                        Some(intent_digest_unscoped_v2(&self.org, &p.binding, &p.edit)?);
                }
            }
            for ci in create_intents.values_mut() {
                if ci.intent_digest.is_some() && !ci.needs_reconciliation {
                    ci.intent_digest = Some(ci.compute_unscoped_v2_digest(&self.org)?);
                }
            }
        }
        let mut env = CheckpointEnvelope {
            version: 2,
            scope: self.scope.clone(),
            scope_digest: None,
            pending,
            retired_keys: self.retired_keys.clone(),
            create_intents,
            posted: self.posted.clone(),
            created: self.created.clone(),
        };
        if env.scope.is_some() {
            env.scope_digest = Some(compute_scope_digest(&env)?);
        }
        canonicalize_jcs_string(&env).map_err(invalid)
    }

    /// Reject mismatched scope, revision, request or document before offering a replay.
    /// Refuses scoped checkpoints unless called via [`Self::resume_scoped`].
    /// Ambiguous legacy v2 checkpoints without `scopeDigest` load with mandatory owner
    /// reconciliation so automatic replay is blocked until confirmed by the record owner.
    pub fn resume(org: &OrgId, raw: &str) -> Result<Self, ProblemDetails> {
        scan_json_strict(raw.as_bytes()).map_err(invalid)?;
        let env = parse_checkpoint(raw)?;
        if env.scope.is_some() || env.scope_digest.is_some() {
            return Err(ProblemDetails::from_code(
                "aifina.auth.scope_mismatch",
                "Scoped checkpoint requires full scope verification",
            )
            .with_status(403));
        }
        let force_reconcile = env.version == 2;
        Self::finish_resume(org, None, env, force_reconcile)
    }

    /// Resume a checkpoint strictly inside the matching profile, database, org, and actor.
    /// Refuses checkpoints missing scope or legacy v1 checkpoints. Legacy v2 scoped
    /// checkpoints without `scopeDigest` load strictly for owner reconciliation (no replay).
    pub fn resume_scoped(scope: &IntentScope, raw: &str) -> Result<Self, ProblemDetails> {
        scope.validate()?;
        scan_json_strict(raw.as_bytes()).map_err(invalid)?;
        let env = parse_checkpoint(raw)?;
        let Some(stored) = env.scope.as_ref() else {
            return Err(ProblemDetails::from_code(
                "aifina.auth.scope_mismatch",
                "Checkpoint is missing verified scope",
            )
            .with_status(403));
        };
        if env.version != 2 {
            return Err(ProblemDetails::from_code(
                "aifina.auth.scope_mismatch",
                "Legacy checkpoint has no verified scope",
            )
            .with_status(403));
        }
        scope.check_match(stored)?;
        let force_reconcile = match env.scope_digest.as_deref() {
            Some(expected_scope_digest) => {
                if compute_scope_digest(&env)? != expected_scope_digest {
                    return Err(key_conflict(
                        "Scoped checkpoint does not match scope integrity digest",
                    ));
                }
                false
            }
            None => true,
        };
        Self::finish_resume(&scope.org_id, Some(scope.clone()), env, force_reconcile)
    }

    fn finish_resume(
        org: &OrgId,
        scope: Option<IntentScope>,
        mut env: CheckpointEnvelope,
        force_reconcile: bool,
    ) -> Result<Self, ProblemDetails> {
        let env_version = env.version;
        let mut used_keys: BTreeSet<String> = env.retired_keys.keys().cloned().collect();
        for (id, p) in &mut env.pending {
            let (check, cmd_env) = p.edit.request(org)?;
            if check != p.binding || id != &check.aggregate_id {
                return Err(invalid("invalid pending post"));
            }
            match &p.intent_digest {
                Some(expected) => {
                    if scope.is_none() && env_version == 2 {
                        if *expected == intent_digest_unscoped_v2(org, &p.binding, &p.edit)? {
                            p.needs_reconciliation = false;
                        } else if *expected == intent_digest(org, None, &p.binding, &p.edit)? {
                            // Ambiguous legacy c6da9e8d v2 digest (may have had scope stripped).
                            p.needs_reconciliation = true;
                        } else {
                            return Err(key_conflict(
                                "Stored pending intent does not match digest",
                            ));
                        }
                    } else {
                        let current = intent_digest(org, scope.as_ref(), &p.binding, &p.edit)?;
                        let valid = if force_reconcile && scope.is_some() {
                            *expected == current
                                || *expected == intent_digest(org, None, &p.binding, &p.edit)?
                        } else {
                            *expected == current
                        };
                        if !valid {
                            return Err(key_conflict(
                                "Stored pending intent does not match digest",
                            ));
                        }
                        p.needs_reconciliation = force_reconcile;
                    }
                }
                None => {
                    p.needs_reconciliation = true;
                }
            }
            if !used_keys.insert(cmd_env.idempotency_key) {
                return Err(key_conflict(
                    "Duplicate or retired idempotency key in pending checkpoint",
                ));
            }
        }
        for (id, ci) in &mut env.create_intents {
            ci.verify(id, org, scope.as_ref(), env_version, force_reconcile)?;
            if !used_keys.insert(ci.idempotency_key.clone()) {
                return Err(key_conflict(
                    "Duplicate or retired idempotency key in create intent checkpoint",
                ));
            }
        }
        Ok(Self {
            org: org.clone(),
            scope,
            pending: env.pending,
            create_intents: env.create_intents,
            posted: env.posted,
            created: env.created,
            retired_keys: env.retired_keys,
            used_keys,
        })
    }

    /// True when a legacy pending post lacks `intentDigest` and must be reconciled.
    pub fn needs_reconciliation(&self, id: &DocumentId) -> bool {
        self.pending.get(id).is_some_and(|p| p.needs_reconciliation)
    }

    /// Reconcile a legacy pending post against the record owner's authoritative snapshot.
    /// Seals `intentDigest` only when org, doc, revision, lines, and resources match exactly.
    pub fn reconcile_legacy(
        &mut self,
        id: &DocumentId,
        owner_draft: &Value,
    ) -> Result<(), ProblemDetails> {
        let p = self
            .pending
            .get_mut(id)
            .ok_or_else(|| invalid("no pending post"))?;
        if !p.needs_reconciliation {
            return Ok(());
        }
        verify_legacy_post_against_owner(&self.org, id, &p.edit, owner_draft)?;
        p.intent_digest = Some(intent_digest(
            &self.org,
            self.scope.as_ref(),
            &p.binding,
            &p.edit,
        )?);
        p.needs_reconciliation = false;
        Ok(())
    }

    /// Every outstanding document stays read-only until reconciliation.
    pub fn pending(&self) -> impl Iterator<Item = &DocumentId> {
        self.pending.keys()
    }

    /// Outstanding first-save (`docs.create_primary`) intents waiting for confirmation.
    pub fn pending_creates(&self) -> impl Iterator<Item = &DocumentId> {
        self.create_intents.keys()
    }

    /// Read a frozen first-save intent without mutating it.
    pub fn create_intent(&self, id: &DocumentId) -> Option<&CreateIntent> {
        self.create_intents.get(id)
    }

    /// Only a matching receipt makes POSTED visible for this document.
    pub fn posted(&self, id: &DocumentId) -> Option<&CommandReceiptId> {
        self.posted.get(id)
    }

    /// Only a matching create receipt marks this first save confirmed.
    pub fn created(&self, id: &DocumentId) -> Option<&CommandReceiptId> {
        self.created.get(id)
    }

    /// Initial send and all retries use the same immutable snapshot.
    pub fn command(&self, id: &DocumentId) -> Result<CommandEnvelope, ProblemDetails> {
        let p = self
            .pending
            .get(id)
            .ok_or_else(|| invalid("no pending post"))?;
        if p.needs_reconciliation {
            return Err(key_conflict(
                "Legacy pending intent without intentDigest requires owner reconciliation before replay",
            ));
        }
        Ok(p.edit.request(&self.org)?.1)
    }

    /// Initial send and retries for a frozen `docs.create_primary` intent.
    pub fn create_command(&self, id: &DocumentId) -> Result<CommandEnvelope, ProblemDetails> {
        let ci = self
            .create_intents
            .get(id)
            .ok_or_else(|| invalid("no pending create intent"))?;
        ci.envelope()
    }

    /// True when a legacy create intent lacks `intentDigest` and requires owner reconciliation.
    pub fn create_needs_reconciliation(&self, id: &DocumentId) -> bool {
        self.create_intents
            .get(id)
            .is_some_and(|ci| ci.needs_reconciliation)
    }

    /// Reconcile a legacy create intent against the record owner's canonical JCS body.
    pub fn reconcile_legacy_create(
        &mut self,
        id: &DocumentId,
        owner_payload: &Value,
    ) -> Result<(), ProblemDetails> {
        let ci = self
            .create_intents
            .get_mut(id)
            .ok_or_else(|| invalid("no pending create intent"))?;
        if !ci.needs_reconciliation {
            return Ok(());
        }
        let owner_jcs = canonicalize_jcs_string(owner_payload).map_err(invalid)?;
        if ci.body_jcs != owner_jcs {
            return Err(key_conflict(
                "Legacy create intent does not match the record owner snapshot; replay blocked",
            ));
        }
        ci.intent_digest = Some(ci.compute_digest(&self.org, self.scope.as_ref())?);
        ci.needs_reconciliation = false;
        Ok(())
    }

    /// A valid transport response alone cannot confirm a different command.
    pub fn acknowledge(&mut self, id: &DocumentId, receipt: &CommandReceipt) -> bool {
        if !matches!(receipt.status_code, 200 | 201) {
            return false;
        }
        let Some(p) = self.pending.get(id) else {
            return false;
        };
        if !p.binding.matches(receipt) {
            return false;
        }
        let Some(p) = self.pending.remove(id) else {
            return false;
        };
        if let Ok((_, env)) = p.edit.request(&self.org) {
            let retired_digest = p
                .intent_digest
                .or_else(|| intent_digest(&self.org, self.scope.as_ref(), &p.binding, &p.edit).ok())
                .unwrap_or(p.binding.request_digest);
            self.retired_keys
                .insert(env.idempotency_key, retired_digest);
        }
        self.posted
            .insert(id.clone(), receipt.cmd_receipt_id.clone());
        true
    }

    /// Acknowledge a frozen first-save (`docs.create_primary`) intent only on a matching receipt.
    pub fn acknowledge_create(&mut self, id: &DocumentId, receipt: &CommandReceipt) -> bool {
        let Some(ci) = self.create_intents.get(id) else {
            return false;
        };
        if !ci.matches_receipt(receipt) {
            return false;
        }
        let Some(ci) = self.create_intents.remove(id) else {
            return false;
        };
        self.retired_keys
            .insert(ci.idempotency_key, ci.request_digest);
        self.created
            .insert(id.clone(), receipt.cmd_receipt_id.clone());
        true
    }

    /// Only a definitive, matching field rejection releases the editor. A transport
    /// failure, timeout or in-progress response leaves the original command intact.
    pub fn reject(&mut self, id: &DocumentId, problem: &ProblemDetails) -> Option<Edit> {
        let p = self.pending.get(id)?;
        if problem.status != 422
            || problem.code != "aifina.validation.invalid_payload"
            || problem.retryable
            || problem.same_key
            || problem.violations.is_empty()
            || problem.instance.as_ref()? != &p.binding.instance()
        {
            return None;
        }
        let p = self.pending.remove(id)?;
        if let Ok((_, env)) = p.edit.request(&self.org) {
            let retired_digest = p
                .intent_digest
                .or_else(|| intent_digest(&self.org, self.scope.as_ref(), &p.binding, &p.edit).ok())
                .unwrap_or(p.binding.request_digest);
            self.retired_keys
                .insert(env.idempotency_key, retired_digest);
        }
        let mut edit = p.edit;
        let cmd = CommandReceiptId::generate();
        edit.draft.0["cmdId"] = json!(cmd);
        edit.draft.0["idempotencyKey"] = json!(format!("post-{cmd}"));
        Some(edit)
    }

    /// Retire a rejected first-save (`docs.create_primary`) intent and return its frozen content.
    pub fn reject_create(
        &mut self,
        id: &DocumentId,
        problem: &ProblemDetails,
    ) -> Option<CreateIntent> {
        let ci = self.create_intents.get(id)?;
        if !ci.matches_rejection(problem) {
            return None;
        }
        let ci = self.create_intents.remove(id)?;
        self.retired_keys
            .insert(ci.idempotency_key.clone(), ci.request_digest.clone());
        Some(ci)
    }
}
