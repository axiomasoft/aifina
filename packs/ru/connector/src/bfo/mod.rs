//! Annual financial statements assembled from a complete, tenant-scoped journal.
mod projection;
#[path = "../bfo_0710099_v511.rs"]
mod xml;
use aifina_core::{
    BusinessDate, ProblemDetails, TaxId, TenantCtx, canonicalize_jcs_string,
    canonicalize_jcs_value, jcs_sha256_hex,
};
use aifina_ports::{
    CustodyBlobRef, CustodyHoldMode, FileCustodyPort, QueryPage, QueryRequest, SemanticQuery,
};
use aifina_tax::ports::{Param, TaxStorePort};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use xml::{XSD_SHA, build};

/// Generate an unsigned, validated annual statement.
pub const GENERATE: &str = "tax.generate_bfo";
/// Record approval and terminally seal the statutory book year.
pub const SEAL: &str = "tax.seal_approved_bfo_year";
/// Unpaginated statutory source projection.
pub const VIEW: &str = "ru.bfo.annual_source";
/// Resolve the authenticated command capability.
pub fn ability(key: &str) -> Option<&'static str> {
    match key {
        GENERATE => Some("tax.calculation.run"),
        SEAL => Some("ledger.period.hard_seal"),
        _ => None,
    }
}

fn invalid(e: impl ToString) -> ProblemDetails {
    ProblemDetails::from_code("aifina.bfo.invalid_statement", e.to_string()).with_status(422)
}
fn full_scope(ctx: &TenantCtx) -> Result<(), ProblemDetails> {
    if ctx.read_sensitive && ctx.visible_direction_ids == "*" {
        Ok(())
    } else {
        Err(ProblemDetails::from_code(
            "aifina.semantic.scope_partial_restricted",
            "ERR_SCOPE_PARTIAL_RESTRICTED",
        )
        .with_status(403))
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Selection {
    year: i16,
    filing_unit_id: TaxId,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Generate {
    selection: Selection,
    document_date: BusinessDate,
    notes_sha256: String,
    snapshot_id: TaxId,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Filters {
    selection: Selection,
    statutory_safe: bool,
    policy: String,
}

/// Load one complete annual source under the same authorization on both stores.
pub async fn query(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<QueryPage, ProblemDetails> {
    full_scope(ctx)?;
    let f: Filters = serde_json::from_str(raw).map_err(invalid)?;
    if !f.statutory_safe || f.policy != "RejectOnPartial" {
        return Err(invalid("statutory query policy required"));
    }
    let source = projection::source(db, ctx, &f.selection).await?;
    Ok(QueryPage {
        data: serde_json::to_value(source).map_err(invalid)?,
        next_cursor: None,
    })
}

fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApprovalInputs {
    request: Generate,
    source_hash: String,
}

/// Validated custody evidence, constructible only by the statutory preparation service.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Prepared {
    #[serde(flatten)]
    approval: ApprovalInputs,
    #[serde(skip)]
    xml: Vec<u8>,
    #[serde(rename = "xmlSha256")]
    xml_sha: String,
    #[serde(rename = "pdfSha256")]
    pdf_sha: String,
    file_name: String,
    notes_name: String,
    #[serde(rename = "roundingTrace")]
    traces: Vec<String>,
}

async fn hold(
    port: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    sha: &str,
) -> Result<(), ProblemDetails> {
    let blob = CustodyBlobRef(format!("vault://sha256/{sha}"));
    let verdict = port.verify_custody_integrity(&ctx.org_id, &blob).await?;
    if !verdict.intact || verdict.actual_sha256_hex != sha {
        return Err(invalid("custody digest mismatch"));
    }
    // Both stores enforce LegalHold independently of the optional timed retention horizon.
    let receipt = port
        .apply_retention_hold(&ctx.org_id, &blob, CustodyHoldMode::LegalHold, 0)
        .await?;
    if receipt.mode != CustodyHoldMode::LegalHold
        || !receipt.locked_http_423
        || receipt.blob_ref != blob
    {
        return Err(invalid("missing indefinite legal hold"));
    }
    Ok(())
}
async fn deposit(
    port: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    bytes: &[u8],
    mime: &str,
) -> Result<String, ProblemDetails> {
    let sha = digest(bytes);
    let receipt = port
        .put_immutable_blob(&ctx.org_id, bytes, mime, &sha)
        .await?;
    if receipt.sha256_hex != sha
        || receipt.size_bytes != u64::try_from(bytes.len()).map_err(invalid)?
    {
        return Err(invalid("unexpected custody receipt"));
    }
    hold(port, ctx, &sha).await?;
    Ok(sha)
}

/// Build the transaction input from verified semantic facts and custody receipts.
/// Both command buses call this before acquiring a writer, using the original user payload.
pub async fn prepare(
    read: &dyn SemanticQuery,
    port: &dyn FileCustodyPort,
    ctx: &TenantCtx,
    body: &str,
) -> Result<Prepared, ProblemDetails> {
    full_scope(ctx)?;
    let req: Generate = serde_json::from_str(body).map_err(invalid)?;
    let year = req.selection.year;
    if req.document_date < BusinessDate::new(year, 12, 31).map_err(invalid)?
        || req.notes_sha256.len() != 64
        || !req
            .notes_sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(invalid("invalid statement date or explanatory PDF digest"));
    }
    let query = QueryRequest {
        view_key: VIEW.into(),
        filters: json!({"selection": req.selection, "statutorySafe": true, "policy": "RejectOnPartial"}),
        cursor: None,
        limit: 1,
    };
    let page = read.execute(ctx, query).await?;
    if page.next_cursor.is_some() {
        return Err(invalid("partial statutory query"));
    }
    let source: projection::Source = serde_json::from_value(page.data).map_err(invalid)?;
    let id = &source.identity;
    if id.mandatory_audit
        || id.authority.len() != 4
        || !id.authority.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(invalid(
            "requires non-audited annual profile and tax authority",
        ));
    }
    let source_hash = jcs_sha256_hex(&source).map_err(invalid)?;
    let (lines, traces) = projection::statement(&source)?;
    let day = req.document_date.to_string().replace('-', "");
    let uuid = uuid::Uuid::from_slice(&Sha256::digest(req.snapshot_id.as_str().as_bytes())[..16])
        .map_err(invalid)?;
    let suffix = format!(
        "{}_{}_{}{}_{day}_{uuid}",
        id.authority, id.authority, id.inn, id.kpp
    );
    let file_name = format!("NO_BUHOTCH_{suffix}");
    let notes_name = format!(
        "NO_BUHPZ_{}_{}_{}{}_{uuid}_{day}_{uuid}.pdf",
        id.authority, id.authority, id.inn, id.kpp
    );
    let xml = build(&req, &source, &lines, &file_name, &notes_name)?;
    let display = lines
        .into_iter()
        .map(|(k, vals)| (k, vals.map(|n| n.to_string())))
        .collect::<std::collections::BTreeMap<_, _>>();
    let inputs = canonicalize_jcs_value(
        &json!({"name":source.name,"year":year.to_string(),"lines":display}),
    )
    .map_err(invalid)?;
    let pdf = aifina_render::bfo_fsbu4_print_pdf417::render(
        req.snapshot_id.as_str(),
        &digest(&xml),
        inputs.into_bytes(),
    )
    .map_err(invalid)?;
    let notes = CustodyBlobRef(format!("vault://sha256/{}", req.notes_sha256));
    if port
        .get_blob_stream(&ctx.org_id, &notes, Some(0), Some(4))
        .await?
        != b"%PDF-"
    {
        return Err(invalid("explanatory attachment must be a PDF"));
    }
    hold(port, ctx, &req.notes_sha256).await?;
    let xml_sha = deposit(port, ctx, &xml, "application/xml").await?;
    let pdf_sha = deposit(port, ctx, &pdf, "application/pdf").await?;
    Ok(Prepared {
        approval: ApprovalInputs {
            request: req,
            source_hash,
        },
        xml,
        xml_sha,
        pdf_sha,
        file_name,
        notes_name,
        traces,
    })
}

/// Commit prepared artifacts only if the authoritative facts still match the semantic read.
pub async fn persist(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    body: &str,
    now: i64,
) -> Result<String, ProblemDetails> {
    full_scope(ctx)?;
    let p = CURRENT
        .try_with(std::sync::Arc::clone)
        .map_err(|_| invalid("verified artifacts required"))?;
    if canonicalize_jcs_string(&p.approval.request).map_err(invalid)? != body {
        return Err(invalid("prepared artifacts do not belong to this request"));
    }
    let req = &p.approval.request;
    let org = ctx.org_id.as_str();
    let unit = req.selection.filing_unit_id.as_str();
    db.lock(org, unit).await?;
    let source = projection::source(db, ctx, &req.selection).await?;
    if jcs_sha256_hex(&source).map_err(invalid)? != p.approval.source_hash {
        return Err(invalid("statutory facts changed since preparation").with_status(409));
    }
    let id = req.snapshot_id.as_str();
    #[derive(Serialize)]
    struct Snapshot<'a> {
        #[serde(flatten)]
        prepared: &'a Prepared,
        source: &'a projection::Source,
    }
    let input = canonicalize_jcs_string(&Snapshot {
        prepared: &p,
        source: &source,
    })
    .map_err(invalid)?;
    let input_hash = digest(input.as_bytes());
    db.execute(
        include_str!("insert_snapshot.sql"),
        vec![
            org.into(),
            id.into(),
            unit.into(),
            req.selection.year.to_string().into(),
            source.pack_id.as_str().into(),
            source.pack_hash.into(),
            source.rule_hash.into(),
            env!("CARGO_PKG_VERSION").into(),
            XSD_SHA.into(),
            digest(projection::CONTROLS.as_bytes()).into(),
            now.into(),
            input.into(),
            input_hash.into(),
        ],
    )
    .await?;
    db.execute(
        "INSERT INTO tax_return_file(id,org_id,snapshot_id,encoding,content_sha256,payload)
         VALUES($1,$2,$3,'windows-1251',$4,$5)",
        vec![
            TaxId::generate().to_string().into(),
            org.into(),
            id.into(),
            p.xml_sha.as_str().into(),
            Param::Bytes(p.xml.clone()),
        ],
    )
    .await?;
    canonicalize_jcs_value(&json!({
        "aggregateId": id, "status": "READY_FOR_SIGN", "xmlSha256": p.xml_sha,
        "pdfSha256": p.pdf_sha, "notesSha256": req.notes_sha256,
    }))
    .map_err(invalid)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Seal {
    snapshot_id: TaxId,
    owners_resolution: String,
}

/// Produce the twelve ledger transitions for an authenticated human recording owners' approval.
pub async fn seal_commands(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    raw: &str,
) -> Result<(TaxId, Vec<String>), ProblemDetails> {
    full_scope(ctx)?;
    aifina_tax::adapters::dispatch::verify_org(db, ctx).await?;
    let req: Seal = serde_json::from_str(raw).map_err(invalid)?;
    if ctx.actor_kind != aifina_core::ActorKind::Human || req.owners_resolution.trim().is_empty() {
        return Err(invalid("human approval and owners' resolution required").with_status(403));
    }
    let rows=db.rows("SELECT reporting_period,input_snapshot_jcs FROM tax_return_snapshot WHERE org_id=$1 AND id=$2 AND form_code='0710099' AND status='READY_FOR_SIGN' AND xsd_sha256=$3 AND cel_critical_refusal_count=0",vec![ctx.org_id.as_str().into(),req.snapshot_id.as_str().into(),XSD_SHA.into()]).await?;
    let [row] = rows.as_slice() else {
        return Err(invalid("validated annual snapshot required").with_status(409));
    };
    let stored: ApprovalInputs =
        serde_json::from_str(&row["input_snapshot_jcs"]).map_err(invalid)?;
    let year = stored.request.selection.year;
    if stored.request.snapshot_id != req.snapshot_id || row["reporting_period"] != year.to_string()
    {
        return Err(invalid("snapshot identity mismatch"));
    }
    let months=db.rows("SELECT period_id,CAST(lock_epoch AS TEXT) AS epoch,lock_status FROM fin_period_lock WHERE org_id=$1 AND book_code='RSBU' AND period_id BETWEEN $2 AND $3 ORDER BY period_id",vec![ctx.org_id.as_str().into(),format!("{year}-01").into(),format!("{year}-12").into()]).await?;
    if months.len() != 12 {
        return Err(invalid("all twelve statutory periods must be hard closed").with_status(409));
    }
    let mut commands = Vec::new();
    for (index, m) in months.iter().enumerate() {
        let month = format!("{year}-{:02}", index + 1);
        if m["period_id"] != month || m["lock_status"] != "HARD_CLOSED" {
            return Err(invalid("period is not hard closed").with_status(409));
        }
        commands.push(canonicalize_jcs_value(&json!({"bookCode":"RSBU","periodDate":format!("{month}-01"),"expectedEpoch":m["epoch"].parse::<i64>().map_err(invalid)?,"reason":req.owners_resolution})).map_err(invalid)?);
    }
    let current = projection::source(db, ctx, &stored.request.selection).await?;
    if stored.source_hash != jcs_sha256_hex(&current).map_err(invalid)? {
        return Err(invalid("snapshot no longer represents this year").with_status(409));
    }
    Ok((req.snapshot_id, commands))
}

tokio::task_local! { static CURRENT:std::sync::Arc<Prepared>; }
/// Bind the prepared artifacts only to their admitted PostgreSQL transaction.
pub async fn with_artifacts<F: Future>(
    prepared: Option<std::sync::Arc<Prepared>>,
    work: F,
) -> F::Output {
    match prepared {
        Some(p) => CURRENT.scope(p, work).await,
        None => work.await,
    }
}
/// Bind the prepared artifacts for the synchronous SQLite writer.
pub fn with_local_artifacts<T>(prepared: Option<Prepared>, work: impl FnOnce() -> T) -> T {
    match prepared {
        Some(p) => CURRENT.sync_scope(std::sync::Arc::new(p), work),
        None => work(),
    }
}
