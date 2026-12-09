//! Bounded row windows and sparse seek anchors for a virtualized grid.
use std::collections::BTreeMap;
use std::ops::Deref;

use aifina_core::{
    CurrencyCode, MoneyError, PrefixedUlid, QtyScaled11, RoundingMode, WireMoney, div_rounded,
};
use aifina_ports::QueryPage;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, IgnoredAny, SeqAccess, Visitor},
};
use std::{fmt, marker::PhantomData};

/// Maximum server window, independent of the total number of rows.
pub const MAX_WINDOW_ROWS: usize = 512;
/// UiSchemaV2 AfDataGrid column limit.
pub const MAX_GRID_COLUMNS: usize = 200;

/// Composite row order, including a stable tie breaker.
#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GridCursor {
    /// Bytewise sort value.
    pub sort_key: String,
    /// Stable row identifier.
    pub ulid: PrefixedUlid,
}

/// Scalar cell values that preserve exact money and primary-document quantities.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GridCell {
    /// Unformatted text.
    Text(String),
    /// Exact primary-document quantity.
    Quantity(QtyScaled11),
    /// A money cell carries its canonical currency/minor object directly.
    #[serde(untagged)]
    Money(WireMoney),
}

/// One visible data row.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GridRow {
    /// Row position and identity in the active query.
    pub key: GridCursor,
    /// Visible columns, keyed by their schema names.
    pub cells: BTreeMap<String, GridCell>,
}

/// Identifies the query revision and its pinned read snapshot.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GridSnapshot {
    /// Changes when the filter, order or query changes.
    pub query_epoch: u32,
    /// Read revision pinned across pages.
    #[serde(with = "aifina_core::money::decimal_i64")]
    pub pinned_watermark: i64,
}

/// Input fields checked together by the grid window constructor and wire decoder.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GridWindowFields {
    /// Query revision and read watermark shared by the visible rows and footer.
    #[serde(flatten)]
    pub snapshot: GridSnapshot,
    /// Ordered visible rows.
    #[serde(deserialize_with = "bounded_rows")]
    pub rows: Vec<GridRow>,
    /// Exclusive lower bound for the next window, absent at end of data.
    pub cursor: Option<GridCursor>,
    /// Up to two footer rows outside the scrolling portion of the window.
    #[serde(deserialize_with = "bounded_footer")]
    pub pinned_footer_rows: Vec<BTreeMap<String, GridCell>>,
}

// Stop accepting rows as soon as the bounded viewport is full.
fn bounded_rows<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<GridRow>, D::Error> {
    bounded_sequence::<_, _, MAX_WINDOW_ROWS>(d)
}

fn bounded_footer<'de, D: Deserializer<'de>>(
    d: D,
) -> Result<Vec<BTreeMap<String, GridCell>>, D::Error> {
    bounded_sequence::<_, _, 2>(d)
}

fn bounded_sequence<'de, D: Deserializer<'de>, T: Deserialize<'de>, const MAX: usize>(
    d: D,
) -> Result<Vec<T>, D::Error> {
    struct Bounded<T, const MAX: usize>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>, const MAX: usize> Visitor<'de> for Bounded<T, MAX> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "a sequence of at most {MAX} rows")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Vec<T>, A::Error> {
            let mut rows = Vec::with_capacity(seq.size_hint().unwrap_or(0).min(MAX));
            while rows.len() < MAX {
                let Some(row) = seq.next_element()? else {
                    return Ok(rows);
                };
                rows.push(row);
            }
            if seq.next_element::<IgnoredAny>()?.is_some() {
                return Err(de::Error::invalid_length(MAX + 1, &self));
            }
            Ok(rows)
        }
    }
    d.deserialize_seq(Bounded::<T, MAX>(PhantomData))
}

/// Validated window. Construction and deserialization enforce identical limits.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "GridWindowFields")]
pub struct GridWindowDto(GridWindowFields);

impl TryFrom<GridWindowFields> for GridWindowDto {
    type Error = &'static str;

    fn try_from(fields: GridWindowFields) -> Result<Self, Self::Error> {
        if fields.rows.len() > MAX_WINDOW_ROWS
            || fields.pinned_footer_rows.len() > 2
            || fields
                .rows
                .iter()
                .map(|r| &r.cells)
                .chain(&fields.pinned_footer_rows)
                .any(|cells| cells.len() > MAX_GRID_COLUMNS)
        {
            return Err("grid window exceeds its row or column bound");
        }
        if fields.snapshot.pinned_watermark < 0
            || fields.rows.windows(2).any(|p| p[0].key >= p[1].key)
            || fields
                .cursor
                .as_ref()
                .is_some_and(|c| Some(c) != fields.rows.last().map(|r| &r.key))
        {
            return Err("invalid snapshot or keyset order");
        }
        Ok(Self(fields))
    }
}

impl GridWindowDto {
    /// Bind an ordered SemanticQuery page to a pinned viewport. Split the analytics
    /// token at its last delimiter so a sort value may contain literal pipes.
    pub fn from_query_page(
        snapshot: GridSnapshot,
        page: QueryPage,
        pinned_footer_rows: Vec<BTreeMap<String, GridCell>>,
    ) -> Result<Self, &'static str> {
        if page
            .data
            .as_array()
            .is_none_or(|rows| rows.len() > MAX_WINDOW_ROWS)
        {
            return Err("invalid query page size");
        }
        let cursor = page
            .next_cursor
            .as_deref()
            .map(|token| {
                let (value, id) = token.rsplit_once('|').ok_or("invalid query cursor")?;
                Ok::<_, &'static str>(GridCursor {
                    sort_key: value.to_owned(),
                    ulid: PrefixedUlid::parse(id).map_err(|_| "invalid row identifier")?,
                })
            })
            .transpose()?;
        GridWindowFields {
            snapshot,
            rows: serde_json::from_value(page.data).map_err(|_| "invalid grid row")?,
            cursor,
            pinned_footer_rows,
        }
        .try_into()
    }
}

impl Deref for GridWindowDto {
    type Target = GridWindowFields;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Sparse row-offset to exclusive keyset anchors for a single query snapshot.
pub struct SeekIndex {
    snapshot: GridSnapshot,
    anchors: BTreeMap<u32, GridCursor>,
}

impl SeekIndex {
    /// Start indexing an empty snapshot.
    pub fn new(snapshot: GridSnapshot) -> Self {
        Self {
            snapshot,
            anchors: BTreeMap::new(),
        }
    }

    /// Cache the next page's position after this window.
    pub fn record(&mut self, start: u32, window: &GridWindowDto) -> Result<(), &'static str> {
        if window.snapshot != self.snapshot {
            return Err("stale grid window");
        }
        if let Some(cursor) = &window.cursor {
            let end = start
                .checked_add(u32::try_from(window.rows.len()).map_err(|_| "invalid row count")?)
                .ok_or("row offset overflow")?;
            self.anchors.insert(end, cursor.clone());
        }
        Ok(())
    }

    /// Closest cached starting point at or before the requested offset.
    pub fn at_or_before(&self, snapshot: GridSnapshot, offset: u32) -> Option<(u32, &GridCursor)> {
        if snapshot != self.snapshot {
            return None;
        }
        self.anchors
            .range(..=offset)
            .next_back()
            .map(|(pos, cursor)| (*pos, cursor))
    }
}

/// Currency-consistent totals of the selected monetary cells.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectionSummaryDto {
    /// Number of selected amounts.
    pub count: u32,
    /// Exact sum.
    pub sum: WireMoney,
    /// Arithmetic mean rounded to a minor unit. Absent for an empty selection.
    pub average: Option<WireMoney>,
    /// Smallest selected amount.
    pub min: Option<WireMoney>,
    /// Largest selected amount.
    pub max: Option<WireMoney>,
}

impl SelectionSummaryDto {
    /// Aggregate with i128 intermediate precision before narrowing to the wire range.
    pub fn calculate(
        currency: CurrencyCode,
        values: impl IntoIterator<Item = WireMoney>,
    ) -> Result<Self, MoneyError> {
        let (mut count, mut total) = (0_u32, 0_i128);
        let (mut min, mut max) = (None::<i64>, None::<i64>);
        for value in values {
            let n = value.minor_in(currency)?;
            count = count.checked_add(1).ok_or(MoneyError::Overflow)?;
            total += i128::from(n);
            min = Some(min.map_or(n, |v| v.min(n)));
            max = Some(max.map_or(n, |v| v.max(n)));
        }
        let money = |n| WireMoney::new(n, currency);
        let wire = |n| {
            i64::try_from(n)
                .map(money)
                .map_err(|_| MoneyError::Overflow)
        };
        let average = if count > 0 {
            Some(wire(div_rounded(
                total,
                i128::from(count),
                RoundingMode::HalfUp,
            )?)?)
        } else {
            None
        };
        Ok(Self {
            count,
            sum: wire(total)?,
            average,
            min: min.map(money),
            max: max.map(money),
        })
    }
}
