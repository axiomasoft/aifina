//! Typed party and information versions on the caller's transaction.
use super::metadata::{Repository, db, invalid};
use aifina_core::{
    PartyId, PrefixedUlid, ProblemDetails, TenantCtx,
    domain::temporal::{TemporalSlice, ValidInterval},
};
use aifina_parties::domain::LegalAttributes;
use aifina_ports::ports::temporal::TemporalRepository;
use rusqlite::OptionalExtension;
use serde_json::Value;
impl TemporalRepository<PartyId, LegalAttributes> for Repository<'_> {
    async fn as_of(
        &mut self,
        ctx: &TenantCtx,
        key: &PartyId,
        slice: TemporalSlice,
    ) -> Result<Option<LegalAttributes>, ProblemDetails> {
        let value = self
            .conn
            .query_row(
                include_str!("../../../sql/queries/metadata/party_party_version_as_of.sql"),
                rusqlite::params![
                    ctx.org_id.as_str(),
                    key.as_str(),
                    slice.valid_on.to_string(),
                    slice.known_at_ms
                ],
                |r| Ok((r.get::<_, String>(0)?,)),
            )
            .optional()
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
            && self
                .conn
                .execute(
                    include_str!("../../../sql/queries/metadata/supersede_party_party_version.sql"),
                    rusqlite::params![
                        ctx.org_id.as_str(),
                        key.as_str(),
                        previous.as_str(),
                        now,
                        id.as_str()
                    ],
                )
                .map_err(db)?
                != 1
        {
            return Err(ProblemDetails::from_code(
                "aifina.metadata.version_conflict",
                "Version has already changed",
            )
            .with_status(409));
        }
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/insert_party_party_version.sql"),
                rusqlite::params![
                    ctx.org_id.as_str(),
                    key.as_str(),
                    id.as_str(),
                    valid.valid_from.to_string(),
                    valid.valid_to.map(|d| d.to_string()),
                    now,
                    aifina_core::canonicalize_jcs_string(value).map_err(invalid)?
                ],
            )
            .map_err(db)?;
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
        let value = self
            .conn
            .query_row(
                include_str!("../../../sql/queries/metadata/info_register_version_as_of.sql"),
                rusqlite::params![
                    ctx.org_id.as_str(),
                    key.as_str(),
                    slice.valid_on.to_string(),
                    slice.known_at_ms
                ],
                |r| Ok((r.get::<_, String>(0)?,)),
            )
            .optional()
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
            && self
                .conn
                .execute(
                    include_str!(
                        "../../../sql/queries/metadata/supersede_info_register_version.sql"
                    ),
                    rusqlite::params![
                        ctx.org_id.as_str(),
                        key.as_str(),
                        previous.as_str(),
                        now,
                        id.as_str()
                    ],
                )
                .map_err(db)?
                != 1
        {
            return Err(ProblemDetails::from_code(
                "aifina.metadata.version_conflict",
                "Version has already changed",
            )
            .with_status(409));
        }
        self.conn
            .execute(
                include_str!("../../../sql/queries/metadata/insert_info_register_version.sql"),
                rusqlite::params![
                    ctx.org_id.as_str(),
                    key.as_str(),
                    id.as_str(),
                    valid.valid_from.to_string(),
                    valid.valid_to.map(|d| d.to_string()),
                    now,
                    aifina_core::canonicalize_jcs_string(value).map_err(invalid)?
                ],
            )
            .map_err(db)?;
        Ok(())
    }
}
