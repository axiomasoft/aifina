//! Typed party and information versions on the caller's transaction.
use super::metadata::{Repository, db, invalid};
use aifina_core::{
    PartyId, PrefixedUlid, ProblemDetails, TenantCtx,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use aifina_parties::domain::LegalAttributes;
use aifina_ports::ports::temporal::TemporalRepository;
use serde_json::Value;

impl TemporalRepository<PartyId, LegalAttributes> for Repository<'_> {
    async fn as_of(
        &mut self,
        ctx: &TenantCtx,
        key: &PartyId,
        slice: TemporalSlice,
    ) -> Result<Option<LegalAttributes>, ProblemDetails> {
        let value = sqlx::query_as::<_, (String,)>(include_str!(
            "../../../sql/queries/metadata/party_party_version_as_of.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(key.as_str())
        .bind(slice.valid_on.to_string())
        .bind(slice.known_at_ms)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db)?;
        value
            .map(|(v,)| serde_json::from_str(&v).map_err(invalid))
            .transpose()
    }
    async fn append_version(
        &mut self,
        ctx: &TenantCtx,
        key: &PartyId,
        id: &PrefixedUlid,
        previous: Option<&PrefixedUlid>,
        valid: ValidInterval,
        now: i64,
        value: &LegalAttributes,
    ) -> Result<(), ProblemDetails> {
        if !valid.is_valid() || previous == Some(id) {
            return Err(invalid("invalid version interval or successor"));
        }
        if let Some(previous) = previous
            && sqlx::query(include_str!(
                "../../../sql/queries/metadata/supersede_party_party_version.sql"
            ))
            .bind(ctx.org_id.as_str())
            .bind(key.as_str())
            .bind(previous.as_str())
            .bind(now)
            .bind(id.as_str())
            .execute(&mut *self.conn)
            .await
            .map_err(db)?
            .rows_affected()
                != 1
        {
            return Err(ProblemDetails::from_code(
                "aifina.metadata.version_conflict",
                "Version has already changed",
            )
            .with_status(409));
        }
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/insert_party_party_version.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(key.as_str())
        .bind(id.as_str())
        .bind(valid.valid_from.to_string())
        .bind(valid.valid_to.map(|d| d.to_string()))
        .bind(now)
        .bind(aifina_core::canonicalize_jcs_string(value).map_err(invalid)?)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        Ok(())
    }
}
impl TemporalRepository<PrefixedUlid, Value> for Repository<'_> {
    async fn as_of(
        &mut self,
        ctx: &TenantCtx,
        key: &PrefixedUlid,
        slice: TemporalSlice,
    ) -> Result<Option<Value>, ProblemDetails> {
        let value = sqlx::query_as::<_, (String,)>(include_str!(
            "../../../sql/queries/metadata/info_register_version_as_of.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(key.as_str())
        .bind(slice.valid_on.to_string())
        .bind(slice.known_at_ms)
        .fetch_optional(&mut *self.conn)
        .await
        .map_err(db)?;
        value
            .map(|(v,)| serde_json::from_str(&v).map_err(invalid))
            .transpose()
    }
    async fn append_version(
        &mut self,
        ctx: &TenantCtx,
        key: &PrefixedUlid,
        id: &PrefixedUlid,
        previous: Option<&PrefixedUlid>,
        valid: ValidInterval,
        now: i64,
        value: &Value,
    ) -> Result<(), ProblemDetails> {
        if !valid.is_valid() || previous == Some(id) {
            return Err(invalid("invalid version interval or successor"));
        }
        if let Some(previous) = previous
            && sqlx::query(include_str!(
                "../../../sql/queries/metadata/supersede_info_register_version.sql"
            ))
            .bind(ctx.org_id.as_str())
            .bind(key.as_str())
            .bind(previous.as_str())
            .bind(now)
            .bind(id.as_str())
            .execute(&mut *self.conn)
            .await
            .map_err(db)?
            .rows_affected()
                != 1
        {
            return Err(ProblemDetails::from_code(
                "aifina.metadata.version_conflict",
                "Version has already changed",
            )
            .with_status(409));
        }
        sqlx::query(include_str!(
            "../../../sql/queries/metadata/insert_info_register_version.sql"
        ))
        .bind(ctx.org_id.as_str())
        .bind(key.as_str())
        .bind(id.as_str())
        .bind(valid.valid_from.to_string())
        .bind(valid.valid_to.map(|d| d.to_string()))
        .bind(now)
        .bind(aifina_core::canonicalize_jcs_string(value).map_err(invalid)?)
        .execute(&mut *self.conn)
        .await
        .map_err(db)?
        .rows_affected();
        Ok(())
    }
}
