//! Shared projection of the two identity tables for both database adapters.
use aifina_bridges::sibling::{Placement, denied, invalid};
use aifina_core::{ActorId, PrefixedUlid, ProblemDetails};
use aifina_org::{
    ExtIdentityAlias, ExtIdentityLink, resolve_temporal_identity_across_merges,
    tenancy_hierarchy::ExternalSystemCode,
};

/// Scope and time apply to both the alias and its surviving link. LIMIT 2 detects ambiguity.
pub const LINK_SQL: &str = concat!(
    "WITH scope AS (SELECT 0 AS ordinal, CAST($1 AS TEXT) org, CAST($2 AS TEXT) kind,
        CAST($3 AS TEXT) external, CAST($4 AS BIGINT) instant, CAST($5 AS TEXT) system,
        CAST($6 AS TEXT) tenant), ",
    include_str!("../../../sql/queries/sibling_identity_candidates.sql"),
    "SELECT id,external_id,internal_id,start,stop,alias_id,merged_at FROM links LIMIT 2"
);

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
