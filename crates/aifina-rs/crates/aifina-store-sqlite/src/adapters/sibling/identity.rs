//! Shared projection of the two identity tables for both database adapters.
use aifina_bridges::sibling::{Placement, denied, invalid};
use aifina_core::{ActorId, PrefixedUlid, ProblemDetails};
use aifina_org::{
    ExtIdentityAlias, ExtIdentityLink, resolve_temporal_identity_across_merges,
    tenancy_hierarchy::ExternalSystemCode,
};

/// Scope and time apply to both the alias and its surviving link. LIMIT 2 detects ambiguity.
pub const LINK_SQL: &str = "WITH scope AS (
    SELECT CAST($1 AS TEXT) org, CAST($2 AS TEXT) kind, CAST($3 AS TEXT) external,
           CAST($4 AS BIGINT) instant, CAST($5 AS TEXT) system, CAST($6 AS TEXT) tenant
), active AS (
    SELECT l.*, s.external, s.instant FROM scope s JOIN core_organization o
    ON o.id=s.org AND o.deleted_at IS NULL AND o.tenant_account_id=s.tenant JOIN ext_identity_link l
    ON l.org_id=o.id AND l.external_system=s.system AND l.entity_kind=s.kind
    WHERE COALESCE(l.valid_from,l.created_at)<=s.instant AND (l.valid_to IS NULL OR l.valid_to>s.instant)
)
SELECT id,external_id,internal_id,COALESCE(valid_from,created_at),valid_to,NULL AS alias_id,NULL AS merged_at
FROM active WHERE external_id=external
UNION ALL
SELECT l.id,l.external_id,l.internal_id,COALESCE(l.valid_from,l.created_at),l.valid_to,a.id,a.merged_at
FROM active l JOIN ext_identity_alias a ON a.org_id=l.org_id AND a.external_system=l.external_system
AND a.entity_kind=l.entity_kind AND a.canonical_link_id=l.id AND a.canonical_internal_ulid=l.internal_id
WHERE a.alias_external_id=l.external AND a.merged_at<=l.instant LIMIT 2";

/// Projection of a live link and optional alias from the same database snapshot.
pub type LinkRow = (
    String,
    String,
    String,
    i64,
    Option<i64>,
    Option<String>,
    Option<i64>,
);
/// Resolve exactly one link and require agreement with the trusted deployment.
pub fn resolve(
    scope: &Placement,
    rows: Vec<LinkRow>,
    kind: &str,
    external: &str,
    now: i64,
) -> Result<PrefixedUlid, ProblemDetails> {
    let [(id, key, internal, from, to, alias, merged)] = rows.as_slice() else {
        return Err(denied());
    };
    let system = ExternalSystemCode::parse(&scope.external_system).map_err(invalid)?;
    let link = ExtIdentityLink {
        id: PrefixedUlid::parse_with_prefix("ext", id).map_err(invalid)?,
        org_id: scope.org_id.clone(),
        external_system: system.clone(),
        entity_kind: kind.into(),
        external_id: key.clone(),
        external_bigint_id: None,
        internal_ulid: PrefixedUlid::parse(internal).map_err(invalid)?,
        valid_from: *from,
        valid_to: *to,
        superseded_by_link_id: None,
        created_at_utc_ms: *from,
    };
    let alias = match (alias, merged) {
        (Some(id), Some(at)) => Some(ExtIdentityAlias {
            id: PrefixedUlid::parse_with_prefix("ext", id).map_err(invalid)?,
            org_id: scope.org_id.clone(),
            external_system: system.clone(),
            entity_kind: kind.into(),
            alias_external_id: external.into(),
            canonical_link_id: link.id.clone(),
            canonical_internal_ulid: link.internal_ulid.clone(),
            merged_at_utc_ms: *at,
            created_at_utc_ms: *at,
        }),
        (None, None) => None,
        _ => return Err(denied()),
    };
    resolve_temporal_identity_across_merges(
        &[link],
        alias.as_slice(),
        &scope.org_id,
        &system,
        kind,
        external,
        now,
    )
    .map_err(|_| denied())?
    .ok_or_else(denied)
}

/// Check all three mappings before releasing the internal actor.
pub fn actor(scope: &Placement, ids: &[PrefixedUlid]) -> Result<ActorId, ProblemDetails> {
    match ids {
        [tenant, org, actor]
            if tenant.as_str() == scope.tenant_id.as_str()
                && org.as_str() == scope.org_id.as_str() =>
        {
            ActorId::parse(actor.as_str()).map_err(invalid)
        }
        _ => Err(denied()),
    }
}

/// External identity keys in account, company, subject order.
pub fn keys<'a>(scope: &'a Placement, subject: &'a str) -> [(&'static str, &'a str); 3] {
    [
        ("account", &scope.account_id),
        ("company", &scope.company_id),
        ("subject", subject),
    ]
}
