//! Hybrid typed analytical dimensions: 4 hot slots + dedicated `open_item_id` + typed extra dimensions `5..N`.
//!
//! Zero `ANYREF`, zero untyped JSON values in public signatures, `#![forbid(unsafe_code)]`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use aifina_core::{PartyId, PrefixedUlid, ProblemDetails};
use serde::{Deserialize, Serialize};

/// Maximum number of extra analytical dimensions stored in a single `fin_dimension_set` tuple.
pub const MAX_EXTRA_DIMENSIONS: usize = 16;

/// Four hot analytical slots stored directly on `fin_journal_line` with composite `(org_id, <slot>)` FKs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum HotSlotCode {
    /// Counterparty dimension (`party_id` -> `party_party`).
    Party,
    /// Contract dimension (`contract_id` -> `cat_contract`).
    Contract,
    /// Business direction / branch dimension (`direction_id` -> `ref_direction`).
    Direction,
    /// Income / expense / cash-flow article (`article_id` -> `ref_article`).
    Article,
}

impl HotSlotCode {
    /// Canonical wire and schema string code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Party => "PARTY",
            Self::Contract => "CONTRACT",
            Self::Direction => "DIRECTION",
            Self::Article => "ARTICLE",
        }
    }

    /// Parses a hot slot code if recognized.
    #[must_use]
    pub fn parse_opt(raw: &str) -> Option<Self> {
        match raw {
            "PARTY" => Some(Self::Party),
            "CONTRACT" => Some(Self::Contract),
            "DIRECTION" => Some(Self::Direction),
            "ARTICLE" => Some(Self::Article),
            _ => None,
        }
    }
}

/// Typed extra analytical dimension codes `5..N` deduplicated via `BLAKE3` `fin_dimension_set`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ExtraDimTypeCode {
    /// Inventory / product SKU item.
    Item,
    /// Storage warehouse / location.
    Warehouse,
    /// FIFO / AVCO cost lot identifier.
    CostLot,
    /// Fixed asset card identifier.
    FaAsset,
    /// Lease agreement identifier.
    LeaseContract,
    /// Marketplace cabinet identifier.
    MpCabinet,
    /// Custom studio extension object (`cst_*`).
    CstObject,
    /// Tax obligation identifier.
    TaxObligation,
    /// Government / escrow contract reference.
    IgkRef,
}

impl ExtraDimTypeCode {
    /// Canonical uppercase code stored in `fin_dimension_set_entry.dim_type_code` and JCS keys.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Item => "ITEM",
            Self::Warehouse => "WAREHOUSE",
            Self::CostLot => "COST_LOT",
            Self::FaAsset => "FA_ASSET",
            Self::LeaseContract => "LEASE_CONTRACT",
            Self::MpCabinet => "MP_CABINET",
            Self::CstObject => "CST_OBJECT",
            Self::TaxObligation => "TAX_OBLIGATION",
            Self::IgkRef => "IGK_REF",
        }
    }

    /// All registered extra dimension codes in canonical order.
    #[must_use]
    pub const fn all() -> &'static [Self] {
        &[
            Self::Item,
            Self::Warehouse,
            Self::CostLot,
            Self::FaAsset,
            Self::LeaseContract,
            Self::MpCabinet,
            Self::CstObject,
            Self::TaxObligation,
            Self::IgkRef,
        ]
    }
}

impl fmt::Display for ExtraDimTypeCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Any analytical dimension required by an account's `subkonto_schema` (hot slot or extra dim).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DimCode {
    /// One of the 4 direct hot slots.
    Hot(HotSlotCode),
    /// One of the typed extra dimensions `5..N`.
    Extra(ExtraDimTypeCode),
}

impl DimCode {
    /// Canonical string representation.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hot(h) => h.as_str(),
            Self::Extra(e) => e.as_str(),
        }
    }

    /// Parses either a hot slot or a registered extra dimension code.
    pub fn parse(raw: &str) -> Result<Self, ProblemDetails> {
        if let Some(h) = HotSlotCode::parse_opt(raw) {
            return Ok(Self::Hot(h));
        }
        DimensionRegistry::parse_extra_dim_code(raw).map(Self::Extra)
    }
}

impl Serialize for DimCode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for DimCode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(|e| serde::de::Error::custom(e.detail))
    }
}

/// Direct hot-slot bindings plus dedicated `open_item_id` on a journal line.
///
/// `open_item_id` is strictly separated from `fin_dimension_set` so single-use open items
/// never explode the cardinality of the deduplicated BLAKE3 pool.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HotDimensionSlots {
    /// Counterparty hot slot (`party_party`).
    pub party_id: Option<PartyId>,
    /// Contract hot slot (`cat_contract`).
    pub contract_id: Option<PrefixedUlid>,
    /// Direction hot slot (`ref_direction`).
    pub direction_id: Option<PrefixedUlid>,
    /// Article hot slot (`ref_article`).
    pub article_id: Option<PrefixedUlid>,
    /// Dedicated open-item trace column (never placed inside `fin_dimension_set`).
    pub open_item_id: Option<PrefixedUlid>,
}

impl HotDimensionSlots {
    /// Checks whether a given hot slot is populated.
    #[must_use]
    pub const fn has_slot(&self, slot: HotSlotCode) -> bool {
        match slot {
            HotSlotCode::Party => self.party_id.is_some(),
            HotSlotCode::Contract => self.contract_id.is_some(),
            HotSlotCode::Direction => self.direction_id.is_some(),
            HotSlotCode::Article => self.article_id.is_some(),
        }
    }

    /// Returns all populated `(HotSlotCode, PrefixedUlid)` pairs for target-ownership verification.
    #[must_use]
    pub fn populated_targets(&self) -> Vec<(HotSlotCode, PrefixedUlid)> {
        let mut out = Vec::with_capacity(4);
        if let Some(p) = &self.party_id {
            out.push((HotSlotCode::Party, PrefixedUlid::from(p.clone())));
        }
        if let Some(c) = &self.contract_id {
            out.push((HotSlotCode::Contract, c.clone()));
        }
        if let Some(d) = &self.direction_id {
            out.push((HotSlotCode::Direction, d.clone()));
        }
        if let Some(a) = &self.article_id {
            out.push((HotSlotCode::Article, a.clone()));
        }
        out
    }
}

/// Declarative per-account analytical dimension requirements (`fin_account_version.subkonto_schema`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubkontoSchema {
    /// Required analytical dimensions (hot slots and/or extra dims `5..N`).
    #[serde(default)]
    pub required_dims: BTreeSet<DimCode>,
    /// Whether this account tracks turnovers only without carrying analytical closing balances.
    #[serde(default)]
    pub turnovers_only: bool,
}

impl SubkontoSchema {
    /// Parses a canonical JCS `subkonto_schema` JSON string (accepts `"{}"` as empty default).
    pub fn parse_json(raw: &str) -> Result<Self, ProblemDetails> {
        aifina_core::scan_json_strict(raw.as_bytes()).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.ledger.invalid_subkonto_schema",
                format!("invalid subkonto_schema JSON: {e}"),
            )
            .with_status(400)
        })?;
        serde_json::from_str(raw).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.ledger.invalid_subkonto_schema",
                format!("invalid subkonto_schema structure: {e}"),
            )
            .with_status(400)
        })
    }

    /// Serializes to canonical RFC 8785 JCS text.
    pub fn to_jcs_string(&self) -> Result<String, ProblemDetails> {
        aifina_core::canonicalize_jcs_string(self).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.ledger.invalid_subkonto_schema",
                format!("failed to canonicalize subkonto_schema: {e}"),
            )
            .with_status(500)
        })
    }
}

/// Pure registry validating extra dimension codes, hot-slot exclusion, cardinality and required subkonto.
pub struct DimensionRegistry;

impl DimensionRegistry {
    /// Strictly parses an extra dimension code (`5..N`), rejecting hot slots, `OPEN_ITEM`, and unknown codes.
    pub fn parse_extra_dim_code(raw: &str) -> Result<ExtraDimTypeCode, ProblemDetails> {
        if HotSlotCode::parse_opt(raw).is_some() {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.hot_slot_in_dimension_set",
                format!(
                    "ERR_HOT_SLOT_FORBIDDEN_IN_DIMENSION_SET: `{raw}` must use its dedicated hot slot column"
                ),
            )
            .with_status(422));
        }
        if raw == "OPEN_ITEM" {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.open_item_in_dimension_set",
                "ERR_OPEN_ITEM_FORBIDDEN_IN_DIMENSION_SET: `OPEN_ITEM` must use dedicated `open_item_id` column",
            )
            .with_status(422));
        }
        match raw {
            "ITEM" => Ok(ExtraDimTypeCode::Item),
            "WAREHOUSE" => Ok(ExtraDimTypeCode::Warehouse),
            "COST_LOT" => Ok(ExtraDimTypeCode::CostLot),
            "FA_ASSET" => Ok(ExtraDimTypeCode::FaAsset),
            "LEASE_CONTRACT" => Ok(ExtraDimTypeCode::LeaseContract),
            "MP_CABINET" => Ok(ExtraDimTypeCode::MpCabinet),
            "CST_OBJECT" => Ok(ExtraDimTypeCode::CstObject),
            "TAX_OBLIGATION" => Ok(ExtraDimTypeCode::TaxObligation),
            "IGK_REF" => Ok(ExtraDimTypeCode::IgkRef),
            other => Err(ProblemDetails::from_code(
                "aifina.ledger.unknown_dimension_type",
                format!("ERR_UNKNOWN_DIMENSION_TYPE: unregistered dimension `{other}`"),
            )
            .with_status(422)),
        }
    }

    /// Validates raw `(dim_type_code, target_ulid)` pairs before interning, rejecting duplicates,
    /// hot slots, `OPEN_ITEM`, unknown codes, invalid ULIDs, and `len > 16`.
    pub fn validate_raw_extra_pairs(
        pairs: &[(String, String)],
    ) -> Result<BTreeMap<ExtraDimTypeCode, PrefixedUlid>, ProblemDetails> {
        if pairs.len() > MAX_EXTRA_DIMENSIONS {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.dimension_count_exceeded",
                format!(
                    "ERR_DIMENSION_COUNT_EXCEEDED: received {} dimensions, maximum is {}",
                    pairs.len(),
                    MAX_EXTRA_DIMENSIONS
                ),
            )
            .with_status(422));
        }
        let mut out = BTreeMap::new();
        for (raw_code, raw_target) in pairs {
            let code = Self::parse_extra_dim_code(raw_code)?;
            let target = PrefixedUlid::parse(raw_target).map_err(|e| {
                ProblemDetails::from_code(
                    "aifina.ledger.invalid_dimension_target",
                    format!("invalid target ULID for `{}`: {e}", code.as_str()),
                )
                .with_status(422)
            })?;
            if out.insert(code, target).is_some() {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.duplicate_dimension_type",
                    format!(
                        "ERR_DUPLICATE_DIMENSION_TYPE: duplicate dimension `{}`",
                        code.as_str()
                    ),
                )
                .with_status(422));
            }
        }
        Ok(out)
    }

    /// Validates that a journal leg supplies all dimensions required by `schema`.
    pub fn validate_leg_dimensions(
        account_code: &str,
        schema: &SubkontoSchema,
        hot: &HotDimensionSlots,
        extra: &BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
    ) -> Result<(), ProblemDetails> {
        if extra.len() > MAX_EXTRA_DIMENSIONS {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.dimension_count_exceeded",
                format!(
                    "ERR_DIMENSION_COUNT_EXCEEDED: account `{account_code}` received {} extra dimensions (max {MAX_EXTRA_DIMENSIONS})",
                    extra.len()
                ),
            )
            .with_status(422));
        }
        for req in &schema.required_dims {
            let present = match req {
                DimCode::Hot(h) => hot.has_slot(*h),
                DimCode::Extra(e) => extra.contains_key(e),
            };
            if !present {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.missing_required_subkonto",
                    format!(
                        "ERR_MISSING_REQUIRED_SUBKONTO: account `{account_code}` requires dimension `{}`",
                        req.as_str()
                    ),
                )
                .with_status(422));
            }
        }
        Ok(())
    }
}
