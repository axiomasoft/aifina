//! PostgreSQL 19 named-column `SemanticQuery` readers for `ru_vat_*` views.

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use serde_json::{Value, json};
use sqlx::{PgConnection, Row};

use super::books::db_err;

fn money_json(minor: i64, ccy: &str) -> Value {
    json!({ "currency": ccy, "minor": minor.to_string() })
}

/// Executes a registered `ru.vat.*` read query on the tenant-scoped PG connection.
pub(super) async fn query(
    conn: &mut PgConnection,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let data = match key {
        "ru.vat.invoice" => query_invoices(conn, org, filters).await?,
        "ru.vat.purchase_book" => query_purchase_book(conn, org, filters).await?,
        "ru.vat.sales_book" => query_sales_book(conn, org, filters).await?,
        "ru.vat.advance_ledger" => query_advance_ledger(conn, org, filters).await?,
        "ru.vat.deduction_cap" => query_deduction_cap(conn, org, filters).await?,
        "ru.vat.separate_prop" => query_separate_prop(conn, org, filters).await?,
        other => {
            return Err(ProblemDetails::from_code(
                "aifina.tax.unknown_view",
                format!("unknown RU VAT view `{other}`"),
            )
            .with_status(404));
        }
    };
    Ok(QueryPage {
        data,
        next_cursor: None,
    })
}

async fn query_invoices(
    conn: &mut PgConnection,
    org: &str,
    f: &Value,
) -> Result<Value, ProblemDetails> {
    let id = f.get("invoiceId").and_then(Value::as_str);
    let rows = sqlx::query(
        "SELECT id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,\
                correction_date,orig_vat_invoice_id,tax_point_date_override,counterparty_id,\
                ip_ogrnip,ip_ogrnip_date,line_5b_advance_sf_jcs,currency_code,\
                net_minor,vat_minor,gross_minor,no_partial_split,created_at_ms \
         FROM public.ru_vat_invoice \
         WHERE org_id=$1 AND ($2::text IS NULL OR id=$2) \
         ORDER BY created_at_ms, id",
    )
    .bind(org)
    .bind(id)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let ccy: String = r.try_get("currency_code").map_err(db_err)?;
            Ok(json!({
                "id": r.try_get::<String, _>("id").map_err(db_err)?,
                "taxEventId": r.try_get::<String, _>("tax_event_id").map_err(db_err)?,
                "direction": r.try_get::<String, _>("direction").map_err(db_err)?,
                "invoiceKind": r.try_get::<String, _>("invoice_kind").map_err(db_err)?,
                "number": r.try_get::<String, _>("number").map_err(db_err)?,
                "invoiceDate": r.try_get::<String, _>("invoice_date").map_err(db_err)?,
                "correctionNo": r.try_get::<i64, _>("correction_no").map_err(db_err)?,
                "correctionDate": r.try_get::<Option<String>, _>("correction_date").map_err(db_err)?,
                "origVatInvoiceId": r.try_get::<Option<String>, _>("orig_vat_invoice_id").map_err(db_err)?,
                "taxPointDateOverride": r.try_get::<Option<String>, _>("tax_point_date_override").map_err(db_err)?,
                "counterpartyId": r.try_get::<String, _>("counterparty_id").map_err(db_err)?,
                "ipOgrnip": r.try_get::<Option<String>, _>("ip_ogrnip").map_err(db_err)?,
                "ipOgrnipDate": r.try_get::<Option<String>, _>("ip_ogrnip_date").map_err(db_err)?,
                "line5bAdvanceSfJcs": r.try_get::<String, _>("line_5b_advance_sf_jcs").map_err(db_err)?,
                "net": money_json(r.try_get("net_minor").map_err(db_err)?, &ccy),
                "vat": money_json(r.try_get("vat_minor").map_err(db_err)?, &ccy),
                "gross": money_json(r.try_get("gross_minor").map_err(db_err)?, &ccy),
                "noPartialSplit": r.try_get::<bool, _>("no_partial_split").map_err(db_err)?,
            }))
        })
        .collect::<Result<_, ProblemDetails>>()?;
    Ok(json!({ "invoices": items }))
}

async fn query_purchase_book(
    conn: &mut PgConnection,
    org: &str,
    f: &Value,
) -> Result<Value, ProblemDetails> {
    let period = f.get("vatPeriod").and_then(Value::as_str);
    let fu = f.get("filingUnitId").and_then(Value::as_str);
    let rows = sqlx::query(
        "SELECT id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,\
                col_7a_shipment_sf_ref,seller_party_id,accepted_on_date,currency_code,\
                purchase_gross_minor,deductible_vat_minor,source_entry_id,allocation_key,corrects_row_id \
         FROM public.ru_vat_purchase_book \
         WHERE org_id=$1 AND ($2::text IS NULL OR vat_period=$2) AND ($3::text IS NULL OR filing_unit_id=$3) \
         ORDER BY created_at_ms, id",
    )
    .bind(org).bind(period).bind(fu)
    .fetch_all(&mut *conn).await.map_err(db_err)?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let ccy: String = r.try_get("currency_code").map_err(db_err)?;
            Ok(json!({
                "id": r.try_get::<String, _>("id").map_err(db_err)?,
                "filingUnitId": r.try_get::<String, _>("filing_unit_id").map_err(db_err)?,
                "vatPeriod": r.try_get::<String, _>("vat_period").map_err(db_err)?,
                "sheetKind": r.try_get::<String, _>("sheet_kind").map_err(db_err)?,
                "supplementNo": r.try_get::<i64, _>("supplement_no").map_err(db_err)?,
                "kvoCode": r.try_get::<String, _>("kvo_code").map_err(db_err)?,
                "vatInvoiceId": r.try_get::<String, _>("vat_invoice_id").map_err(db_err)?,
                "col7aShipmentSfRef": r.try_get::<Option<String>, _>("col_7a_shipment_sf_ref").map_err(db_err)?,
                "sellerPartyId": r.try_get::<String, _>("seller_party_id").map_err(db_err)?,
                "acceptedOnDate": r.try_get::<String, _>("accepted_on_date").map_err(db_err)?,
                "purchaseGross": money_json(r.try_get("purchase_gross_minor").map_err(db_err)?, &ccy),
                "deductibleVat": money_json(r.try_get("deductible_vat_minor").map_err(db_err)?, &ccy),
                "sourceEntryId": r.try_get::<String, _>("source_entry_id").map_err(db_err)?,
                "allocationKey": r.try_get::<String, _>("allocation_key").map_err(db_err)?,
                "correctsRowId": r.try_get::<Option<String>, _>("corrects_row_id").map_err(db_err)?,
            }))
        })
        .collect::<Result<_, ProblemDetails>>()?;
    Ok(json!({ "rows": items }))
}

async fn query_sales_book(
    conn: &mut PgConnection,
    org: &str,
    f: &Value,
) -> Result<Value, ProblemDetails> {
    let period = f.get("vatPeriod").and_then(Value::as_str);
    let fu = f.get("filingUnitId").and_then(Value::as_str);
    let rows = sqlx::query(
        "SELECT id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,\
                col_11a_advance_sf_line5b,buyer_party_id,currency_code,sales_gross_minor,\
                base_22_minor,vat_22_minor,base_10_minor,vat_10_minor,base_7_minor,vat_7_minor,\
                base_5_minor,vat_5_minor,base_0_minor,col_14a_pre2026_base_minor,\
                col_17a_pre2026_vat20_minor,source_entry_id,allocation_key,corrects_row_id \
         FROM public.ru_vat_sales_book \
         WHERE org_id=$1 AND ($2::text IS NULL OR vat_period=$2) AND ($3::text IS NULL OR filing_unit_id=$3) \
         ORDER BY created_at_ms, id",
    )
    .bind(org).bind(period).bind(fu)
    .fetch_all(&mut *conn).await.map_err(db_err)?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let ccy: String = r.try_get("currency_code").map_err(db_err)?;
            Ok(json!({
                "id": r.try_get::<String, _>("id").map_err(db_err)?,
                "filingUnitId": r.try_get::<String, _>("filing_unit_id").map_err(db_err)?,
                "vatPeriod": r.try_get::<String, _>("vat_period").map_err(db_err)?,
                "sheetKind": r.try_get::<String, _>("sheet_kind").map_err(db_err)?,
                "supplementNo": r.try_get::<i64, _>("supplement_no").map_err(db_err)?,
                "kvoCode": r.try_get::<String, _>("kvo_code").map_err(db_err)?,
                "vatInvoiceId": r.try_get::<Option<String>, _>("vat_invoice_id").map_err(db_err)?,
                "col11aAdvanceSfLine5b": r.try_get::<Option<String>, _>("col_11a_advance_sf_line5b").map_err(db_err)?,
                "buyerPartyId": r.try_get::<Option<String>, _>("buyer_party_id").map_err(db_err)?,
                "salesGross": money_json(r.try_get("sales_gross_minor").map_err(db_err)?, &ccy),
                "base22": money_json(r.try_get("base_22_minor").map_err(db_err)?, &ccy),
                "vat22": money_json(r.try_get("vat_22_minor").map_err(db_err)?, &ccy),
                "base10": money_json(r.try_get("base_10_minor").map_err(db_err)?, &ccy),
                "vat10": money_json(r.try_get("vat_10_minor").map_err(db_err)?, &ccy),
                "base7": money_json(r.try_get("base_7_minor").map_err(db_err)?, &ccy),
                "vat7": money_json(r.try_get("vat_7_minor").map_err(db_err)?, &ccy),
                "base5": money_json(r.try_get("base_5_minor").map_err(db_err)?, &ccy),
                "vat5": money_json(r.try_get("vat_5_minor").map_err(db_err)?, &ccy),
                "base0": money_json(r.try_get("base_0_minor").map_err(db_err)?, &ccy),
                "col14aPre2026Base": money_json(r.try_get("col_14a_pre2026_base_minor").map_err(db_err)?, &ccy),
                "col17aPre2026Vat20": money_json(r.try_get("col_17a_pre2026_vat20_minor").map_err(db_err)?, &ccy),
                "sourceEntryId": r.try_get::<String, _>("source_entry_id").map_err(db_err)?,
                "allocationKey": r.try_get::<String, _>("allocation_key").map_err(db_err)?,
                "correctsRowId": r.try_get::<Option<String>, _>("corrects_row_id").map_err(db_err)?,
            }))
        })
        .collect::<Result<_, ProblemDetails>>()?;
    Ok(json!({ "rows": items }))
}

async fn query_advance_ledger(
    conn: &mut PgConnection,
    org: &str,
    f: &Value,
) -> Result<Value, ProblemDetails> {
    let party = f.get("partyId").and_then(Value::as_str);
    let kind = f.get("ledgerKind").and_then(Value::as_str);
    let rows = sqlx::query(
        "SELECT id,ledger_kind,vat_invoice_id,open_item_id,party_id,currency_code,\
                orig_vat_minor,open_vat_minor,updated_at_ms \
         FROM public.ru_vat_advance_ledger \
         WHERE org_id=$1 AND ($2::text IS NULL OR party_id=$2) AND ($3::text IS NULL OR ledger_kind=$3) \
         ORDER BY updated_at_ms, id",
    )
    .bind(org).bind(party).bind(kind)
    .fetch_all(&mut *conn).await.map_err(db_err)?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let ccy: String = r.try_get("currency_code").map_err(db_err)?;
            Ok(json!({
                "id": r.try_get::<String, _>("id").map_err(db_err)?,
                "ledgerKind": r.try_get::<String, _>("ledger_kind").map_err(db_err)?,
                "vatInvoiceId": r.try_get::<String, _>("vat_invoice_id").map_err(db_err)?,
                "openItemId": r.try_get::<Option<String>, _>("open_item_id").map_err(db_err)?,
                "partyId": r.try_get::<String, _>("party_id").map_err(db_err)?,
                "origVat": money_json(r.try_get("orig_vat_minor").map_err(db_err)?, &ccy),
                "openVat": money_json(r.try_get("open_vat_minor").map_err(db_err)?, &ccy),
            }))
        })
        .collect::<Result<_, ProblemDetails>>()?;
    Ok(json!({ "rows": items }))
}

async fn query_deduction_cap(
    conn: &mut PgConnection,
    org: &str,
    f: &Value,
) -> Result<Value, ProblemDetails> {
    let inv = f.get("vatInvoiceId").and_then(Value::as_str);
    let rows = sqlx::query(
        "SELECT id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,\
                window_expires_on,no_partial_split,updated_at_ms \
         FROM public.ru_vat_deduction_cap \
         WHERE org_id=$1 AND ($2::text IS NULL OR vat_invoice_id=$2) ORDER BY id",
    )
    .bind(org)
    .bind(inv)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let ccy: String = r.try_get("currency_code").map_err(db_err)?;
            Ok(json!({
                "id": r.try_get::<String, _>("id").map_err(db_err)?,
                "vatInvoiceId": r.try_get::<String, _>("vat_invoice_id").map_err(db_err)?,
                "origVat": money_json(r.try_get("orig_vat_minor").map_err(db_err)?, &ccy),
                "cumDeducted": money_json(r.try_get("cum_deducted_minor").map_err(db_err)?, &ccy),
                "windowExpiresOn": r.try_get::<String, _>("window_expires_on").map_err(db_err)?,
                "noPartialSplit": r.try_get::<bool, _>("no_partial_split").map_err(db_err)?,
            }))
        })
        .collect::<Result<_, ProblemDetails>>()?;
    Ok(json!({ "rows": items }))
}

async fn query_separate_prop(
    conn: &mut PgConnection,
    org: &str,
    f: &Value,
) -> Result<Value, ProblemDetails> {
    let period = f.get("vatPeriod").and_then(Value::as_str);
    let rows = sqlx::query(
        "SELECT id,vat_period,stage_6v_snap_id,currency_code,exp_total_minor,exp_exempt_minor,\
                ratio_exempt_ppm,is_within_5pct_barrier,deductible_share_nano,pool_19_total_minor,\
                vat_deducted_minor,vat_to_cost_minor,adjustment_entry_id,created_at_ms \
         FROM public.ru_vat_separate_prop \
         WHERE org_id=$1 AND ($2::text IS NULL OR vat_period=$2) \
         ORDER BY created_at_ms, id",
    )
    .bind(org)
    .bind(period)
    .fetch_all(&mut *conn)
    .await
    .map_err(db_err)?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| {
            let ccy: String = r.try_get("currency_code").map_err(db_err)?;
            Ok(json!({
                "id": r.try_get::<String, _>("id").map_err(db_err)?,
                "vatPeriod": r.try_get::<String, _>("vat_period").map_err(db_err)?,
                "stage6vSnapId": r.try_get::<Option<String>, _>("stage_6v_snap_id").map_err(db_err)?,
                "expTotal": money_json(r.try_get("exp_total_minor").map_err(db_err)?, &ccy),
                "expExempt": money_json(r.try_get("exp_exempt_minor").map_err(db_err)?, &ccy),
                "ratioExemptPpm": r.try_get::<i64, _>("ratio_exempt_ppm").map_err(db_err)?,
                "isWithin5pctBarrier": r.try_get::<bool, _>("is_within_5pct_barrier").map_err(db_err)?,
                "deductibleShareNano": r.try_get::<i64, _>("deductible_share_nano").map_err(db_err)?,
                "pool19Total": money_json(r.try_get("pool_19_total_minor").map_err(db_err)?, &ccy),
                "vatDeducted": money_json(r.try_get("vat_deducted_minor").map_err(db_err)?, &ccy),
                "vatToCost": money_json(r.try_get("vat_to_cost_minor").map_err(db_err)?, &ccy),
                "adjustmentEntryId": r.try_get::<Option<String>, _>("adjustment_entry_id").map_err(db_err)?,
            }))
        })
        .collect::<Result<_, ProblemDetails>>()?;
    Ok(json!({ "rows": items }))
}
