//! Signed sibling session-revocation webhook verifier, idempotent outcome ledger,
//! and cross-replica version watermark evaluator (`C36d`, `Z281`).

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Mutex;

use erp_sdk_integrations::sibling::{denied, invalid, unavailable, uuid_v7};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use hmac::{Hmac, Mac};
use aifina_core::{ProblemDetails, scan_json_strict};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

/// Canonical outbound Standard Webhooks 1.0 event type for sibling session revocation.
pub const SESSION_REVOKED_EVENT_TYPE: &str = "flexcrm.sibling.session_revoked.v1";
/// Supported event schema version.
pub const SESSION_REVOKED_SCHEMA_VERSION: &str = "1.0";
/// Target sibling application slug served by this host.
pub const DEFAULT_REVOCATION_APP_SLUG: &str = "aifina";
/// Default trusted gateway egress profile header value.
pub const DEFAULT_REVOCATION_ENDPOINT_PROFILE: &str = "aifina_mtls_sibling";
/// Canonical HTTP path for receiving sibling revocation webhooks and reading receipts.
pub const SESSION_REVOKED_WEBHOOK_PATH: &str = "/federated/v1/webhooks/session-revoked";
/// Default Standard Webhooks 1.0 timestamp skew tolerance in seconds.
pub const DEFAULT_WEBHOOK_MAX_SKEW_SECS: i64 = 300;

/// Standard Webhooks 1.0 `webhook-id` header name.
pub const HEADER_WEBHOOK_ID: &str = "webhook-id";
/// Standard Webhooks 1.0 `webhook-timestamp` header name.
pub const HEADER_WEBHOOK_TIMESTAMP: &str = "webhook-timestamp";
/// Standard Webhooks 1.0 `webhook-signature` header name.
pub const HEADER_WEBHOOK_SIGNATURE: &str = "webhook-signature";
/// Trusted gateway profile header name.
pub const HEADER_PROXYMA_PROFILE: &str = "x-proxyma-profile";

type HmacSha256 = Hmac<Sha256>;

/// Fail-closed verification policy for incoming sibling revocation webhooks.
#[derive(Clone)]
pub struct RevocationVerifierPolicy {
    signing_secret: Vec<u8>,
    /// Allowed trusted gateway profile names (`X-Proxyma-Profile`). Empty denies all requests.
    pub allowed_profiles: Vec<String>,
    /// Required target application slug (`"aifina"`).
    pub allowed_app_slug: String,
    /// Trusted `installed_app_id -> account_id` bindings. Unknown installations fail closed.
    pub trusted_installations: HashMap<String, String>,
    /// Maximum allowed clock skew between `webhook-timestamp` and host clock (seconds).
    pub max_skew_secs: i64,
}

impl fmt::Debug for RevocationVerifierPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RevocationVerifierPolicy")
            .field("signing_secret", &"[REDACTED]")
            .field("allowed_profiles", &self.allowed_profiles)
            .field("allowed_app_slug", &self.allowed_app_slug)
            .field(
                "trusted_installations_count",
                &self.trusted_installations.len(),
            )
            .field("max_skew_secs", &self.max_skew_secs)
            .finish()
    }
}

impl RevocationVerifierPolicy {
    /// Builds a verifier policy with strict default profile and app slug checks.
    #[must_use]
    pub fn new(signing_secret: impl Into<Vec<u8>>) -> Self {
        Self {
            signing_secret: signing_secret.into(),
            allowed_profiles: vec![DEFAULT_REVOCATION_ENDPOINT_PROFILE.to_owned()],
            allowed_app_slug: DEFAULT_REVOCATION_APP_SLUG.to_owned(),
            trusted_installations: HashMap::new(),
            max_skew_secs: DEFAULT_WEBHOOK_MAX_SKEW_SECS,
        }
    }

    /// Binds a trusted `installed_app_id` to its single owning `account_id`.
    pub fn trust_installation(
        &mut self,
        installed_app_id: impl Into<String>,
        account_id: impl Into<String>,
    ) {
        self.trusted_installations
            .insert(installed_app_id.into(), account_id.into());
    }

    fn secret(&self) -> Result<&[u8], ProblemDetails> {
        if self.signing_secret.is_empty() {
            return Err(unavailable("revocation webhook signing secret missing"));
        }
        Ok(&self.signing_secret)
    }
}

/// Extracted Standard Webhooks 1.0 headers passed to pure bridge verification.
#[derive(Debug, Clone, Copy)]
pub struct WebhookHeaders<'a> {
    /// Gateway egress profile (`X-Proxyma-Profile`).
    pub profile: Option<&'a str>,
    /// Standard Webhooks 1.0 message ID (`webhook-id`).
    pub webhook_id: Option<&'a str>,
    /// Standard Webhooks 1.0 Unix timestamp (`webhook-timestamp`).
    pub webhook_timestamp: Option<&'a str>,
    /// Standard Webhooks 1.0 HMAC signature list (`webhook-signature`).
    pub webhook_signature: Option<&'a str>,
}

/// Parsed and validated Standard Webhooks 1.0 `session_revoked.v1` payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionRevokedEventV1 {
    /// Unique event identifier (UUIDv7).
    pub event_id: String,
    /// Event type (`SESSION_REVOKED_EVENT_TYPE`).
    pub event_type: String,
    /// Schema version (`"1.0"`).
    pub schema_version: String,
    /// Owning external account/tenant UUIDv7.
    pub account_id: String,
    /// Subject user UUIDv7.
    pub actor_user_id: String,
    /// Target application slug (`"aifina"`).
    pub app_slug: String,
    /// Trusted installation UUIDv7.
    pub installed_app_id: String,
    /// Revocation reason (`role_revoked`, `seat_revoked`, `app_uninstalled`, `mapping_revoked`).
    pub reason_code: String,
    /// Minimum valid app seat epoch after revocation.
    pub min_valid_app_seat_epoch: u64,
    /// Minimum valid role epoch after revocation.
    pub min_valid_role_epoch: u64,
    /// Revocation contour epoch.
    pub rev_epoch: u64,
    /// External sibling policy epoch (never copied into local policy epoch).
    pub policy_epoch: u64,
    /// Event timestamp (RFC 3339 UTC).
    pub occurred_at: String,
    /// Optional bumped app grant epoch from sender.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app_grant_epoch: Option<u64>,
    /// Optional company UUIDv7 narrowing revocation scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub company_id: Option<String>,
    /// Optional role ID narrowing revocation scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_role_id: Option<String>,
    /// Optional company link mapping version (`m`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mapping_version: Option<u64>,
    /// Optional resource assignment epoch (`7 -> 8`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignment_epoch: Option<u64>,
    /// Optional seat allocation identifier (`s6`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat_allocation_id: Option<String>,
    /// Optional explicit seat epoch revoked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seat_epoch: Option<u64>,
    /// Optional local policy epoch hint (`p7`, validated independently of `policy_epoch`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aifina_policy_epoch: Option<u64>,
}

/// Key identifying a delegated-read grant scope.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GrantScopeKey {
    /// External account UUIDv7.
    pub account_id: String,
    /// External company UUIDv7.
    pub company_id: String,
    /// Internal actor identifier.
    pub actor_id: String,
    /// Active role identifier.
    pub active_role_id: String,
}

/// Version metadata tracked for a delegated-read grant during revocation evaluation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantVersionState {
    /// Trusted installation UUIDv7 (empty when not bound explicitly).
    pub installed_app_id: String,
    /// Optional external user UUIDv7 mapped to the internal actor.
    pub external_actor_user_id: Option<String>,
    /// Confirmed company link mapping version (`m`).
    pub mapping_version: u64,
    /// Confirmed resource assignment epoch.
    pub assignment_epoch: u64,
    /// Active seat allocation identifier.
    pub seat_allocation_id: String,
    /// Active seat epoch.
    pub seat_epoch: u64,
    /// Active role epoch.
    pub role_epoch: u64,
    /// Current app grant epoch.
    pub app_grant_epoch: u64,
    /// Current revocation contour epoch.
    pub rev_epoch: u64,
    /// Live external sibling policy epoch (`c4`).
    pub sibling_policy_epoch: u64,
    /// Observed local policy epoch (`p7`, never overwritten by external epoch).
    pub aifina_policy_epoch: Option<u64>,
    /// Explicit local revocation marker.
    pub revoked: bool,
}

/// Final outcome recorded by the receiver for one unique `event_id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevocationStatus {
    /// At least one matching older grant was revoked and watermarked.
    Applied,
    /// Event arrived after a newer grant already superseded the revoked version; new grant preserved.
    SupersededByNewerGrant,
    /// Event was valid and watermarked, with no active local grant matching at receipt time.
    NoMatchingGrant,
}

/// Persisted confirmation returned after revocation application and on sender re-read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevocationReceipt {
    /// Unique event identifier (UUIDv7).
    pub event_id: String,
    /// Lowercase hex SHA-256 of the verified canonical webhook body bytes.
    pub payload_sha256: String,
    /// Owning external account UUIDv7.
    pub account_id: String,
    /// Trusted installation UUIDv7.
    pub installed_app_id: String,
    /// Subject user UUIDv7.
    pub actor_user_id: String,
    /// Revocation reason code.
    pub reason_code: String,
    /// Outcome status recorded on first application.
    pub status: RevocationStatus,
    /// `true` only after watermark and grant revocation were durably applied.
    pub applied: bool,
    /// `true` when returned from an idempotent duplicate delivery.
    pub duplicate: bool,
    /// Number of matching stale grants revoked by this event.
    pub affected_grants: usize,
    /// Number of newer grants preserved because their versions exceeded revocation thresholds.
    pub preserved_newer_grants: usize,
    /// Host Unix epoch seconds when the event was first applied.
    pub applied_at_unix: i64,
    /// Minimum valid app seat epoch from the event.
    pub min_valid_app_seat_epoch: u64,
    /// Minimum valid role epoch from the event.
    pub min_valid_role_epoch: u64,
    /// Revocation contour epoch from the event.
    pub rev_epoch: u64,
    /// External sibling policy epoch from the event.
    pub policy_epoch: u64,
    /// Optional bumped app grant epoch from the event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_grant_epoch: Option<u64>,
    /// Optional mapping version from the event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mapping_version: Option<u64>,
    /// Optional assignment epoch from the event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assignment_epoch: Option<u64>,
    /// Optional explicit seat epoch from the event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seat_epoch: Option<u64>,
    /// Optional local policy epoch hint from the event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aifina_policy_epoch: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AppliedWatermark {
    event_id: String,
    account_id: String,
    installed_app_id: String,
    actor_user_id: String,
    company_id: Option<String>,
    active_role_id: Option<String>,
    seat_allocation_id: Option<String>,
    reason_code: String,
    min_valid_app_seat_epoch: u64,
    min_valid_role_epoch: u64,
    rev_epoch: u64,
    policy_epoch: u64,
    app_grant_epoch: Option<u64>,
    mapping_version: Option<u64>,
    assignment_epoch: Option<u64>,
    seat_epoch: Option<u64>,
}

impl From<&SessionRevokedEventV1> for AppliedWatermark {
    fn from(event: &SessionRevokedEventV1) -> Self {
        Self {
            event_id: event.event_id.clone(),
            account_id: event.account_id.clone(),
            installed_app_id: event.installed_app_id.clone(),
            actor_user_id: event.actor_user_id.clone(),
            company_id: event.company_id.clone(),
            active_role_id: event.active_role_id.clone(),
            seat_allocation_id: event.seat_allocation_id.clone(),
            reason_code: event.reason_code.clone(),
            min_valid_app_seat_epoch: event.min_valid_app_seat_epoch,
            min_valid_role_epoch: event.min_valid_role_epoch,
            rev_epoch: event.rev_epoch,
            policy_epoch: event.policy_epoch,
            app_grant_epoch: event.app_grant_epoch,
            mapping_version: event.mapping_version,
            assignment_epoch: event.assignment_epoch,
            seat_epoch: event.seat_epoch,
        }
    }
}

/// Computes Standard Webhooks 1.0 HMAC-SHA256 signature (`v1,<base64>`).
#[must_use]
pub fn sign_webhook_body(
    secret: &[u8],
    webhook_id: &str,
    webhook_timestamp: i64,
    raw_body: &[u8],
) -> String {
    let Ok(mut mac) = HmacSha256::new_from_slice(secret) else {
        return String::new();
    };
    mac.update(webhook_id.as_bytes());
    mac.update(b".");
    mac.update(webhook_timestamp.to_string().as_bytes());
    mac.update(b".");
    mac.update(raw_body);
    let digest = mac.finalize().into_bytes();
    format!("v1,{}", BASE64_STANDARD.encode(digest))
}

fn verify_hmac_headers(
    headers: WebhookHeaders<'_>,
    raw_body: &[u8],
    policy: &RevocationVerifierPolicy,
    now_secs: i64,
) -> Result<String, ProblemDetails> {
    let secret = policy.secret()?;
    if policy.allowed_profiles.is_empty() {
        return Err(denied().with_hint("No trusted revocation source profiles configured."));
    }
    let profile = headers
        .profile
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| auth_fail("missing X-Proxyma-Profile header"))?;
    if !policy.allowed_profiles.iter().any(|p| p == profile) {
        return Err(auth_fail("untrusted revocation source profile"));
    }
    let webhook_id = headers
        .webhook_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| auth_fail("missing webhook-id header"))?;
    let ts_raw = headers
        .webhook_timestamp
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| auth_fail("missing webhook-timestamp header"))?;
    let ts: i64 = ts_raw
        .parse()
        .map_err(|_| auth_fail("invalid webhook-timestamp header"))?;
    if now_secs.saturating_sub(ts).unsigned_abs() > policy.max_skew_secs.max(0) as u64 {
        return Err(auth_fail("webhook-timestamp outside allowed skew window"));
    }
    let sig_header = headers
        .webhook_signature
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| auth_fail("missing webhook-signature header"))?;
    let expected = sign_webhook_body(secret, webhook_id, ts, raw_body);
    let expected_b64 = expected
        .strip_prefix("v1,")
        .ok_or_else(|| unavailable("invalid computed webhook signature"))?;
    let expected_bytes = BASE64_STANDARD
        .decode(expected_b64)
        .map_err(|_| unavailable("invalid computed webhook signature"))?;
    let matched = sig_header.split_whitespace().any(|candidate| {
        candidate
            .strip_prefix("v1,")
            .and_then(|b64| BASE64_STANDARD.decode(b64).ok())
            .is_some_and(|raw| {
                raw.len() == expected_bytes.len() && raw.ct_eq(&expected_bytes).into()
            })
    });
    if !matched {
        return Err(auth_fail("invalid webhook-signature"));
    }
    Ok(webhook_id.to_owned())
}

/// Verifies Standard Webhooks 1.0 headers, source profile, trusted installation, and C15 versions.
pub fn verify_revocation_webhook(
    headers: WebhookHeaders<'_>,
    raw_body: &[u8],
    policy: &RevocationVerifierPolicy,
    now_secs: i64,
) -> Result<(SessionRevokedEventV1, String), ProblemDetails> {
    let webhook_id = verify_hmac_headers(headers, raw_body, policy, now_secs)?;
    scan_json_strict(raw_body).map_err(invalid)?;
    let event: SessionRevokedEventV1 = serde_json::from_slice(raw_body).map_err(invalid)?;
    validate_event(&event, &webhook_id, policy)?;
    let digest = format!("{:x}", Sha256::digest(raw_body));
    Ok((event, digest))
}

/// Verifies HMAC authentication for `GET /federated/v1/webhooks/session-revoked/{eventId}`.
pub fn verify_revocation_status_read(
    headers: WebhookHeaders<'_>,
    event_id: &str,
    policy: &RevocationVerifierPolicy,
    now_secs: i64,
) -> Result<(), ProblemDetails> {
    uuid_v7(event_id).map_err(invalid)?;
    let webhook_id = verify_hmac_headers(headers, &[], policy, now_secs)?;
    let normalized = webhook_id.strip_prefix("msg_").unwrap_or(&webhook_id);
    if normalized != event_id {
        return Err(auth_fail("webhook-id does not match requested event_id"));
    }
    Ok(())
}

fn validate_event(
    event: &SessionRevokedEventV1,
    webhook_id: &str,
    policy: &RevocationVerifierPolicy,
) -> Result<(), ProblemDetails> {
    uuid_v7(&event.event_id).map_err(invalid)?;
    let normalized_id = webhook_id.strip_prefix("msg_").unwrap_or(webhook_id);
    if normalized_id != event.event_id {
        return Err(auth_fail("webhook-id does not match payload event_id"));
    }
    if event.event_type != SESSION_REVOKED_EVENT_TYPE {
        return Err(invalid("unsupported revocation event_type"));
    }
    if event.schema_version != SESSION_REVOKED_SCHEMA_VERSION {
        return Err(invalid("unsupported revocation schema_version"));
    }
    if event.app_slug != policy.allowed_app_slug {
        return Err(denied().with_hint("Revocation event targets a different application."));
    }
    uuid_v7(&event.account_id).map_err(invalid)?;
    uuid_v7(&event.actor_user_id).map_err(invalid)?;
    uuid_v7(&event.installed_app_id).map_err(invalid)?;
    if let Some(company_id) = event.company_id.as_deref() {
        uuid_v7(company_id).map_err(invalid)?;
    }
    if event.reason_code.trim().is_empty() || event.occurred_at.trim().is_empty() {
        return Err(invalid("missing reason_code or occurred_at"));
    }
    if event.min_valid_app_seat_epoch == 0
        || event.min_valid_role_epoch == 0
        || event.rev_epoch == 0
        || event.policy_epoch == 0
    {
        return Err(invalid("revocation epochs must be positive"));
    }
    for (name, opt) in [
        ("app_grant_epoch", event.app_grant_epoch),
        ("mapping_version", event.mapping_version),
        ("assignment_epoch", event.assignment_epoch),
        ("seat_epoch", event.seat_epoch),
        ("aifina_policy_epoch", event.aifina_policy_epoch),
    ] {
        if opt == Some(0) {
            return Err(invalid(format!("{name} must be positive")));
        }
    }
    match policy.trusted_installations.get(&event.installed_app_id) {
        Some(owner_account) if owner_account == &event.account_id => Ok(()),
        _ => Err(denied().with_hint("Revocation installation is not trusted for this account.")),
    }
}

fn scope_matches(key: &GrantScopeKey, grant: &GrantVersionState, wm: &AppliedWatermark) -> bool {
    if key.account_id != wm.account_id {
        return false;
    }
    if !grant.installed_app_id.is_empty() && grant.installed_app_id != wm.installed_app_id {
        return false;
    }
    if let Some(company_id) = wm.company_id.as_deref()
        && key.company_id != company_id
    {
        return false;
    }
    if let Some(role_id) = wm.active_role_id.as_deref()
        && key.active_role_id != role_id
    {
        return false;
    }
    if let Some(seat_id) = wm.seat_allocation_id.as_deref()
        && grant.seat_allocation_id != seat_id
    {
        return false;
    }
    let installation_wide = matches!(
        wm.reason_code.as_str(),
        "app_uninstalled" | "installation_revoked"
    );
    if installation_wide {
        return true;
    }
    key.actor_id == wm.actor_user_id
        || grant.external_actor_user_id.as_deref() == Some(wm.actor_user_id.as_str())
}

fn grant_covered_by_watermark(
    key: &GrantScopeKey,
    grant: &GrantVersionState,
    wm: &AppliedWatermark,
) -> bool {
    if !scope_matches(key, grant, wm) {
        return false;
    }
    match wm.reason_code.as_str() {
        "mapping_revoked" => {
            if let Some(mv) = wm.mapping_version {
                grant.mapping_version <= mv
            } else {
                wm.app_grant_epoch
                    .is_some_and(|e| grant.app_grant_epoch < e)
                    || grant.sibling_policy_epoch < wm.policy_epoch
            }
        }
        "role_revoked" => {
            grant.role_epoch < wm.min_valid_role_epoch
                || wm
                    .app_grant_epoch
                    .is_some_and(|e| grant.app_grant_epoch < e)
        }
        "seat_revoked" => {
            grant.seat_epoch < wm.min_valid_app_seat_epoch
                || wm.seat_epoch.is_some_and(|se| grant.seat_epoch <= se)
                || wm
                    .app_grant_epoch
                    .is_some_and(|e| grant.app_grant_epoch < e)
        }
        "app_uninstalled" | "installation_revoked" => {
            wm.app_grant_epoch
                .is_some_and(|e| grant.app_grant_epoch < e)
                || grant.rev_epoch < wm.rev_epoch
                || grant.role_epoch < wm.min_valid_role_epoch
                || grant.seat_epoch < wm.min_valid_app_seat_epoch
                || grant.sibling_policy_epoch < wm.policy_epoch
        }
        _ => {
            grant.role_epoch < wm.min_valid_role_epoch
                || grant.seat_epoch < wm.min_valid_app_seat_epoch
                || grant.rev_epoch < wm.rev_epoch
                || grant.sibling_policy_epoch < wm.policy_epoch
                || wm
                    .app_grant_epoch
                    .is_some_and(|e| grant.app_grant_epoch < e)
                || wm
                    .mapping_version
                    .is_some_and(|mv| grant.mapping_version < mv)
                || wm
                    .assignment_epoch
                    .is_some_and(|ae| grant.assignment_epoch < ae)
                || wm.seat_epoch.is_some_and(|se| grant.seat_epoch < se)
        }
    }
}

/// Idempotent, cross-replica shareable receiver ledger for sibling revocation events.
#[derive(Debug, Default)]
pub struct RevocationLedger {
    receipts: HashMap<String, RevocationReceipt>,
    watermarks: Vec<AppliedWatermark>,
    tracked_grants: HashMap<GrantScopeKey, GrantVersionState>,
    uncertain_installations: HashSet<(String, String)>,
}

impl RevocationLedger {
    /// Registers or updates the live version metadata of a delegated-read grant.
    pub fn upsert_grant(&mut self, key: GrantScopeKey, state: GrantVersionState) {
        self.tracked_grants.insert(key, state);
    }

    /// Flags an `(account_id, installed_app_id)` scope as uncertain, closing C16 reads until cleared.
    pub fn set_uncertain(&mut self, account_id: &str, installed_app_id: &str, uncertain: bool) {
        let key = (account_id.to_owned(), installed_app_id.to_owned());
        if uncertain {
            self.uncertain_installations.insert(key);
        } else {
            self.uncertain_installations.remove(&key);
        }
    }

    /// Applies one verified revocation event idempotently and stores the sender-readable receipt.
    pub fn apply(
        &mut self,
        event: &SessionRevokedEventV1,
        payload_sha256: String,
        now_secs: i64,
    ) -> Result<RevocationReceipt, ProblemDetails> {
        if let Some(existing) = self.receipts.get(&event.event_id) {
            if existing.payload_sha256 != payload_sha256 {
                return Err(ProblemDetails::from_code(
                    "axioma.auth.revocation_event_conflict",
                    "event_id was already recorded with a different payload",
                )
                .with_status(409));
            }
            let mut dup = existing.clone();
            dup.duplicate = true;
            return Ok(dup);
        }
        let wm = AppliedWatermark::from(event);
        let mut affected = 0usize;
        let mut preserved = 0usize;
        for (key, grant) in &mut self.tracked_grants {
            if !scope_matches(key, grant, &wm) {
                continue;
            }
            if grant_covered_by_watermark(key, grant, &wm) {
                grant.revoked = true;
                affected += 1;
            } else {
                preserved += 1;
            }
        }
        let status = if affected > 0 {
            RevocationStatus::Applied
        } else if preserved > 0 {
            RevocationStatus::SupersededByNewerGrant
        } else {
            RevocationStatus::NoMatchingGrant
        };
        self.watermarks.push(wm);
        let receipt = RevocationReceipt {
            event_id: event.event_id.clone(),
            payload_sha256,
            account_id: event.account_id.clone(),
            installed_app_id: event.installed_app_id.clone(),
            actor_user_id: event.actor_user_id.clone(),
            reason_code: event.reason_code.clone(),
            status,
            applied: true,
            duplicate: false,
            affected_grants: affected,
            preserved_newer_grants: preserved,
            applied_at_unix: now_secs,
            min_valid_app_seat_epoch: event.min_valid_app_seat_epoch,
            min_valid_role_epoch: event.min_valid_role_epoch,
            rev_epoch: event.rev_epoch,
            policy_epoch: event.policy_epoch,
            app_grant_epoch: event.app_grant_epoch,
            mapping_version: event.mapping_version,
            assignment_epoch: event.assignment_epoch,
            seat_epoch: event.seat_epoch,
            aifina_policy_epoch: event.aifina_policy_epoch,
        };
        self.receipts
            .insert(event.event_id.clone(), receipt.clone());
        Ok(receipt)
    }

    /// Re-reads a previously stored receipt for sender reconciliation after a lost response.
    #[must_use]
    pub fn get_receipt(&self, event_id: &str) -> Option<RevocationReceipt> {
        self.receipts.get(event_id).cloned()
    }

    /// Fails closed if the scope is uncertain or covered by any applied revocation watermark.
    pub fn check_grant_allowed(
        &self,
        key: &GrantScopeKey,
        state: &GrantVersionState,
    ) -> Result<(), ProblemDetails> {
        if self
            .uncertain_installations
            .contains(&(key.account_id.clone(), state.installed_app_id.clone()))
            || (state.installed_app_id.is_empty()
                && self
                    .uncertain_installations
                    .iter()
                    .any(|(acc, _)| acc == &key.account_id))
        {
            return Err(unavailable("revocation delivery state uncertain"));
        }
        if state.revoked {
            return Err(denied());
        }
        if self
            .watermarks
            .iter()
            .any(|wm| grant_covered_by_watermark(key, state, wm))
        {
            return Err(denied());
        }
        Ok(())
    }

    /// Returns the number of unique revocation events applied in this ledger.
    #[must_use]
    pub fn applied_event_count(&self) -> usize {
        self.watermarks.len()
    }

    /// Returns the list of applied watermark event IDs (diagnostics/tests).
    #[must_use]
    pub fn applied_event_ids(&self) -> Vec<String> {
        self.watermarks.iter().map(|w| w.event_id.clone()).collect()
    }
}

/// Thread-safe, `Arc`-shareable wrapper combining revocation policy and idempotent ledger.
#[derive(Debug, Default)]
pub struct SharedRevocationState {
    policy: Mutex<Option<RevocationVerifierPolicy>>,
    ledger: Mutex<RevocationLedger>,
}

impl SharedRevocationState {
    /// Configures the verifier policy used by all replicas sharing this state.
    pub fn configure_policy(&self, policy: RevocationVerifierPolicy) -> Result<(), ProblemDetails> {
        let mut guard = self
            .policy
            .lock()
            .map_err(|_| unavailable("revocation policy lock poisoned"))?;
        *guard = Some(policy);
        Ok(())
    }

    /// Verifies and applies an incoming revocation webhook before returning its receipt.
    pub fn receive_and_apply(
        &self,
        headers: WebhookHeaders<'_>,
        raw_body: &[u8],
        now_secs: i64,
    ) -> Result<RevocationReceipt, ProblemDetails> {
        let policy = self
            .policy
            .lock()
            .map_err(|_| unavailable("revocation policy lock poisoned"))?
            .clone()
            .ok_or_else(|| unavailable("revocation verifier not configured"))?;
        let (event, digest) = verify_revocation_webhook(headers, raw_body, &policy, now_secs)?;
        let mut ledger = self
            .ledger
            .lock()
            .map_err(|_| unavailable("revocation ledger lock poisoned"))?;
        ledger.apply(&event, digest, now_secs)
    }

    /// Reads a previously recorded receipt after HMAC authentication.
    pub fn read_receipt(
        &self,
        headers: WebhookHeaders<'_>,
        event_id: &str,
        now_secs: i64,
    ) -> Result<RevocationReceipt, ProblemDetails> {
        let policy = self
            .policy
            .lock()
            .map_err(|_| unavailable("revocation policy lock poisoned"))?
            .clone()
            .ok_or_else(|| unavailable("revocation verifier not configured"))?;
        verify_revocation_status_read(headers, event_id, &policy, now_secs)?;
        let ledger = self
            .ledger
            .lock()
            .map_err(|_| unavailable("revocation ledger lock poisoned"))?;
        ledger.get_receipt(event_id).ok_or_else(|| {
            ProblemDetails::from_code(
                "axioma.auth.revocation_event_not_found",
                "revocation event receipt not found",
            )
            .with_status(404)
        })
    }

    /// Registers or refreshes grant metadata across all replicas sharing this ledger.
    pub fn upsert_grant(&self, key: GrantScopeKey, state: GrantVersionState) {
        if let Ok(mut ledger) = self.ledger.lock() {
            ledger.upsert_grant(key, state);
        }
    }

    /// Marks or clears revocation uncertainty for an installation scope.
    pub fn set_uncertain(&self, account_id: &str, installed_app_id: &str, uncertain: bool) {
        if let Ok(mut ledger) = self.ledger.lock() {
            ledger.set_uncertain(account_id, installed_app_id, uncertain);
        }
    }

    /// Checks whether a delegated-read grant is allowed under shared watermarks and uncertainty flags.
    pub fn check_grant_allowed(
        &self,
        key: &GrantScopeKey,
        state: &GrantVersionState,
    ) -> Result<(), ProblemDetails> {
        let ledger = self
            .ledger
            .lock()
            .map_err(|_| unavailable("revocation ledger lock poisoned"))?;
        ledger.check_grant_allowed(key, state)
    }

    /// Reads the count of unique applied revocation events across replicas.
    #[must_use]
    pub fn applied_event_count(&self) -> usize {
        self.ledger.lock().map_or(0, |l| l.applied_event_count())
    }
}

fn auth_fail(detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code("axioma.auth.unauthenticated", detail.into()).with_status(401)
}
