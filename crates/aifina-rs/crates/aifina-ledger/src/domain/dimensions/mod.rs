//! Hybrid analytical dimensions: 4 hot slots + `open_item_id` + `BLAKE3` deduplicated tuples.

pub mod blake3_dimension_set;
pub mod dimension_registry;

pub use blake3_dimension_set::{
    CanonicalDimensionSet, InternedDimensionSet, canonicalize_extra_dimensions,
    verify_conflict_bytes_match, verify_dimension_set_bijection,
};
pub use dimension_registry::{
    DimCode, DimensionRegistry, ExtraDimTypeCode, HotDimensionSlots, HotSlotCode,
    MAX_EXTRA_DIMENSIONS, SubkontoSchema,
};
