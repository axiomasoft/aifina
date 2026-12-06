//! Art. 86 NK RF Tax Hygiene Barriers (`ADR-010 §4`, `SOD-08`, `P2.2 §3.5`):
//!
//! 1. Non-disableable `SOD-08` (`sod.tax_hygiene.no_batch_cross_inn_sign`): rejects any batch
//!    signing of payment orders / tax declarations spanning more than one `(org_id, inn)` pair
//!    with RFC 9457 `HTTP 403 aifina.auth.tax_hygiene_cross_inn_ban`, even for `builtin.owner`
//!    in `SOLO_FASTTRACK` mode.
//! 2. `ClientDirectEgressPolicy` & `L0` Partner Gateway MChD 003 enforcement: prohibits routing
//!    direct bank/TKS sessions of independent legal entities through a foreign corporate tunnel
//!    and requires an active non-empty `mchd_registry_guid` in `cp_partner_client_grant` for `L0`.
//! 3. `SessionHygieneTracker` (`TaxHygieneAdvisorySignal`): alerts the business owner when the
//!    same non-partner IP/device fingerprint signs payments for multiple formally independent
//!    legal entities without an active partner grant or shared holding perimeter.

use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;

use aifina_core::{OrgId, ProblemDetails, ProblemViolation};
use serde::{Deserialize, Serialize};

/// Active SoD governance mode (`org_setting.authz.governance_mode`).
///
/// NOTE: `SOD-08` (`aifina.auth.tax_hygiene_cross_inn_ban`) is strictly blocking in BOTH modes!
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SodGovernanceMode {
    /// Advisory SoD for solo/micro entities (`SOD-08` remains unconditionally BLOCKING!).
    SoloFasttrack,
    /// Strict SoD matrix for multi-user companies and holdings.
    ControlledMatrix,
}

/// Single document/payment target inside a batch-signing request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SignableTarget {
    /// Target legal entity organization ID (`org_...`).
    pub org_id: OrgId,
    /// Legal entity / sole proprietor INN (`10` or `12` ASCII digits).
    pub inn: String,
    /// Target document / payment order identifier.
    pub document_id: String,
    /// Target document kind (`payment_order`, `tax_declaration`, `edo_upd`, etc.).
    pub document_kind: String,
}

/// Active `cp_partner_client_grant` projection consulted on the `L0` partner gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartnerClientGrantRecord {
    /// Partner accounting firm ID (`prt_...` / `org_...`).
    pub partner_firm_id: String,
    /// Serviced client legal entity ID.
    pub org_id: OrgId,
    /// Active FNS CPRR MChD 003 registry GUID (required for `L0` gateway transmission).
    pub mchd_registry_guid: Option<String>,
    /// Grant lifecycle status (`ACTIVE`, `TERMINATED_BY_CLIENT_HANDOVER`, `TERMINATED_BY_PARTNER`).
    pub status: String,
    /// Monotonic handover engagement epoch.
    pub engagement_epoch: i64,
}

impl PartnerClientGrantRecord {
    /// Returns `true` iff this grant is `ACTIVE` and carries a valid non-empty `mchd_registry_guid`.
    #[must_use]
    pub fn has_active_mchd_003(&self) -> bool {
        if self.status != "ACTIVE" {
            return false;
        }
        self.mchd_registry_guid
            .as_deref()
            .map(str::trim)
            .is_some_and(|g| g.len() >= 8 && g.bytes().all(|b| b.is_ascii_graphic()))
    }
}

/// Network egress channel requested for a bank/TKS/EDO submission.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum EgressMode {
    /// Direct from the client's own device (`Client-Direct Egress`).
    ClientDirect,
    /// Dedicated per-organization corporate tunnel owned strictly by `tunnel_org_id`.
    DedicatedOrgTunnel {
        /// Organization owning the dedicated egress tunnel.
        tunnel_org_id: OrgId,
    },
    /// Authorized accounting firm (`L0`) gateway requiring active MChD 003.
    PartnerL0Gateway {
        /// Partner firm identifier.
        partner_firm_id: String,
    },
    /// Shared corporate NAT/tunnel owned by another legal entity (forbidden for independent entities!).
    SharedCorporateTunnel {
        /// Legal entity owning the shared corporate tunnel.
        owner_org_id: OrgId,
    },
}

/// Egress routing request validated by [`ClientDirectEgressPolicy`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EgressRouteRequest {
    /// Submitting legal entity `org_id`.
    pub org_id: OrgId,
    /// Requested egress channel.
    pub egress_mode: EgressMode,
}

/// Policy enforcing Art. 86 NK RF egress isolation (`Client-Direct` / dedicated per-org tunnel /
/// authorized `L0` partner gateway with active MChD 003).
pub struct ClientDirectEgressPolicy;

impl ClientDirectEgressPolicy {
    /// Evaluates an egress request fail-closed.
    ///
    /// - `ClientDirect`: allowed.
    /// - `DedicatedOrgTunnel`: allowed ONLY when `tunnel_org_id == req.org_id`.
    /// - `SharedCorporateTunnel`: rejected with `403 aifina.auth.tax_hygiene_cross_inn_ban` whenever
    ///   `owner_org_id != req.org_id` (foreign corporate tunnel forbidden for independent legal entities).
    /// - `PartnerL0Gateway`: requires an `ACTIVE` [`PartnerClientGrantRecord`] matching
    ///   `(partner_firm_id, req.org_id)` with a non-empty `mchd_registry_guid`, otherwise rejects
    ///   with `403 aifina.auth.mchd_required`.
    pub fn evaluate(
        req: &EgressRouteRequest,
        partner_grant: Option<&PartnerClientGrantRecord>,
    ) -> Result<(), ProblemDetails> {
        match &req.egress_mode {
            EgressMode::ClientDirect => Ok(()),
            EgressMode::DedicatedOrgTunnel { tunnel_org_id } => {
                if tunnel_org_id != &req.org_id {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.tax_hygiene_cross_inn_ban",
                        format!(
                            "dedicated egress tunnel belongs to `{}`, cannot route direct bank/TKS session for `{}` (Art. 86 NK RF)",
                            tunnel_org_id, req.org_id
                        ),
                    ));
                }
                Ok(())
            }
            EgressMode::SharedCorporateTunnel { owner_org_id } => {
                if owner_org_id != &req.org_id {
                    return Err(ProblemDetails::from_code(
                        "aifina.auth.tax_hygiene_cross_inn_ban",
                        format!(
                            "independent legal entity `{}` cannot route direct bank/TKS session through foreign corporate tunnel `{}` (Art. 86 NK RF)",
                            req.org_id, owner_org_id
                        ),
                    ));
                }
                Ok(())
            }
            EgressMode::PartnerL0Gateway { partner_firm_id } => {
                TaxHygieneArt86Guard::assert_l0_partner_mchd_003(
                    partner_firm_id,
                    &req.org_id,
                    partner_grant,
                )
            }
        }
    }
}

/// Core Art. 86 NK RF tax-hygiene guard (`SOD-08` + `L0` MChD 003 gateway).
pub struct TaxHygieneArt86Guard;

impl TaxHygieneArt86Guard {
    /// Non-disableable `SOD-08` (`sod.tax_hygiene.no_batch_cross_inn_sign`) invariant.
    ///
    /// Rejects any batch whose targets contain more than one distinct `(org_id, inn)` pair with
    /// RFC 9457 `HTTP 403 aifina.auth.tax_hygiene_cross_inn_ban` — unconditionally across ALL
    /// [`SodGovernanceMode`] settings (`SOLO_FASTTRACK` and `CONTROLLED_MATRIX`) and ALL personas
    /// (including `builtin.owner`).
    pub fn assert_single_org_batch_sign(
        targets: &[SignableTarget],
        _governance_mode: SodGovernanceMode,
        _active_persona: &str,
    ) -> Result<(), ProblemDetails> {
        if targets.is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                "batch signing target list must contain at least one document",
            ));
        }

        let mut distinct_orgs = BTreeSet::new();
        let mut distinct_inns = BTreeSet::new();
        for (idx, target) in targets.iter().enumerate() {
            let trimmed_inn = target.inn.trim();
            if !(trimmed_inn.len() == 10 || trimmed_inn.len() == 12)
                || !trimmed_inn.bytes().all(|b| b.is_ascii_digit())
            {
                return Err(ProblemDetails::from_code(
                    "aifina.validation.invalid_payload",
                    format!(
                        "targets[{idx}] has invalid INN `{}` (expected 10 or 12 digits)",
                        target.inn
                    ),
                ));
            }
            distinct_orgs.insert(target.org_id.as_str().to_owned());
            distinct_inns.insert(trimmed_inn.to_owned());
        }

        if distinct_orgs.len() > 1 || distinct_inns.len() > 1 {
            let inns_csv = distinct_inns.into_iter().collect::<Vec<_>>().join(", ");
            let orgs_csv = distinct_orgs.into_iter().collect::<Vec<_>>().join(", ");
            return Err(ProblemDetails::from_code(
                "aifina.auth.tax_hygiene_cross_inn_ban",
                format!(
                    "SOD-08 (Art. 86 NK RF): batch signing across multiple legal entities/INNs is strictly prohibited (orgs=[{orgs_csv}], inns=[{inns_csv}])"
                ),
            )
            .with_violations(vec![ProblemViolation {
                field: "targets".to_owned(),
                code: "sod.tax_hygiene.no_batch_cross_inn_sign".to_owned(),
                message: "All documents in a single signing batch MUST belong to exactly one (org_id, inn) pair."
                    .to_owned(),
            }]));
        }

        Ok(())
    }

    /// Enforces that reporting/EDO submission through an `L0` accounting-firm gateway has an
    /// active `cp_partner_client_grant` carrying a non-empty `mchd_registry_guid` (MChD 003).
    pub fn assert_l0_partner_mchd_003(
        partner_firm_id: &str,
        org_id: &OrgId,
        grant: Option<&PartnerClientGrantRecord>,
    ) -> Result<(), ProblemDetails> {
        let Some(g) = grant else {
            return Err(ProblemDetails::from_code(
                "aifina.auth.mchd_required",
                format!(
                    "L0 partner gateway `{partner_firm_id}` lacks an active cp_partner_client_grant with MChD 003 for org `{org_id}`"
                ),
            ));
        };
        if g.partner_firm_id != partner_firm_id || &g.org_id != org_id || !g.has_active_mchd_003() {
            return Err(ProblemDetails::from_code(
                "aifina.auth.mchd_required",
                format!(
                    "L0 partner gateway `{partner_firm_id}` for org `{org_id}` requires ACTIVE grant with non-empty mchd_registry_guid (status=`{}`, has_mchd={})",
                    g.status,
                    g.mchd_registry_guid
                        .as_deref()
                        .is_some_and(|s| !s.trim().is_empty())
                ),
            ));
        }
        Ok(())
    }
}

/// Observation recorded whenever a staff treasurer signs/pushes a bank payment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreasurerSessionObservation {
    /// Non-partner IP address or hardware/browser fingerprint.
    pub client_fingerprint: String,
    /// Signing legal entity `org_id`.
    pub org_id: OrgId,
    /// Legal entity INN.
    pub inn: String,
    /// `true` if routed through an authorized `L0` partner firm with active `cp_partner_client_grant`.
    pub has_active_partner_grant: bool,
    /// Optional holding perimeter ID (`tenant_account_id` / holding group).
    pub holding_perimeter_id: Option<String>,
}

/// Owner-facing advisory signal emitted when a non-partner treasurer fingerprint overlaps across
/// formally independent legal entities (`ADR-010 §4`, `P2.2 §3.5`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TaxHygieneAdvisorySignal {
    /// Advisory code (`aifina.tax_hygiene.treasurer_ip_overlap`).
    pub signal_code: String,
    /// Overlapping client IP/device fingerprint.
    pub client_fingerprint: String,
    /// Distinct independent organizations observed on the same fingerprint.
    pub overlapping_org_ids: Vec<String>,
    /// Distinct INNs observed on the same fingerprint.
    pub overlapping_inns: Vec<String>,
    /// Actionable Art. 86 NK RF remediation recommendation for the business owner.
    pub recommendation: String,
}

#[derive(Debug, Clone)]
struct RecordedEntity {
    org_id: String,
    inn: String,
    holding_perimeter_id: Option<String>,
}

/// In-memory session hygiene detector tracking non-partner treasurer IP/device overlaps across
/// formally independent legal entities.
#[derive(Default)]
pub struct SessionHygieneTracker {
    observations: Mutex<HashMap<String, Vec<RecordedEntity>>>,
}

impl SessionHygieneTracker {
    /// Records a treasurer signing session and returns a [`TaxHygieneAdvisorySignal`] when the
    /// same non-partner IP/fingerprint is used across `>= 2` formally independent legal entities
    /// without a registered `cp_partner_client_grant` or shared holding perimeter.
    #[must_use]
    pub fn record_observation(
        &self,
        obs: TreasurerSessionObservation,
    ) -> Option<TaxHygieneAdvisorySignal> {
        if obs.has_active_partner_grant || obs.client_fingerprint.trim().is_empty() {
            return None;
        }
        let mut guard = self.observations.lock().ok()?;
        let entries = guard.entry(obs.client_fingerprint.clone()).or_default();
        if !entries
            .iter()
            .any(|e| e.org_id == obs.org_id.as_str() && e.inn == obs.inn)
        {
            entries.push(RecordedEntity {
                org_id: obs.org_id.to_string(),
                inn: obs.inn.clone(),
                holding_perimeter_id: obs.holding_perimeter_id.clone(),
            });
        }

        // Check whether at least two recorded entities have distinct INNs/orgs and do NOT share a
        // declared holding perimeter.
        let mut independent_orgs = BTreeSet::new();
        let mut independent_inns = BTreeSet::new();
        for existing in entries.iter() {
            let same_holding = match (&existing.holding_perimeter_id, &obs.holding_perimeter_id) {
                (Some(a), Some(b)) => a == b,
                _ => false,
            };
            if existing.org_id != obs.org_id.as_str() && existing.inn != obs.inn && !same_holding {
                independent_orgs.insert(existing.org_id.clone());
                independent_orgs.insert(obs.org_id.to_string());
                independent_inns.insert(existing.inn.clone());
                independent_inns.insert(obs.inn.clone());
            }
        }

        if independent_orgs.len() >= 2 {
            Some(TaxHygieneAdvisorySignal {
                signal_code: "aifina.tax_hygiene.treasurer_ip_overlap".to_owned(),
                client_fingerprint: obs.client_fingerprint,
                overlapping_org_ids: independent_orgs.into_iter().collect(),
                overlapping_inns: independent_inns.into_iter().collect(),
                recommendation: "Separate bank/TKS egress per legal entity or register a formal cp_partner_client_grant with MChD 003 / holding perimeter to prevent Art. 86 NK RF fragmentation indicators.".to_owned(),
            })
        } else {
            None
        }
    }
}
