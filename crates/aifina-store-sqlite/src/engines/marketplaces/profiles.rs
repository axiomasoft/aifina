use super::*;
use aifina_core::Money;
use aifina_parser_sandbox::tabular_batch::WorkbookSheet;
use aifina_xml_xsd::encoding_1c::parse_decimal_to_minor_i64;

pub(super) fn amount(raw: &str, currency: CurrencyCode) -> Result<WireMoney> {
    let minor = parse_decimal_to_minor_i64(raw).map_err(invalid)?;
    Ok(WireMoney::new(minor, currency))
}
pub(super) fn field<'a>(row: &'a Value, key: &str) -> Result<&'a str> {
    row[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| invalid(format!("missing string {key}")))
}
pub(super) fn line(
    cab: &Cabinet,
    report: &Report,
    mut row: Value,
    sheet: Option<&str>,
) -> Result<ReportLine> {
    require(row.is_object(), "expected report row")?;
    for (src, dst) in &cab.columns {
        if src != dst
            && let Some(v) = row.get(src).or_else(|| row.pointer(src)).cloned()
        {
            require(row.get(dst).is_none(), "ambiguous source column")?;
            row[dst] = v;
        }
    }
    let currency = report.controls.for_pay.currency;
    let mut bind = |k: &str, v: &str| -> Result<()> {
        require(row.get(k).is_none_or(|old| old == v), k)?;
        row[k] = json!(v);
        Ok(())
    };
    bind("currency", currency.as_str())?;
    let (tag, keys) = match &cab.profile {
        Profile::Wb => {
            bind("reportId", &report.id)?;
            bind("externalReportId", &report.id)?;
            ("WB", "externalReportId currency rrdId")
        }
        Profile::Ozon => {
            bind("accrualDate", &report.dates.start().to_string())?;
            const KEYS: &str = "accrualDate accrualId postingNumber ozonSku accrualTypeId";
            ("OZ", KEYS)
        }
        Profile::Ym(_, campaign, _) => {
            bind("campaignId", campaign)?;
            if let Some(name) = sheet {
                bind("sheetName", name)?;
            }
            ("YM", "campaignId sheetName orderId shopSku operationType")
        }
    };
    if row["buyerSegment"].is_null() {
        row["buyerSegment"] = json!(report.default_segment);
    }
    if row["qtyMicro"].is_null()
        && let Some(n) = row["quantity"].as_str()
    {
        row["qtyMicro"] = json!(ReportLine::whole_quantity(n)?);
    }
    let f = |k| field(&row, k);
    let parts = keys.split_whitespace().map(f).collect::<Result<Vec<_>>>()?;
    let fingerprint = fingerprint(&cab.org, tag, &parts)?;
    let code = f("operationType")
        .or_else(|_| f("docTypeName"))
        .or_else(|_| f("accrualTypeId"))?;
    let supplied = cab.operations.get(code).map_or(code, String::as_str);
    let operation = match supplied {
        "Продажа" => "SALE",
        "Возврат" => "RETURN",
        "OZON_POINTS_PREMIUM" => "POINTS_PREMIUM",
        other => other,
    };
    let raw = f("netForPay").or_else(|_| f("forPay"))?;
    let mut net = amount(raw, currency)?;
    if row.get("netForPay").is_none() && operation == "RETURN" && net.minor > 0 {
        net.minor = -net.minor;
    }
    row["operation"] = json!(operation);
    row["netForPay"] = json!(Money::try_from(net).map_err(invalid)?);
    row["fingerprint"] = json!(fingerprint);
    serde_json::from_value(row).map_err(invalid)
}
pub(super) fn sheet_lines(
    cab: &Cabinet,
    report: &Report,
    sheets: Vec<WorkbookSheet>,
) -> Result<Vec<ReportLine>> {
    aifina_parser_sandbox::tabular_batch::map_records(sheets, |name, row| {
        line(cab, report, json!(row), Some(name))
    })
}

/// Preserve provider numeric lexemes before deserializing IDs and exact amounts.
pub(super) fn source_json(raw: &serde_json::value::RawValue, depth: usize) -> Result<Value> {
    use serde_json::value::RawValue;
    let s = raw.get();
    require(depth <= 64, "provider JSON nesting limit")?;
    let nested = |r| source_json(r, depth + 1);
    Ok(match s.as_bytes().first() {
        Some(b'{') => {
            let fields: BTreeMap<String, &RawValue> = serde_json::from_str(s).map_err(invalid)?;
            let mut out = serde_json::Map::new();
            for (k, v) in fields {
                out.insert(k, nested(v)?);
            }
            Value::Object(out)
        }
        Some(b'[') => {
            let items: Vec<&RawValue> = serde_json::from_str(s).map_err(invalid)?;
            Value::Array(items.into_iter().map(nested).collect::<Result<_>>()?)
        }
        Some(b'0'..=b'9' | b'-') => Value::String(s.into()),
        _ => serde_json::from_str(s).map_err(invalid)?,
    })
}
