//! Persistence of amendment deltas, snapshot links, buyer consent, VAT register and lot lineage.
use super::{db_err, sql_error};
use aifina_core::{BusinessDate, DocumentId, PrefixedUlid, ProblemDetails, QtyMicro, TenantCtx};
use aifina_ledger::domain::periods::{
    statutory_policy::AmendedTaxDeltaRecord,
    vat_lineage_types::{
        BuyerConsentRecord, LotLineageGraph, LotLineageRecord, LotRetainedSink, OwnedLotTransfer,
        VatRegisterRecord,
    },
};

pub(super) async fn record_tax_amended_delta(
    conn: &mut sqlx::PgConnection,
    delta: &AmendedTaxDeltaRecord,
) -> Result<(), ProblemDetails> {
    sqlx::query(include_str!(
        "../../../sql/periods/queries/record_amended_delta.sql"
    ))
    .bind(delta.id.as_str())
    .bind(delta.source_document_id.as_str())
    .bind(delta.source_entry_id.as_str())
    .bind(i64::from(delta.err_fiscal_year))
    .bind(&delta.detected_posting_period)
    .bind(&delta.tax_code)
    .bind(delta.base_delta.currency.as_str())
    .bind(delta.base_delta.minor)
    .bind(delta.err_year_rate.num())
    .bind(delta.err_year_rate.den())
    .bind(delta.err_year_tax_rate_bps)
    .bind(delta.tax_delta.minor)
    .bind(delta.retro_bfo_restatement_year.map(i64::from))
    .bind(&delta.pack_sha256)
    .bind(&delta.rule_snapshot_hash)
    .bind(delta.created_at_ms)
    .bind(i64::from(delta.source_line_no))
    .execute(conn)
    .await
    .map_err(sql_error)?;
    Ok(())
}

pub(super) async fn link_amended_delta_snapshot(
    conn: &mut sqlx::PgConnection,
    link_id: &PrefixedUlid,
    amended_delta_id: &PrefixedUlid,
    filing_unit_id: &PrefixedUlid,
    pack_sha256: &str,
    rule_snapshot_hash: &str,
    linked_at_ms: i64,
) -> Result<(), ProblemDetails> {
    sqlx::query(include_str!(
        "../../../sql/periods/queries/link_amended_snapshot.sql"
    ))
    .bind(link_id.as_str())
    .bind(amended_delta_id.as_str())
    .bind(filing_unit_id.as_str())
    .bind(pack_sha256)
    .bind(rule_snapshot_hash)
    .bind(linked_at_ms)
    .execute(conn)
    .await
    .map_err(sql_error)?;
    Ok(())
}

pub(super) async fn record_buyer_consent(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    consent: &BuyerConsentRecord,
) -> Result<(), ProblemDetails> {
    sqlx::query(include_str!(
        "../../../sql/periods/queries/insert_buyer_consent.sql"
    ))
    .bind(ctx.org_id.as_str())
    .bind(consent.id.as_str())
    .bind(consent.original_document_id.as_str())
    .bind(consent.adjustment_document_id.as_str())
    .bind(consent.party_id.as_str())
    .bind(consent.consent_date.to_string())
    .bind(&consent.evidence_ref)
    .bind(consent.created_at_ms)
    .execute(conn)
    .await
    .map_err(sql_error)?;
    Ok(())
}

pub(super) async fn load_buyer_consent(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    original_doc_id: &DocumentId,
    adjustment_doc_id: &DocumentId,
) -> Result<Option<(PrefixedUlid, BusinessDate)>, ProblemDetails> {
    let row: Option<(String, String)> = sqlx::query_as(include_str!(
        "../../../sql/periods/queries/read_buyer_consent.sql"
    ))
    .bind(ctx.org_id.as_str())
    .bind(original_doc_id.as_str())
    .bind(adjustment_doc_id.as_str())
    .fetch_optional(conn)
    .await
    .map_err(sql_error)?;
    row.map(|(id, date)| {
        Ok((
            PrefixedUlid::parse(&id).map_err(db_err)?,
            BusinessDate::parse(&date).map_err(db_err)?,
        ))
    })
    .transpose()
}

pub(super) async fn record_vat_registration(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    rec: &VatRegisterRecord,
) -> Result<(), ProblemDetails> {
    sqlx::query(include_str!(
        "../../../sql/periods/queries/insert_vat_register.sql"
    ))
    .bind(ctx.org_id.as_str())
    .bind(rec.id.as_str())
    .bind(rec.source_document_id.as_str())
    .bind(rec.original_entry_id.as_ref().map(|x| x.as_str()))
    .bind(rec.source_entry_id.as_ref().map(|x| x.as_str()))
    .bind(rec.adjustment_kind.as_str())
    .bind(rec.entry_role.as_str())
    .bind(rec.party_role.as_str())
    .bind(&rec.vat_period)
    .bind(rec.vat_sheet_kind.as_str())
    .bind(rec.vat_amount.currency.as_str())
    .bind(rec.vat_amount.minor)
    .bind(rec.tax_point_date_override.map(|d| d.to_string()))
    .bind(rec.applied_rate.num())
    .bind(rec.applied_rate.den())
    .bind(rec.applied_rule_version_id.as_str())
    .bind(rec.buyer_consent_id.as_ref().map(|x| x.as_str()))
    .bind(rec.cancels_register_entry_id.as_ref().map(|x| x.as_str()))
    .bind(rec.snapshot_filing_unit_id.as_ref().map(|x| x.as_str()))
    .bind(&rec.pack_sha256)
    .bind(&rec.rule_snapshot_hash)
    .bind(rec.created_at_ms)
    .execute(conn)
    .await
    .map_err(sql_error)?;
    Ok(())
}

pub(super) async fn record_lot_lineage_edge(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    edge: &LotLineageRecord,
) -> Result<(), ProblemDetails> {
    sqlx::query(include_str!(
        "../../../sql/periods/queries/insert_lot_edge.sql"
    ))
    .bind(ctx.org_id.as_str())
    .bind(edge.id.as_str())
    .bind(edge.lot_id.as_str())
    .bind(&edge.edge_kind)
    .bind(&edge.from_node)
    .bind(&edge.to_node)
    .bind(edge.quantity.raw())
    .bind(edge.account_code.as_deref())
    .bind(edge.mgmt_account_code.as_deref())
    .bind(edge.target_economic_date.map(|d| d.to_string()))
    .bind(edge.source_entry_id.as_ref().map(|x| x.as_str()))
    .bind(edge.created_at_ms)
    .execute(conn)
    .await
    .map_err(sql_error)?;
    Ok(())
}

pub(super) async fn read_lot_lineage(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    lot_id: &PrefixedUlid,
) -> Result<LotLineageGraph, ProblemDetails> {
    type Row = (
        String,
        String,
        String,
        i64,
        Option<String>,
        Option<String>,
        Option<String>,
    );
    let rows: Vec<Row> = sqlx::query_as(include_str!(
        "../../../sql/periods/queries/read_lot_lineage.sql"
    ))
    .bind(ctx.org_id.as_str())
    .bind(lot_id.as_str())
    .fetch_all(conn)
    .await
    .map_err(sql_error)?;
    let mut root: Option<(String, QtyMicro)> = None;
    let mut transfers = Vec::new();
    let mut retained = Vec::new();
    for (kind, from, to, qty, acc, mgmt_acc, econ) in rows {
        match kind.as_str() {
            "initial" => root = Some((from, QtyMicro(qty))),
            "transfer" => transfers.push(OwnedLotTransfer {
                from,
                to,
                quantity: QtyMicro(qty),
            }),
            "retained" => retained.push(LotRetainedSink {
                node_key: from,
                account_code: acc.ok_or_else(|| db_err("missing sink account_code"))?,
                mgmt_account_code: mgmt_acc
                    .ok_or_else(|| db_err("missing sink mgmt_account_code"))?,
                target_economic_date: BusinessDate::parse(
                    &econ.ok_or_else(|| db_err("missing sink target_economic_date"))?,
                )
                .map_err(db_err)?,
                quantity: QtyMicro(qty),
            }),
            other => return Err(db_err(format!("unexpected lot edge kind `{other}`"))),
        }
    }
    let (root_node, initial_qty) = root.ok_or_else(|| {
        ProblemDetails::from_code(
            "aifina.ledger.missing_lot_lineage",
            format!("no persisted lot lineage for {lot_id}"),
        )
        .with_status(422)
    })?;
    Ok(LotLineageGraph {
        lot_id: lot_id.clone(),
        root_node,
        initial_qty,
        transfers,
        retained,
    })
}
