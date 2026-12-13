//! `0 TTL` snapshot cache revalidating immediately against `PersonaRoleRegistry::rules_version`.

use std::collections::{BTreeSet, HashMap, hash_map::Entry};

use aifina_core::{ActorKind, OrgId, ProblemDetails};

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
    entries: HashMap<SnapshotKey, SubjectSnapshot>,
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
        let entry = self.entries.entry(key);
        let valid = |snap: &SubjectSnapshot| {
            snap.rules_version == live_ver
                && now_secs >= snap.compiled_at_secs
                && snap.next_transition_at_secs.is_none_or(|t| now_secs < t)
                && snap.direction_scope.as_slice() == direction_scope
                && &snap.executive_secret_grants == executive_secret_grants
        };
        let entry = match entry {
            Entry::Occupied(hit) if valid(hit.get()) => return Ok(hit.into_mut()),
            stale_or_missing => stale_or_missing,
        };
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
        );
        match compiled {
            Ok(snapshot) => Ok(entry.insert_entry(snapshot).into_mut()),
            Err(error) => {
                if let Entry::Occupied(stale) = entry {
                    stale.remove();
                }
                Err(error)
            }
        }
    }
}
