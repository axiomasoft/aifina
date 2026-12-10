use super::*;
use Cursor::*;
use aifina_ports::CustodyPutReceipt;
use profiles::{amount, field, line, sheet_lines, source_json};

const WB: &str = "https://finance-api.wildberries.ru/api/finance/v1/sales-reports";
const OZ: &str = "https://api-seller.ozon.ru";
const YM: &str = "https://api.partner.market.yandex.ru/v2/reports";

impl Intake<'_> {
    /// Advance one authorized report step. A deferral returns the same cursor and sets cabinet.next_at.
    pub async fn step(
        &self,
        ctx: &TenantCtx,
        cabinet: &mut Cabinet,
        report: &mut Report,
        current: &Cursor,
        manual: Option<(WorkbookFormat, &[u8])>,
        now: jiff::Timestamp,
    ) -> Result<Cursor> {
        cabinet.check_scope(ctx, &report.id)?;
        let limit = MAX_IPC_FRAME_BYTES;
        let seconds = now.as_second();
        if *current == Complete || (manual.is_none() && seconds < cabinet.next_at) {
            return Ok(current.clone());
        }
        let cursor = match (&cabinet.profile, current) {
            (Profile::Ozon, Rows(id, expiry)) if !id.is_empty() && *expiry <= seconds => {
                Rows(String::new(), seconds + 900)
            }
            _ => current.clone(),
        };
        if manual.is_none() && matches!(cabinet.profile, Profile::Wb) {
            cabinet.next_at = seconds + 60;
        }
        let currency = report.controls.for_pay.currency;
        let number = |id: &str| id.parse::<u64>().map_err(invalid);
        let date = report.dates.start();

        let archive = async |bytes: &[u8], mime: &str| {
            require(bytes.len() <= limit, "page exceeds frame limit")?;
            retain_source(self.custody, &ctx.org_id, bytes, mime, now).await
        };
        let request = async |url: String, body: Value| {
            let key = (&report.id, &cursor);
            let body = (!body.is_null()).then_some(&body);
            cabinet.fetch(self.egress, &key, url, body, limit).await
        };
        let page = async |url: String, body: Value| -> Result<(Value, CustodyPutReceipt)> {
            let response = request(url, body).await?;
            let bytes = &response.body_bytes;
            let stored = archive(bytes, "application/json").await?;
            let data = if response.status_code == 204 {
                json!([])
            } else {
                source_json(serde_json::from_slice(bytes).map_err(invalid)?, 0)?
            };
            Ok((data, stored))
        };
        let stage = async |lines: Vec<ReportLine>, next: Cursor, stored: CustodyPutReceipt| {
            let key = aifina_core::jcs_sha256_hex(&cursor).map_err(invalid)?;
            let resume = if let Rows(id, _) = &next {
                Some(id.as_str())
            } else {
                None
            };
            report
                .stage(self.bus, ctx, &cabinet.id, &stored, (&key, resume), &lines)
                .await?;
            Ok(next)
        };
        let book = async |format, bytes: &[u8]| {
            let stored = archive(bytes, "application/octet-stream").await?;
            let sheets = self.sandbox.workbook_rows(format, self.quota, bytes)?;
            let mut parsed = sheet_lines(cabinet, report, sheets)?;
            for item in &mut parsed {
                if item.marketplace_buyout.is_none() && item.buyer_segment == "EAEU_BUYOUT_MP" {
                    item.marketplace_buyout = Some(true);
                }
            }
            stage(parsed, Complete, stored).await
        };
        if let Some((format, bytes)) = manual {
            return book(format, bytes).await;
        }
        let lines = |rows: &[Value]| -> Result<Vec<_>> {
            rows.iter()
                .map(|r| line(cabinet, report, normalize_row(report, r.clone())?, None))
                .collect()
        };
        match (&cabinet.profile, &cursor) {
            (Profile::Wb, Start | List(_)) => {
                let offset = if let List(n) = cursor { n } else { 0 };
                let body = json!({"dateFrom":date,"dateTo":report.dates.end(),"offset":offset,"limit":1000});
                let (data, _) = page(format!("{WB}/list"), body).await?;
                let list = array(&data)?;
                for head in list {
                    if field(head, "reportId")? != report.id {
                        continue;
                    }
                    let kind = field(head, "reportType")?;
                    let code = field(head, "currency")?;
                    require(matches!(kind, "1" | "2"), "invalid report type")?;
                    require(code == currency.as_str(), "unexpected currency")?;
                    if kind == "2" {
                        let ok = report
                            .default_segment
                            .as_deref()
                            .is_none_or(|s| s == "EAEU_BUYOUT_MP");
                        require(ok, "conflicting buyout default segment")?;
                        report.default_segment = Some("EAEU_BUYOUT_MP".into());
                    }
                    let control = |k| amount(field(head, k)?, currency);
                    report.controls = Controls {
                        for_pay: control("forPaySum")?,
                        bank_payout: control("bankPaymentSum")?,
                    };
                    return Ok(Rows("0".into(), 0));
                }
                let next = offset.saturating_add(list.len());
                require(next > offset, "report absent from list")?;
                Ok(List(next))
            }
            (Profile::Wb, Rows(id, _)) => {
                let url = format!("{WB}/detailed/{}", number(&report.id)?);
                let (data, stored) = page(url, json!({"limit":1000,"rrdId":number(id)?})).await?;
                let rows = array(&data)?;
                let next = if let Some(row) = rows.last() {
                    let next = field(row, "rrdId")?;
                    require(number(next)? > number(id)?, "non-advancing detail")?;
                    Rows(next.into(), 0)
                } else {
                    Complete
                };
                stage(lines(rows)?, next, stored).await
            }
            (Profile::Ozon, Start) => {
                let (data, _) = page(format!("{OZ}/v1/finance/accrual/types"), json!({})).await?;
                for t in array(&data["accrual_types"])? {
                    if let Some(op) = cabinet.operations.get(field(t, "name")?).cloned() {
                        cabinet.operations.insert(field(t, "id")?.into(), op);
                    }
                }
                Ok(Realization)
            }
            (Profile::Ozon, Realization) => {
                let body = json!({"month":date.inner().month(),"year":date.inner().year()});
                let (data, _) = page(format!("{OZ}/v2/finance/realization"), body).await?;
                let header = &data["result"]["header"];
                let code = field(header, "currency_sys_name")?;
                let currency_code = if code == "RUR" { "RUB" } else { code };
                require(currency_code == currency.as_str(), "unexpected currency")?;
                let total = amount(field(header, "doc_amount")?, currency)?;
                report.controls = Controls {
                    for_pay: total,
                    bank_payout: total,
                };
                Ok(Rows(String::new(), 0))
            }
            (Profile::Ozon, Rows(id, _)) => {
                let body = json!({"date":date,"last_id":id});
                let (data, stored) = page(format!("{OZ}/v1/finance/accrual/by-day"), body).await?;
                let next = match data["last_id"].as_str() {
                    Some("") => Complete,
                    Some(n) if n != id => Rows(n.into(), seconds + 900),
                    _ => return Err(invalid("invalid accrual cursor")),
                };
                let lines = lines(array(&data["accruals"])?)?;
                stage(lines, next, stored).await
            }
            (Profile::Ym(business, campaign, kind), Start) => {
                const KINDS: [&str; 3] = [
                    "goods-realization",
                    "united-netting",
                    "united-marketplace-services",
                ];
                require(KINDS.contains(&kind.as_str()), "unknown report kind")?;
                let body = json!({"dateFrom":date,"dateTo":report.dates.end(),"businessId":number(business)?,"campaignIds":[number(campaign)?]});
                let (data, _) = page(format!("{YM}/{kind}/generate?format=FILE"), body).await?;
                Ok(Poll(field(&data["result"], "reportId")?.into(), 0))
            }
            (Profile::Ym(..), Poll(job, _)) => {
                let safe = job.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-');
                require(!job.is_empty() && safe, "invalid report job ID")?;
                let (data, _) = page(format!("{YM}/info/{job}"), Value::Null).await?;
                let result = &data["result"];
                match field(result, "status")? {
                    "DONE" => Ok(Download(field(result, "file")?.into())),
                    "PENDING" | "PROCESSING" => {
                        cabinet.next_at = seconds + 10;
                        Ok(Poll(job.clone(), cabinet.next_at))
                    }
                    _ => Err(invalid("report generation failed")),
                }
            }
            (Profile::Ym(..), Download(uri))
                if uri.starts_with("https://storage.yandexcloud.net/") =>
            {
                let response = request(uri.clone(), Value::Null).await?;
                book(WorkbookFormat::Xlsx, &response.body_bytes).await
            }
            _ => Err(invalid("invalid provider cursor or report origin")),
        }
    }
}
fn array(v: &Value) -> Result<&Vec<Value>> {
    v.as_array().ok_or_else(|| invalid("expected report array"))
}

pub(super) fn normalize_row(report: &Report, mut row: Value) -> Result<Value> {
    require(row.is_object(), "expected report row")?;
    let ccy = report.controls.for_pay.currency;
    const ALIASES: &str = "retailAmount:buyerPaid saleAmount:buyerPaid b2bBuyerInn:buyerTaxId buyerInn:buyerTaxId buyoutDate:redemptionDate rrDt:economicDate updNumber:documentRef actNumber:documentRef mpCoinvestPoints:redeemedPoints";
    for pair in ALIASES.split_whitespace() {
        if let Some((src, dst)) = pair.split_once(':')
            && row.get(dst).is_none_or(Value::is_null)
            && let Some(v) = row.get(src).cloned()
        {
            row[dst] = v;
        }
    }
    const MONEY: &str =
        "buyerPaid reward servicesBeforeDiscount servicesAfterDiscount redeemedPoints";
    for key in MONEY.split_whitespace() {
        if let Some(raw) = row.get(key).and_then(Value::as_str) {
            row[key] = json!(aifina_core::Money::try_from(amount(raw, ccy)?).map_err(invalid)?);
        }
    }
    let buyout = report.default_segment.as_deref() == Some("EAEU_BUYOUT_MP")
        || row.get("buyerSegment").and_then(Value::as_str) == Some("EAEU_BUYOUT_MP");
    if row.get("marketplaceBuyout").is_none_or(Value::is_null) && buyout {
        row["marketplaceBuyout"] = json!(true);
    }
    Ok(row)
}

/// Normalize one raw vendor JSON line using cabinet rules and report currency.
pub fn normalize_line(cabinet: &Cabinet, report: &Report, row_json: &str) -> Result<ReportLine> {
    let raw: &serde_json::value::RawValue = serde_json::from_str(row_json).map_err(invalid)?;
    let row = normalize_row(report, source_json(raw, 0)?)?;
    line(cabinet, report, row, None)
}
