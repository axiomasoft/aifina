//! Semantic read views for tax period locks, amendment deltas, VAT registers, and lot lineage.
use super::{db_err, sql_error};
use aifina_core::{CurrencyCode, DocumentId, Money, PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::adapters::{
    journal_queries::{VatRegisterAccess, VatRegisterFilter},
    settlement_queries::{CreatedCursor, PageSize, trim_page},
};
use aifina_ports::QueryPage;
use serde_json::{Value, json};
use sqlx::Row;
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
    // One query for the links of every delta of the document, instead of one per delta.
    let links: Vec<(String, String, String, String, String, i64)> = sqlx::query_as(include_str!(
        "../../../sql/periods/queries/read_snapshot_links.sql"
    ))
    .bind(ctx.org_id.as_str())
    .bind(doc_id.as_str())
    .fetch_all(&mut *conn)
    .await
    .map_err(sql_error)?;
    let mut links_by_delta: HashMap<String, Vec<Value>> = HashMap::new();
    for (lid, delta_id, fu, pk, rl, ts) in links {
        links_by_delta.entry(delta_id).or_default().push(
            json!({"id": lid, "filingUnitId": fu, "packSha256": pk, "ruleSnapshotHash": rl, "linkedAtMs": ts}),
        );
    }
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let id: String = r.try_get(0).map_err(db_err)?;
        let curr =
            CurrencyCode::parse(&r.try_get::<String, _>(6).map_err(db_err)?).map_err(db_err)?;
        let base = Money::new(r.try_get(7).map_err(db_err)?, curr).map_err(db_err)?;
        let tax = Money::new(r.try_get(11).map_err(db_err)?, curr).map_err(db_err)?;
        let snapshot_links = links_by_delta.remove(&id).unwrap_or_default();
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
    f: &VatRegisterFilter,
) -> Result<QueryPage, ProblemDetails> {
    if ctx.visible_direction_ids != "*" {
        return Ok(QueryPage {
            data: json!([]),
            next_cursor: None,
        });
    }
    let sql = match f.access() {
        VatRegisterAccess::ByDocument => VAT_REGISTER_BY_DOCUMENT,
        VatRegisterAccess::ByPeriod => VAT_REGISTER_BY_PERIOD,
        VatRegisterAccess::Scan => VAT_REGISTER_SCAN,
    };
    let (after_ms, after_id) = f.cursor.as_ref().map_or_else(
        || (CreatedCursor::START.0, CreatedCursor::START.1.to_owned()),
        |c| (c.created_at_ms(), c.id().to_owned()),
    );
    let rows = sqlx::query(sql)
        .bind(ctx.org_id.as_str())
        .bind(f.document_id.as_ref().map(DocumentId::as_str))
        .bind(f.vat_period.as_deref())
        .bind(after_ms)
        .bind(after_id)
        .bind(f.page_size.map(PageSize::fetch_limit))
        .fetch_all(conn)
        .await
        .map_err(sql_error)?;
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let curr =
            CurrencyCode::parse(&r.try_get::<String, _>(9).map_err(db_err)?).map_err(db_err)?;
        let amt = Money::new(r.try_get(10).map_err(db_err)?, curr).map_err(db_err)?;
        let id: String = r.try_get(0).map_err(db_err)?;
        let cursor = CreatedCursor::new(
            r.try_get(20).map_err(db_err)?,
            PrefixedUlid::parse(&id).map_err(db_err)?,
        );
        out.push((
            cursor,
            json!({
                "id": id,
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
            }),
        ));
    }
    let next_cursor = trim_page(&mut out, f.page_size, |(cursor, _)| cursor.clone());
    Ok(QueryPage {
        data: Value::Array(out.into_iter().map(|(_, row)| row).collect()),
        next_cursor,
    })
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
