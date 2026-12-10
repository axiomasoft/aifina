use super::*;
use aifina_config_marketplaces::{reconciliation::ReportDecision, report::fingerprint};

pub(super) async fn save(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    sel: &Selection,
    h: &Row,
    line: &ReportLine,
    parts: &[String],
    advance: bool,
) -> Result<()> {
    line.validate()?;
    let components: Vec<_> = parts.iter().map(String::as_str).collect();
    let fp = fingerprint(&ctx.org_id, &h["profile"], &components)?;
    require(
        fp == line.fingerprint,
        "line identity differs from retained source",
    )?;
    let minor = WireMoney::from(line.net_for_pay)
        .minor_in(field(h, "currency")?)
        .map_err(invalid)?;
    let mut facts = line.clone();
    let status = facts.payment_status.take().unwrap_or_default();
    let bank_date = facts
        .bank_order_date
        .take()
        .map(|d| d.to_string())
        .unwrap_or_default();
    let economic = canonicalize_jcs_string(&facts).map_err(invalid)?;
    let org = ctx.org_id.as_str();
    let cab = sel.cabinet_id.as_str();
    let report = h["id"].as_str();
    let args = vec![org.into(), cab.into(), fp.as_str().into()];
    if let Some(old) = db
        .rows(
            "SELECT report_id,economic_facts_jcs FROM mkt_seller_report_line
        WHERE org_id=$1 AND seller_cabinet_id=$2 AND line_fingerprint_blake3=$3",
            args,
        )
        .await?
        .first()
    {
        if old["report_id"] != report || old["economic_facts_jcs"] != economic {
            return Err(invalid("line economics or report assignment changed").with_status(409));
        }
        db.execute("UPDATE mkt_seller_report_line SET payment_status=NULLIF($4,''),bank_order_date=NULLIF($5,'')
            WHERE org_id=$1 AND seller_cabinet_id=$2 AND line_fingerprint_blake3=$3",
            vec![org.into(),cab.into(),fp.into(),status.into(),bank_date.into()]).await?;
    } else {
        require(
            advance,
            "only acknowledgements are accepted for this checkpoint",
        )?;
        db.execute("INSERT INTO mkt_seller_report_line(org_id,id,seller_cabinet_id,report_id,line_fingerprint_blake3,
            op_kind,qty_micro,net_for_pay_minor,origin_line_id,origin_missing_reason,economic_facts_jcs,payment_status,bank_order_date)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,NULLIF($9,''),NULLIF($10,''),$11,NULLIF($12,''),NULLIF($13,''))",
            vec![org.into(),PrefixedUlid::generate("lin").map_err(invalid)?.to_string().into(),cab.into(),report.into(),fp.into(),
            facts.operation.into(),facts.qty_micro.0.into(),minor.into(),facts.origin_line_id.map(|id|id.to_string()).unwrap_or_default().into(),
            facts.origin_missing_reason.unwrap_or_default().into(),economic.into(),status.into(),bank_date.into()]).await?;
    }
    Ok(())
}

pub(super) async fn totals(
    db: &mut impl TaxStorePort,
    org: &str,
    h: &Row,
) -> Result<ReportDecision> {
    let control = amount(h, "control")?;
    let rows = db
        .rows(
            "SELECT line_fingerprint_blake3,CAST(net_for_pay_minor AS TEXT) AS net
        FROM mkt_seller_report_line WHERE org_id=$1 AND report_id=$2",
            vec![org.into(), h["id"].as_str().into()],
        )
        .await?;
    let amounts = rows
        .iter()
        .map(|r| {
            Ok((
                r["line_fingerprint_blake3"].as_str(),
                WireMoney::new(field(r, "net")?, control.currency),
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    reconcile_report(control, amounts)
}

pub(super) async fn lines(db: &mut impl TaxStorePort, org: &str, report: &str) -> Result<Value> {
    let rows=db.rows("SELECT id,economic_facts_jcs,payment_status,bank_order_date FROM mkt_seller_report_line
        WHERE org_id=$1 AND report_id=$2 ORDER BY line_fingerprint_blake3",vec![org.into(),report.into()]).await?;
    let mut lines = Vec::with_capacity(rows.len());
    for r in rows {
        let mut line: Value = serde_json::from_str(&r["economic_facts_jcs"]).map_err(invalid)?;
        line["id"] = json!(r["id"]);
        line["paymentStatus"] = json!(r.get("payment_status"));
        line["bankOrderDate"] = json!(r.get("bank_order_date"));
        lines.push(line);
    }
    Ok(Value::Array(lines))
}

pub(super) async fn post(
    db: &mut impl TaxStorePort,
    ctx: &TenantCtx,
    h: &Row,
    payload: &Value,
) -> Result<()> {
    require(h["complete"] == "yes", "report import is incomplete")?;
    let decision = totals(db, ctx.org_id.as_str(), h).await?;
    if !decision.allows_posting() {
        require(
            h["posting_status"] == "BLOCKED_DELTA_MISMATCH",
            "inconsistent report total",
        )?;
        return Ok(());
    }
    let Some(entry) = payload.get("journalEntryId") else {
        return Ok(());
    };
    let entry: aifina_core::JournalEntryId =
        serde_json::from_value(entry.clone()).map_err(invalid)?;
    if let Some(prior) = h.get("journal_entry_id") {
        return require(
            prior == entry.as_str(),
            "report already linked to another journal",
        );
    }
    let evidence = db
        .rows(
            "SELECT l.side,CAST(l.amount_minor AS TEXT) AS minor FROM fin_journal_entry e
        JOIN fin_entry_seal s ON s.org_id=e.org_id AND s.entry_id=e.id
        JOIN fin_journal_line l ON l.org_id=e.org_id AND l.entry_id=e.id
        JOIN fin_account_version v ON v.org_id=l.org_id AND v.id=l.account_version_id
        WHERE e.org_id=$1 AND e.id=$2 AND e.document_id=$3 AND l.contract_id=$4
        AND l.currency=$5 AND v.code='76.09' AND e.book_code='RSBU'",
            vec![
                ctx.org_id.as_str().into(),
                entry.as_str().into(),
                h["document_id"].as_str().into(),
                h["contract_id"].as_str().into(),
                h["currency"].as_str().into(),
            ],
        )
        .await?;
    let mut balance = 0i128;
    for r in &evidence {
        let n = i128::from(field::<i64>(r, "minor")?);
        balance = balance
            .checked_add(if r["side"] == "debit" { n } else { -n })
            .ok_or_else(|| invalid("journal balance overflow"))?;
    }
    require(
        !evidence.is_empty() && balance == i128::from(decision.calculated.minor),
        "sealed journal differs from report basis",
    )?;
    db.execute(
        "UPDATE mkt_seller_report SET journal_entry_id=$3,posting_status='POSTED'
        WHERE org_id=$1 AND id=$2 AND complete AND reconciliation_delta_minor=0",
        vec![
            ctx.org_id.as_str().into(),
            h["id"].as_str().into(),
            entry.as_str().into(),
        ],
    )
    .await?;
    Ok(())
}

/// Normalized facts from the trusted source reader. Identity components are in source-row order.
#[derive(Clone, serde::Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourcePage {
    /// Digest of the retained source that yielded these identity components.
    pub custody_sha256: String,
    /// Source accounting document for this cabinet.
    pub document_id: DocumentId,
    /// Inclusive source interval.
    pub period: DateRange,
    /// First date used for the banking-day ageing calculation.
    pub payout_due_on: BusinessDate,
    /// Ordered identity inputs before the connector hashes them.
    pub identities: Vec<Vec<String>>,
    /// Provider resume token used to fetch this page, absent for the initial page.
    pub previous_next_cursor: Option<String>,
    /// Original deduction code for mismatch diagnostics, if supplied.
    pub retention_code: Option<String>,
}

pub(super) fn signed_bytes(ctx: &TenantCtx, receipt: &str, payload: &Value) -> Result<Vec<u8>> {
    aifina_core::canonicalize_jcs_bytes(&(STAGE, &ctx.org_id, receipt, payload)).map_err(invalid)
}

/// Bind the existing SDK bus to a cabinet's trusted extraction and tenant custody port.
/// Construct at the source reader, outside the writer transaction. The writer holds only the public key.
pub struct SourcePageBus<'a> {
    /// Authorized writer transport.
    pub writer: &'a dyn aifina_ports::CommandBus,
    /// Tenant custody holding the byte-exact page.
    pub custody: &'a dyn aifina_ports::FileCustodyPort,
    /// Private key of the cabinet source reader.
    pub signer: &'a ed25519_dalek::SigningKey,
    /// Facts independently extracted for the page before dispatch.
    pub source: &'a SourcePage,
}
impl aifina_ports::CommandBus for SourcePageBus<'_> {
    fn dispatch<'a>(
        &'a self,
        ctx: &'a TenantCtx,
        mut cmd: aifina_ports::CommandEnvelope,
    ) -> aifina_ports::BoxFuture<'a, Result<aifina_ports::CommandReceipt>> {
        use ed25519_dalek::Signer;
        Box::pin(async move {
            require(
                cmd.command_key == STAGE,
                "source bus requires a stage batch",
            )?;
            let batch: Batch = serde_json::from_value(cmd.payload.clone()).map_err(invalid)?;
            let blob = aifina_ports::CustodyBlobRef(batch.custody_ref);
            let integrity = self
                .custody
                .verify_custody_integrity(&ctx.org_id, &blob)
                .await?;
            require(
                integrity.intact
                    && integrity.blob_ref == blob
                    && integrity.actual_sha256_hex == batch.custody_sha256
                    && integrity.expected_sha256_hex == batch.custody_sha256,
                "retained source outside tenant custody",
            )?;
            let start = usize::try_from(batch.batch_index)
                .ok()
                .and_then(|n| n.checked_mul(500))
                .ok_or_else(|| invalid("batch index overflow"))?;
            let end = start
                .checked_add(batch.lines.len())
                .ok_or_else(|| invalid("batch size overflow"))?;
            let parts = self
                .source
                .identities
                .get(start..end)
                .ok_or_else(|| invalid("missing batch identity inputs"))?;
            require(
                batch.page_acknowledged == (end == self.source.identities.len()),
                "incomplete source page",
            )?;
            require(
                self.source.custody_sha256 == batch.custody_sha256,
                "source facts belong to a different custody receipt",
            )?;
            cmd.payload["verifiedSource"] = json!({"documentId":self.source.document_id,"custodySha256":batch.custody_sha256,
                "period":self.source.period,"payoutDueOn":self.source.payout_due_on,"identities":parts,
                "previousNextCursor":self.source.previous_next_cursor,"retentionCode":self.source.retention_code});
            cmd.payload["sourceSignature"] = json!(hex::encode(
                self.signer
                    .sign(&signed_bytes(ctx, &cmd.idempotency_key, &cmd.payload)?)
                    .to_bytes()
            ));
            let mut request = ctx.clone();
            request.correlation_id = aifina_core::CommandReceiptId::generate();
            self.writer.dispatch(&request, cmd).await
        })
    }
}
