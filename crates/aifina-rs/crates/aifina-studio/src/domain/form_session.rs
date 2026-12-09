//! Atomic, sparse edits to a single-currency form document.
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use aifina_core::{
    CurrencyCode, Money, MoneyError, PrefixedUlid, RoundingMode, WireMoney, div_rounded,
};
use serde::Serialize;

use crate::ports::domain_calculator::{AccumulatorView, Calculation, DocState, DomainCalculator};

/// Rejected edits leave the committed document and its revisions intact.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FormError {
    /// Formulas have a dependency cycle.
    CyclicFormulaDep,
    /// Clipboard text is not an exact decimal amount.
    InvalidDecimal,
    /// Row/column coordinates are absent, repeated, or outside the selected rectangle.
    InvalidRange,
    /// Monetary arithmetic or currency validation failed.
    Money(MoneyError),
    /// A delayed cascade belongs to an earlier edit.
    StaleCascade,
    /// The revision counter cannot advance.
    RevisionOverflow,
    /// Snapshot encoding failed.
    StateEncoding,
}

impl From<MoneyError> for FormError {
    fn from(error: MoneyError) -> Self {
        Self::Money(error)
    }
}

/// Parse a signed spreadsheet decimal with a point or comma at the supplied currency scale.
/// Only the first discarded digit affects HalfUp, including for negative ties.
pub fn parse_excel_money_minor(text: &str, scale: u8) -> Result<i64, FormError> {
    let text = text.trim();
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    let (whole, fraction) = unsigned.split_once(['.', ',']).unwrap_or((unsigned, ""));
    if whole.is_empty()
        || !whole
            .bytes()
            .chain(fraction.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(FormError::InvalidDecimal);
    }
    let mut digits: i128 = whole.parse().map_err(|_| MoneyError::Overflow)?;
    let mut fraction = fraction.bytes().map(|b| b - b'0');
    for _ in 0..scale {
        digits = digits
            .checked_mul(10)
            .and_then(|v| v.checked_add(i128::from(fraction.next().unwrap_or(0))))
            .ok_or(MoneyError::Overflow)?;
    }
    digits = digits
        .checked_mul(10)
        .and_then(|v| v.checked_add(i128::from(fraction.next().unwrap_or(0))))
        .ok_or(MoneyError::Overflow)?;
    let rounded = div_rounded(
        if text.starts_with('-') {
            -digits
        } else {
            digits
        },
        10,
        RoundingMode::HalfUp,
    )?;
    let minor = i64::try_from(rounded).map_err(|_| MoneyError::Overflow)?;
    if minor.unsigned_abs() > aifina_core::MAX_GL_MINOR as u64 {
        return Err(MoneyError::AmountOutOfRange(minor).into());
    }
    Ok(minor)
}

/// Formula dependencies indexed once, directed from edited input to derived field.
#[derive(Default, Serialize)]
#[serde(transparent)]
pub struct DirtyConeDag {
    edges: BTreeMap<String, BTreeSet<String>>,
    #[serde(skip)]
    rank: BTreeMap<String, usize>,
}

impl DirtyConeDag {
    /// Establish a deterministic topological order, rejecting any cycle at session creation.
    pub fn new(edges: impl IntoIterator<Item = (String, String)>) -> Result<Self, FormError> {
        let mut dag = Self::default();
        let mut degrees = BTreeMap::<String, usize>::new();
        for (src, dst) in edges {
            degrees.entry(src.clone()).or_default();
            if dag.edges.entry(src).or_default().insert(dst.clone()) {
                *degrees.entry(dst).or_default() += 1;
            }
        }
        let mut ready: VecDeque<_> = degrees
            .iter()
            .filter(|(_, n)| **n == 0)
            .map(|(s, _)| s.clone())
            .collect();
        while let Some(node) = ready.pop_front() {
            for next in dag.edges.get(&node).into_iter().flatten() {
                let degree = degrees.get_mut(next).ok_or(FormError::CyclicFormulaDep)?;
                *degree -= 1;
                if *degree == 0 {
                    ready.push_back(next.clone());
                }
            }
            dag.rank.insert(node, dag.rank.len());
        }
        if dag.rank.len() != degrees.len() {
            return Err(FormError::CyclicFormulaDep);
        }
        Ok(dag)
    }

    /// Only traverse reachable fields. Shared descendants appear exactly once.
    pub fn cone(&self, inputs: impl IntoIterator<Item = String>) -> Vec<String> {
        let mut pending: Vec<_> = inputs.into_iter().collect();
        let mut seen = BTreeSet::new();
        while let Some(node) = pending.pop() {
            if seen.insert(node.clone()) {
                pending.extend(self.edges.get(&node).into_iter().flatten().cloned());
            }
        }
        let mut fields: Vec<_> = seen.into_iter().collect();
        fields.sort_by_key(|s| self.rank.get(s).copied());
        fields
    }
}

/// Stable row identities map to the money fields of a form.
pub type DocumentRows = BTreeMap<PrefixedUlid, BTreeMap<String, Money>>;
/// Values staged at exact document coordinates.
pub type CellEdits = BTreeMap<(PrefixedUlid, String), Money>;

/// Cached column totals and calculator-owned running values.
#[derive(Default, Debug, PartialEq, Eq, Serialize)]
pub struct Accumulators {
    totals: HashMap<String, Money>,
    calculated: HashMap<String, Money>,
}

impl Accumulators {
    /// Committed total for a column.
    pub fn total(&self, column: &str) -> Option<Money> {
        self.totals.get(column).copied()
    }
    /// Last value of a calculator-owned accumulator.
    pub fn calculated(&self, name: &str) -> Option<Money> {
        self.calculated.get(name).copied()
    }
}

/// RFC 6902 add to an existing row object (also replaces an existing field).
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(tag = "op", rename_all = "lowercase")]
pub enum CellPatch {
    /// Set a money field at its escaped RFC 6901 path.
    Add {
        /// Absolute JSON pointer.
        path: String,
        /// Currency-tagged decimal-string amount.
        value: WireMoney,
    },
}

/// Receipt published only after the whole edit commits.
#[derive(Clone, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EditReceipt {
    /// Monotonic patch sequence.
    pub sequence: u32,
    /// Generation to fence asynchronous results.
    pub cascade_gen: u32,
    /// Originating operation for client echo suppression.
    pub ack_client_op_id: PrefixedUlid,
    /// Complete patch against the previous document.
    pub patch: Vec<CellPatch>,
}

/// Explicit rectangle resolved by the renderer before pasting.
pub struct PasteTsvRange<'a> {
    /// Stable row IDs in display order.
    pub rows: &'a [PrefixedUlid],
    /// Column keys in display order.
    pub columns: &'a [&'a str],
    /// Tab-separated values and newline-separated rows.
    pub tsv: &'a str,
}

/// A compressed, content-addressed checkpoint of the current form.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StateToken {
    /// BLAKE3 of the uncompressed canonical snapshot.
    pub digest: [u8; 32],
    /// Zstandard frame containing the canonical snapshot.
    pub compressed: Vec<u8>,
}

/// Committed document, revisions, and incremental monetary totals.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FormSession {
    rows: DocumentRows,
    currency: CurrencyCode,
    scale: u8,
    dag: DirtyConeDag,
    accumulators: Accumulators,
    sequence: u32,
    cascade_gen: u32,
    ack_client_op_id: Option<PrefixedUlid>,
}

impl FormSession {
    /// Encode the revision with the host's zstd compressor and BLAKE3 digest primitive.
    pub fn state_token<E>(
        &self,
        zstd_compress: impl FnOnce(&[u8], i32) -> Result<Vec<u8>, E>,
        blake3_digest: impl FnOnce(&[u8]) -> [u8; 32],
    ) -> Result<StateToken, FormError> {
        let bytes =
            aifina_core::canonicalize_jcs_bytes(self).map_err(|_| FormError::StateEncoding)?;
        Ok(StateToken {
            digest: blake3_digest(&bytes),
            compressed: zstd_compress(&bytes, 3).map_err(|_| FormError::StateEncoding)?,
        })
    }

    /// Initialize accumulators once over the full input document.
    pub fn new(
        rows: DocumentRows,
        currency: CurrencyCode,
        scale: u8,
        dag: DirtyConeDag,
    ) -> Result<Self, FormError> {
        let mut totals = HashMap::<String, i128>::new();
        for row in rows.values() {
            for (field, money) in row {
                let minor = validate_money(*money, currency)?;
                *totals.entry(field.clone()).or_default() += i128::from(minor);
            }
        }
        let accumulators = Accumulators {
            totals: checked_totals(totals, currency)?,
            ..Default::default()
        };
        Ok(Self {
            rows,
            currency,
            scale,
            dag,
            accumulators,
            sequence: 0,
            cascade_gen: 0,
            ack_client_op_id: None,
        })
    }

    /// Current committed document.
    pub fn rows(&self) -> &DocumentRows {
        &self.rows
    }
    /// Current committed accumulators.
    pub fn accumulators(&self) -> &Accumulators {
        &self.accumulators
    }
    /// Committed patch sequence.
    pub fn sequence(&self) -> u32 {
        self.sequence
    }
    /// Most recently acknowledged client operation.
    pub fn ack_client_op_id(&self) -> Option<&PrefixedUlid> {
        self.ack_client_op_id.as_ref()
    }
    /// Active asynchronous generation.
    pub fn cascade_gen(&self) -> u32 {
        self.cascade_gen
    }

    /// Parse the full rectangle, evaluate its dirty cone, then commit all changes together.
    pub fn apply_t0_atomic(
        &mut self,
        op: PrefixedUlid,
        paste: PasteTsvRange<'_>,
        calculator: &impl DomainCalculator,
    ) -> Result<EditReceipt, FormError> {
        let mut edits = CellEdits::new();
        if paste.rows.is_empty() || paste.columns.is_empty() {
            return Err(FormError::InvalidRange);
        }
        let mut lines = paste.tsv.lines();
        for id in paste.rows {
            if !self.rows.contains_key(id) {
                return Err(FormError::InvalidRange);
            }
            let mut cells = lines.next().ok_or(FormError::InvalidRange)?.split('\t');
            for &column in paste.columns {
                let minor = parse_excel_money_minor(
                    cells.next().ok_or(FormError::InvalidRange)?,
                    self.scale,
                )?;
                if column.is_empty()
                    || edits
                        .insert(
                            (id.clone(), column.to_owned()),
                            Money::new(minor, self.currency)?,
                        )
                        .is_some()
                {
                    return Err(FormError::InvalidRange);
                }
            }
            if cells.next().is_some() {
                return Err(FormError::InvalidRange);
            }
        }
        if lines.next().is_some() {
            return Err(FormError::InvalidRange);
        }
        let totals = self.proposed_totals(&edits)?;
        let cone = self.dag.cone(paste.columns.iter().map(|s| (*s).to_owned()));
        let calculation = calculator.recalculate_t0(
            &DocState {
                rows: &self.rows,
                edits: &edits,
            },
            &cone,
            &AccumulatorView {
                current: &self.accumulators,
                proposed: &totals,
            },
        )?;
        let generation = self
            .cascade_gen
            .checked_add(1)
            .ok_or(FormError::RevisionOverflow)?;
        self.commit(op, generation, edits, calculation)
    }

    /// Apply a delayed result only if its originating edit still owns the generation.
    pub fn apply_t1(
        &mut self,
        generation: u32,
        calculation: Calculation,
    ) -> Result<EditReceipt, FormError> {
        let op = self
            .ack_client_op_id
            .clone()
            .filter(|_| generation == self.cascade_gen)
            .ok_or(FormError::StaleCascade)?;
        self.commit(op, generation, CellEdits::new(), calculation)
    }

    fn proposed_totals(&self, edits: &CellEdits) -> Result<HashMap<String, Money>, FormError> {
        let mut staged = HashMap::new();
        for ((id, field), value) in edits {
            let row = self.rows.get(id).ok_or(FormError::InvalidRange)?;
            let minor = validate_money(*value, self.currency)?;
            let old = row.get(field).map_or(0, |v| v.minor);
            let sum = staged.entry(field.clone()).or_insert_with(|| {
                i128::from(self.accumulators.total(field).map_or(0, |m| m.minor))
            });
            *sum += i128::from(minor) - i128::from(old);
        }
        checked_totals(staged, self.currency)
    }

    fn commit(
        &mut self,
        op: PrefixedUlid,
        generation: u32,
        mut edits: CellEdits,
        calculation: Calculation,
    ) -> Result<EditReceipt, FormError> {
        edits.extend(calculation.patch);
        let totals = self.proposed_totals(&edits)?;
        for value in calculation.accumulators.values() {
            validate_money(*value, self.currency)?;
        }
        let sequence = self
            .sequence
            .checked_add(1)
            .ok_or(FormError::RevisionOverflow)?;
        let mut patch = Vec::with_capacity(edits.len());
        for ((id, field), value) in edits {
            let escaped = field.replace('~', "~0").replace('/', "~1");
            patch.push(CellPatch::Add {
                path: format!("/rows/{id}/{escaped}"),
                value: value.into(),
            });
            self.rows.entry(id).or_default().insert(field, value);
        }
        self.accumulators.totals.extend(totals);
        self.accumulators
            .calculated
            .extend(calculation.accumulators);
        self.sequence = sequence;
        self.cascade_gen = generation;
        self.ack_client_op_id = Some(op.clone());
        Ok(EditReceipt {
            sequence,
            cascade_gen: generation,
            ack_client_op_id: op,
            patch,
        })
    }
}

fn validate_money(value: Money, currency: CurrencyCode) -> Result<i64, FormError> {
    Money::new(value.minor, value.currency)?;
    Ok(WireMoney::from(value).minor_in(currency)?)
}

fn checked_totals(
    totals: HashMap<String, i128>,
    currency: CurrencyCode,
) -> Result<HashMap<String, Money>, FormError> {
    totals
        .into_iter()
        .map(|(field, total)| {
            let minor = i64::try_from(total).map_err(|_| MoneyError::Overflow)?;
            Ok((field, Money::new(minor, currency)?))
        })
        .collect()
}
