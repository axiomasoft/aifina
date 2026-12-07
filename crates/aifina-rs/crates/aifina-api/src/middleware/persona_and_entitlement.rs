//! Barrier 4 helper resolving `|active_persona| == 1` and server-derived `read_sensitive`
//! against `AuthzRuntime` with `0 TTL` revocation semantics (strictly fail-closed for all sessions).

use aifina_core::ProblemDetails;

use crate::router::{ApiState, BearerSession};

/// Resolved persona and `read_sensitive` flag for the authenticated session.
#[derive(Debug, Clone)]
pub struct ResolvedPersonaContext {
    /// Canonical active persona string (`owner`, `accountant`, ...).
    pub active_persona: String,
    /// Derived strictly from live grants & active persona (`66: is_sensitive.read`).
    pub read_sensitive: bool,
}

/// Validates `|active_persona| == 1` and derives `read_sensitive` strictly from `state.authz`
/// (`PersonaRoleRegistry`, `0 TTL` on grant/revoke/expiry). Unassigned sessions ALWAYS fail closed.
pub fn resolve_persona_and_sensitivity(
    state: &ApiState,
    session: &BearerSession,
    now_secs: i64,
) -> Result<ResolvedPersonaContext, ProblemDetails> {
    if session.active_role_id.trim().is_empty() {
        return Err(ProblemDetails::from_code(
            "aifina.auth.permission_denied",
            "PersonaContext violation: |active_persona| must equal 1",
        ));
    }

    let (persona, read_sensitive) = state.authz.resolve_session_persona_rights(
        &session.org_id,
        session.actor_id.as_str(),
        session.actor_kind,
        session.session_id.as_str(),
        &session.active_role_id,
        now_secs,
    )?;

    Ok(ResolvedPersonaContext {
        active_persona: persona.as_str().to_owned(),
        read_sensitive,
    })
}
