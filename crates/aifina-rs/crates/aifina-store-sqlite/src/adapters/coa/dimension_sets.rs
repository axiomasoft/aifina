//! SQLite 3.54+ STRICT [`DimensionSetRepository`] implementation (`BLAKE3` deduplication).

use std::collections::BTreeMap;

use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use aifina_ledger::domain::dimensions::{
    CanonicalDimensionSet, DimensionRegistry, ExtraDimTypeCode, InternedDimensionSet,
    verify_conflict_bytes_match, verify_dimension_set_bijection,
};
use aifina_ledger::ports::dimensions::DimensionSetRepository;
use rusqlite::OptionalExtension;

use super::{SqliteCoaRepository, db_err, invalid};

impl SqliteCoaRepository<'_> {
    fn load_entries(
        &self,
        ctx: &TenantCtx,
        dim_set_id: &str,
    ) -> Result<BTreeMap<ExtraDimTypeCode, PrefixedUlid>, ProblemDetails> {
        let mut stmt = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/coa_dimensions/queries/select_dim_entries.sql"
            ))
            .map_err(db_err)?;
        let rows: Vec<(String, String)> = stmt
            .query_map(rusqlite::params![ctx.org_id.as_str(), dim_set_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(db_err)?;
        DimensionRegistry::validate_raw_extra_pairs(&rows)
    }
}

impl DimensionSetRepository for SqliteCoaRepository<'_> {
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
        let inserted = self
            .conn
            .execute(
                include_str!("../../../sql/coa_dimensions/queries/insert_dim_set_ignore.sql"),
                rusqlite::params![
                    candidate_id.as_str(),
                    ctx.org_id.as_str(),
                    now_ms,
                    &canonical.canonical_blake3_hex,
                    &canonical.dims_jcs,
                    dim_count,
                ],
            )
            .map_err(db_err)?;

        if inserted == 1 {
            for (code, target) in &canonical.entries {
                self.conn
                    .execute(
                        include_str!("../../../sql/coa_dimensions/queries/insert_dim_entry.sql"),
                        rusqlite::params![
                            ctx.org_id.as_str(),
                            candidate_id.as_str(),
                            code.as_str(),
                            target.as_str(),
                        ],
                    )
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

        let (existing_id, stored_hex, stored_jcs, stored_count): (String, String, String, i64) =
            self.conn
                .query_row(
                    include_str!("../../../sql/coa_dimensions/queries/select_dim_set_by_hash.sql"),
                    rusqlite::params![ctx.org_id.as_str(), &canonical.canonical_blake3_hex],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .map_err(db_err)?;
        let entries = self.load_entries(ctx, &existing_id)?;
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
        let row: Option<(String, String, String, i64)> = self
            .conn
            .query_row(
                include_str!("../../../sql/coa_dimensions/queries/select_dim_set_by_id.sql"),
                rusqlite::params![ctx.org_id.as_str(), dimension_set_id.as_str()],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .optional()
            .map_err(db_err)?;
        let Some((id_s, hex, jcs, count)) = row else {
            return Ok(None);
        };
        let entries = self.load_entries(ctx, &id_s)?;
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
        let mut stmt = self
            .conn
            .prepare_cached(include_str!(
                "../../../sql/coa_dimensions/queries/find_dim_sets_by_target.sql"
            ))
            .map_err(db_err)?;
        let ids: Vec<String> = stmt
            .query_map(
                rusqlite::params![ctx.org_id.as_str(), dim_type.as_str(), target_ulid.as_str()],
                |r| r.get::<_, String>(0),
            )
            .map_err(db_err)?
            .collect::<Result<Vec<_>, _>>()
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
        let exists: i64 = match dim_type {
            ExtraDimTypeCode::Item => self
                .conn
                .query_row(
                    include_str!("../../../sql/coa_dimensions/queries/check_extra_item_owned.sql"),
                    rusqlite::params![ctx.org_id.as_str(), target.as_str()],
                    |r| r.get(0),
                )
                .map_err(db_err)?,
            ExtraDimTypeCode::Warehouse => self
                .conn
                .query_row(
                    include_str!(
                        "../../../sql/coa_dimensions/queries/check_extra_warehouse_owned.sql"
                    ),
                    rusqlite::params![ctx.org_id.as_str(), target.as_str()],
                    |r| r.get(0),
                )
                .map_err(db_err)?,
            ExtraDimTypeCode::TaxObligation => self
                .conn
                .query_row(
                    include_str!(
                        "../../../sql/coa_dimensions/queries/check_extra_tax_obligation_owned.sql"
                    ),
                    rusqlite::params![ctx.org_id.as_str(), target.as_str()],
                    |r| r.get(0),
                )
                .map_err(db_err)?,
            ExtraDimTypeCode::CstObject => self
                .conn
                .query_row(
                    include_str!(
                        "../../../sql/coa_dimensions/queries/check_extra_cst_object_owned.sql"
                    ),
                    rusqlite::params![ctx.org_id.as_str(), target.as_str()],
                    |r| r.get(0),
                )
                .map_err(db_err)?,
            ExtraDimTypeCode::LeaseContract | ExtraDimTypeCode::IgkRef => self
                .conn
                .query_row(
                    include_str!(
                        "../../../sql/coa_dimensions/queries/check_extra_contract_ref_owned.sql"
                    ),
                    rusqlite::params![ctx.org_id.as_str(), target.as_str(), dim_type.as_str()],
                    |r| r.get(0),
                )
                .map_err(db_err)?,
            ExtraDimTypeCode::CostLot | ExtraDimTypeCode::FaAsset | ExtraDimTypeCode::MpCabinet => {
                self.conn
                    .query_row(
                        include_str!(
                            "../../../sql/coa_dimensions/queries/check_extra_registered_owned.sql"
                        ),
                        rusqlite::params![ctx.org_id.as_str(), target.as_str(), dim_type.as_str()],
                        |r| r.get(0),
                    )
                    .map_err(db_err)?
            }
        };
        Ok(exists != 0)
    }
}
