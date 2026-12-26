//! Snapshot-scope, row-key, ordering, currency, and checked-total guard for paged OSV v2 exports.
use super::FetchedPage;
use crate::routes::reports::invalid;
use aifina_core::ProblemDetails;
use aifina_ports::QueryRequest;
use serde_json::Value;

pub(super) const OSV_BALANCE_FIELDS: [&str; 6] = [
    "openingDr",
    "openingCr",
    "turnoverDr",
    "turnoverCr",
    "closingDr",
    "closingCr",
];

const OSV_PAGE_VERSION: &str = "v2";

#[derive(Default)]
struct OsvSums([i128; 6]);

impl OsvSums {
    fn add_row(&mut self, row: &Value, expected_currency: &str) -> Result<(), ProblemDetails> {
        for (slot, field) in self.0.iter_mut().zip(OSV_BALANCE_FIELDS) {
            let minor = parse_money_minor(&row[field], expected_currency, field)?;
            *slot = slot
                .checked_add(minor)
                .ok_or_else(|| invalid("OSV export total overflow"))?;
        }
        Ok(())
    }

    fn matches(
        &self,
        expected: &Value,
        expected_currency: &str,
        label: &str,
    ) -> Result<(), ProblemDetails> {
        for (sum, field) in self.0.iter().zip(OSV_BALANCE_FIELDS) {
            let path = format!("{label}.{field}");
            let got = parse_money_minor(&expected[field], expected_currency, &path)?;
            if *sum != got {
                return Err(invalid(format!(
                    "{path} mismatch: summed {sum} != snapshot {got}"
                )));
            }
        }
        Ok(())
    }
}

fn parse_money_minor(
    value: &Value,
    expected_currency: &str,
    label: &str,
) -> Result<i128, ProblemDetails> {
    let currency = value["currency"]
        .as_str()
        .ok_or_else(|| invalid(format!("missing {label}.currency in OSV export")))?;
    if currency != expected_currency {
        return Err(invalid(format!(
            "{label}.currency mismatch: got {currency}, expected {expected_currency}"
        )));
    }
    value["minor"]
        .as_str()
        .ok_or_else(|| invalid(format!("missing {label}.minor in OSV export")))?
        .parse::<i128>()
        .map_err(|_| invalid(format!("invalid {label}.minor in OSV export")))
}

fn is_scope_tag(tag: &str) -> bool {
    tag.len() == 32
        && tag
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn parse_period(value: &Value) -> Result<(String, String), ProblemDetails> {
    let start = value["start"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("missing period.start for paged OSV export"))?;
    let end = value["end"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("missing period.end for paged OSV export"))?;
    Ok((start.to_owned(), end.to_owned()))
}

struct OsvSnapshotScope {
    watermark: String,
    book_code: String,
    currency: String,
    layer: String,
    period: Value,
    period_start: String,
    period_end: String,
    total_rows: u64,
    totals: Value,
    off_totals: Value,
}

pub(super) struct OsvExportGuard {
    snapshot: OsvSnapshotScope,
    scope_tag: Option<String>,
    last_key: Option<(String, String)>,
    seen_count: u64,
    on_balance: OsvSums,
    off_balance: OsvSums,
}

impl OsvExportGuard {
    pub(super) fn start(query: &QueryRequest, page: &FetchedPage) -> Result<Self, ProblemDetails> {
        let page_version = page
            .page_version
            .as_deref()
            .ok_or_else(|| invalid("missing pageVersion for paged OSV export"))?;
        if page_version != OSV_PAGE_VERSION {
            return Err(invalid(format!(
                "unexpected pageVersion {page_version} for paged OSV export"
            )));
        }
        let book_code = page
            .book_code
            .clone()
            .ok_or_else(|| invalid("missing bookCode for paged OSV export"))?;
        let currency = page
            .currency
            .clone()
            .ok_or_else(|| invalid("missing currency for paged OSV export"))?;
        let layer = page
            .layer
            .clone()
            .ok_or_else(|| invalid("missing layer for paged OSV export"))?;
        if layer == "CUR" {
            return Err(invalid(
                "pageVersion \"v2\" does not support layer \"CUR\" in OSV export",
            ));
        }
        let period = page
            .period
            .clone()
            .ok_or_else(|| invalid("missing period for paged OSV export"))?;
        let (period_start, period_end) = parse_period(&period)?;
        if let Some(req_book) = query.filters.get("bookCode").and_then(Value::as_str)
            && req_book != book_code
        {
            return Err(invalid("OSV export bookCode does not match request"));
        }
        if let Some(req_currency) = query.filters.get("currency").and_then(Value::as_str)
            && req_currency != currency
        {
            return Err(invalid("OSV export currency does not match request"));
        }
        let req_layer = query
            .filters
            .get("layer")
            .and_then(Value::as_str)
            .unwrap_or("BU");
        if req_layer != layer {
            return Err(invalid("OSV export layer does not match request"));
        }
        if let Some(req_period) = query.filters.get("period")
            && req_period != &period
        {
            return Err(invalid("OSV export period does not match request"));
        }
        let total_rows = page
            .total_rows
            .ok_or_else(|| invalid("missing totalRows for paged OSV export"))?;
        let totals = page
            .totals
            .clone()
            .ok_or_else(|| invalid("missing totals for paged OSV export"))?;
        let off_totals = page
            .off_balance_totals
            .clone()
            .ok_or_else(|| invalid("missing offBalanceTotals for paged OSV export"))?;
        // Validate snapshot total currencies eagerly on page 1.
        for (value, label) in [(&totals, "totals"), (&off_totals, "offBalanceTotals")] {
            for field in OSV_BALANCE_FIELDS {
                let path = format!("{label}.{field}");
                parse_money_minor(&value[field], &currency, &path)?;
            }
        }
        let mut guard = Self {
            snapshot: OsvSnapshotScope {
                watermark: page.pin.clone(),
                book_code,
                currency,
                layer,
                period,
                period_start,
                period_end,
                total_rows,
                totals,
                off_totals,
            },
            scope_tag: None,
            last_key: None,
            seen_count: 0,
            on_balance: OsvSums::default(),
            off_balance: OsvSums::default(),
        };
        guard.observe(page)?;
        Ok(guard)
    }

    fn verify_page_scope(&self, page: &FetchedPage) -> Result<(), ProblemDetails> {
        let s = &self.snapshot;
        if page.pin != s.watermark
            || page.page_version.as_deref() != Some(OSV_PAGE_VERSION)
            || page.book_code.as_deref() != Some(s.book_code.as_str())
            || page.currency.as_deref() != Some(s.currency.as_str())
            || page.layer.as_deref() != Some(s.layer.as_str())
            || page.period.as_ref() != Some(&s.period)
            || page.total_rows != Some(s.total_rows)
        {
            return Err(invalid("OSV export snapshot scope changed across pages"));
        }
        if page.totals.as_ref() != Some(&s.totals)
            || page.off_balance_totals.as_ref() != Some(&s.off_totals)
        {
            return Err(invalid("OSV export snapshot totals changed across pages"));
        }
        Ok(())
    }

    pub(super) fn observe(&mut self, page: &FetchedPage) -> Result<(), ProblemDetails> {
        self.verify_page_scope(page)?;
        for row in &page.rows {
            let account_id = row["accountId"]
                .as_str()
                .filter(|id| id.starts_with("acc_"))
                .ok_or_else(|| invalid("missing or invalid accountId in paged OSV export"))?;
            let off_balance = row["offBalance"]
                .as_bool()
                .ok_or_else(|| invalid("missing offBalance flag in paged OSV export"))?;
            if row.get("period") != Some(&self.snapshot.period) {
                return Err(invalid("OSV row period does not match snapshot period"));
            }
            let sort_key = row["sortKey"]
                .as_str()
                .filter(|k| !k.is_empty())
                .ok_or_else(|| invalid("missing sortKey in paged OSV export"))?;
            self.verify_sort_key(sort_key, account_id, off_balance)?;
            let cursor_key = (sort_key.to_owned(), account_id.to_owned());
            if let Some(prev) = &self.last_key
                && &cursor_key <= prev
            {
                return Err(invalid(
                    "OSV export row order violation or duplicate key detected",
                ));
            }
            self.last_key = Some(cursor_key);
            if off_balance {
                self.off_balance.add_row(row, &self.snapshot.currency)?;
            } else {
                self.on_balance.add_row(row, &self.snapshot.currency)?;
            }
            self.seen_count += 1;
        }
        if let Some(next_token) = page.next_cursor.as_deref() {
            let Some((sort_key, account_id)) = &self.last_key else {
                return Err(invalid("OSV next_cursor present for empty page"));
            };
            let expected = format!("{sort_key}|{account_id}");
            if next_token != expected {
                return Err(invalid("OSV next_cursor does not match last exported row"));
            }
        }
        if self.seen_count > self.snapshot.total_rows {
            return Err(invalid("OSV export row count exceeds snapshot totalRows"));
        }
        Ok(())
    }

    fn verify_sort_key(
        &mut self,
        sort_key: &str,
        account_id: &str,
        off_balance: bool,
    ) -> Result<(), ProblemDetails> {
        let s = &self.snapshot;
        let parts: Vec<&str> = sort_key.split('/').collect();
        if parts.len() != 9 {
            return Err(invalid("invalid OSV sortKey format"));
        }
        let expected_off = if off_balance { "1" } else { "0" };
        if parts[0] != s.watermark
            || parts[1] != s.period_start
            || parts[2] != s.period_end
            || parts[3] != expected_off
            || parts[4] != s.book_code
            || parts[5] != s.currency
            || parts[6] != s.layer
            || !is_scope_tag(parts[7])
            || parts[8] != account_id
        {
            return Err(invalid("OSV sortKey does not match row or snapshot scope"));
        }
        match &self.scope_tag {
            Some(expected) if expected != parts[7] => {
                return Err(invalid("OSV export scope tag changed across rows"));
            }
            Some(_) => {}
            None => self.scope_tag = Some(parts[7].to_owned()),
        }
        Ok(())
    }

    pub(super) fn finish(&self) -> Result<(), ProblemDetails> {
        if self.seen_count != self.snapshot.total_rows {
            return Err(invalid(format!(
                "OSV export incomplete: got {} rows, expected {}",
                self.seen_count, self.snapshot.total_rows
            )));
        }
        self.on_balance
            .matches(&self.snapshot.totals, &self.snapshot.currency, "totals")?;
        self.off_balance.matches(
            &self.snapshot.off_totals,
            &self.snapshot.currency,
            "offBalanceTotals",
        )
    }
}
