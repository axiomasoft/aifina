//! `0 TTL` snapshot cache revalidating immediately against `PersonaRoleRegistry::rules_version`.

use std::collections::{BTreeMap, BTreeSet};

use aifina_core::{ActorKind, OrgId, ProblemDetails};

use crate::pdp::SubjectSnapshot;
use crate::persona_registry::{PersonaId, PersonaRoleRegistry};

/// In-memory `0 TTL` snapshot cache keyed by `(org_id, user_id, persona, actor_kind, delegated_by_ai)`.
#[derive(Debug, Default)]
pub struct ZeroTtlSnapshotCache {
    entries: BTreeMap<(String, String, PersonaId, u8, bool), SubjectSnapshot>,
}

impl ZeroTtlSnapshotCache {
    /// Returns a warm snapshot iff its `rules_version` equals `registry.rules_version(org_id)`,
    /// otherwise recompiles immediately (`0 TTL`).
    #[allow(clippy::too_many_arguments)]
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
        let kind_tag = match actor_kind {
            ActorKind::Human => 0,
            ActorKind::Ai => 1,
            ActorKind::Service => 2,
        };
        let key = (
            org_id.as_str().to_owned(),
            user_id.to_owned(),
            active_persona,
            kind_tag,
            delegated_by_ai,
        );
        let live_ver = registry.rules_version(org_id);
        let needs_rebuild = self
            .entries
            .get(&key)
            .is_none_or(|snap| snap.rules_version != live_ver);

        if needs_rebuild {
            let compiled = SubjectSnapshot::compile(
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
            self.entries.insert(key.clone(), compiled);
        }

        self.entries.get(&key).ok_or_else(|| {
            ProblemDetails::from_code("aifina.infra.upstream_unavailable", "snapshot cache miss")
        })
    }
}
