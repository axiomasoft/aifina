//! Negative inner product on the same integer lattice as native projections.
//! Bind text first so pgvector rejects non-finite or wrong-dimension values.
pub(super) const SIMILARITY: &str =
    "CAST(-(e.embedding <#> CAST(CAST($3 AS text) AS halfvec(512))) AS bigint)";
