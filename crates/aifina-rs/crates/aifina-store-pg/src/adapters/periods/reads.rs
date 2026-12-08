//! Semantic read views for tax period locks, amendment deltas, VAT registers, and lot lineage.
use super::{db_err, sql_error};
use aifina_core::{CurrencyCode, DocumentId, Money, PrefixedUlid, ProblemDetails, TenantCtx};
use serde_json::{Value, json};
use sqlx::Row;

pub(crate) async fn read_tax_period(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    regime: &str,
    period: &str,
) -> Result<Value, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Ok(Value::Null);
    }
    type LockRow = (String, i64, Option<String>, Option<String>, Option<String>);
    let row: Option<LockRow> = sqlx::query_as(include_str!(
        "../../../sql/periods/queries/read_tax_lock.sql"
    ))
    .bind(ctx.org_id.as_str())
    .bind(regime)
    .bind(period)
    .fetch_optional(conn)
    .await
    .map_err(sql_error)?;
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

pub(crate) async fn read_amended_deltas(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    doc_id: &DocumentId,
) -> Result<Value, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Ok(json!([]));
    }
    let rows = sqlx::query(include_str!(
        "../../../sql/periods/queries/read_amended_deltas.sql"
    ))
    .bind(ctx.org_id.as_str())
    .bind(doc_id.as_str())
    .fetch_all(&mut *conn)
    .await
    .map_err(sql_error)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let id: String = r.try_get(0).map_err(db_err)?;
        let curr =
            CurrencyCode::parse(&r.try_get::<String, _>(6).map_err(db_err)?).map_err(db_err)?;
        let base = Money::new(r.try_get(7).map_err(db_err)?, curr).map_err(db_err)?;
        let tax = Money::new(r.try_get(11).map_err(db_err)?, curr).map_err(db_err)?;
        let links: Vec<(String, String, String, String, String, i64)> = sqlx::query_as(
            include_str!("../../../sql/periods/queries/read_snapshot_links.sql"),
        )
        .bind(ctx.org_id.as_str())
        .bind(&id)
        .fetch_all(&mut *conn)
        .await
        .map_err(sql_error)?;
        let snapshot_links: Vec<Value> = links
            .into_iter()
            .map(|(lid, _, fu, pk, rl, ts)| {
                json!({"id": lid, "filingUnitId": fu, "packSha256": pk, "ruleSnapshotHash": rl, "linkedAtMs": ts})
            })
            .collect();
        out.push(json!({
            "id": id,
            "sourceDocumentId": r.try_get::<String, _>(1).map_err(db_err)?,
            "sourceEntryId": r.try_get::<String, _>(2).map_err(db_err)?,
            "sourceLineNo": r.try_get::<i64, _>(16).map_err(db_err)?,
            "errFiscalYear": r.try_get::<i64, _>(3).map_err(db_err)?,
            "detectedPostingPeriod": r.try_get::<String, _>(4).map_err(db_err)?,
            "taxCode": r.try_get::<String, _>(5).map_err(db_err)?,
            "baseDelta": base,
            "errYearRateNum": r.try_get::<i64, _>(8).map_err(db_err)?,
            "errYearRateDen": r.try_get::<i64, _>(9).map_err(db_err)?,
            "errYearTaxRateBps": r.try_get::<i64, _>(10).map_err(db_err)?,
            "taxDelta": tax,
            "amendedStatus": r.try_get::<String, _>(12).map_err(db_err)?,
            "retroBfoRestatementYear": r.try_get::<Option<i64>, _>(13).map_err(db_err)?,
            "packSha256": r.try_get::<String, _>(14).map_err(db_err)?,
            "ruleSnapshotHash": r.try_get::<String, _>(15).map_err(db_err)?,
            "snapshotLinks": snapshot_links,
        }));
    }
    Ok(Value::Array(out))
}

pub(crate) async fn read_vat_register(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    doc_id: Option<&DocumentId>,
    vat_period: Option<&str>,
) -> Result<Value, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Ok(json!([]));
    }
    let rows = sqlx::query(include_str!(
        "../../../sql/periods/queries/read_vat_register.sql"
    ))
    .bind(ctx.org_id.as_str())
    .bind(doc_id.map(|d| d.as_str()))
    .bind(vat_period)
    .fetch_all(conn)
    .await
    .map_err(sql_error)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let curr =
            CurrencyCode::parse(&r.try_get::<String, _>(9).map_err(db_err)?).map_err(db_err)?;
        let amt = Money::new(r.try_get(10).map_err(db_err)?, curr).map_err(db_err)?;
        out.push(json!({
            "id": r.try_get::<String, _>(0).map_err(db_err)?,
            "sourceDocumentId": r.try_get::<String, _>(1).map_err(db_err)?,
            "originalEntryId": r.try_get::<Option<String>, _>(2).map_err(db_err)?,
            "sourceEntryId": r.try_get::<Option<String>, _>(3).map_err(db_err)?,
            "adjustmentKind": r.try_get::<String, _>(4).map_err(db_err)?,
            "entryRole": r.try_get::<String, _>(5).map_err(db_err)?,
            "partyRole": r.try_get::<String, _>(6).map_err(db_err)?,
            "vatPeriod": r.try_get::<String, _>(7).map_err(db_err)?,
            "vatSheetKind": r.try_get::<String, _>(8).map_err(db_err)?,
            "vatAmount": amt,
            "taxPointDateOverride": r.try_get::<Option<String>, _>(11).map_err(db_err)?,
            "appliedRateNum": r.try_get::<i64, _>(12).map_err(db_err)?,
            "appliedRateDen": r.try_get::<i64, _>(13).map_err(db_err)?,
            "appliedRuleVersionId": r.try_get::<String, _>(14).map_err(db_err)?,
            "buyerConsentId": r.try_get::<Option<String>, _>(15).map_err(db_err)?,
            "cancelsRegisterEntryId": r.try_get::<Option<String>, _>(16).map_err(db_err)?,
            "snapshotFilingUnitId": r.try_get::<Option<String>, _>(17).map_err(db_err)?,
            "packSha256": r.try_get::<String, _>(18).map_err(db_err)?,
            "ruleSnapshotHash": r.try_get::<String, _>(19).map_err(db_err)?,
        }));
    }
    Ok(Value::Array(out))
}

pub(crate) async fn read_lot_lineage_view(
    conn: &mut sqlx::PgConnection,
    ctx: &TenantCtx,
    lot_id: &PrefixedUlid,
) -> Result<Value, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Ok(Value::Null);
    }
    let graph = super::amendments::read_lot_lineage(conn, ctx, lot_id).await?;
    serde_json::to_value(graph).map_err(db_err)
}
