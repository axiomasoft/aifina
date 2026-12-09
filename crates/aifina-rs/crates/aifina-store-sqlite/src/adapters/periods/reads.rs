//! SQLite semantic read views for tax period locks, amendment deltas, VAT registers, and lot lineage.
use super::db_err;
use aifina_core::{CurrencyCode, DocumentId, Money, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::adapters::{
    journal_queries::{VatRegisterAccess, VatRegisterFilter},
    settlement_queries::{CreatedCursor, PageSize, trim_page},
};
use aifina_ports::QueryPage;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashMap;

macro_rules! vat_register_sql {
    ($($name:ident = $tail:literal;)*) => {$(
        const $name: &str = concat!(
            include_str!("../../../sql/periods/queries/vat_register_head.sql"),
            include_str!(concat!("../../../sql/periods/queries/", $tail)),
            include_str!("../../../sql/periods/queries/vat_register_foot.sql"),
        );
    )*};
}

// One static statement per index path (see `VatRegisterAccess`); the binds are identical.
vat_register_sql! {
    VAT_REGISTER_BY_DOCUMENT = "vat_register_by_document.sql";
    VAT_REGISTER_BY_PERIOD = "vat_register_by_period.sql";
    VAT_REGISTER_SCAN = "vat_register_scan.sql";
}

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
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    for (delta_id, link) in link_rows {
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
    f: &VatRegisterFilter,
) -> Result<QueryPage, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Ok(QueryPage {
            data: json!([]),
            next_cursor: None,
        });
    }
    let mut stmt = conn
        .prepare_cached(match f.access() {
            VatRegisterAccess::ByDocument => VAT_REGISTER_BY_DOCUMENT,
            VatRegisterAccess::ByPeriod => VAT_REGISTER_BY_PERIOD,
            VatRegisterAccess::Scan => VAT_REGISTER_SCAN,
        })
        .map_err(db_err)?;
    let (after_ms, after_id) = f
        .cursor
        .as_ref()
        .map_or((CreatedCursor::START.0, CreatedCursor::START.1), |c| {
            (c.created_at_ms(), c.id())
        });
    let rows = stmt
        .query_map(
            params![
                ctx.org_id.as_str(),
                f.document_id.as_ref().map(DocumentId::as_str),
                f.vat_period.as_deref(),
                after_ms,
                after_id,
                f.page_size.map_or(-1, PageSize::fetch_limit),
            ],
            |r| {
                let curr_str: String = r.get(9)?;
                let amt_minor: i64 = r.get(10)?;
                let id: String = r.get(0)?;
                let created_at_ms: i64 = r.get(20)?;
                Ok((
                    curr_str,
                    amt_minor,
                    created_at_ms,
                    json!({
                        "id": id,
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
            },
        )
        .map_err(db_err)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(db_err)?;
    let mut out = Vec::with_capacity(rows.len());
    for (curr_str, amt_minor, created_at_ms, mut obj) in rows {
        let curr = CurrencyCode::parse(&curr_str).map_err(db_err)?;
        let amt = Money::new(amt_minor, curr).map_err(db_err)?;
        obj["vatAmount"] = serde_json::to_value(amt).map_err(db_err)?;
        let id = obj["id"].as_str().unwrap_or_default();
        let cursor = CreatedCursor::new(created_at_ms, PrefixedUlid::parse(id).map_err(db_err)?);
        out.push((cursor, obj));
    }
    let next_cursor = trim_page(&mut out, f.page_size, |(cursor, _)| cursor.clone());
    Ok(QueryPage {
        data: Value::Array(out.into_iter().map(|(_, row)| row).collect()),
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
