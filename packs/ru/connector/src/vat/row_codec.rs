//! Driver-agnostic SQL parameter, named-column cell, and row decoders for PG 19 & SQLite3MC.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use aifina_core::{BusinessDate, OrgId, PartyId, PrefixedUlid, ProblemDetails, TaxId};
use serde_json::{Value, json};

use crate::ports::{RuVatAdvanceLedgerRow, RuVatDeductionCap, RuVatInvoice};
use crate::vat::codec::{
    err_pd, map_db_error as db_err, mk_money, opt_date, parse_adv_kind, parse_dir, parse_kind,
};
use crate::vat::sql_repo::{Args, VatSqlDriver};

/// Driver-agnostic SQL bind parameter (`$1..$N` on PG 19, `?1..?N` on SQLite3MC).
#[derive(Debug, Clone)]
pub enum SqlParam {
    /// Non-null `TEXT`.
    Text(String),
    /// Nullable `TEXT`.
    OptText(Option<String>),
    /// 64-bit integer.
    Int(i64),
    /// Nullable 64-bit integer.
    OptInt(Option<i64>),
    /// Boolean (`BOOL` on PG, `0/1` on SQLite).
    Bool(bool),
}

/// Owned named-column SQL cell value returned by a [`crate::vat::sql_repo::VatSqlDriver`].
#[derive(Debug, Clone)]
pub enum SqlCell {
    /// `TEXT` cell.
    Text(String),
    /// `BIGINT`/`INTEGER` cell.
    Int(i64),
    /// `BOOLEAN` cell.
    Bool(bool),
    /// `BYTEA`/`BLOB` cell.
    Blob(Vec<u8>),
}

/// Owned named-column row map shared across PG 19 and SQLite3MC RU VAT queries.
#[derive(Debug, Clone, Default)]
pub struct SqlRow(pub BTreeMap<String, SqlCell>);

impl SqlRow {
    /// Borrows a required text column, including large serialized event snapshots.
    pub(crate) fn text(&self, col: &str) -> Result<&str, ProblemDetails> {
        match self.0.get(col) {
            Some(SqlCell::Text(v)) => Ok(v),
            _ => Err(db_err(format!("missing text col `{col}`"))),
        }
    }
    /// Reads a required `TEXT` column.
    pub fn s(&self, col: &str) -> Result<String, ProblemDetails> {
        self.text(col).map(ToOwned::to_owned)
    }
    /// Reads an optional `TEXT` column.
    pub fn os(&self, col: &str) -> Result<Option<String>, ProblemDetails> {
        match self.0.get(col) {
            None => Ok(None),
            Some(SqlCell::Text(v)) => Ok(Some(v.clone())),
            _ => Err(db_err(format!("invalid opt text col `{col}`"))),
        }
    }
    /// Reads a required `INTEGER`/`BIGINT` column.
    pub fn i(&self, col: &str) -> Result<i64, ProblemDetails> {
        match self.0.get(col) {
            Some(SqlCell::Int(v)) => Ok(*v),
            _ => Err(db_err(format!("missing int col `{col}`"))),
        }
    }
    /// Reads an optional `INTEGER`/`BIGINT` column.
    pub fn oi(&self, col: &str) -> Result<Option<i64>, ProblemDetails> {
        match self.0.get(col) {
            None => Ok(None),
            Some(SqlCell::Int(v)) => Ok(Some(*v)),
            _ => Err(db_err(format!("invalid opt int col `{col}`"))),
        }
    }
    /// Reads a required boolean column (`BOOL` on PG or `INTEGER != 0` on SQLite).
    pub fn b(&self, col: &str) -> Result<bool, ProblemDetails> {
        match self.0.get(col) {
            Some(SqlCell::Bool(v)) => Ok(*v),
            Some(SqlCell::Int(v)) => Ok(*v != 0),
            _ => Err(db_err(format!("missing bool col `{col}`"))),
        }
    }
    /// Reads a required `BYTEA`/`BLOB` column.
    pub fn blob(&self, col: &str) -> Result<Vec<u8>, ProblemDetails> {
        match self.0.get(col) {
            Some(SqlCell::Blob(v)) => Ok(v.clone()),
            _ => Err(db_err(format!("missing blob col `{col}`"))),
        }
    }
}

/// Decodes a `ru_vat_invoice` [`SqlRow`] into [`RuVatInvoice`].
pub fn invoice_from_row(r: &SqlRow) -> Result<RuVatInvoice, ProblemDetails> {
    let ccy = r.s("currency_code")?;
    let orig = r.os("orig_vat_invoice_id")?;
    Ok(RuVatInvoice {
        id: TaxId::parse(&r.s("id")?).map_err(db_err)?,
        org_id: OrgId::parse(&r.s("org_id")?).map_err(db_err)?,
        tax_event_id: TaxId::parse(&r.s("tax_event_id")?).map_err(db_err)?,
        direction: parse_dir(&r.s("direction")?)?,
        invoice_kind: parse_kind(&r.s("invoice_kind")?)?,
        number: r.s("number")?,
        invoice_date: BusinessDate::parse(&r.s("invoice_date")?).map_err(db_err)?,
        correction_no: i32::try_from(r.i("correction_no")?).map_err(db_err)?,
        correction_date: opt_date(r.os("correction_date")?)?,
        orig_vat_invoice_id: orig.map(|s| TaxId::parse(&s).map_err(db_err)).transpose()?,
        tax_point_date_override: opt_date(r.os("tax_point_date_override")?)?,
        counterparty_id: PartyId::parse(&r.s("counterparty_id")?).map_err(db_err)?,
        ip_ogrnip: r.os("ip_ogrnip")?,
        ip_ogrnip_date: opt_date(r.os("ip_ogrnip_date")?)?,
        line_5_payment_docs_jcs: r.s("line_5_payment_docs_jcs")?,
        line_5a_shipping_docs_jcs: r.s("line_5a_shipping_docs_jcs")?,
        line_5b_advance_sf_jcs: r.s("line_5b_advance_sf_jcs")?,
        net: mk_money(r.i("net_minor")?, &ccy)?,
        vat: mk_money(r.i("vat_minor")?, &ccy)?,
        gross: mk_money(r.i("gross_minor")?, &ccy)?,
        no_partial_split: r.b("no_partial_split")?,
        created_at_ms: r.i("created_at_ms")?,
    })
}

/// Decodes a `ru_vat_deduction_cap` [`SqlRow`] into [`RuVatDeductionCap`].
pub fn cap_from_row(
    r: &SqlRow,
    org: &OrgId,
    inv: &TaxId,
) -> Result<RuVatDeductionCap, ProblemDetails> {
    let ccy = r.s("currency_code")?;
    Ok(RuVatDeductionCap {
        id: TaxId::parse(&r.s("id")?).map_err(db_err)?,
        org_id: org.clone(),
        vat_invoice_id: inv.clone(),
        orig_vat: mk_money(r.i("orig_vat_minor")?, &ccy)?,
        cum_deducted: mk_money(r.i("cum_deducted_minor")?, &ccy)?,
        window_expires_on: BusinessDate::parse(&r.s("window_expires_on")?).map_err(db_err)?,
        no_partial_split: r.b("no_partial_split")?,
        updated_at_ms: r.i("updated_at_ms")?,
    })
}

/// Decodes a `ru_vat_advance_ledger` [`SqlRow`] into [`RuVatAdvanceLedgerRow`].
pub fn adv_from_row(
    r: &SqlRow,
    org: &OrgId,
    inv: &TaxId,
) -> Result<RuVatAdvanceLedgerRow, ProblemDetails> {
    let ccy = r.s("currency_code")?;
    let oi = r.os("open_item_id")?;
    Ok(RuVatAdvanceLedgerRow {
        id: TaxId::parse(&r.s("id")?).map_err(db_err)?,
        org_id: org.clone(),
        ledger_kind: parse_adv_kind(&r.s("ledger_kind")?)?,
        vat_invoice_id: inv.clone(),
        open_item_id: oi
            .map(|s| PrefixedUlid::parse(&s).map_err(db_err))
            .transpose()?,
        party_id: PartyId::parse(&r.s("party_id")?).map_err(db_err)?,
        orig_vat: mk_money(r.i("orig_vat_minor")?, &ccy)?,
        open_vat: mk_money(r.i("open_vat_minor")?, &ccy)?,
        updated_at_ms: r.i("updated_at_ms")?,
    })
}

/// Formats a single named-column [`SqlRow`] for any registered `ru.vat.*` SemanticQuery view.
pub fn view_row_json(view: &str, r: &SqlRow) -> Result<Value, ProblemDetails> {
    let c = r.s("currency_code")?;
    let m = |col: &str| {
        r.i(col)
            .map(|v| json!({"currency": c, "minor": v.to_string()}))
    };
    let v = match view {
        "ru.vat.invoice" => json!({
            "id": r.s("id")?, "taxEventId": r.s("tax_event_id")?, "direction": r.s("direction")?,
            "invoiceKind": r.s("invoice_kind")?, "number": r.s("number")?, "invoiceDate": r.s("invoice_date")?,
            "correctionNo": r.i("correction_no")?, "correctionDate": r.os("correction_date")?,
            "origVatInvoiceId": r.os("orig_vat_invoice_id")?, "taxPointDateOverride": r.os("tax_point_date_override")?,
            "counterpartyId": r.s("counterparty_id")?, "ipOgrnip": r.os("ip_ogrnip")?,
            "ipOgrnipDate": r.os("ip_ogrnip_date")?, "line5bAdvanceSfJcs": r.s("line_5b_advance_sf_jcs")?,
            "net": m("net_minor")?, "vat": m("vat_minor")?, "gross": m("gross_minor")?, "noPartialSplit": r.b("no_partial_split")?,
        }),
        "ru.vat.purchase_book" => json!({
            "id": r.s("id")?, "filingUnitId": r.s("filing_unit_id")?, "vatPeriod": r.s("vat_period")?,
            "sheetKind": r.s("sheet_kind")?, "supplementNo": r.i("supplement_no")?, "kvoCode": r.s("kvo_code")?,
            "vatInvoiceId": r.s("vat_invoice_id")?, "col7aShipmentSfRef": r.os("col_7a_shipment_sf_ref")?,
            "sellerPartyId": r.s("seller_party_id")?, "acceptedOnDate": r.s("accepted_on_date")?,
            "purchaseGross": m("purchase_gross_minor")?, "deductibleVat": m("deductible_vat_minor")?,
            "sourceEntryId": r.s("source_entry_id")?, "allocationKey": r.s("allocation_key")?, "correctsRowId": r.os("corrects_row_id")?,
        }),
        "ru.vat.sales_book" => json!({
            "id": r.s("id")?, "filingUnitId": r.s("filing_unit_id")?, "vatPeriod": r.s("vat_period")?,
            "sheetKind": r.s("sheet_kind")?, "supplementNo": r.i("supplement_no")?, "kvoCode": r.s("kvo_code")?,
            "vatInvoiceId": r.os("vat_invoice_id")?, "col11aAdvanceSfLine5b": r.os("col_11a_advance_sf_line5b")?,
            "buyerPartyId": r.os("buyer_party_id")?, "salesGross": m("sales_gross_minor")?,
            "base22": m("base_22_minor")?, "vat22": m("vat_22_minor")?, "base10": m("base_10_minor")?, "vat10": m("vat_10_minor")?,
            "base7": m("base_7_minor")?, "vat7": m("vat_7_minor")?, "base5": m("base_5_minor")?, "vat5": m("vat_5_minor")?,
            "base0": m("base_0_minor")?, "col14aPre2026Base": m("col_14a_pre2026_base_minor")?,
            "col17aPre2026Vat20": m("col_17a_pre2026_vat20_minor")?,
            "sourceEntryId": r.s("source_entry_id")?, "allocationKey": r.s("allocation_key")?, "correctsRowId": r.os("corrects_row_id")?,
        }),
        "ru.vat.advance_ledger" => json!({
            "id": r.s("id")?, "ledgerKind": r.s("ledger_kind")?, "vatInvoiceId": r.s("vat_invoice_id")?,
            "openItemId": r.os("open_item_id")?, "partyId": r.s("party_id")?,
            "origVat": m("orig_vat_minor")?, "openVat": m("open_vat_minor")?,
        }),
        "ru.vat.deduction_cap" => json!({
            "id": r.s("id")?, "vatInvoiceId": r.s("vat_invoice_id")?, "origVat": m("orig_vat_minor")?,
            "cumDeducted": m("cum_deducted_minor")?, "windowExpiresOn": r.s("window_expires_on")?, "noPartialSplit": r.b("no_partial_split")?,
        }),
        "ru.vat.separate_prop" => json!({
            "id": r.s("id")?, "vatPeriod": r.s("vat_period")?, "stage6vSnapId": r.os("stage_6v_snap_id")?,
            "expTotal": m("exp_total_minor")?, "expExempt": m("exp_exempt_minor")?, "ratioExemptPpm": r.i("ratio_exempt_ppm")?,
            "isWithin5pctBarrier": r.b("is_within_5pct_barrier")?, "deductibleShareNano": r.i("deductible_share_nano")?,
            "pool19Total": m("pool_19_total_minor")?, "vatDeducted": m("vat_deducted_minor")?,
            "vatToCost": m("vat_to_cost_minor")?, "adjustmentEntryId": r.os("adjustment_entry_id")?,
        }),
        o => {
            return Err(err_pd(
                404,
                "aifina.tax.unknown_view",
                format!("unknown view `{o}`"),
            ));
        }
    };
    Ok(v)
}

const VIEW_SPECS: [(&str, &str, &str, &str, Option<&str>); 6] = [
    (
        "ru.vat.invoice",
        "invoices",
        "SELECT id,tax_event_id,direction,invoice_kind,number,invoice_date,correction_no,correction_date,orig_vat_invoice_id,tax_point_date_override,counterparty_id,ip_ogrnip,ip_ogrnip_date,line_5b_advance_sf_jcs,currency_code,net_minor,vat_minor,gross_minor,no_partial_split FROM ru_vat_invoice WHERE org_id=$1 AND ($2::text IS NULL OR id=$2) ORDER BY created_at_ms, id",
        "invoiceId",
        None,
    ),
    (
        "ru.vat.purchase_book",
        "rows",
        "SELECT id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,col_7a_shipment_sf_ref,seller_party_id,accepted_on_date,currency_code,purchase_gross_minor,deductible_vat_minor,source_entry_id,allocation_key,corrects_row_id FROM ru_vat_purchase_book WHERE org_id=$1 AND ($2::text IS NULL OR vat_period=$2) AND ($3::text IS NULL OR filing_unit_id=$3) ORDER BY created_at_ms, id",
        "vatPeriod",
        Some("filingUnitId"),
    ),
    (
        "ru.vat.sales_book",
        "rows",
        "SELECT id,filing_unit_id,vat_period,sheet_kind,supplement_no,kvo_code,vat_invoice_id,col_11a_advance_sf_line5b,buyer_party_id,currency_code,sales_gross_minor,base_22_minor,vat_22_minor,base_10_minor,vat_10_minor,base_7_minor,vat_7_minor,base_5_minor,vat_5_minor,base_0_minor,col_14a_pre2026_base_minor,col_17a_pre2026_vat20_minor,source_entry_id,allocation_key,corrects_row_id FROM ru_vat_sales_book WHERE org_id=$1 AND ($2::text IS NULL OR vat_period=$2) AND ($3::text IS NULL OR filing_unit_id=$3) ORDER BY created_at_ms, id",
        "vatPeriod",
        Some("filingUnitId"),
    ),
    (
        "ru.vat.advance_ledger",
        "rows",
        "SELECT id,ledger_kind,vat_invoice_id,open_item_id,party_id,currency_code,orig_vat_minor,open_vat_minor FROM ru_vat_advance_ledger WHERE org_id=$1 AND ($2::text IS NULL OR party_id=$2) AND ($3::text IS NULL OR ledger_kind=$3) ORDER BY updated_at_ms, id",
        "partyId",
        Some("ledgerKind"),
    ),
    (
        "ru.vat.deduction_cap",
        "rows",
        "SELECT id,vat_invoice_id,currency_code,orig_vat_minor,cum_deducted_minor,window_expires_on,no_partial_split FROM ru_vat_deduction_cap WHERE org_id=$1 AND ($2::text IS NULL OR vat_invoice_id=$2) ORDER BY id",
        "vatInvoiceId",
        None,
    ),
    (
        "ru.vat.separate_prop",
        "rows",
        "SELECT id,vat_period,stage_6v_snap_id,currency_code,exp_total_minor,exp_exempt_minor,ratio_exempt_ppm,is_within_5pct_barrier,deductible_share_nano,pool_19_total_minor,vat_deducted_minor,vat_to_cost_minor,adjustment_entry_id FROM ru_vat_separate_prop WHERE org_id=$1 AND ($2::text IS NULL OR vat_period=$2) ORDER BY created_at_ms, id",
        "vatPeriod",
        None,
    ),
];

/// Executes any registered `ru.vat.*` SemanticQuery view over a [`VatSqlDriver`].
pub async fn query_view<D: VatSqlDriver>(
    drv: &mut D,
    key: &str,
    f: &Value,
) -> Result<Value, ProblemDetails> {
    let Some(&(_, field, sql, f1, f2)) = VIEW_SPECS.iter().find(|s| s.0 == key) else {
        return Err(err_pd(
            404,
            "aifina.tax.unknown_view",
            format!("unknown RU VAT view `{key}`"),
        ));
    };
    let mut a = Args::default()
        .t(drv.org_id().as_str())
        .ots(f.get(f1).and_then(Value::as_str));
    if let Some(k2) = f2 {
        a = a.ots(f.get(k2).and_then(Value::as_str));
    }
    let rows = drv.fetch_all(sql, a.0).await?;
    let items: Vec<Value> = rows
        .iter()
        .map(|r| view_row_json(key, r))
        .collect::<Result<_, _>>()?;
    Ok(json!({ field: items }))
}
