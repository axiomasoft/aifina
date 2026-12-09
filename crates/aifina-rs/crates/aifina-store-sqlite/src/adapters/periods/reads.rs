//! SQLite semantic read views for tax period locks, amendment deltas, VAT registers, and lot lineage.
use super::db_err;
use aifina_core::{CurrencyCode, DocumentId, Money, PrefixedUlid, ProblemDetails, TenantCtx};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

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
        let mut lstmt = conn
            .prepare_cached(include_str!(
                "../../../sql/periods/queries/read_snapshot_links.sql"
            ))
            .map_err(db_err)?;
        let links = lstmt
            .query_map(params![ctx.org_id.as_str(), &id], |lr| {
                Ok(json!({
                    "id": lr.get::<_, String>(0)?,
                    "filingUnitId": lr.get::<_, String>(2)?,
                    "packSha256": lr.get::<_, String>(3)?,
                    "ruleSnapshotHash": lr.get::<_, String>(4)?,
                    "linkedAtMs": lr.get::<_, i64>(5)?,
                }))
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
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
    doc_id: Option<&DocumentId>,
    vat_period: Option<&str>,
) -> Result<Value, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Ok(json!([]));
    }
    let mut stmt = conn
        .prepare_cached(include_str!(
            "../../../sql/periods/queries/read_vat_register.sql"
        ))
        .map_err(db_err)?;
    let rows = stmt
        .query_map(
            params![ctx.org_id.as_str(), doc_id.map(|d| d.as_str()), vat_period],
            |r| {
                let curr_str: String = r.get(9)?;
                let amt_minor: i64 = r.get(10)?;
                Ok((
                    curr_str,
                    amt_minor,
                    json!({
                        "id": r.get::<_, String>(0)?,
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
    for (curr_str, amt_minor, mut obj) in rows {
        let curr = CurrencyCode::parse(&curr_str).map_err(db_err)?;
        let amt = Money::new(amt_minor, curr).map_err(db_err)?;
        obj["vatAmount"] = serde_json::to_value(amt).map_err(db_err)?;
        out.push(obj);
    }
    Ok(Value::Array(out))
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
