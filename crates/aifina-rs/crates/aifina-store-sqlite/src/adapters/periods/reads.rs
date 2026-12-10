//! SQLite semantic read views for tax period locks, amendment deltas, VAT registers, and lot lineage.
use super::db_err;
use aifina_core::{CurrencyCode, DocumentId, Money, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::adapters::{
    journal_queries::{VatRegisterAccess, VatRegisterFilter},
    settlement_queries::{CreatedCursor, PageSize, page_boundary},
};
use aifina_ports::QueryPage;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;

pub(crate) fn read_tax_period(
    conn: &Connection,
    ctx: &TenantCtx,
    regime: &str,
    period: &str,
) -> Result<Value, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Ok(Value::Null);
    }
    let row = conn
        .query_row(
            include_str!("../../../sql/periods/queries/read_tax_lock.sql"),
            params![ctx.org_id.as_str(), regime, period],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Option<String>>(2)?,
                    r.get::<_, Option<String>>(3)?,
                    r.get::<_, Option<String>>(4)?,
                ))
            },
        )
        .optional()
        .map_err(db_err)?;
    Ok(
        row.map_or(Value::Null, |(status, epoch, filing, pack, rule)| {
            json!({
                "taxRegime": regime,
                "periodId": period,
                "lockStatus": status,
                "lockEpoch": epoch,
                "filingUnitId": filing,
                "packSha256": pack,
                "ruleSnapshotHash": rule,
            })
        }),
    )
}

pub(crate) fn read_amended_deltas(
    conn: &Connection,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
) -> Result<Value, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Ok(json!([]));
    }
    let mut stmt = conn
        .prepare_cached(include_str!(
            "../../../sql/periods/queries/read_amended_deltas.sql"
        ))
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![ctx.org_id.as_str(), doc_id.as_str()], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, i64>(8)?,
                r.get::<_, i64>(9)?,
                r.get::<_, i64>(10)?,
                r.get::<_, i64>(11)?,
                r.get::<_, String>(12)?,
                r.get::<_, Option<i64>>(13)?,
                r.get::<_, String>(14)?,
                r.get::<_, String>(15)?,
                r.get::<_, i64>(16)?,
            ))
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    if rows.is_empty() {
        return Ok(json!([]));
    }
    // One query for the links of every delta of the document, instead of one per delta.
    let mut links_by_delta: HashMap<String, Vec<Value>> = HashMap::new();
    let mut lstmt = conn
        .prepare_cached(include_str!(
            "../../../sql/periods/queries/read_snapshot_links.sql"
        ))
        .map_err(db_err)?;
    let link_rows = lstmt
        .query_map(params![ctx.org_id.as_str(), doc_id.as_str()], |lr| {
            Ok((
                lr.get::<_, String>(1)?,
                json!({
                    "id": lr.get::<_, String>(0)?,
                    "filingUnitId": lr.get::<_, String>(2)?,
                    "packSha256": lr.get::<_, String>(3)?,
                    "ruleSnapshotHash": lr.get::<_, String>(4)?,
                    "linkedAtMs": lr.get::<_, i64>(5)?,
                }),
            ))
        })
        .map_err(db_err)?;
    for link in link_rows {
        let (delta_id, link) = link.map_err(db_err)?;
        links_by_delta.entry(delta_id).or_default().push(link);
    }
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let (
            id,
            sdoc,
            sentry,
            year,
            period,
            tax_code,
            curr_str,
            base_minor,
            r_num,
            r_den,
            r_bps,
            tax_minor,
            status,
            retro_year,
            pack,
            rule,
            source_line_no,
        ) = row;
        let curr = CurrencyCode::parse(&curr_str).map_err(db_err)?;
        let base = Money::new(base_minor, curr).map_err(db_err)?;
        let tax = Money::new(tax_minor, curr).map_err(db_err)?;
        let links = links_by_delta.remove(&id).unwrap_or_default();
        out.push(json!({
            "id": id,
            "sourceDocumentId": sdoc,
            "sourceEntryId": sentry,
            "sourceLineNo": source_line_no,
            "errFiscalYear": year,
            "detectedPostingPeriod": period,
            "taxCode": tax_code,
            "baseDelta": base,
            "errYearRateNum": r_num,
            "errYearRateDen": r_den,
            "errYearTaxRateBps": r_bps,
            "taxDelta": tax,
            "amendedStatus": status,
            "retroBfoRestatementYear": retro_year,
            "packSha256": pack,
            "ruleSnapshotHash": rule,
            "snapshotLinks": links,
        }));
    }
    Ok(Value::Array(out))
}

pub(crate) fn read_vat_register(
    conn: &Connection,
    ctx: &TenantCtx,
    filter: &VatRegisterFilter,
) -> Result<QueryPage, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Ok(QueryPage {
            data: json!([]),
            next_cursor: None,
        });
    }
    let (after_ms, after_id) = filter
        .cursor
        .as_ref()
        .map_or(CreatedCursor::START, |cursor| {
            (cursor.created_at_ms(), cursor.id())
        });
    let org = ctx.org_id.as_str();
    let document = filter.document_id.as_ref().map(DocumentId::as_str);
    let period = filter.vat_period.as_deref();
    let limit = filter.page_size.map_or(-1, PageSize::fetch_limit);
    let (sql, binds) = match filter.access() {
        VatRegisterAccess::ByDocument => (
            include_str!("../../../sql/periods/queries/vat_register_by_document.sql"),
            params![org, after_ms, after_id, limit, document, period],
        ),
        VatRegisterAccess::ByPeriod => (
            include_str!("../../../sql/periods/queries/vat_register_by_period.sql"),
            params![org, after_ms, after_id, limit, period],
        ),
        VatRegisterAccess::Scan => (
            include_str!("../../../sql/periods/queries/vat_register_scan.sql"),
            params![org, after_ms, after_id, limit],
        ),
    };
    let mut stmt = conn.prepare_cached(sql).map_err(db_err)?;
    let mut rows = stmt
        .query_map(binds, |r| {
            let curr_str: String = r.get(9)?;
            let amt_minor: i64 = r.get(10)?;
            let id: String = r.get(0)?;
            let created_at_ms: i64 = r.get(20)?;
            Ok((
                curr_str,
                amt_minor,
                created_at_ms,
                id,
                json!({
                    "sourceDocumentId": r.get::<_, String>(1)?,
                    "originalEntryId": r.get::<_, Option<String>>(2)?,
                    "sourceEntryId": r.get::<_, Option<String>>(3)?,
                    "adjustmentKind": r.get::<_, String>(4)?,
                    "entryRole": r.get::<_, String>(5)?,
                    "partyRole": r.get::<_, String>(6)?,
                    "vatPeriod": r.get::<_, String>(7)?,
                    "vatSheetKind": r.get::<_, String>(8)?,
                    "taxPointDateOverride": r.get::<_, Option<String>>(11)?,
                    "appliedRateNum": r.get::<_, i64>(12)?,
                    "appliedRateDen": r.get::<_, i64>(13)?,
                    "appliedRuleVersionId": r.get::<_, String>(14)?,
                    "buyerConsentId": r.get::<_, Option<String>>(15)?,
                    "cancelsRegisterEntryId": r.get::<_, Option<String>>(16)?,
                    "snapshotFilingUnitId": r.get::<_, Option<String>>(17)?,
                    "packSha256": r.get::<_, String>(18)?,
                    "ruleSnapshotHash": r.get::<_, String>(19)?,
                }),
            ))
        })
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    let next_cursor = page_boundary(&mut rows, filter.page_size)
        .map(|(_, _, ms, id, _)| {
            PrefixedUlid::parse(id).map(|id| String::from(CreatedCursor::new(*ms, id)))
        })
        .transpose()
        .map_err(db_err)?;
    let mut out = Vec::with_capacity(rows.len());
    for (curr_str, amt_minor, _, id, mut obj) in rows {
        let curr = CurrencyCode::parse(&curr_str).map_err(db_err)?;
        let amt = Money::new(amt_minor, curr).map_err(db_err)?;
        obj["vatAmount"] = serde_json::to_value(amt).map_err(db_err)?;
        obj["id"] = id.into();
        out.push(obj);
    }
    Ok(QueryPage {
        data: Value::Array(out),
        next_cursor,
    })
}

pub(crate) fn read_lot_lineage_view(
    conn: &Connection,
    ctx: &TenantCtx,
    lot_id: &PrefixedUlid,
) -> Result<Value, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Ok(Value::Null);
    }
    let graph = super::amendments::read_lot_lineage(conn, ctx, lot_id)?;
    serde_json::to_value(graph).map_err(db_err)
}

#[cfg(test)]
mod tests {
    use rusqlite::{Connection, Result, params};

    #[test]
    fn vat_quarter_cursor_seeks_in_period_index_without_sorting() -> Result<()> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(include_str!(
            "../../../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"
        ))?;
        let mut stmt = conn.prepare(concat!(
            "EXPLAIN QUERY PLAN ",
            include_str!("../../../sql/periods/queries/vat_register_by_period.sql")
        ))?;
        let plan = stmt
            .query_map(params!["org", 100, "id", 2, "2026-Q1"], |r| {
                r.get::<_, String>(3)
            })?
            .collect::<Result<Vec<_>>>()?
            .join("\n");
        assert!(
            plan.contains("fin_vat_register_period_idx") && plan.contains("(created_at_ms,id)>"),
            "{plan}"
        );
        assert!(!plan.contains("TEMP B-TREE"), "{plan}");
        Ok(())
    }
}
