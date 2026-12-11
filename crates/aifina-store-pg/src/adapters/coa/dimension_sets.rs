//! PostgreSQL 19 [`DimensionSetRepository`] implementation (`BLAKE3` idempotent interning & lookup).

use std::collections::BTreeMap;

use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::domain::dimensions::{
    CanonicalDimensionSet, DimensionRegistry, ExtraDimTypeCode, InternedDimensionSet,
    verify_conflict_bytes_match, verify_dimension_set_bijection,
};
use aifina_ledger::ports::dimensions::DimensionSetRepository;

use super::{PgCoaRepository, db_err, invalid};

impl PgCoaRepository<'_> {
    async fn load_entries(
        &mut self,
        ctx: &TenantCtx,
        dim_set_id: &str,
    ) -> Result<BTreeMap<ExtraDimTypeCode, PrefixedUlid>, ProblemDetails> {
        let rows: Vec<(String, String)> = sqlx::query_as(include_str!(
            "../../../sql/coa_dimensions/queries/select_dim_entries.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(dim_set_id)
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db_err)?;
        DimensionRegistry::validate_raw_extra_pairs(&rows)
    }
}

impl DimensionSetRepository for PgCoaRepository<'_> {
    async fn ensure_dimensions_schema_ready(&mut self) -> Result<(), ProblemDetails> {
        use aifina_ledger::ports::coa::CoaRepository;
        self.ensure_coa_schema_ready().await
    }

    async fn intern_canonical_set(
        &mut self,
        ctx: &TenantCtx,
        canonical: &CanonicalDimensionSet,
        candidate_id: &PrefixedUlid,
        now_ms: i64,
    ) -> Result<InternedDimensionSet, ProblemDetails> {
        let dim_count = i64::try_from(canonical.dim_count()).map_err(invalid)?;
        let inserted = sqlx::query(include_str!(
            "../../../sql/coa_dimensions/queries/insert_dim_set_ignore.sql"
        ))
        .bind(candidate_id.as_str())
        .bind(ctx.org_id.as_str())
        .bind(now_ms)
        .bind(&canonical.canonical_blake3_hex)
        .bind(&canonical.dims_jcs)
        .bind(dim_count)
        .execute(&mut *self.conn)
        .await
        .map_err(db_err)?
        .rows_affected();

        if inserted == 1 {
            for (code, target) in &canonical.entries {
                sqlx::query(include_str!(
                    "../../../sql/coa_dimensions/queries/insert_dim_entry.sql"
                ))
                .bind(ctx.org_id.as_str())
                .bind(candidate_id.as_str())
                .bind(code.as_str())
                .bind(target.as_str())
                .execute(&mut *self.conn)
                .await
                .map_err(db_err)?;
            }
            return Ok(InternedDimensionSet {
                dimension_set_id: candidate_id.clone(),
                canonical_blake3_hex: canonical.canonical_blake3_hex.clone(),
                dims_jcs: canonical.dims_jcs.clone(),
                dim_count,
                entries: canonical.entries.clone(),
                created: true,
            });
        }

        // Conflict winner already exists: fetch stored header + child entries and verify exact bytes & bijection.
        let (existing_id, stored_hex, stored_jcs, stored_count): (String, String, String, i64) =
            sqlx::query_as(include_str!(
                "../../../sql/coa_dimensions/queries/select_dim_set_by_hash.sql"
            ))
            .bind(ctx.org_id.as_str())
            .bind(&canonical.canonical_blake3_hex)
            .fetch_one(&mut *self.conn)
            .await
            .map_err(db_err)?;
        let entries = self.load_entries(ctx, &existing_id).await?;
        verify_conflict_bytes_match(canonical, &stored_jcs, &stored_hex, &entries)?;
        if stored_count != i64::try_from(entries.len()).map_err(invalid)? {
            return Err(ProblemDetails::from_code(
                "aifina.ledger.dimension_set_corrupt",
                "ERR_DIMENSION_SET_BIJECTION: stored dim_count differs from entry count",
            )
            .with_status(409));
        }

        Ok(InternedDimensionSet {
            dimension_set_id: PrefixedUlid::parse(&existing_id).map_err(invalid)?,
            canonical_blake3_hex: stored_hex,
            dims_jcs: stored_jcs,
            dim_count: stored_count,
            entries,
            created: false,
        })
    }

    async fn get_dimension_set(
        &mut self,
        ctx: &TenantCtx,
        dimension_set_id: &PrefixedUlid,
    ) -> Result<Option<InternedDimensionSet>, ProblemDetails> {
        let row: Option<(String, String, String, i64)> = sqlx::query_as(include_str!(
            "../../../sql/coa_dimensions/queries/select_dim_set_by_id.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(dimension_set_id.as_str())
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db_err)?;
        let Some((id_s, hex, jcs, count)) = row else {
            return Ok(None);
        };
        let entries = self.load_entries(ctx, &id_s).await?;
        verify_dimension_set_bijection(&jcs, &hex, &entries)?;
        Ok(Some(InternedDimensionSet {
            dimension_set_id: PrefixedUlid::parse(&id_s).map_err(invalid)?,
            canonical_blake3_hex: hex,
            dims_jcs: jcs,
            dim_count: count,
            entries,
            created: false,
        }))
    }

    async fn find_sets_by_target(
        &mut self,
        ctx: &TenantCtx,
        dim_type: ExtraDimTypeCode,
        target_ulid: &PrefixedUlid,
    ) -> Result<Vec<PrefixedUlid>, ProblemDetails> {
        let ids: Vec<String> = sqlx::query_scalar(include_str!(
            "../../../sql/coa_dimensions/queries/find_dim_sets_by_target.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(dim_type.as_str())
        .bind(target_ulid.as_str())
        .fetch_all(&mut *self.conn)
        .await
        .map_err(db_err)?;
        ids.into_iter()
            .map(|s| PrefixedUlid::parse(&s).map_err(invalid))
            .collect()
    }

    async fn verify_extra_dim_target_owned(
        &mut self,
        ctx: &TenantCtx,
        dim_type: ExtraDimTypeCode,
        target: &PrefixedUlid,
    ) -> Result<bool, ProblemDetails> {
        match dim_type {
            ExtraDimTypeCode::Item => sqlx::query_scalar::<_, bool>(include_str!(
                "../../../sql/coa_dimensions/queries/check_extra_item_owned.sql"
            ))
            .bind(ctx.org_id.as_str())
            .bind(target.as_str())
            .fetch_one(&mut *self.conn)
            .await
            .map_err(db_err),
            ExtraDimTypeCode::Warehouse => sqlx::query_scalar::<_, bool>(include_str!(
                "../../../sql/coa_dimensions/queries/check_extra_warehouse_owned.sql"
            ))
            .bind(ctx.org_id.as_str())
            .bind(target.as_str())
            .fetch_one(&mut *self.conn)
            .await
            .map_err(db_err),
            ExtraDimTypeCode::TaxObligation => sqlx::query_scalar::<_, bool>(include_str!(
                "../../../sql/coa_dimensions/queries/check_extra_tax_obligation_owned.sql"
            ))
            .bind(ctx.org_id.as_str())
            .bind(target.as_str())
            .fetch_one(&mut *self.conn)
            .await
            .map_err(db_err),
            ExtraDimTypeCode::CstObject => sqlx::query_scalar::<_, bool>(include_str!(
                "../../../sql/coa_dimensions/queries/check_extra_cst_object_owned.sql"
            ))
            .bind(ctx.org_id.as_str())
            .bind(target.as_str())
            .fetch_one(&mut *self.conn)
            .await
            .map_err(db_err),
            ExtraDimTypeCode::LeaseContract | ExtraDimTypeCode::IgkRef => {
                sqlx::query_scalar::<_, bool>(include_str!(
                    "../../../sql/coa_dimensions/queries/check_extra_contract_ref_owned.sql"
                ))
                .bind(ctx.org_id.as_str())
                .bind(target.as_str())
                .bind(dim_type.as_str())
                .fetch_one(&mut *self.conn)
                .await
                .map_err(db_err)
            }
            ExtraDimTypeCode::CostLot | ExtraDimTypeCode::FaAsset | ExtraDimTypeCode::MpCabinet => {
                sqlx::query_scalar::<_, bool>(include_str!(
                    "../../../sql/coa_dimensions/queries/check_extra_registered_owned.sql"
                ))
                .bind(ctx.org_id.as_str())
                .bind(target.as_str())
                .bind(dim_type.as_str())
                .fetch_one(&mut *self.conn)
                .await
                .map_err(db_err)
            }
        }
    }
}
