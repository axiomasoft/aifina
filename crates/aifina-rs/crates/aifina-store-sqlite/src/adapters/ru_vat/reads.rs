//! SQLite 3.54+ STRICT named-column `SemanticQuery` readers for `ru_vat_*` views.

use aifina_core::{ProblemDetails, TenantCtx};
use aifina_ports::QueryPage;
use rusqlite::{Connection, params};
use serde_json::{Value, json};

use super::books::db_err;

fn money_json(minor: i64, ccy: &str) -> Value {
    json!({ "currency": ccy, "minor": minor.to_string() })
}

/// Executes a registered `ru.vat.*` read query on the standalone SQLite connection.
pub(super) fn query(
    conn: &Connection,
    ctx: &TenantCtx,
    key: &str,
    filters: &Value,
) -> Result<QueryPage, ProblemDetails> {
    let org = ctx.org_id.as_str();
    let data = match key {
        "ru.vat.invoice" => query_invoices(conn, org, filters)?,
        "ru.vat.purchase_book" => query_purchase_book(conn, org, filters)?,
        "ru.vat.sales_book" => query_sales_book(conn, org, filters)?,
        "ru.vat.advance_ledger" => query_advance_ledger(conn, org, filters)?,
        "ru.vat.deduction_cap" => query_deduction_cap(conn, org, filters)?,
        "ru.vat.separate_prop" => query_separate_prop(conn, org, filters)?,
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

fn query_invoices(conn: &Connection, org: &str, f: &Value) -> Result<Value, ProblemDetails> {
    let id = f.get("invoiceId").and_then(Value::as_str);
    let mut stmt = conn
        .prepare(
            "SELECT id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,\
                    correction_date,orig_vat_invoice_id,tax_point_date_override,counterparty_id,\
                    ip_ogrnip,ip_ogrnip_date,line_5b_advance_sf_jcs,currency_code,\
                    net_minor,vat_minor,gross_minor,no_partial_split,created_at_ms \
             FROM ru_vat_invoice \
             WHERE org_id=?1 AND (?2 IS NULL OR id=?2) ORDER BY created_at_ms, id",
        )
        .map_err(db_err)?;
    let items: Vec<Value> = stmt
        .query_map(params![org, id], |r| {
            let ccy: String = r.get("currency_code")?;
            Ok(json!({
                "id": r.get::<_, String>("id")?,
                "taxEventId": r.get::<_, String>("tax_event_id")?,
                "direction": r.get::<_, String>("direction")?,
                "invoiceKind": r.get::<_, String>("invoice_kind")?,
                "number": r.get::<_, String>("number")?,
                "invoiceDate": r.get::<_, String>("invoice_date")?,
                "correctionNo": r.get::<_, i64>("correction_no")?,
                "correctionDate": r.get::<_, Option<String>>("correction_date")?,
                "origVatInvoiceId": r.get::<_, Option<String>>("orig_vat_invoice_id")?,
                "taxPointDateOverride": r.get::<_, Option<String>>("tax_point_date_override")?,
                "counterpartyId": r.get::<_, String>("counterparty_id")?,
                "ipOgrnip": r.get::<_, Option<String>>("ip_ogrnip")?,
                "ipOgrnipDate": r.get::<_, Option<String>>("ip_ogrnip_date")?,
                "line5bAdvanceSfJcs": r.get::<_, String>("line_5b_advance_sf_jcs")?,
                "net": money_json(r.get("net_minor")?, &ccy),
                "vat": money_json(r.get("vat_minor")?, &ccy),
                "gross": money_json(r.get("gross_minor")?, &ccy),
                "noPartialSplit": r.get::<_, i64>("no_partial_split")? != 0,
            }))
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)?;
    Ok(json!({ "invoices": items }))
}

fn query_purchase_book(conn: &Connection, org: &str, f: &Value) -> Result<Value, ProblemDetails> {
    let period = f.get("vatPeriod").and_then(Value::as_str);
    let fu = f.get("filingUnitId").and_then(Value::as_str);
    let mut stmt = conn
        .prepare(
            "SELECT id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,\
                    col_7a_shipment_sf_ref,seller_party_id,accepted_on_date,currency_code,\
                    purchase_gross_minor,deductible_vat_minor,source_entry_id,allocation_key,corrects_row_id \
             FROM ru_vat_purchase_book \
             WHERE org_id=?1 AND (?2 IS NULL OR vat_period=?2) AND (?3 IS NULL OR filing_unit_id=?3) \
             ORDER BY created_at_ms, id",
        )
        .map_err(db_err)?;
    let items: Vec<Value> = stmt
        .query_map(params![org, period, fu], |r| {
            let ccy: String = r.get("currency_code")?;
            Ok(json!({
                "id": r.get::<_, String>("id")?,
                "filingUnitId": r.get::<_, String>("filing_unit_id")?,
                "vatPeriod": r.get::<_, String>("vat_period")?,
                "sheetKind": r.get::<_, String>("sheet_kind")?,
                "supplementNo": r.get::<_, i64>("supplement_no")?,
                "kvoCode": r.get::<_, String>("kvo_code")?,
                "vatInvoiceId": r.get::<_, String>("vat_invoice_id")?,
                "col7aShipmentSfRef": r.get::<_, Option<String>>("col_7a_shipment_sf_ref")?,
                "sellerPartyId": r.get::<_, String>("seller_party_id")?,
                "acceptedOnDate": r.get::<_, String>("accepted_on_date")?,
                "purchaseGross": money_json(r.get("purchase_gross_minor")?, &ccy),
                "deductibleVat": money_json(r.get("deductible_vat_minor")?, &ccy),
                "sourceEntryId": r.get::<_, String>("source_entry_id")?,
                "allocationKey": r.get::<_, String>("allocation_key")?,
                "correctsRowId": r.get::<_, Option<String>>("corrects_row_id")?,
            }))
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)?;
    Ok(json!({ "rows": items }))
}

fn query_sales_book(conn: &Connection, org: &str, f: &Value) -> Result<Value, ProblemDetails> {
    let period = f.get("vatPeriod").and_then(Value::as_str);
    let fu = f.get("filingUnitId").and_then(Value::as_str);
    let mut stmt = conn
        .prepare(
            "SELECT id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,\
                    col_11a_advance_sf_line5b,buyer_party_id,currency_code,sales_gross_minor,\
                    base_22_minor,vat_22_minor,base_10_minor,vat_10_minor,base_7_minor,vat_7_minor,\
                    base_5_minor,vat_5_minor,base_0_minor,col_14a_pre2026_base_minor,\
                    col_17a_pre2026_vat20_minor,source_entry_id,allocation_key,corrects_row_id \
             FROM ru_vat_sales_book \
             WHERE org_id=?1 AND (?2 IS NULL OR vat_period=?2) AND (?3 IS NULL OR filing_unit_id=?3) \
             ORDER BY created_at_ms, id",
        )
        .map_err(db_err)?;
    let items: Vec<Value> = stmt
        .query_map(params![org, period, fu], |r| {
            let ccy: String = r.get("currency_code")?;
            Ok(json!({
                "id": r.get::<_, String>("id")?,
                "filingUnitId": r.get::<_, String>("filing_unit_id")?,
                "vatPeriod": r.get::<_, String>("vat_period")?,
                "sheetKind": r.get::<_, String>("sheet_kind")?,
                "supplementNo": r.get::<_, i64>("supplement_no")?,
                "kvoCode": r.get::<_, String>("kvo_code")?,
                "vatInvoiceId": r.get::<_, Option<String>>("vat_invoice_id")?,
                "col11aAdvanceSfLine5b": r.get::<_, Option<String>>("col_11a_advance_sf_line5b")?,
                "buyerPartyId": r.get::<_, Option<String>>("buyer_party_id")?,
                "salesGross": money_json(r.get("sales_gross_minor")?, &ccy),
                "base22": money_json(r.get("base_22_minor")?, &ccy),
                "vat22": money_json(r.get("vat_22_minor")?, &ccy),
                "base10": money_json(r.get("base_10_minor")?, &ccy),
                "vat10": money_json(r.get("vat_10_minor")?, &ccy),
                "base7": money_json(r.get("base_7_minor")?, &ccy),
                "vat7": money_json(r.get("vat_7_minor")?, &ccy),
                "base5": money_json(r.get("base_5_minor")?, &ccy),
                "vat5": money_json(r.get("vat_5_minor")?, &ccy),
                "base0": money_json(r.get("base_0_minor")?, &ccy),
                "col14aPre2026Base": money_json(r.get("col_14a_pre2026_base_minor")?, &ccy),
                "col17aPre2026Vat20": money_json(r.get("col_17a_pre2026_vat20_minor")?, &ccy),
                "sourceEntryId": r.get::<_, String>("source_entry_id")?,
                "allocationKey": r.get::<_, String>("allocation_key")?,
                "correctsRowId": r.get::<_, Option<String>>("corrects_row_id")?,
            }))
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)?;
    Ok(json!({ "rows": items }))
}

fn query_advance_ledger(conn: &Connection, org: &str, f: &Value) -> Result<Value, ProblemDetails> {
    let party = f.get("partyId").and_then(Value::as_str);
    let kind = f.get("ledgerKind").and_then(Value::as_str);
    let mut stmt = conn
        .prepare(
            "SELECT id,ledger_kind,vat_invoice_id,open_item_id,party_id,currency_code,\
                    orig_vat_minor,open_vat_minor,updated_at_ms \
             FROM ru_vat_advance_ledger \
             WHERE org_id=?1 AND (?2 IS NULL OR party_id=?2) AND (?3 IS NULL OR ledger_kind=?3) \
             ORDER BY updated_at_ms, id",
        )
        .map_err(db_err)?;
    let items: Vec<Value> = stmt
        .query_map(params![org, party, kind], |r| {
            let ccy: String = r.get("currency_code")?;
            Ok(json!({
                "id": r.get::<_, String>("id")?,
                "ledgerKind": r.get::<_, String>("ledger_kind")?,
                "vatInvoiceId": r.get::<_, String>("vat_invoice_id")?,
                "openItemId": r.get::<_, Option<String>>("open_item_id")?,
                "partyId": r.get::<_, String>("party_id")?,
                "origVat": money_json(r.get("orig_vat_minor")?, &ccy),
                "openVat": money_json(r.get("open_vat_minor")?, &ccy),
            }))
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)?;
    Ok(json!({ "rows": items }))
}

fn query_deduction_cap(conn: &Connection, org: &str, f: &Value) -> Result<Value, ProblemDetails> {
    let inv = f.get("vatInvoiceId").and_then(Value::as_str);
    let mut stmt = conn
        .prepare(
            "SELECT id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,\
                    window_expires_on,no_partial_split,updated_at_ms \
             FROM ru_vat_deduction_cap WHERE org_id=?1 AND (?2 IS NULL OR vat_invoice_id=?2) ORDER BY id",
        )
        .map_err(db_err)?;
    let items: Vec<Value> = stmt
        .query_map(params![org, inv], |r| {
            let ccy: String = r.get("currency_code")?;
            Ok(json!({
                "id": r.get::<_, String>("id")?,
                "vatInvoiceId": r.get::<_, String>("vat_invoice_id")?,
                "origVat": money_json(r.get("orig_vat_minor")?, &ccy),
                "cumDeducted": money_json(r.get("cum_deducted_minor")?, &ccy),
                "windowExpiresOn": r.get::<_, String>("window_expires_on")?,
                "noPartialSplit": r.get::<_, i64>("no_partial_split")? != 0,
            }))
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)?;
    Ok(json!({ "rows": items }))
}

fn query_separate_prop(conn: &Connection, org: &str, f: &Value) -> Result<Value, ProblemDetails> {
    let period = f.get("vatPeriod").and_then(Value::as_str);
    let mut stmt = conn
        .prepare(
            "SELECT id,vat_period,stage_6v_snap_id,currency_code,exp_total_minor,exp_exempt_minor,\
                    ratio_exempt_ppm,is_within_5pct_barrier,deductible_share_nano,pool_19_total_minor,\
                    vat_deducted_minor,vat_to_cost_minor,adjustment_entry_id,created_at_ms \
             FROM ru_vat_separate_prop \
             WHERE org_id=?1 AND (?2 IS NULL OR vat_period=?2) ORDER BY created_at_ms, id",
        )
        .map_err(db_err)?;
    let items: Vec<Value> = stmt
        .query_map(params![org, period], |r| {
            let ccy: String = r.get("currency_code")?;
            Ok(json!({
                "id": r.get::<_, String>("id")?,
                "vatPeriod": r.get::<_, String>("vat_period")?,
                "stage6vSnapId": r.get::<_, Option<String>>("stage_6v_snap_id")?,
                "expTotal": money_json(r.get("exp_total_minor")?, &ccy),
                "expExempt": money_json(r.get("exp_exempt_minor")?, &ccy),
                "ratioExemptPpm": r.get::<_, i64>("ratio_exempt_ppm")?,
                "isWithin5pctBarrier": r.get::<_, i64>("is_within_5pct_barrier")? != 0,
                "deductibleShareNano": r.get::<_, i64>("deductible_share_nano")?,
                "pool19Total": money_json(r.get("pool_19_total_minor")?, &ccy),
                "vatDeducted": money_json(r.get("vat_deducted_minor")?, &ccy),
                "vatToCost": money_json(r.get("vat_to_cost_minor")?, &ccy),
                "adjustmentEntryId": r.get::<_, Option<String>>("adjustment_entry_id")?,
            }))
        })
        .map_err(db_err)?
        .collect::<Result<_, _>>()
        .map_err(db_err)?;
    Ok(json!({ "rows": items }))
}
