//! Visible primary drafts and receipt reconciliation for the chief workbench.
use crate::invalid;
use aifina_core::{
    CommandReceiptId, DocumentId, OrgId, PrefixedUlid, ProblemDetails, ProblemViolation, TenantCtx,
    canonicalize_jcs_string, jcs_sha256_hex, scan_json_strict,
};
use aifina_ports::{CommandEnvelope, CommandReceipt, QueryPage};
use aifina_tax::{adapters::dispatch::verify_org, ports::TaxStorePort};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const DRAFTS: &str = "docs.workbench.drafts";
pub(crate) const SEARCH: &str = "docs.workbench.search";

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
    let sql=format!("SELECT d.id,d.economic_date,CAST(d.draft_revision AS TEXT) AS revision,CAST(d.ext AS TEXT) AS ext
      FROM doc_header d JOIN doc_primary_header h ON h.org_id=d.org_id AND h.id=d.id
      WHERE d.org_id=$1 AND d.status='DRAFT' AND ($2='*' OR replace(',' || $2 || ',', ',' || d.direction_id || ',', '') <> ',' || $2 || ',')
        AND {predicate} ORDER BY d.id LIMIT 3");
    let rows = db
        .rows(
            &sql,
            vec![
                ctx.org_id.as_str().into(),
                ctx.visible_direction_ids.clone().into(),
                filter.into(),
            ],
        )
        .await?;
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
    Ok(QueryPage {
        data: json!({"items":items}),
        next_cursor: None,
    })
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
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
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
#[derive(Debug, Serialize, Deserialize)]
#[serde(transparent)]
struct Item(Value);

/// Frozen editor state, including the OCR boxes and the selected line dimensions.
#[derive(Debug, Serialize, Deserialize)]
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
        let payload = json!({"docId":d["id"], "expectedDraftRevision":d["revision"],"resources":d["resources"]});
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

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pending {
    binding: PostBinding,
    edit: Edit,
    /// Optional tamper-detection digest over the frozen draft and cursor state.
    /// Absent in legacy checkpoints, which still pass binding and scope verification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    intent_digest: Option<String>,
}

fn intent_digest(
    org: &OrgId,
    binding: &PostBinding,
    edit: &Edit,
) -> Result<String, ProblemDetails> {
    jcs_sha256_hex(&(crate::storage::POST, org, &binding.request_digest, edit)).map_err(invalid)
}

fn key_conflict(detail: &'static str) -> ProblemDetails {
    ProblemDetails::from_code("aifina.idempotency.payload_mismatch", detail).with_status(409)
}

/// Pending work is independent of page eviction, focus and delivery order.
/// Save the checkpoint in scoped client storage before sending any command.
#[derive(Debug)]
pub struct PendingPosts {
    org: OrgId,
    pending: BTreeMap<DocumentId, Pending>,
    // Completed drafts disappear from the server page on reload. Retain their
    // receipt IDs only for this session, to suppress clicks from stale page loads.
    posted: BTreeMap<DocumentId, CommandReceiptId>,
    // Active, acknowledged, and rejected keys seen in this session so a changed
    // amount or another document never reuses a previous idempotency key.
    used_keys: BTreeSet<String>,
}

impl PendingPosts {
    /// One queue belongs to one authenticated organization.
    pub fn new(org: &OrgId) -> Self {
        Self {
            org: org.clone(),
            pending: BTreeMap::new(),
            posted: BTreeMap::new(),
            used_keys: BTreeSet::new(),
        }
    }

    /// Only a new submission advances the ring. Retry and duplicate clicks never advance it.
    pub fn submit(&mut self, edit: Edit) -> Result<bool, ProblemDetails> {
        let (binding, env) = edit.request(&self.org)?;
        if self.posted.contains_key(&binding.aggregate_id) {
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
        let digest = intent_digest(&self.org, &binding, &edit)?;
        self.used_keys.insert(env.idempotency_key);
        slot.insert(Pending {
            binding,
            edit,
            intent_digest: Some(digest),
        });
        Ok(true)
    }

    /// Serialize outstanding attempts including the untouched draft and cursor.
    pub fn checkpoint(&self) -> Result<String, ProblemDetails> {
        canonicalize_jcs_string(&self.pending).map_err(invalid)
    }

    /// Reject mismatched scope, revision, request or document before offering a replay.
    pub fn resume(org: &OrgId, raw: &str) -> Result<Self, ProblemDetails> {
        scan_json_strict(raw.as_bytes()).map_err(invalid)?;
        let mut posts = Self {
            pending: serde_json::from_str(raw).map_err(invalid)?,
            ..Self::new(org)
        };
        for (id, p) in &posts.pending {
            let (check, env) = p.edit.request(org)?;
            if check != p.binding || id != &check.aggregate_id {
                return Err(invalid("invalid pending post"));
            }
            if let Some(expected) = &p.intent_digest
                && intent_digest(org, &p.binding, &p.edit)? != *expected
            {
                return Err(key_conflict("Stored pending intent does not match digest"));
            }
            if !posts.used_keys.insert(env.idempotency_key) {
                return Err(key_conflict(
                    "Duplicate idempotency key in pending checkpoint",
                ));
            }
        }
        Ok(posts)
    }

    /// Every outstanding document stays read-only until reconciliation.
    pub fn pending(&self) -> impl Iterator<Item = &DocumentId> {
        self.pending.keys()
    }

    /// Only a matching receipt makes POSTED visible for this document.
    pub fn posted(&self, id: &DocumentId) -> Option<&CommandReceiptId> {
        self.posted.get(id)
    }

    /// Initial send and all retries use the same immutable snapshot.
    pub fn command(&self, id: &DocumentId) -> Result<CommandEnvelope, ProblemDetails> {
        let p = self
            .pending
            .get(id)
            .ok_or_else(|| invalid("no pending post"))?;
        Ok(p.edit.request(&self.org)?.1)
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
        self.pending.remove(id);
        self.posted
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
        let mut edit = self.pending.remove(id)?.edit;
        let cmd = CommandReceiptId::generate();
        edit.draft.0["cmdId"] = json!(cmd);
        edit.draft.0["idempotencyKey"] = json!(format!("post-{cmd}"));
        Some(edit)
    }
}
