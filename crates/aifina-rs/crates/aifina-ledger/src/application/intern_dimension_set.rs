//! Application service for idempotent `BLAKE3` dimension set interning (`fin_dimension_set`).

use std::collections::{BTreeMap, btree_map::Entry};
use std::num::NonZeroUsize;

use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};

use crate::domain::dimensions::{
    DimensionRegistry, ExtraDimTypeCode, InternedDimensionSet, MAX_EXTRA_DIMENSIONS,
    canonicalize_extra_dimensions, verify_conflict_bytes_match,
};
use crate::domain::journal::PostingGroup;
use crate::ports::dimensions::DimensionSetRepository;

/// Operational dimension interning configuration (`1..=16`).
#[derive(Debug, Clone, Copy)]
pub struct DimensionSetConfig {
    max_dimensions: NonZeroUsize,
}

impl DimensionSetConfig {
    /// Constructs a validated dimension limit within protocol bounds (`1..=16`).
    pub fn new(max_dimensions: usize) -> Result<Self, ProblemDetails> {
        let Some(limit) = NonZeroUsize::new(max_dimensions) else {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_config",
                "max_dimensions must be in 1..=16",
            )
            .with_status(400));
        };
        if limit.get() > MAX_EXTRA_DIMENSIONS {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.invalid_config",
                format!("max_dimensions cannot exceed {MAX_EXTRA_DIMENSIONS}"),
            )
            .with_status(400));
        }
        Ok(Self {
            max_dimensions: limit,
        })
    }

    /// Configured dimension limit.
    #[must_use]
    pub const fn max_dimensions(self) -> usize {
        self.max_dimensions.get()
    }
}

/// Application service interning canonical `BLAKE3` extra-dimension tuples inside the caller's TX.
pub struct Blake3DimensionSetService<'a, R> {
    repo: &'a mut R,
    config: DimensionSetConfig,
}

impl<'a, R: DimensionSetRepository> Blake3DimensionSetService<'a, R> {
    /// Binds a transaction-scoped [`DimensionSetRepository`] and [`DimensionSetConfig`].
    pub fn new(repo: &'a mut R, config: DimensionSetConfig) -> Self {
        Self { repo, config }
    }

    /// Interns a typed map of extra dimensions (`5..N`), returning `Ok(None)` when empty
    /// (preserving `dimension_set_id = NULL`).
    pub async fn intern_dimension_set(
        &mut self,
        ctx: &TenantCtx,
        extra_dims: &BTreeMap<ExtraDimTypeCode, PrefixedUlid>,
        now_ms: i64,
    ) -> Result<Option<InternedDimensionSet>, ProblemDetails> {
        self.repo.ensure_dimensions_schema_ready().await?;
        if extra_dims.len() > self.config.max_dimensions() {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.dimension_count_exceeded",
                format!(
                    "ERR_DIMENSION_COUNT_EXCEEDED: received {} dimensions, limit is {}",
                    extra_dims.len(),
                    self.config.max_dimensions()
                ),
            )
            .with_status(422));
        }
        let Some(canonical) = canonicalize_extra_dimensions(extra_dims)? else {
            return Ok(None);
        };
        for (&dim_type, target) in &canonical.entries {
            if !self
                .repo
                .verify_extra_dim_target_owned(ctx, dim_type, target)
                .await?
            {
                return Err(ProblemDetails::from_code(
                    "aifina.ledger.foreign_dimension_target",
                    format!(
                        "ERR_FOREIGN_DIMENSION_TARGET: {} target `{}` does not belong to current org",
                        dim_type.as_str(),
                        target
                    ),
                )
                .with_status(422));
            }
        }
        let candidate_id = PrefixedUlid::generate("dim").map_err(|e| {
            ProblemDetails::from_code("aifina.ledger.id_generation_failed", e.to_string())
                .with_status(500)
        })?;
        let persisted = self
            .repo
            .intern_canonical_set(ctx, &canonical, &candidate_id, now_ms)
            .await?;
        verify_conflict_bytes_match(
            &canonical,
            &persisted.dims_jcs,
            &persisted.canonical_blake3_hex,
            &persisted.entries,
        )?;
        Ok(Some(persisted))
    }

    /// Parses and validates raw `(dim_type_code, target_ulid)` pairs, then interns via BLAKE3.
    pub async fn intern_raw_pairs(
        &mut self,
        ctx: &TenantCtx,
        pairs: &[(String, String)],
        now_ms: i64,
    ) -> Result<Option<InternedDimensionSet>, ProblemDetails> {
        let typed = DimensionRegistry::validate_raw_extra_pairs(pairs)?;
        self.intern_dimension_set(ctx, &typed, now_ms).await
    }
}

/// Check a posting against persisted sets in line order, reading each ID once in the caller's TX.
pub async fn verify_posting_dimensions(
    repo: &mut impl DimensionSetRepository,
    ctx: &TenantCtx,
    posting: &PostingGroup,
    storage_error: impl FnOnce(&'static str) -> ProblemDetails,
) -> Result<(), ProblemDetails> {
    let mut sets = BTreeMap::new();
    for line in posting.entries.iter().flat_map(|entry| &entry.lines) {
        if let Some(id) = &line.dimension_set_id {
            let stored = match sets.entry(id) {
                Entry::Occupied(hit) => hit.into_mut(),
                Entry::Vacant(slot) => slot.insert(
                    repo.get_dimension_set(ctx, id)
                        .await?
                        .map(|set| set.entries),
                ),
            };
            if stored.as_ref() != Some(&line.leg.extra_dims) {
                return Err(storage_error("dimension set does not match line"));
            }
        } else if !line.leg.extra_dims.is_empty() {
            return Err(storage_error("missing dimension set"));
        }
    }
    Ok(())
}
