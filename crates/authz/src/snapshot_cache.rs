//! `0 TTL` snapshot cache delegating to [`erp_sdk_authz::ZeroTtlVersionedCache`].

use std::collections::BTreeSet;

use aifina_core::{ActorKind, OrgId, ProblemDetails};
use erp_sdk_authz::{VersionedSnapshot, ZeroTtlVersionedCache};

use crate::pdp::SubjectSnapshot;
use crate::persona_registry::{PersonaId, PersonaRoleRegistry};

#[derive(Debug, PartialEq, Eq, Hash)]
struct SnapshotKey {
    org_id: String,
    user_id: String,
    persona: PersonaId,
    actor_kind: ActorKind,
    delegated_by_ai: bool,
}

/// In-memory `0 TTL` snapshot cache keyed by `(org_id, user_id, persona, actor_kind, delegated_by_ai)`.
#[derive(Debug, Default)]
pub struct ZeroTtlSnapshotCache {
    inner: ZeroTtlVersionedCache<SnapshotKey, SubjectSnapshot>,
}

impl ZeroTtlSnapshotCache {
    /// Returns a warm snapshot iff its `rules_version` equals `registry.rules_version(org_id)`,
    /// otherwise recompiles immediately (`0 TTL`).
    #[expect(
        clippy::too_many_arguments,
        reason = "preserve the public snapshot lookup contract"
    )]
    pub fn get_or_refresh(
        &mut self,
        registry: &PersonaRoleRegistry,
        org_id: &OrgId,
        user_id: &str,
        actor_kind: ActorKind,
        delegated_by_ai: bool,
        active_persona: PersonaId,
        direction_scope: &[String],
        executive_secret_grants: &BTreeSet<String>,
        now_secs: i64,
    ) -> Result<&SubjectSnapshot, ProblemDetails> {
        let key = SnapshotKey {
            org_id: org_id.as_str().to_owned(),
            user_id: user_id.to_owned(),
            persona: active_persona,
            actor_kind,
            delegated_by_ai,
        };
        let live_ver = registry.rules_version(org_id);
        self.inner.get_or_refresh(
            key,
            live_ver,
            now_secs,
            |snap| {
                snap.direction_scope.as_slice() == direction_scope
                    && &snap.executive_secret_grants == executive_secret_grants
            },
            || {
                let snapshot = SubjectSnapshot::compile(
                    registry,
                    org_id,
                    user_id,
                    actor_kind,
                    delegated_by_ai,
                    active_persona,
                    direction_scope.to_vec(),
                    executive_secret_grants.clone(),
                    now_secs,
                )?;
                Ok(VersionedSnapshot {
                    rules_version: snapshot.rules_version,
                    compiled_at_secs: snapshot.compiled_at_secs,
                    next_transition_at_secs: snapshot.next_transition_at_secs,
                    value: snapshot,
                })
            },
        )
    }
}
