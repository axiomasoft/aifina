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
/// Hard ceiling on retained paste receipts per document; never evicts committed receipts.
const MAX_RETAINED_RECEIPTS: usize = 65_536;
const PASTE_FINGERPRINT_DOMAIN: &[u8] = b"aifina.studio.typed_paste.v1\0";

/// Closed ISO 4217 decimal scale lookup matching `values.tsv` and rejecting disputed/unknown codes.
///
/// Explicitly blocks `CLF`, `UYW`, and `UYI` until client/SDK scales are reconciled instead of
/// relying on the pinned SDK's fallback to two decimals.
fn validated_currency_decimals(currency: CurrencyCode) -> Result<u8, ProblemDetails> {
    match currency.as_bytes() {
        b"BIF" | b"CLP" | b"DJF" | b"GNF" | b"ISK" | b"JPY" | b"KMF" | b"KRW" | b"PYG" | b"RWF"
        | b"UGX" | b"VND" | b"VUV" | b"XAF" | b"XOF" | b"XPF" => Ok(0),
        b"AED" | b"AFN" | b"ALL" | b"AMD" | b"AOA" | b"ARS" | b"AUD" | b"AWG" | b"AZN" | b"BAM"
        | b"BBD" | b"BDT" | b"BMD" | b"BND" | b"BOB" | b"BOV" | b"BRL" | b"BSD" | b"BTN"
        | b"BWP" | b"BYN" | b"BZD" | b"CAD" | b"CDF" | b"CHE" | b"CHF" | b"CHW" | b"CNY"
        | b"COP" | b"COU" | b"CRC" | b"CUP" | b"CVE" | b"CZK" | b"DKK" | b"DOP" | b"DZD"
        | b"EGP" | b"ERN" | b"ETB" | b"EUR" | b"FJD" | b"FKP" | b"GBP" | b"GEL" | b"GHS"
        | b"GIP" | b"GMD" | b"GTQ" | b"GYD" | b"HKD" | b"HNL" | b"HTG" | b"HUF" | b"IDR"
        | b"ILS" | b"INR" | b"IRR" | b"JMD" | b"KES" | b"KGS" | b"KHR" | b"KPW" | b"KYD"
        | b"KZT" | b"LAK" | b"LBP" | b"LKR" | b"LRD" | b"LSL" | b"MAD" | b"MDL" | b"MGA"
        | b"MKD" | b"MMK" | b"MNT" | b"MOP" | b"MRU" | b"MUR" | b"MVR" | b"MWK" | b"MXN"
        | b"MXV" | b"MYR" | b"MZN" | b"NAD" | b"NGN" | b"NIO" | b"NOK" | b"NPR" | b"NZD"
        | b"PAB" | b"PEN" | b"PGK" | b"PHP" | b"PKR" | b"PLN" | b"QAR" | b"RON" | b"RSD"
        | b"RUB" | b"SAR" | b"SBD" | b"SCR" | b"SDG" | b"SEK" | b"SGD" | b"SHP" | b"SLE"
        | b"SOS" | b"SRD" | b"SSP" | b"STN" | b"SVC" | b"SYP" | b"SZL" | b"THB" | b"TJS"
        | b"TMT" | b"TOP" | b"TRY" | b"TTD" | b"TWD" | b"TZS" | b"UAH" | b"USD" | b"USN"
        | b"UYU" | b"UZS" | b"VED" | b"VES" | b"WST" | b"XAD" | b"XCD" | b"XCG" | b"YER"
        | b"ZAR" | b"ZMW" | b"ZWG" => Ok(2),
        b"BHD" | b"IQD" | b"JOD" | b"KWD" | b"LYD" | b"OMR" | b"TND" => Ok(3),
        _ => Err(ProblemDetails::from_code(
            "aifina.studio.unsupported_currency",
            format!(
                "currency '{}' is blocked or unsupported for spreadsheet paste",
                currency.as_str()
            ),
        )
        .with_status(422)),
    }
}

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
    let decimals = validated_currency_decimals(r.currency)?;
    let mut grid =
        FormSession::new(rows, r.currency, decimals, DirtyConeDag::default()).map_err(|_| bad())?;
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

struct CommittedPasteRecord {
    fingerprint: [u8; 32],
    outcome: PasteOutcome,
}

fn hash_len_prefixed(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn request_fingerprint(expected_revision: u32, req: &TypedPasteRequest<'_>) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new();
    hasher.update(PASTE_FINGERPRINT_DOMAIN);
    hash_len_prefixed(&mut hasher, req.document_id.to_string().as_bytes());
    hasher.update(&[1u8]);
    hasher.update(&expected_revision.to_le_bytes());
    hash_len_prefixed(&mut hasher, req.currency.as_bytes());
    match req.capability {
        PasteCapability::Legacy => {
            hasher.update(&[0u8]);
            hasher.update(&(LEGACY_MAX_ROWS as u64).to_le_bytes());
        }
        PasteCapability::Extended { max_rows } => {
            hasher.update(&[1u8]);
            hasher.update(&(max_rows as u64).to_le_bytes());
        }
    }
    hasher.update(&(req.rows.len() as u64).to_le_bytes());
    for row_id in req.rows {
        hash_len_prefixed(&mut hasher, row_id.to_string().as_bytes());
    }
    hasher.update(&(req.columns.len() as u64).to_le_bytes());
    for col in req.columns {
        hash_len_prefixed(&mut hasher, col.name.as_bytes());
        let kind_tag = match col.kind {
            PasteColumnType::Quantity => 0u8,
            PasteColumnType::Money => 1u8,
        };
        hasher.update(&[kind_tag, u8::from(col.editable)]);
    }
    hash_len_prefixed(&mut hasher, req.tsv.as_bytes());
    *hasher.finalize().as_bytes()
}

fn value_matches_kind(value: TypedCellValue, expected: PasteColumnType) -> bool {
    matches!(
        (value, expected),
        (TypedCellValue::Quantity(_), PasteColumnType::Quantity)
            | (TypedCellValue::Money(_), PasteColumnType::Money)
    )
}

/// Document-scoped table validating an entire typed paste rectangle before committing once.
pub struct TypedPasteDocument {
    document_id: PrefixedUlid,
    currency: CurrencyCode,
    revision: u32,
    rows: BTreeMap<PrefixedUlid, BTreeMap<String, TypedCellValue>>,
    latest_op: Option<PrefixedUlid>,
    schema: Option<BTreeMap<String, PasteColumnSpec>>,
    allowed_rows: Option<BTreeSet<PrefixedUlid>>,
    max_rows_limit: Option<usize>,
    committed_ops: BTreeMap<PrefixedUlid, CommittedPasteRecord>,
}

impl TypedPasteDocument {
    /// Create an unconfigured document table bound to one document ID and currency.
    ///
    /// Protected pastes fail closed until [`Self::with_schema`], [`Self::with_allowed_rows`],
    /// and [`Self::with_max_rows`] are explicitly configured by the host.
    pub fn new(document_id: PrefixedUlid, currency: CurrencyCode) -> Self {
        Self {
            document_id,
            currency,
            revision: 0,
            rows: BTreeMap::new(),
            latest_op: None,
            schema: None,
            allowed_rows: None,
            max_rows_limit: None,
            committed_ops: BTreeMap::new(),
        }
    }

    /// Bind an authoritative column schema enforced independently from request flags.
    pub fn with_schema(mut self, columns: Vec<PasteColumnSpec>) -> Self {
        self.schema = Some(columns.into_iter().map(|c| (c.name.clone(), c)).collect());
        self
    }

    /// Bind the authoritative set of row keys owned by this document.
    pub fn with_allowed_rows(mut self, rows: impl IntoIterator<Item = PrefixedUlid>) -> Self {
        self.allowed_rows = Some(rows.into_iter().collect());
        self
    }

    /// Refresh the authoritative set of row keys owned by this document.
    pub fn set_allowed_rows(&mut self, rows: impl IntoIterator<Item = PrefixedUlid>) {
        self.allowed_rows = Some(rows.into_iter().collect());
    }

    /// Configure the authoritative row ceiling enforced regardless of request capability claims.
    pub fn with_max_rows(mut self, max_rows: usize) -> Self {
        self.max_rows_limit = Some(max_rows);
        self
    }

    /// Current working revision.
    pub fn revision(&self) -> u32 {
        self.revision
    }

    /// Number of committed rows.
    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Number of retained committed receipts (committed receipts are never evicted).
    pub fn retained_receipt_count(&self) -> usize {
        self.committed_ops.len()
    }

    /// Read a committed cell by row key and column name.
    pub fn cell(&self, row_id: &PrefixedUlid, column: &str) -> Option<TypedCellValue> {
        self.rows.get(row_id)?.get(column).copied()
    }

    /// Reconcile a previously committed operation by its client operation ID.
    pub fn lookup_attempt(&self, client_op_id: &PrefixedUlid) -> Option<&PasteOutcome> {
        self.committed_ops.get(client_op_id).map(|r| &r.outcome)
    }

    /// Export committed money-only rows and the latest operation fence into a legacy [`DraftState`]
    /// for rollback compatibility. Fails explicitly if any non-money column is present.
    pub fn to_legacy_draft_state(&self) -> Result<DraftState, ProblemDetails> {
        let decimals = validated_currency_decimals(self.currency)?;
        let mut legacy_rows: BTreeMap<PrefixedUlid, BTreeMap<String, Money>> = BTreeMap::new();
        for (row_id, cols) in &self.rows {
            let mut row_map = BTreeMap::new();
            for (col_name, val) in cols {
                match val {
                    TypedCellValue::Money(m) => {
                        row_map.insert(col_name.clone(), *m);
                    }
                    TypedCellValue::Quantity(_) => {
                        return Err(ProblemDetails::from_code(
                            "aifina.studio.incompatible_legacy_column",
                            format!(
                                "column '{col_name}' holds quantity and cannot be represented in legacy money-only draft"
                            ),
                        )
                        .with_status(422));
                    }
                }
            }
            legacy_rows.insert(row_id.clone(), row_map);
        }
        let grid = FormSession::new(
            legacy_rows,
            self.currency,
            decimals,
            DirtyConeDag::default(),
        )
        .map_err(|e| {
            ProblemDetails::from_code("aifina.studio.invalid_range", format!("{e:?}"))
                .with_status(422)
        })?;
        Ok(DraftState(Mutex::new(Draft {
            form: None,
            latest: self.latest_op.clone(),
            acknowledged: BTreeSet::new(),
            grid: Some((self.currency, grid)),
        })))
    }

    /// Validate authority, schema, expected base revision, rectangle, and every cell atomically.
    ///
    /// Replays of an already-committed attempt with the exact same binding return the original
    /// [`PasteOutcome`] without adding rows or incrementing revision. Reusing the key with a
    /// modified payload, rectangle, or base revision returns `409 aifina.studio.idempotency_conflict`.
    pub fn apply_paste_versioned(
        &mut self,
        expected_revision: u32,
        req: TypedPasteRequest<'_>,
    ) -> Result<PasteOutcome, PasteRejection> {
        self.apply_paste_inner(expected_revision, req)
    }

    /// Legacy unversioned entry point — fails closed because protected paste requires an explicit
    /// base revision. Call [`Self::apply_paste_versioned`] instead.
    pub fn apply_paste(
        &mut self,
        req: TypedPasteRequest<'_>,
    ) -> Result<PasteOutcome, PasteRejection> {
        let code = if req.document_id != &self.document_id {
            "aifina.studio.document_mismatch"
        } else {
            "aifina.studio.revision_required"
        };
        let detail = if req.document_id != &self.document_id {
            "paste targets a different document"
        } else {
            "expected working revision is required for protected paste; use apply_paste_versioned"
        };
        Err(PasteRejection {
            problem: ProblemDetails::from_code(code, detail).with_status(422),
            row_index: None,
            row_id: None,
            column_index: None,
            column: None,
            raw_cell: None,
            raw_tsv: req.tsv.to_owned(),
            applied_rows: 0,
            revision: self.revision,
            client_op_id: req.client_op_id,
        })
    }

    fn apply_paste_inner(
        &mut self,
        expected_revision: u32,
        req: TypedPasteRequest<'_>,
    ) -> Result<PasteOutcome, PasteRejection> {
        let rev = self.revision;
        let reject_status = |status: u16,
                             code: &str,
                             msg: String,
                             row_index: Option<usize>,
                             row_id: Option<PrefixedUlid>,
                             column_index: Option<usize>,
                             column: Option<String>,
                             raw_cell: Option<String>| {
            PasteRejection {
                problem: ProblemDetails::from_code(code, msg).with_status(status),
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
        let reject = |code: &str,
                      msg: String,
                      row_index: Option<usize>,
                      row_id: Option<PrefixedUlid>,
                      column_index: Option<usize>,
                      column: Option<String>,
                      raw_cell: Option<String>| {
            reject_status(
                422,
                code,
                msg,
                row_index,
                row_id,
                column_index,
                column,
                raw_cell,
            )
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
        // Fail closed when authoritative host constraints are not configured.
        let Some(schema) = &self.schema else {
            return Err(reject(
                "aifina.studio.missing_paste_authority",
                "authoritative column schema must be configured before paste".into(),
                None,
                None,
                None,
                None,
                None,
            ));
        };
        let Some(allowed_rows) = &self.allowed_rows else {
            return Err(reject(
                "aifina.studio.missing_paste_authority",
                "authoritative allowed row keys must be configured before paste".into(),
                None,
                None,
                None,
                None,
                None,
            ));
        };
        let Some(authoritative_max_rows) = self.max_rows_limit else {
            return Err(reject(
                "aifina.studio.missing_paste_authority",
                "authoritative paste row limit must be configured before paste".into(),
                None,
                None,
                None,
                None,
                None,
            ));
        };
        // Check prior committed outcome BEFORE revision/stale/retention checks or re-applying.
        if let Some(record) = self.committed_ops.get(&req.client_op_id) {
            let incoming_fp = request_fingerprint(expected_revision, &req);
            if record.fingerprint == incoming_fp {
                return Ok(record.outcome.clone());
            }
            return Err(reject_status(
                409,
                "aifina.studio.idempotency_conflict",
                "client operation id was already committed with a different payload, rectangle, or revision".into(),
                None,
                None,
                None,
                None,
                None,
            ));
        }
        if self.committed_ops.len() >= MAX_RETAINED_RECEIPTS {
            return Err(reject_status(
                409,
                "aifina.studio.receipt_retention_full",
                "receipt history is full; committed receipts cannot be evicted".into(),
                None,
                None,
                None,
                None,
                None,
            ));
        }
        if expected_revision != self.revision {
            return Err(reject_status(
                409,
                "aifina.studio.revision_conflict",
                format!(
                    "expected working revision {expected_revision}, actual revision is {}",
                    self.revision
                ),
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
            return Err(reject_status(
                409,
                "aifina.studio.stale_edit",
                "operation already superseded".into(),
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
        let scale = usize::from(
            validated_currency_decimals(self.currency)
                .map_err(|p| reject(p.code.as_str(), p.detail, None, None, None, None, None))?,
        );
        let max_rows = req.capability.max_rows().min(authoritative_max_rows);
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
            let spec = schema.get(&col.name).ok_or_else(|| {
                reject(
                    "aifina.studio.invalid_range",
                    format!("column '{}' is not in document schema", col.name),
                    None,
                    None,
                    Some(ci + 1),
                    Some(col.name.clone()),
                    None,
                )
            })?;
            if spec.kind != col.kind {
                return Err(reject(
                    "aifina.studio.unsupported_column_type",
                    format!("column '{}' type does not match document schema", col.name),
                    None,
                    None,
                    Some(ci + 1),
                    Some(col.name.clone()),
                    None,
                ));
            }
            if !spec.editable {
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
            if !allowed_rows.contains(row_id) {
                return Err(reject(
                    "aifina.studio.foreign_row_key",
                    format!("row key '{row_id}' does not belong to document"),
                    Some(ri + 1),
                    Some(row_id.clone()),
                    None,
                    None,
                    None,
                ));
            }
        }

        // Parse and stage the entire rectangle before mutating `self.rows` or `self.revision`.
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
                if let Some(existing) = self.rows.get(row_id).and_then(|r| r.get(&col.name))
                    && !value_matches_kind(*existing, col.kind)
                {
                    return Err(reject(
                        "aifina.studio.unsupported_column_type",
                        format!(
                            "column '{}' type conflicts with existing cell type",
                            col.name
                        ),
                        Some(ri + 1),
                        Some(row_id.clone()),
                        Some(ci + 1),
                        Some(col.name.clone()),
                        Some(raw.to_owned()),
                    ));
                }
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
        let fingerprint = request_fingerprint(expected_revision, &req);
        let outcome = PasteOutcome {
            document_id: self.document_id.clone(),
            client_op_id: req.client_op_id.clone(),
            applied_rows,
            revision: next_rev,
            total_amount,
        };
        self.rows = next_rows;
        self.revision = next_rev;
        self.latest_op = Some(req.client_op_id.clone());
        self.committed_ops.insert(
            req.client_op_id,
            CommittedPasteRecord {
                fingerprint,
                outcome: outcome.clone(),
            },
        );
        Ok(outcome)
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
                ("qty" | "quantity", _) => {
                    return Err(format!("column '{col}' must hold quantity"));
                }
                ("price", TypedCellValue::Money(m)) => price = Some(*m),
                ("price", _) => {
                    return Err("column 'price' must hold money".to_owned());
                }
                ("amount", TypedCellValue::Money(m)) => amount = Some(*m),
                ("amount", _) => {
                    return Err("column 'amount' must hold money".to_owned());
                }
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

    fn configured_doc(
        doc_id: PrefixedUlid,
        currency: CurrencyCode,
        schema: Vec<PasteColumnSpec>,
        allowed_rows: impl IntoIterator<Item = PrefixedUlid>,
        max_rows: usize,
    ) -> TypedPasteDocument {
        TypedPasteDocument::new(doc_id, currency)
            .with_schema(schema)
            .with_allowed_rows(allowed_rows)
            .with_max_rows(max_rows)
    }

    #[test]
    fn o11_validates_200_rows_atomically_reports_row_147_and_commits_on_retry() -> Result<(), String>
    {
        let doc_a_id = ulid("doc", 1)?;
        let doc_b_id = ulid("doc", 2)?;
        let rows_a: Vec<_> = (1..=200)
            .map(|i| ulid("row", i))
            .collect::<Result<_, _>>()?;
        let row_b1 = ulid("row", 9001)?;
        let cols = cols_qty_price();
        let mut doc_a = configured_doc(
            doc_a_id.clone(),
            CurrencyCode::RUB,
            cols.clone(),
            rows_a.clone(),
            EXTENDED_MAX_ROWS,
        );
        let mut doc_b = configured_doc(
            doc_b_id.clone(),
            CurrencyCode::RUB,
            cols.clone(),
            [row_b1.clone()],
            EXTENDED_MAX_ROWS,
        );

        // Populate document B independently with 1 row @ 500,00 RUB.
        let b_out = doc_b
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_b_id,
                    client_op_id: ulid("cmd", 1)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: std::slice::from_ref(&row_b1),
                    columns: &cols,
                    tsv: "1\t500,00",
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(b_out.total_amount.map(|m| m.minor), Some(50_000));

        // Legacy capability rejects 200 rows by size limit.
        let bad_tsv = build_tsv(200, Some(147));
        let legacy_rej = doc_a
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_a_id,
                    client_op_id: ulid("cmd", 2)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Legacy,
                    rows: &rows_a,
                    columns: &cols,
                    tsv: &bad_tsv,
                },
            )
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
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_a_id,
                    client_op_id: ulid("cmd", 3)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows_a,
                    columns: &cols,
                    tsv: &bad_tsv,
                },
            )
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
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_a_id,
                    client_op_id: ulid("cmd", 4)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows_a,
                    columns: &cols,
                    tsv: &fixed_tsv,
                },
            )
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
        let legacy_minor = draft
            .grid
            .as_ref()
            .and_then(|(_, grid)| grid.rows().get(&row)?.get("amount"))
            .map(|m| m.minor);
        assert_eq!(legacy_minor, Some(12_345));

        let doc_id = ulid("doc", 1)?;
        let amount_col = vec![PasteColumnSpec {
            name: "amount".into(),
            kind: PasteColumnType::Money,
            editable: true,
        }];
        let mut typed = configured_doc(
            doc_id.clone(),
            CurrencyCode::RUB,
            amount_col.clone(),
            [row.clone()],
            EXTENDED_MAX_ROWS,
        );
        let out = typed
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: op.clone(),
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Legacy,
                    rows: std::slice::from_ref(&row),
                    columns: &amount_col,
                    tsv: "123,45",
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(out.total_amount.map(|m| m.minor), legacy_minor);
        assert_eq!(
            typed.cell(&row, "amount"),
            Some(TypedCellValue::Money(
                Money::new(12_345, CurrencyCode::RUB).map_err(|e| e.to_string())?
            ))
        );

        // Rollback to legacy DraftState preserves accepted row ID, amount, and op fence (0 second effect).
        let rolled_back = typed.to_legacy_draft_state().map_err(|e| e.detail)?;
        {
            let guard = rolled_back.0.lock().map_err(|_| "lock poisoned")?;
            let rb_minor = guard
                .grid
                .as_ref()
                .and_then(|(_, grid)| grid.rows().get(&row)?.get("amount"))
                .map(|m| m.minor);
            assert_eq!(rb_minor, legacy_minor);
            assert_eq!(guard.latest.as_ref(), Some(&op));
        }
        let replay_err = rolled_back
            .edit(serde_json::json!({
                "kind": "PasteTsvRange",
                "clientOpId": op.to_string(),
                "rows": [row.to_string()],
                "columns": ["amount"],
                "currency": "RUB",
                "tsv": "123,45",
            }))
            .err()
            .ok_or("rolled-back DraftState allowed replay of accepted op")?;
        assert_eq!(replay_err.status, 409);
        assert_eq!(replay_err.code, "aifina.studio.stale_edit");
        {
            let guard = rolled_back.0.lock().map_err(|_| "lock poisoned")?;
            let rb_minor = guard
                .grid
                .as_ref()
                .and_then(|(_, grid)| grid.rows().get(&row)?.get("amount"))
                .map(|m| m.minor);
            assert_eq!(rb_minor, Some(12_345));
        }
        // A brand-new compatible operation succeeds on the rolled-back DraftState.
        let next_receipt = rolled_back
            .edit(serde_json::json!({
                "kind": "PasteTsvRange",
                "clientOpId": ulid("cmd", 2)?.to_string(),
                "rows": [row.to_string()],
                "columns": ["amount"],
                "currency": "RUB",
                "tsv": "200,00",
            }))
            .map_err(|e| e.detail)?;
        assert_eq!(next_receipt.sequence, 1);
        {
            let guard = rolled_back.0.lock().map_err(|_| "lock poisoned")?;
            let rb_minor = guard
                .grid
                .as_ref()
                .and_then(|(_, grid)| grid.rows().get(&row)?.get("amount"))
                .map(|m| m.minor);
            assert_eq!(rb_minor, Some(20_000));
        }

        // Duplicate row key and read-only column must reject with 0 applied rows.
        let dup = typed
            .apply_paste_versioned(
                1,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 2)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &[row.clone(), row.clone()],
                    columns: &amount_col,
                    tsv: "1\n2",
                },
            )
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
            .apply_paste_versioned(
                1,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 3)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &[row],
                    columns: &ro_col,
                    tsv: "999",
                },
            )
            .err()
            .ok_or("read-only column accepted")?;
        assert_eq!(ro.problem.code, "aifina.studio.readonly_column");
        assert_eq!(ro.applied_rows, 0);
        assert_eq!(typed.total_amount()?.map(|m| m.minor), Some(12_345));

        // Stop boundary: quantity-bearing document refuses silent downgrade to money-only DraftState.
        let qdoc_id = ulid("doc", 99)?;
        let qrow = ulid("row", 99)?;
        let qcols = cols_qty_price();
        let mut qdoc = configured_doc(
            qdoc_id.clone(),
            CurrencyCode::RUB,
            qcols.clone(),
            [qrow.clone()],
            EXTENDED_MAX_ROWS,
        );
        qdoc.apply_paste_versioned(
            0,
            TypedPasteRequest {
                document_id: &qdoc_id,
                client_op_id: ulid("cmd", 10)?,
                currency: CurrencyCode::RUB,
                capability: PasteCapability::Extended {
                    max_rows: EXTENDED_MAX_ROWS,
                },
                rows: &[qrow],
                columns: &qcols,
                tsv: "1\t100,00",
            },
        )
        .map_err(|e| e.problem.detail)?;
        let stop = qdoc
            .to_legacy_draft_state()
            .err()
            .ok_or("quantity document silently downgraded to legacy DraftState")?;
        assert_eq!(stop.status, 422);
        assert_eq!(stop.code, "aifina.studio.incompatible_legacy_column");
        assert_eq!(qdoc.revision(), 1);
        assert_eq!(qdoc.total_amount()?.map(|m| m.minor), Some(10_000));
        Ok(())
    }

    #[test]
    fn paste_idempotency_reconciles_lost_ack_and_rejects_modified_retry() -> Result<(), String> {
        let doc_a_id = ulid("doc", 10)?;
        let doc_b_id = ulid("doc", 20)?;
        let rows_a: Vec<_> = (1..=200)
            .map(|i| ulid("row", 1000 + i))
            .collect::<Result<_, _>>()?;
        let rows_b = vec![ulid("row", 5001)?, ulid("row", 5002)?];
        let cols = cols_qty_price();

        let mut doc_a = configured_doc(
            doc_a_id.clone(),
            CurrencyCode::RUB,
            cols.clone(),
            rows_a.clone(),
            EXTENDED_MAX_ROWS,
        );
        let mut doc_b = configured_doc(
            doc_b_id.clone(),
            CurrencyCode::RUB,
            cols.clone(),
            rows_b.clone(),
            EXTENDED_MAX_ROWS,
        );

        // Populate doc B independently and record its exact rows by identifier.
        let b_op = ulid("cmd", 1)?;
        let b_out = doc_b
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_b_id,
                    client_op_id: b_op.clone(),
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows_b,
                    columns: &cols,
                    tsv: "1\t7,00\n1\t8,00",
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(b_out.total_amount.map(|m| m.minor), Some(1_500));

        // Commit 200 rows into doc A, then simulate a lost acknowledgement.
        let op_a1 = ulid("cmd", 10)?;
        let tsv_200 = build_tsv(200, None);
        let first = doc_a
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_a_id,
                    client_op_id: op_a1.clone(),
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows_a,
                    columns: &cols,
                    tsv: &tsv_200,
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(first.applied_rows, 200);
        assert_eq!(first.revision, 1);
        assert_eq!(first.total_amount.map(|m| m.minor), Some(2_000_000));
        assert_eq!(doc_a.lookup_attempt(&op_a1), Some(&first));

        // Retry with the exact same key, base revision (0), rectangle, and full TSV -> idempotent 200.
        let replay = doc_a
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_a_id,
                    client_op_id: op_a1.clone(),
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows_a,
                    columns: &cols,
                    tsv: &tsv_200,
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(replay, first);
        assert_eq!(doc_a.row_count(), 200);
        assert_eq!(doc_a.revision(), 1);
        assert_eq!(doc_a.total_amount()?.map(|m| m.minor), Some(2_000_000));

        // Same key with changed TSV content -> 409 idempotency_conflict, never returns prior outcome.
        let mut modified_tsv = tsv_200.clone();
        modified_tsv.replace_range(0..1, "2");
        let conflict_content = doc_a
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_a_id,
                    client_op_id: op_a1.clone(),
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows_a,
                    columns: &cols,
                    tsv: &modified_tsv,
                },
            )
            .err()
            .ok_or("modified TSV reused committed key without conflict")?;
        assert_eq!(conflict_content.problem.status, 409);
        assert_eq!(
            conflict_content.problem.code,
            "aifina.studio.idempotency_conflict"
        );
        assert_eq!(conflict_content.applied_rows, 0);
        assert_eq!(conflict_content.revision, 1);
        assert_eq!(conflict_content.raw_tsv, modified_tsv);

        // Same key with different rectangle (subset of rows) -> 409 idempotency_conflict.
        let conflict_rect = doc_a
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_a_id,
                    client_op_id: op_a1.clone(),
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows_a[..1],
                    columns: &cols,
                    tsv: "1\t100,00",
                },
            )
            .err()
            .ok_or("modified rectangle reused committed key without conflict")?;
        assert_eq!(conflict_rect.problem.status, 409);
        assert_eq!(
            conflict_rect.problem.code,
            "aifina.studio.idempotency_conflict"
        );

        // Same key with different expected base revision (1 vs 0) -> 409 idempotency_conflict.
        let conflict_rev = doc_a
            .apply_paste_versioned(
                1,
                TypedPasteRequest {
                    document_id: &doc_a_id,
                    client_op_id: op_a1.clone(),
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows_a,
                    columns: &cols,
                    tsv: &tsv_200,
                },
            )
            .err()
            .ok_or("modified expected revision reused committed key without conflict")?;
        assert_eq!(conflict_rev.problem.status, 409);
        assert_eq!(
            conflict_rev.problem.code,
            "aifina.studio.idempotency_conflict"
        );

        // Presenting doc A's key to doc B must not leak doc A's outcome.
        let foreign_doc = doc_b
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_a_id,
                    client_op_id: op_a1,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows_a,
                    columns: &cols,
                    tsv: &tsv_200,
                },
            )
            .err()
            .ok_or("foreign document returned doc A's outcome")?;
        assert_eq!(foreign_doc.problem.code, "aifina.studio.document_mismatch");
        assert_eq!(foreign_doc.applied_rows, 0);

        // Brand-new op with stale base revision (0 when doc A is at 1) -> 409 revision_conflict.
        let stale_rev = doc_a
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_a_id,
                    client_op_id: ulid("cmd", 11)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows_a[..1],
                    columns: &cols,
                    tsv: "2\t100,00",
                },
            )
            .err()
            .ok_or("new op accepted stale expected revision")?;
        assert_eq!(stale_rev.problem.status, 409);
        assert_eq!(stale_rev.problem.code, "aifina.studio.revision_conflict");
        assert_eq!(stale_rev.applied_rows, 0);

        // Re-read both documents by row identifier: doc A kept 200 rows @ 100 RUB, doc B kept 2 rows @ 7 and 8 RUB.
        for row_id in &rows_a {
            assert_eq!(
                doc_a.cell(row_id, "qty"),
                Some(TypedCellValue::Quantity(QtyScaled11(100_000_000_000)))
            );
            assert_eq!(
                doc_a.cell(row_id, "price"),
                Some(TypedCellValue::Money(
                    Money::new(10_000, CurrencyCode::RUB).map_err(|e| e.to_string())?
                ))
            );
        }
        assert_eq!(
            doc_b.cell(&rows_b[0], "price"),
            Some(TypedCellValue::Money(
                Money::new(700, CurrencyCode::RUB).map_err(|e| e.to_string())?
            ))
        );
        assert_eq!(
            doc_b.cell(&rows_b[1], "price"),
            Some(TypedCellValue::Money(
                Money::new(800, CurrencyCode::RUB).map_err(|e| e.to_string())?
            ))
        );
        assert_eq!(doc_b.lookup_attempt(&b_op), Some(&b_out));
        Ok(())
    }

    #[test]
    fn paste_rejects_duplicate_ragged_readonly_byte_overflow_spoofs_and_disputed_currencies()
    -> Result<(), String> {
        let doc_id = ulid("doc", 30)?;
        let r1 = ulid("row", 1)?;
        let r2 = ulid("row", 2)?;
        let foreign_r = ulid("row", 99)?;
        let schema = vec![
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
            PasteColumnSpec {
                name: "code".into(),
                kind: PasteColumnType::Money,
                editable: false,
            },
        ];
        let mut doc = TypedPasteDocument::new(doc_id.clone(), CurrencyCode::RUB)
            .with_schema(schema)
            .with_allowed_rows([r1.clone(), r2.clone()])
            .with_max_rows(EXTENDED_MAX_ROWS);
        let editable_cols = cols_qty_price();

        // Seed initial state: 2 rows, total = 1*100,00 + 2*50,00 = 200,00 RUB.
        let seed = doc
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 1)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &[r1.clone(), r2.clone()],
                    columns: &editable_cols,
                    tsv: "1\t100,00\n2\t50,00",
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(seed.total_amount.map(|m| m.minor), Some(20_000));

        // 1. Duplicate row key.
        let dup = doc
            .apply_paste_versioned(
                1,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 2)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &[r1.clone(), r1.clone()],
                    columns: &editable_cols,
                    tsv: "9\t9,00\n8\t8,00",
                },
            )
            .err()
            .ok_or("duplicate row accepted")?;
        assert_eq!(dup.problem.code, "aifina.studio.duplicate_row_key");
        assert_eq!(dup.row_index, Some(2));
        assert_eq!(dup.raw_tsv, "9\t9,00\n8\t8,00");
        assert_eq!(dup.applied_rows, 0);

        // 2. Ragged ranges (missing cell, extra cell, extra line, missing line, trailing tab).
        for (idx, bad_tsv) in [
            "3\t10,00\n4",
            "3\t10,00\n4\t20,00\t99",
            "3\t10,00\n4\t20,00\n5\t30,00",
            "3\t10,00",
            "3\t10,00\n4\t20,00\t",
        ]
        .into_iter()
        .enumerate()
        {
            let rej = doc
                .apply_paste_versioned(
                    1,
                    TypedPasteRequest {
                        document_id: &doc_id,
                        client_op_id: ulid("cmd", 10 + idx as u64)?,
                        currency: CurrencyCode::RUB,
                        capability: PasteCapability::Extended {
                            max_rows: EXTENDED_MAX_ROWS,
                        },
                        rows: &[r1.clone(), r2.clone()],
                        columns: &editable_cols,
                        tsv: bad_tsv,
                    },
                )
                .err()
                .ok_or_else(|| format!("ragged range accepted: {bad_tsv:?}"))?;
            assert_eq!(rej.problem.code, "aifina.studio.invalid_range");
            assert_eq!(rej.raw_tsv, bad_tsv);
            assert_eq!(rej.applied_rows, 0);
        }

        // 3. Closed column — even if caller spoofs editable: true.
        let spoof_ro = [PasteColumnSpec {
            name: "code".into(),
            kind: PasteColumnType::Money,
            editable: true,
        }];
        let ro = doc
            .apply_paste_versioned(
                1,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 20)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: std::slice::from_ref(&r1),
                    columns: &spoof_ro,
                    tsv: "1,00",
                },
            )
            .err()
            .ok_or("spoofed editable=true bypassed closed column")?;
        assert_eq!(ro.problem.code, "aifina.studio.readonly_column");
        assert_eq!(ro.applied_rows, 0);

        // 4. Byte limit exceeded by exactly 1 byte (MAX_TSV_BYTES + 1).
        let base = "1\t100,00";
        let pad_len = (MAX_TSV_BYTES + 1) - base.len();
        let over_byte = format!("{}{base}", " ".repeat(pad_len));
        assert_eq!(over_byte.len(), MAX_TSV_BYTES + 1);
        let over = doc
            .apply_paste_versioned(
                1,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 21)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: std::slice::from_ref(&r1),
                    columns: &editable_cols,
                    tsv: &over_byte,
                },
            )
            .err()
            .ok_or("MAX_TSV_BYTES + 1 accepted")?;
        assert_eq!(over.problem.code, "aifina.studio.paste_limit_exceeded");
        assert_eq!(over.raw_tsv.len(), MAX_TSV_BYTES + 1);
        assert_eq!(over.applied_rows, 0);

        // Exact MAX_TSV_BYTES boundary must pass the byte-size check.
        let exact_bytes = format!("{}{base}", " ".repeat(MAX_TSV_BYTES - base.len()));
        assert_eq!(exact_bytes.len(), MAX_TSV_BYTES);
        let mut exact_doc = configured_doc(
            doc_id.clone(),
            CurrencyCode::RUB,
            editable_cols.clone(),
            [r1.clone()],
            EXTENDED_MAX_ROWS,
        );
        let exact_ok = exact_doc
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 21)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: std::slice::from_ref(&r1),
                    columns: &editable_cols,
                    tsv: &exact_bytes,
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(exact_ok.applied_rows, 1);
        assert_eq!(exact_ok.total_amount.map(|m| m.minor), Some(10_000));

        // 5. Foreign row key rejected.
        let foreign = doc
            .apply_paste_versioned(
                1,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 22)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &[foreign_r],
                    columns: &editable_cols,
                    tsv: "1\t100,00",
                },
            )
            .err()
            .ok_or("foreign row key accepted")?;
        assert_eq!(foreign.problem.code, "aifina.studio.foreign_row_key");
        assert_eq!(foreign.applied_rows, 0);

        // 6. Column type spoof rejected (both schema-bound and schemaless existing-cell guard).
        let spoof_price_qty = [PasteColumnSpec {
            name: "price".into(),
            kind: PasteColumnType::Quantity,
            editable: true,
        }];
        let bad_kind = doc
            .apply_paste_versioned(
                1,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 23)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: std::slice::from_ref(&r1),
                    columns: &spoof_price_qty,
                    tsv: "5",
                },
            )
            .err()
            .ok_or("spoofed column kind accepted")?;
        assert_eq!(
            bad_kind.problem.code,
            "aifina.studio.unsupported_column_type"
        );

        // 6b. Unconfigured documents fail closed until schema, allowed rows, and max_rows are set.
        let unconfigured_cases = [
            (
                "missing_schema",
                TypedPasteDocument::new(doc_id.clone(), CurrencyCode::RUB)
                    .with_allowed_rows([r1.clone()])
                    .with_max_rows(EXTENDED_MAX_ROWS),
            ),
            (
                "missing_allowed_rows",
                TypedPasteDocument::new(doc_id.clone(), CurrencyCode::RUB)
                    .with_schema(editable_cols.clone())
                    .with_max_rows(EXTENDED_MAX_ROWS),
            ),
            (
                "missing_max_rows",
                TypedPasteDocument::new(doc_id.clone(), CurrencyCode::RUB)
                    .with_schema(editable_cols.clone())
                    .with_allowed_rows([r1.clone()]),
            ),
        ];
        for (label, mut udoc) in unconfigured_cases {
            let rej = udoc
                .apply_paste_versioned(
                    0,
                    TypedPasteRequest {
                        document_id: &doc_id,
                        client_op_id: ulid("cmd", 24)?,
                        currency: CurrencyCode::RUB,
                        capability: PasteCapability::Extended {
                            max_rows: EXTENDED_MAX_ROWS,
                        },
                        rows: std::slice::from_ref(&r1),
                        columns: &editable_cols,
                        tsv: "1\t100,00",
                    },
                )
                .err()
                .ok_or_else(|| format!("{label} document accepted paste"))?;
            assert_eq!(rej.problem.status, 422);
            assert_eq!(rej.problem.code, "aifina.studio.missing_paste_authority");
            assert_eq!(rej.applied_rows, 0);
            assert_eq!(rej.raw_tsv, "1\t100,00");
            assert_eq!(udoc.revision(), 0);
            assert_eq!(udoc.row_count(), 0);
        }

        // 6c. Unversioned apply_paste fails closed; stale concurrent attempt cannot overwrite winner.
        let mut ver_doc = configured_doc(
            doc_id.clone(),
            CurrencyCode::RUB,
            editable_cols.clone(),
            [r1.clone()],
            EXTENDED_MAX_ROWS,
        );
        let unversioned = ver_doc
            .apply_paste(TypedPasteRequest {
                document_id: &doc_id,
                client_op_id: ulid("cmd", 25)?,
                currency: CurrencyCode::RUB,
                capability: PasteCapability::Extended {
                    max_rows: EXTENDED_MAX_ROWS,
                },
                rows: std::slice::from_ref(&r1),
                columns: &editable_cols,
                tsv: "1\t100,00",
            })
            .err()
            .ok_or("unversioned apply_paste succeeded")?;
        assert_eq!(unversioned.problem.status, 422);
        assert_eq!(unversioned.problem.code, "aifina.studio.revision_required");
        assert_eq!(unversioned.applied_rows, 0);
        assert_eq!(unversioned.raw_tsv, "1\t100,00");
        assert_eq!(ver_doc.revision(), 0);
        // Two attempts prepared on revision 0: first commits, second fails with 409 revision_conflict.
        let winner = ver_doc
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 26)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: std::slice::from_ref(&r1),
                    columns: &editable_cols,
                    tsv: "1\t100,00",
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(winner.revision, 1);
        let loser = ver_doc
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 27)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: std::slice::from_ref(&r1),
                    columns: &editable_cols,
                    tsv: "9\t999,00",
                },
            )
            .err()
            .ok_or("concurrent stale attempt overwrote winner")?;
        assert_eq!(loser.problem.status, 409);
        assert_eq!(loser.problem.code, "aifina.studio.revision_conflict");
        assert_eq!(loser.applied_rows, 0);
        assert_eq!(ver_doc.revision(), 1);
        assert_eq!(ver_doc.total_amount()?.map(|m| m.minor), Some(10_000));

        // 7. Caller spoofing Extended { max_rows > authoritative max_rows_limit } is capped.
        let mut capped = configured_doc(
            doc_id.clone(),
            CurrencyCode::RUB,
            editable_cols.clone(),
            [r1.clone(), r2.clone(), ulid("row", 3)?],
            2,
        );
        let over_cap = capped
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 26)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended { max_rows: 1000 },
                    rows: &[r1.clone(), r2.clone(), ulid("row", 3)?],
                    columns: &editable_cols,
                    tsv: "1\t1,00\n1\t1,00\n1\t1,00",
                },
            )
            .err()
            .ok_or("request max_rows bypassed document cap")?;
        assert_eq!(over_cap.problem.code, "aifina.studio.paste_limit_exceeded");

        // 8. Disputed currencies CLF, UYW, UYI are blocked; JPY(0) and KWD(3) succeed.
        for code in ["CLF", "UYW", "UYI"] {
            let cur = CurrencyCode::parse(code).map_err(|e| e.to_string())?;
            let mut blocked_doc = configured_doc(
                doc_id.clone(),
                cur,
                editable_cols.clone(),
                [r1.clone()],
                EXTENDED_MAX_ROWS,
            );
            let rej = blocked_doc
                .apply_paste_versioned(
                    0,
                    TypedPasteRequest {
                        document_id: &doc_id,
                        client_op_id: ulid("cmd", 30)?,
                        currency: cur,
                        capability: PasteCapability::Extended {
                            max_rows: EXTENDED_MAX_ROWS,
                        },
                        rows: std::slice::from_ref(&r1),
                        columns: &editable_cols,
                        tsv: "1\t12345",
                    },
                )
                .err()
                .ok_or_else(|| format!("disputed currency {code} accepted"))?;
            assert_eq!(rej.problem.code, "aifina.studio.unsupported_currency");
        }
        let mut jpy_doc = configured_doc(
            doc_id.clone(),
            CurrencyCode::JPY,
            editable_cols.clone(),
            [r1.clone()],
            EXTENDED_MAX_ROWS,
        );
        let jpy_ok = jpy_doc
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 31)?,
                    currency: CurrencyCode::JPY,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: std::slice::from_ref(&r1),
                    columns: &editable_cols,
                    tsv: "1\t100",
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(jpy_ok.total_amount.map(|m| m.minor), Some(100));
        let kwd = CurrencyCode::parse("KWD").map_err(|e| e.to_string())?;
        let mut kwd_doc = configured_doc(
            doc_id.clone(),
            kwd,
            editable_cols.clone(),
            [r1.clone()],
            EXTENDED_MAX_ROWS,
        );
        let kwd_ok = kwd_doc
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 32)?,
                    currency: kwd,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: std::slice::from_ref(&r1),
                    columns: &editable_cols,
                    tsv: "1\t1,234",
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(kwd_ok.total_amount.map(|m| m.minor), Some(1_234));

        // After all rejections, original document values & revision are untouched.
        assert_eq!(doc.revision(), 1);
        assert_eq!(doc.total_amount()?.map(|m| m.minor), Some(20_000));
        assert_eq!(
            doc.cell(&r1, "price"),
            Some(TypedCellValue::Money(
                Money::new(10_000, CurrencyCode::RUB).map_err(|e| e.to_string())?
            ))
        );
        assert_eq!(
            doc.cell(&r2, "price"),
            Some(TypedCellValue::Money(
                Money::new(5_000, CurrencyCode::RUB).map_err(|e| e.to_string())?
            ))
        );

        // Retry after correction succeeds cleanly with revision 2.
        let fixed = doc
            .apply_paste_versioned(
                1,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: ulid("cmd", 40)?,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &[r1.clone(), r2.clone()],
                    columns: &editable_cols,
                    tsv: "3\t100,00\n1\t50,00",
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(fixed.revision, 2);
        assert_eq!(fixed.applied_rows, 2);
        assert_eq!(fixed.total_amount.map(|m| m.minor), Some(35_000));
        Ok(())
    }

    #[test]
    fn paste_receipt_retention_survives_past_256_subsequent_ops() -> Result<(), String> {
        let doc_id = ulid("doc", 40)?;
        let rows: Vec<_> = (1..=200)
            .map(|i| ulid("row", 2000 + i))
            .collect::<Result<_, _>>()?;
        let cols = cols_qty_price();
        let mut doc = configured_doc(
            doc_id.clone(),
            CurrencyCode::RUB,
            cols.clone(),
            rows.clone(),
            EXTENDED_MAX_ROWS,
        );

        let first_op = ulid("cmd", 1)?;
        let first_tsv = build_tsv(200, None);
        let first = doc
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: first_op.clone(),
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows,
                    columns: &cols,
                    tsv: &first_tsv,
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(first.applied_rows, 200);
        assert_eq!(first.revision, 1);
        assert_eq!(first.total_amount.map(|m| m.minor), Some(2_000_000));

        // Execute 260 additional successful ops (strictly beyond the legacy 256 eviction window).
        for step in 1..=260u64 {
            let expected_rev = step as u32;
            let op_id = ulid("cmd", 1 + step)?;
            doc.apply_paste_versioned(
                expected_rev,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: op_id,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: std::slice::from_ref(&rows[0]),
                    columns: &cols,
                    tsv: "1\t100,00",
                },
            )
            .map_err(|e| e.problem.detail)?;
        }
        assert_eq!(doc.revision(), 261);
        assert_eq!(doc.retained_receipt_count(), 261);
        assert_eq!(doc.lookup_attempt(&first_op), Some(&first));

        // Exact retry of op #1 still returns the original outcome with zero duplication.
        let replay = doc
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: first_op.clone(),
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows,
                    columns: &cols,
                    tsv: &first_tsv,
                },
            )
            .map_err(|e| e.problem.detail)?;
        assert_eq!(replay, first);
        assert_eq!(doc.row_count(), 200);
        assert_eq!(doc.revision(), 261);
        assert_eq!(doc.total_amount()?.map(|m| m.minor), Some(2_000_000));

        // Tampered retry of op #1 still returns 409 idempotency_conflict.
        let mut altered = first_tsv.clone();
        altered.replace_range(0..1, "2");
        let conflict = doc
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: first_op,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows,
                    columns: &cols,
                    tsv: &altered,
                },
            )
            .err()
            .ok_or("tampered retry past 256 ops did not conflict")?;
        assert_eq!(conflict.problem.status, 409);
        assert_eq!(conflict.problem.code, "aifina.studio.idempotency_conflict");

        // Unknown op at base revision 0 is not confused with a retained receipt.
        let unknown_op = ulid("cmd", 9999)?;
        assert_eq!(doc.lookup_attempt(&unknown_op), None);
        let unknown_rej = doc
            .apply_paste_versioned(
                0,
                TypedPasteRequest {
                    document_id: &doc_id,
                    client_op_id: unknown_op,
                    currency: CurrencyCode::RUB,
                    capability: PasteCapability::Extended {
                        max_rows: EXTENDED_MAX_ROWS,
                    },
                    rows: &rows,
                    columns: &cols,
                    tsv: &first_tsv,
                },
            )
            .err()
            .ok_or("unknown op with stale revision succeeded")?;
        assert_eq!(unknown_rej.problem.status, 409);
        assert_eq!(unknown_rej.problem.code, "aifina.studio.revision_conflict");
        Ok(())
    }
}
