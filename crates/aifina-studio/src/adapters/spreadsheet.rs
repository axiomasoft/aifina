//! Atomic typed spreadsheet paste validation and legacy adapter.
use super::*;
use crate::{
    domain::form_session::DirtyConeDag,
    ports::domain_calculator::{AccumulatorView, Calculation, DocState},
};
use aifina_core::{CurrencyCode, Money, QtyScaled11, RoundingMode, div_rounded};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const LEGACY_MAX_ROWS: usize = 80;
/// Default row ceiling for extended atomic spreadsheet pastes (`>= 200`).
pub const EXTENDED_MAX_ROWS: usize = 1000;
const MAX_COLUMNS: usize = 128;
const MAX_TSV_BYTES: usize = 1_048_576;

#[derive(Deserialize)]
struct Rectangle {
    rows: Vec<PrefixedUlid>,
    columns: Vec<String>,
    currency: CurrencyCode,
    tsv: String,
}
/// Formula-free input. FormSession maintains exact totals and validates the whole range.
struct Input;
impl DomainCalculator for Input {
    fn recalculate_t0(
        &self,
        _: &DocState<'_>,
        _: &[String],
        _: &AccumulatorView<'_>,
    ) -> Result<Calculation, FormError> {
        Ok(Calculation::default())
    }
}
pub(super) fn apply(
    state: &mut Draft,
    op: PrefixedUlid,
    input: serde_json::Value,
) -> Result<EditReceipt, ProblemDetails> {
    let bad = || {
        ProblemDetails::from_code("aifina.studio.invalid_range", "Invalid spreadsheet range")
            .with_status(422)
    };
    let r: Rectangle = serde_json::from_value(input).map_err(|_| bad())?;
    if r.rows.len() > LEGACY_MAX_ROWS
        || r.columns.len() > MAX_COLUMNS
        || r.tsv.len() > MAX_TSV_BYTES
        || state
            .grid
            .as_ref()
            .is_some_and(|(currency, _)| *currency != r.currency)
    {
        return Err(bad());
    }
    let mut rows = state
        .grid
        .as_ref()
        .map(|(_, grid)| grid.rows().clone())
        .unwrap_or_default();
    for row in &r.rows {
        rows.entry(row.clone()).or_default();
    }
    let mut grid = FormSession::new(
        rows,
        r.currency,
        r.currency.scale().decimals(),
        DirtyConeDag::default(),
    )
    .map_err(|_| bad())?;
    let columns: Vec<_> = r.columns.iter().map(String::as_str).collect();
    let receipt = paste_spreadsheet(
        &mut grid,
        op,
        PasteTsvRange {
            rows: &r.rows,
            columns: &columns,
            tsv: &r.tsv,
        },
        &Input,
    )
    .map_err(|_| bad())?;
    state.grid = Some((r.currency, grid));
    Ok(receipt)
}

/// Capability tier bounding atomic spreadsheet pastes independently from the viewport window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteCapability {
    /// Legacy adapter ceiling (`80` rows, `128` columns, `1 MiB`).
    Legacy,
    /// Extended atomic paste (`>= 200` rows, `128` columns, `1 MiB`).
    Extended {
        /// Maximum accepted rows in one atomic paste (must be `>= 200`).
        max_rows: usize,
    },
}

impl PasteCapability {
    fn max_rows(self) -> usize {
        match self {
            Self::Legacy => LEGACY_MAX_ROWS,
            Self::Extended { max_rows } => max_rows,
        }
    }
}

/// Declared data type for a pasted spreadsheet column.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteColumnType {
    /// Primary-document quantity at scale `10^11`.
    Quantity,
    /// Monetary amount in the document's currency.
    Money,
}

/// Schema specification for a single column accepted by [`TypedPasteDocument`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasteColumnSpec {
    /// Stable column identifier.
    pub name: String,
    /// Expected cell type.
    pub kind: PasteColumnType,
    /// Whether this column may be overwritten by paste.
    pub editable: bool,
}

/// Parsed typed value held during atomic full-range staging.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypedCellValue {
    /// Exact primary-document quantity (`10^11`).
    Quantity(QtyScaled11),
    /// Exact monetary amount in minor units.
    Money(Money),
}

/// Atomic paste outcome published only after every row and column passes validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PasteOutcome {
    /// Owning document identifier.
    pub document_id: PrefixedUlid,
    /// Originating operation identifier.
    pub client_op_id: PrefixedUlid,
    /// Number of rows committed in this single revision transition.
    pub applied_rows: usize,
    /// New working revision after the atomic commit.
    pub revision: u32,
    /// Sum of line totals (`qty * price`) across the committed document, if both columns exist.
    pub total_amount: Option<Money>,
}

/// Addressed paste rejection preserving the entire original TSV text for correction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PasteRejection {
    /// Canonical RFC 9457 error payload.
    pub problem: ProblemDetails,
    /// 1-based row number of the first failing cell, if attributable.
    pub row_index: Option<usize>,
    /// Row key of the first failing cell, if attributable.
    pub row_id: Option<PrefixedUlid>,
    /// 1-based column number of the first failing cell, if attributable.
    pub column_index: Option<usize>,
    /// Column key of the first failing cell, if attributable.
    pub column: Option<String>,
    /// Raw text of the first failing cell.
    pub raw_cell: Option<String>,
    /// Full original TSV text preserved verbatim so valid rows are not lost.
    pub raw_tsv: String,
    /// Always `0` on rejection.
    pub applied_rows: usize,
    /// Unchanged document working revision.
    pub revision: u32,
    /// Originating client operation identifier.
    pub client_op_id: PrefixedUlid,
}

/// Validated paste request routed to a single document.
pub struct TypedPasteRequest<'a> {
    /// Target document identifier.
    pub document_id: &'a PrefixedUlid,
    /// Client operation ULID for this paste attempt.
    pub client_op_id: PrefixedUlid,
    /// Document currency expected for money columns.
    pub currency: CurrencyCode,
    /// Capability ceiling negotiated with the host.
    pub capability: PasteCapability,
    /// Row keys in paste order.
    pub rows: &'a [PrefixedUlid],
    /// Declared column specifications in paste order.
    pub columns: &'a [PasteColumnSpec],
    /// Raw tab/newline-separated clipboard payload.
    pub tsv: &'a str,
}

/// Document-scoped table validating an entire typed paste rectangle before committing once.
pub struct TypedPasteDocument {
    document_id: PrefixedUlid,
    currency: CurrencyCode,
    revision: u32,
    rows: BTreeMap<PrefixedUlid, BTreeMap<String, TypedCellValue>>,
    latest_op: Option<PrefixedUlid>,
}

impl TypedPasteDocument {
    /// Create an empty document table bound to one document ID and currency.
    pub fn new(document_id: PrefixedUlid, currency: CurrencyCode) -> Self {
        Self {
            document_id,
            currency,
            revision: 0,
            rows: BTreeMap::new(),
            latest_op: None,
        }
    }

    /// Current working revision.
    pub fn revision(&self) -> u32 {
        self.revision
    }

    /// Number of committed rows.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Read a committed cell by row key and column name.
    pub fn cell(&self, row_id: &PrefixedUlid, column: &str) -> Option<TypedCellValue> {
        self.rows.get(row_id)?.get(column).copied()
    }

    /// Validate capability, column specs, rectangular shape, and every cell before mutating state.
    /// On any error, zero rows are applied and the original TSV is returned with the failing coordinate.
    pub fn apply_paste(
        &mut self,
        req: TypedPasteRequest<'_>,
    ) -> Result<PasteOutcome, PasteRejection> {
        let rev = self.revision;
        let reject = |code: &str,
                      msg: String,
                      row_index: Option<usize>,
                      row_id: Option<PrefixedUlid>,
                      column_index: Option<usize>,
                      column: Option<String>,
                      raw_cell: Option<String>| {
            PasteRejection {
                problem: ProblemDetails::from_code(code, msg).with_status(422),
                row_index,
                row_id,
                column_index,
                column,
                raw_cell,
                raw_tsv: req.tsv.to_owned(),
                applied_rows: 0,
                revision: rev,
                client_op_id: req.client_op_id.clone(),
            }
        };

        if req.document_id != &self.document_id {
            return Err(reject(
                "aifina.studio.document_mismatch",
                "paste targets a different document".into(),
                None,
                None,
                None,
                None,
                None,
            ));
        }
        if req.currency != self.currency {
            return Err(reject(
                "aifina.studio.currency_mismatch",
                "paste currency does not match document currency".into(),
                None,
                None,
                None,
                None,
                None,
            ));
        }
        let max_rows = req.capability.max_rows();
        if req.rows.len() > max_rows {
            return Err(reject(
                "aifina.studio.paste_limit_exceeded",
                format!(
                    "paste has {} rows, exceeding capability limit {max_rows}",
                    req.rows.len()
                ),
                Some(max_rows + 1),
                req.rows.get(max_rows).cloned(),
                None,
                None,
                None,
            ));
        }
        if req.columns.len() > MAX_COLUMNS || req.tsv.len() > MAX_TSV_BYTES {
            return Err(reject(
                "aifina.studio.paste_limit_exceeded",
                "paste exceeds column or byte size limit".into(),
                None,
                None,
                None,
                None,
                None,
            ));
        }
        if req.rows.is_empty() || req.columns.is_empty() {
            return Err(reject(
                "aifina.studio.invalid_range",
                "paste range must be non-empty".into(),
                None,
                None,
                None,
                None,
                None,
            ));
        }
        if matches!(req.capability, PasteCapability::Legacy)
            && req.columns.iter().any(|c| c.kind != PasteColumnType::Money)
        {
            return Err(reject(
                "aifina.studio.unsupported_column_type",
                "legacy paste supports only money columns".into(),
                None,
                None,
                None,
                None,
                None,
            ));
        }
        if let Some(last) = &self.latest_op
            && (last.prefix() != req.client_op_id.prefix() || last >= &req.client_op_id)
        {
            return Err(PasteRejection {
                problem: ProblemDetails::from_code(
                    "aifina.studio.stale_edit",
                    "operation already superseded",
                )
                .with_status(409),
                row_index: None,
                row_id: None,
                column_index: None,
                column: None,
                raw_cell: None,
                raw_tsv: req.tsv.to_owned(),
                applied_rows: 0,
                revision: rev,
                client_op_id: req.client_op_id,
            });
        }

        let mut seen_cols = BTreeSet::new();
        for (ci, col) in req.columns.iter().enumerate() {
            if col.name.is_empty()
                || col.name.len() > 64
                || !col
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || !seen_cols.insert(col.name.as_str())
            {
                return Err(reject(
                    "aifina.studio.invalid_range",
                    format!("invalid or duplicate column '{}'", col.name),
                    None,
                    None,
                    Some(ci + 1),
                    Some(col.name.clone()),
                    None,
                ));
            }
            if !col.editable {
                return Err(reject(
                    "aifina.studio.readonly_column",
                    format!("column '{}' is read-only", col.name),
                    None,
                    None,
                    Some(ci + 1),
                    Some(col.name.clone()),
                    None,
                ));
            }
        }

        let mut seen_rows = BTreeSet::new();
        for (ri, row_id) in req.rows.iter().enumerate() {
            if !seen_rows.insert(row_id) {
                return Err(reject(
                    "aifina.studio.duplicate_row_key",
                    format!("duplicate row key '{row_id}'"),
                    Some(ri + 1),
                    Some(row_id.clone()),
                    None,
                    None,
                    None,
                ));
            }
        }

        // Parse and stage the entire rectangle before mutating `self.rows` or `self.revision`.
        let scale = usize::from(self.currency.scale().decimals());
        let mut staged: Vec<(PrefixedUlid, BTreeMap<String, TypedCellValue>)> =
            Vec::with_capacity(req.rows.len());
        let mut lines = req.tsv.lines();
        for (ri, row_id) in req.rows.iter().enumerate() {
            let line = lines.next().ok_or_else(|| {
                reject(
                    "aifina.studio.invalid_range",
                    format!("missing TSV row {}", ri + 1),
                    Some(ri + 1),
                    Some(row_id.clone()),
                    None,
                    None,
                    None,
                )
            })?;
            let mut cells = line.split('\t');
            let mut parsed_row = BTreeMap::new();
            for (ci, col) in req.columns.iter().enumerate() {
                let raw = cells.next().ok_or_else(|| {
                    reject(
                        "aifina.studio.invalid_range",
                        format!("missing cell at row {} column '{}'", ri + 1, col.name),
                        Some(ri + 1),
                        Some(row_id.clone()),
                        Some(ci + 1),
                        Some(col.name.clone()),
                        None,
                    )
                })?;
                let val = match col.kind {
                    PasteColumnType::Quantity => parse_scaled_decimal(raw, 11)
                        .map(|v| TypedCellValue::Quantity(QtyScaled11(v)))
                        .map_err(|msg| {
                            reject(
                                "aifina.studio.invalid_cell",
                                msg,
                                Some(ri + 1),
                                Some(row_id.clone()),
                                Some(ci + 1),
                                Some(col.name.clone()),
                                Some(raw.to_owned()),
                            )
                        })?,
                    PasteColumnType::Money => parse_scaled_decimal(raw, scale)
                        .and_then(|v| {
                            let minor =
                                i64::try_from(v).map_err(|_| "amount overflow".to_owned())?;
                            Money::new(minor, self.currency).map_err(|e| e.to_string())
                        })
                        .map(TypedCellValue::Money)
                        .map_err(|msg| {
                            reject(
                                "aifina.studio.invalid_cell",
                                msg,
                                Some(ri + 1),
                                Some(row_id.clone()),
                                Some(ci + 1),
                                Some(col.name.clone()),
                                Some(raw.to_owned()),
                            )
                        })?,
                };
                parsed_row.insert(col.name.clone(), val);
            }
            if let Some(extra) = cells.next() {
                return Err(reject(
                    "aifina.studio.invalid_range",
                    format!("extra cell at row {}", ri + 1),
                    Some(ri + 1),
                    Some(row_id.clone()),
                    Some(req.columns.len() + 1),
                    None,
                    Some(extra.to_owned()),
                ));
            }
            staged.push((row_id.clone(), parsed_row));
        }
        if let Some(extra) = lines.next() {
            return Err(reject(
                "aifina.studio.invalid_range",
                "TSV contains more rows than selected range".into(),
                Some(req.rows.len() + 1),
                None,
                None,
                None,
                Some(extra.to_owned()),
            ));
        }

        // Compute total on a copy so overflow aborts cleanly with 0 applied rows.
        let mut next_rows = self.rows.clone();
        let applied_rows = staged.len();
        for (row_id, row_vals) in staged {
            next_rows.entry(row_id).or_default().extend(row_vals);
        }
        let total_amount = compute_document_total(&next_rows, self.currency).map_err(|msg| {
            reject(
                "aifina.studio.invalid_edit",
                msg,
                None,
                None,
                None,
                None,
                None,
            )
        })?;
        let next_rev = self.revision.checked_add(1).ok_or_else(|| {
            reject(
                "aifina.studio.revision_overflow",
                "revision overflow".into(),
                None,
                None,
                None,
                None,
                None,
            )
        })?;
        self.rows = next_rows;
        self.revision = next_rev;
        self.latest_op = Some(req.client_op_id.clone());
        Ok(PasteOutcome {
            document_id: self.document_id.clone(),
            client_op_id: req.client_op_id,
            applied_rows,
            revision: next_rev,
            total_amount,
        })
    }

    /// Re-read the document's grand total (`sum(qty * price)` or `sum(amount)`).
    pub fn total_amount(&self) -> Result<Option<Money>, String> {
        compute_document_total(&self.rows, self.currency)
    }
}

fn parse_scaled_decimal(raw: &str, decimals: usize) -> Result<i128, String> {
    let spaces = [' ', '\u{a0}', '\u{2009}', '\u{202f}'];
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty cell".into());
    }
    let (negative, unsigned) = if let Some(rest) = trimmed.strip_prefix(['-', '\u{2212}']) {
        (true, rest)
    } else if let Some(rest) = trimmed.strip_prefix('+') {
        (false, rest)
    } else {
        (false, trimmed)
    };
    let (whole_raw, frac_raw) = match unsigned.split_once([',', '.']) {
        Some((w, f)) => {
            if f.is_empty() || f.contains([',', '.']) || f.contains(spaces) {
                return Err(format!("invalid decimal '{raw}'"));
            }
            (w, f)
        }
        None => (unsigned, ""),
    };
    if whole_raw.is_empty() {
        return Err(format!("invalid decimal '{raw}'"));
    }
    let mut whole_digits = String::with_capacity(whole_raw.len());
    if whole_raw.contains(spaces) {
        for (i, group) in whole_raw.split(spaces).enumerate() {
            let valid_len = if i == 0 {
                (1..=3).contains(&group.len())
            } else {
                group.len() == 3
            };
            if !valid_len || !group.bytes().all(|b| b.is_ascii_digit()) {
                return Err(format!("invalid grouping in '{raw}'"));
            }
            whole_digits.push_str(group);
        }
    } else {
        if !whole_raw.bytes().all(|b| b.is_ascii_digit()) {
            return Err(format!("invalid decimal '{raw}'"));
        }
        whole_digits.push_str(whole_raw);
    }
    if !frac_raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("invalid decimal '{raw}'"));
    }
    if frac_raw.len() > decimals {
        return Err(format!(
            "excess fraction digits in '{raw}' (max {decimals})"
        ));
    }
    let mut acc: i128 = whole_digits
        .parse()
        .map_err(|_| format!("number overflow in '{raw}'"))?;
    for _ in 0..decimals {
        acc = acc
            .checked_mul(10)
            .ok_or_else(|| format!("number overflow in '{raw}'"))?;
    }
    let mut frac_val: i128 = 0;
    for b in frac_raw.bytes() {
        frac_val = frac_val
            .checked_mul(10)
            .and_then(|v| v.checked_add(i128::from(b - b'0')))
            .ok_or_else(|| format!("number overflow in '{raw}'"))?;
    }
    for _ in frac_raw.len()..decimals {
        frac_val = frac_val
            .checked_mul(10)
            .ok_or_else(|| format!("number overflow in '{raw}'"))?;
    }
    let abs = acc
        .checked_add(frac_val)
        .ok_or_else(|| format!("number overflow in '{raw}'"))?;
    if negative && abs == 0 {
        return Err(format!("negative zero is not allowed in '{raw}'"));
    }
    Ok(if negative { -abs } else { abs })
}

fn compute_document_total(
    rows: &BTreeMap<PrefixedUlid, BTreeMap<String, TypedCellValue>>,
    currency: CurrencyCode,
) -> Result<Option<Money>, String> {
    let mut sum: i128 = 0;
    let mut saw_amount = false;
    for row in rows.values() {
        let mut qty = None;
        let mut price = None;
        let mut amount = None;
        for (col, val) in row {
            match (col.as_str(), val) {
                ("qty" | "quantity", TypedCellValue::Quantity(q)) => qty = Some(*q),
                ("price", TypedCellValue::Money(m)) => price = Some(*m),
                ("amount", TypedCellValue::Money(m)) => amount = Some(*m),
                _ => {}
            }
        }
        if let (Some(q), Some(p)) = (qty, price) {
            let prod =
                q.0.checked_mul(i128::from(p.minor))
                    .ok_or("line total overflow")?;
            let line = div_rounded(prod, QtyScaled11::SCALE, RoundingMode::HalfUp)
                .map_err(|e| e.to_string())?;
            sum = sum.checked_add(line).ok_or("document total overflow")?;
            saw_amount = true;
        } else if let Some(a) = amount {
            sum = sum
                .checked_add(i128::from(a.minor))
                .ok_or("document total overflow")?;
            saw_amount = true;
        }
    }
    if !saw_amount {
        return Ok(None);
    }
    let minor = i64::try_from(sum).map_err(|_| "document total overflow".to_owned())?;
    Money::new(minor, currency)
        .map(Some)
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ulid(prefix: &str, n: u64) -> Result<PrefixedUlid, String> {
        PrefixedUlid::from_parts(prefix, 0, 0, n).map_err(|e| e.to_string())
    }

    fn cols_qty_price() -> Vec<PasteColumnSpec> {
        vec![
            PasteColumnSpec {
                name: "qty".into(),
                kind: PasteColumnType::Quantity,
                editable: true,
            },
            PasteColumnSpec {
                name: "price".into(),
                kind: PasteColumnType::Money,
                editable: true,
            },
        ]
    }

    fn build_tsv(row_count: usize, bad_row_1based: Option<usize>) -> String {
        (1..=row_count)
            .map(|i| {
                let qty = if bad_row_1based == Some(i) {
                    "12,x"
                } else {
                    "1"
                };
                format!("{qty}\t100,00")
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn o11_validates_200_rows_atomically_reports_row_147_and_commits_on_retry() -> Result<(), String>
    {
        let doc_a_id = ulid("doc", 1)?;
        let doc_b_id = ulid("doc", 2)?;
        let mut doc_a = TypedPasteDocument::new(doc_a_id.clone(), CurrencyCode::RUB);
        let mut doc_b = TypedPasteDocument::new(doc_b_id.clone(), CurrencyCode::RUB);
        let rows_a: Vec<_> = (1..=200)
            .map(|i| ulid("row", i))
            .collect::<Result<_, _>>()?;
        let row_b1 = ulid("row", 9001)?;
        let cols = cols_qty_price();

        // Populate document B independently with 1 row @ 500,00 RUB.
        let b_out = doc_b
            .apply_paste(TypedPasteRequest {
                document_id: &doc_b_id,
                client_op_id: ulid("cmd", 1)?,
                currency: CurrencyCode::RUB,
                capability: PasteCapability::Extended {
                    max_rows: EXTENDED_MAX_ROWS,
                },
                rows: std::slice::from_ref(&row_b1),
                columns: &cols,
                tsv: "1\t500,00",
            })
            .map_err(|e| e.problem.detail)?;
        assert_eq!(b_out.total_amount.map(|m| m.minor), Some(50_000));

        // Legacy capability rejects 200 rows by size limit.
        let bad_tsv = build_tsv(200, Some(147));
        let legacy_rej = doc_a
            .apply_paste(TypedPasteRequest {
                document_id: &doc_a_id,
                client_op_id: ulid("cmd", 2)?,
                currency: CurrencyCode::RUB,
                capability: PasteCapability::Legacy,
                rows: &rows_a,
                columns: &cols,
                tsv: &bad_tsv,
            })
            .err()
            .ok_or("legacy capability accepted 200 rows")?;
        assert_eq!(
            legacy_rej.problem.code,
            "aifina.studio.paste_limit_exceeded"
        );
        assert_eq!(legacy_rej.applied_rows, 0);
        assert_eq!(doc_a.revision(), 0);
        assert_eq!(doc_a.row_count(), 0);

        // Extended capability rejects row 147, column "qty", raw cell "12,x", preserving full TSV and applying 0 rows.
        let rej = doc_a
            .apply_paste(TypedPasteRequest {
                document_id: &doc_a_id,
                client_op_id: ulid("cmd", 3)?,
                currency: CurrencyCode::RUB,
                capability: PasteCapability::Extended {
                    max_rows: EXTENDED_MAX_ROWS,
                },
                rows: &rows_a,
                columns: &cols,
                tsv: &bad_tsv,
            })
            .err()
            .ok_or("extended capability accepted invalid row 147")?;
        assert_eq!(rej.problem.code, "aifina.studio.invalid_cell");
        assert_eq!(rej.row_index, Some(147));
        assert_eq!(rej.row_id.as_ref(), Some(&rows_a[146]));
        assert_eq!(rej.column_index, Some(1));
        assert_eq!(rej.column.as_deref(), Some("qty"));
        assert_eq!(rej.raw_cell.as_deref(), Some("12,x"));
        assert_eq!(rej.raw_tsv, bad_tsv);
        assert_eq!(rej.applied_rows, 0);
        assert_eq!(rej.revision, 0);
        assert_eq!(doc_a.row_count(), 0);
        assert_eq!(doc_a.revision(), 0);

        // Fix row 147 ("12,x" -> "1") and retry with a NEW client_op_id: commits all 200 rows in one revision.
        let fixed_tsv = build_tsv(200, None);
        let ok = doc_a
            .apply_paste(TypedPasteRequest {
                document_id: &doc_a_id,
                client_op_id: ulid("cmd", 4)?,
                currency: CurrencyCode::RUB,
                capability: PasteCapability::Extended {
                    max_rows: EXTENDED_MAX_ROWS,
                },
                rows: &rows_a,
                columns: &cols,
                tsv: &fixed_tsv,
            })
            .map_err(|e| e.problem.detail)?;
        assert_eq!(ok.applied_rows, 200);
        assert_eq!(ok.revision, 1);
        assert_eq!(ok.total_amount.map(|m| m.minor), Some(2_000_000));
        assert_eq!(doc_a.row_count(), 200);
        assert_eq!(
            doc_a.cell(&rows_a[146], "qty"),
            Some(TypedCellValue::Quantity(QtyScaled11(100_000_000_000)))
        );
        // Document B remains unchanged.
        assert_eq!(doc_b.row_count(), 1);
        assert_eq!(doc_b.revision(), 1);
        assert_eq!(doc_b.total_amount()?.map(|m| m.minor), Some(50_000));
        Ok(())
    }

    #[test]
    fn rollback_parity_legacy_apply_and_typed_paste_rejects_dup_and_readonly() -> Result<(), String>
    {
        let row = ulid("row", 1)?;
        let op = ulid("cmd", 1)?;
        let mut draft = Draft::default();
        let legacy = apply(
            &mut draft,
            op.clone(),
            serde_json::json!({
                "rows": [row.to_string()],
                "columns": ["amount"],
                "currency": "RUB",
                "tsv": "123,45",
            }),
        )
        .map_err(|e| e.detail)?;
        assert_eq!(legacy.sequence, 1);

        let doc_id = ulid("doc", 1)?;
        let mut typed = TypedPasteDocument::new(doc_id.clone(), CurrencyCode::RUB);
        let amount_col = [PasteColumnSpec {
            name: "amount".into(),
            kind: PasteColumnType::Money,
            editable: true,
        }];
        let out = typed
            .apply_paste(TypedPasteRequest {
                document_id: &doc_id,
                client_op_id: op,
                currency: CurrencyCode::RUB,
                capability: PasteCapability::Legacy,
                rows: std::slice::from_ref(&row),
                columns: &amount_col,
                tsv: "123,45",
            })
            .map_err(|e| e.problem.detail)?;
        assert_eq!(out.total_amount.map(|m| m.minor), Some(12_345));

        // Duplicate row key and read-only column must reject with 0 applied rows.
        let dup = typed
            .apply_paste(TypedPasteRequest {
                document_id: &doc_id,
                client_op_id: ulid("cmd", 2)?,
                currency: CurrencyCode::RUB,
                capability: PasteCapability::Extended {
                    max_rows: EXTENDED_MAX_ROWS,
                },
                rows: &[row.clone(), row.clone()],
                columns: &amount_col,
                tsv: "1\n2",
            })
            .err()
            .ok_or("duplicate row accepted")?;
        assert_eq!(dup.problem.code, "aifina.studio.duplicate_row_key");
        assert_eq!(dup.applied_rows, 0);

        let ro_col = [PasteColumnSpec {
            name: "amount".into(),
            kind: PasteColumnType::Money,
            editable: false,
        }];
        let ro = typed
            .apply_paste(TypedPasteRequest {
                document_id: &doc_id,
                client_op_id: ulid("cmd", 3)?,
                currency: CurrencyCode::RUB,
                capability: PasteCapability::Extended {
                    max_rows: EXTENDED_MAX_ROWS,
                },
                rows: &[row],
                columns: &ro_col,
                tsv: "999",
            })
            .err()
            .ok_or("read-only column accepted")?;
        assert_eq!(ro.problem.code, "aifina.studio.readonly_column");
        assert_eq!(ro.applied_rows, 0);
        assert_eq!(typed.total_amount()?.map(|m| m.minor), Some(12_345));
        Ok(())
    }
}
