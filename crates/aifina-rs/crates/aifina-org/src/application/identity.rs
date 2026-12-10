//! Register external identifiers without accepting tenant or actor from the payload.
use crate::{
    ExtIdentityAlias, ExtIdentityLink, ports::IdentityRepository,
    tenancy_hierarchy::ExternalSystemCode,
};
use aifina_core::{PrefixedUlid, ProblemDetails, TenantCtx};
use serde::Deserialize;
/// A registration with a half-open validity window.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Registration {
    /// Mapping ID.
    pub id: PrefixedUlid,
    /// External registry.
    pub external_system: ExternalSystemCode,
    /// Source entity type.
    pub entity_kind: String,
    /// Source identity.
    pub external_id: String,
    /// Optional numeric source key.
    pub external_bigint_id: Option<i64>,
    /// Internal target.
    pub internal_id: PrefixedUlid,
    /// First effective instant.
    pub valid_from: i64,
    /// Optional exclusive end.
    pub valid_to: Option<i64>,
}
/// Merge redirect preserving the identity of the surviving record.
#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Alias {
    /// Redirect ID.
    pub id: PrefixedUlid,
    /// Source system.
    pub external_system: ExternalSystemCode,
    /// Source category.
    pub entity_kind: String,
    /// Retired external identity.
    pub alias_external_id: String,
    /// Surviving link.
    pub canonical_link_id: PrefixedUlid,
    /// Expected surviving internal identity.
    pub canonical_internal_ulid: PrefixedUlid,
}
/// Service with a persistent uniqueness and overlap guard in the same transaction.
pub struct ExtIdentityLinkService<'a, R>(pub &'a mut R);
impl<R: IdentityRepository> ExtIdentityLinkService<'_, R> {
    /// Register the validated half-open link.
    pub async fn register(
        &mut self,
        ctx: &TenantCtx,
        r: Registration,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        let link = ExtIdentityLink {
            id: r.id,
            org_id: ctx.org_id.clone(),
            external_system: r.external_system,
            entity_kind: r.entity_kind,
            external_id: r.external_id,
            external_bigint_id: r.external_bigint_id,
            internal_ulid: r.internal_id,
            valid_from: r.valid_from,
            valid_to: r.valid_to,
            superseded_by_link_id: None,
            created_at_utc_ms: now,
        };
        link.validate().map_err(|e| {
            ProblemDetails::from_code("aifina.validation.invalid_payload", e.to_string())
        })?;
        self.0.insert_link(&link).await
    }
    /// Require that the destination still matches the same registry, type and organization.
    pub async fn alias(
        &mut self,
        ctx: &TenantCtx,
        r: Alias,
        now: i64,
    ) -> Result<(), ProblemDetails> {
        self.0
            .insert_alias(&ExtIdentityAlias {
                id: r.id,
                org_id: ctx.org_id.clone(),
                external_system: r.external_system,
                entity_kind: r.entity_kind,
                alias_external_id: r.alias_external_id,
                canonical_link_id: r.canonical_link_id,
                canonical_internal_ulid: r.canonical_internal_ulid,
                merged_at_utc_ms: now,
                created_at_utc_ms: now,
            })
            .await
    }
}
