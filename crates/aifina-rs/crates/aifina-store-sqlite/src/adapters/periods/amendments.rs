//! SQLite persistence for amendment deltas, snapshot links, buyer consent, VAT register and lot lineage.
use super::{admission::prepare_permission, db_err};
use aifina_core::{BusinessDate, DocumentId, PrefixedUlid, ProblemDetails, QtyMicro, TenantCtx};
use aifina_ledger::domain::periods::{
    statutory_policy::AmendedTaxDeltaRecord,
    vat_lineage_types::{
        BuyerConsentRecord, LotLineageGraph, LotLineageRecord, LotRetainedSink, OwnedLotTransfer,
        VatRegisterRecord,
    },
};
use rusqlite::{Connection, OptionalExtension, params};

pub(super) fn record_tax_amended_delta(
    conn: &Connection,
    ctx: &TenantCtx,
    delta: &AmendedTaxDeltaRecord,
) -> Result<(), ProblemDetails> {
    let mut stmt = prepare_permission(
        conn,
        include_str!("../../../sql/periods/queries/insert_amended_delta.sql"),
    )
    .map_err(db_err)?;
    stmt.execute(params![
        ctx.org_id.as_str(),
        delta.id.as_str(),
        delta.source_document_id.as_str(),
        delta.source_entry_id.as_str(),
        i64::from(delta.err_fiscal_year),
        &delta.detected_posting_period,
        &delta.tax_code,
        delta.base_delta.currency.as_str(),
        delta.base_delta.minor,
        delta.err_year_rate.num(),
        delta.err_year_rate.den(),
        delta.err_year_tax_rate_bps,
        delta.tax_delta.minor,
        delta.retro_bfo_restatement_year.map(i64::from),
        &delta.pack_sha256,
        &delta.rule_snapshot_hash,
        delta.created_at_ms,
        i64::from(delta.source_line_no)
    ])
    .map_err(db_err)?;
    Ok(())
}

pub(super) struct SnapshotLinkInput<'a> {
    pub link_id: &'a PrefixedUlid,
    pub amended_delta_id: &'a PrefixedUlid,
    pub filing_unit_id: &'a PrefixedUlid,
    pub pack_sha256: &'a str,
    pub rule_snapshot_hash: &'a str,
    pub linked_at_ms: i64,
}

pub(super) fn link_amended_delta_snapshot(
    conn: &Connection,
    ctx: &TenantCtx,
    input: SnapshotLinkInput<'_>,
) -> Result<(), ProblemDetails> {
    let mut stmt = prepare_permission(
        conn,
        include_str!("../../../sql/periods/queries/insert_snapshot_link.sql"),
    )
    .map_err(db_err)?;
    stmt.execute(params![
        ctx.org_id.as_str(),
        input.link_id.as_str(),
        input.amended_delta_id.as_str(),
        input.filing_unit_id.as_str(),
        input.pack_sha256,
        input.rule_snapshot_hash,
        input.linked_at_ms
    ])
    .map_err(db_err)?;
    Ok(())
}

pub(super) fn record_buyer_consent(
    conn: &Connection,
    ctx: &TenantCtx,
    consent: &BuyerConsentRecord,
) -> Result<(), ProblemDetails> {
    conn.execute(
        include_str!("../../../sql/periods/queries/insert_buyer_consent.sql"),
        params![
            ctx.org_id.as_str(),
            consent.id.as_str(),
            consent.original_document_id.as_str(),
            consent.adjustment_document_id.as_str(),
            consent.party_id.as_str(),
            consent.consent_date.to_string(),
            &consent.evidence_ref,
            consent.created_at_ms
        ],
    )
    .map_err(db_err)?;
    Ok(())
}

pub(super) fn load_buyer_consent(
    conn: &Connection,
    ctx: &TenantCtx,
    original_doc_id: &DocumentId,
    adjustment_doc_id: &DocumentId,
) -> Result<Option<(PrefixedUlid, BusinessDate)>, ProblemDetails> {
    let row: Option<(String, String)> = conn
        .query_row(
            include_str!("../../../sql/periods/queries/read_buyer_consent.sql"),
            params![
                ctx.org_id.as_str(),
                original_doc_id.as_str(),
                adjustment_doc_id.as_str()
            ],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(db_err)?;
    row.map(|(id, date)| {
        Ok((
            PrefixedUlid::parse(&id).map_err(db_err)?,
            BusinessDate::parse(&date).map_err(db_err)?,
        ))
    })
    .transpose()
}

pub(super) fn record_vat_registration(
    conn: &Connection,
    ctx: &TenantCtx,
    rec: &VatRegisterRecord,
) -> Result<(), ProblemDetails> {
    conn.execute(
        include_str!("../../../sql/periods/queries/insert_vat_register.sql"),
        params![
            ctx.org_id.as_str(),
            rec.id.as_str(),
            rec.source_document_id.as_str(),
            rec.original_entry_id.as_ref().map(|x| x.as_str()),
            rec.source_entry_id.as_ref().map(|x| x.as_str()),
            rec.adjustment_kind.as_str(),
            rec.entry_role.as_str(),
            rec.party_role.as_str(),
            &rec.vat_period,
            rec.vat_sheet_kind.as_str(),
            rec.vat_amount.currency.as_str(),
            rec.vat_amount.minor,
            rec.tax_point_date_override.map(|d| d.to_string()),
            rec.applied_rate.num(),
            rec.applied_rate.den(),
            rec.applied_rule_version_id.as_str(),
            rec.buyer_consent_id.as_ref().map(|x| x.as_str()),
            rec.cancels_register_entry_id.as_ref().map(|x| x.as_str()),
            rec.snapshot_filing_unit_id.as_ref().map(|x| x.as_str()),
            &rec.pack_sha256,
            &rec.rule_snapshot_hash,
            rec.created_at_ms
        ],
    )
    .map_err(db_err)?;
    Ok(())
}

pub(super) fn record_lot_lineage_edge(
    conn: &Connection,
    ctx: &TenantCtx,
    edge: &LotLineageRecord,
) -> Result<(), ProblemDetails> {
    conn.execute(
        include_str!("../../../sql/periods/queries/insert_lot_edge.sql"),
        params![
            ctx.org_id.as_str(),
            edge.id.as_str(),
            edge.lot_id.as_str(),
            &edge.edge_kind,
            &edge.from_node,
            &edge.to_node,
            edge.quantity.raw(),
            edge.account_code.as_deref(),
            edge.mgmt_account_code.as_deref(),
            edge.target_economic_date.map(|d| d.to_string()),
            edge.source_entry_id.as_ref().map(|x| x.as_str()),
            edge.created_at_ms
        ],
    )
    .map_err(db_err)?;
    Ok(())
}

pub(super) fn read_lot_lineage(
    conn: &Connection,
    ctx: &TenantCtx,
    lot_id: &PrefixedUlid,
) -> Result<LotLineageGraph, ProblemDetails> {
    let mut stmt = conn
        .prepare(include_str!(
            "../../../sql/periods/queries/read_lot_lineage.sql"
        ))
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![ctx.org_id.as_str(), lot_id.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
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
