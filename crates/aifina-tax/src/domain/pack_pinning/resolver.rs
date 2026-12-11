//! Deterministic resolution algorithm for [`PackPinResolver`].

use aifina_core::BusinessDate;

use super::{
    ImmutablePackAuditStamp, PackPinRecord, PeriodPinStatus, PinResolutionError,
    PinResolutionRequest, ReplayPolicy, ResolvedPackPin,
};

/// Pure deterministic Time-Travel Pack Pinning Resolver over `reg_period_pack_pins`.
pub struct PackPinResolver;

impl PackPinResolver {
    /// Verifies that no two active pins overlap on `[valid_from, valid_to)` within the same scope.
    pub fn validate_non_overlapping(pins: &[PackPinRecord]) -> Result<(), PinResolutionError> {
        for pin in pins {
            pin.validate()?;
        }
        let active: Vec<&PackPinRecord> = pins.iter().filter(|p| p.is_active()).collect();
        for (idx, left) in active.iter().enumerate() {
            for right in &active[idx + 1..] {
                if left.tenant_id == right.tenant_id
                    && left.org_id == right.org_id
                    && left.jurisdiction_code == right.jurisdiction_code
                    && left.pack_family == right.pack_family
                    && intervals_overlap(
                        left.valid_from,
                        left.valid_to,
                        right.valid_from,
                        right.valid_to,
                    )
                {
                    return Err(PinResolutionError::OverlappingPins {
                        left_id: left.id.to_string(),
                        right_id: right.id.to_string(),
                    });
                }
            }
        }
        Ok(())
    }

    /// Resolves the exact pinned pack for `(tenant_id, jurisdiction_code, valid_date)`.
    pub fn resolve(
        pins: &[PackPinRecord],
        req: &PinResolutionRequest,
    ) -> Result<ResolvedPackPin, PinResolutionError> {
        if !is_valid_iso2(&req.jurisdiction_code) {
            return Err(PinResolutionError::InvalidPin(format!(
                "invalid jurisdiction_code `{}`",
                req.jurisdiction_code
            )));
        }
        Self::validate_non_overlapping(pins)?;

        let mut matching: Vec<&PackPinRecord> = pins
            .iter()
            .filter(|p| {
                p.tenant_id == req.tenant_id
                    && p.jurisdiction_code == req.jurisdiction_code
                    && req
                        .pack_family
                        .as_deref()
                        .is_none_or(|f| p.pack_family == f)
                    && p.covers_date(req.valid_date)
            })
            .collect();

        if matching.is_empty() {
            return Err(PinResolutionError::PinNotFound {
                jurisdiction_code: req.jurisdiction_code.clone(),
                valid_date: req.valid_date,
            });
        }
        matching.sort_by(|l, r| {
            l.recorded_at_ms
                .cmp(&r.recorded_at_ms)
                .then_with(|| l.id.as_str().cmp(r.id.as_str()))
        });

        let effective_policy = req.requested_policy.unwrap_or(match req.period_status {
            PeriodPinStatus::Closed | PeriodPinStatus::Open => ReplayPolicy::StrictHistoricalReplay,
        });

        let latest_patch = matching
            .iter()
            .rev()
            .find(|p| p.retroactive_amendment_of.is_some())
            .copied();

        match effective_policy {
            ReplayPolicy::ApplyRetroactivePatch => {
                let audit = req.retroactive_audit.as_ref().ok_or_else(|| {
                    PinResolutionError::RetroactiveAuditRequired(
                        "RetroactivePatchAudit is required".to_owned(),
                    )
                })?;
                let audit_hash = audit.validate_and_hash()?;
                let target = matching
                    .iter()
                    .find(|p| {
                        p.id == audit.target_patch_pin_id && p.retroactive_amendment_of.is_some()
                    })
                    .copied()
                    .ok_or_else(|| {
                        PinResolutionError::RetroactiveAuditRequired(format!(
                            "target_patch_pin_id `{}` is not a retroactive amendment covering {}",
                            audit.target_patch_pin_id, req.valid_date
                        ))
                    })?;
                Ok(ResolvedPackPin {
                    pin: target.clone(),
                    effective_policy: ReplayPolicy::ApplyRetroactivePatch,
                    available_retroactive_patch: None,
                    retroactive_audit_sha256: Some(audit_hash),
                })
            }
            ReplayPolicy::StrictHistoricalReplay => {
                let selected = match req.period_status {
                    PeriodPinStatus::Closed => matching
                        .iter()
                        .find(|p| p.retroactive_amendment_of.is_none())
                        .copied()
                        .unwrap_or(matching[0]),
                    PeriodPinStatus::Open => matching
                        .iter()
                        .rev()
                        .find(|p| p.is_active())
                        .copied()
                        .unwrap_or(matching[matching.len() - 1]),
                };
                let available_retroactive_patch = latest_patch
                    .filter(|patch| patch.id != selected.id)
                    .map(|patch| patch.id.clone());
                Ok(ResolvedPackPin {
                    pin: selected.clone(),
                    effective_policy: ReplayPolicy::StrictHistoricalReplay,
                    available_retroactive_patch,
                    retroactive_audit_sha256: None,
                })
            }
        }
    }

    /// Builds a validated [`ImmutablePackAuditStamp`] from a resolved pin and rule trace digest.
    pub fn build_stamp(
        resolved: &ResolvedPackPin,
        rule_trace_sha256: String,
    ) -> Result<ImmutablePackAuditStamp, PinResolutionError> {
        let stamp = ImmutablePackAuditStamp {
            pin_id: resolved.pin.id.clone(),
            pinned_pack_sha256: resolved.pin.pinned_pack_sha256.clone(),
            calc_wasm_sha256: resolved.pin.calc_wasm_sha256.clone(),
            rule_trace_sha256,
            replay_policy: resolved.effective_policy,
            retroactive_audit_sha256: resolved.retroactive_audit_sha256.clone(),
        };
        stamp.validate()?;
        Ok(stamp)
    }
}

fn intervals_overlap(
    l_from: BusinessDate,
    l_to: Option<BusinessDate>,
    r_from: BusinessDate,
    r_to: Option<BusinessDate>,
) -> bool {
    let left_before_right_end = r_to.is_none_or(|end| l_from < end);
    let right_before_left_end = l_to.is_none_or(|end| r_from < end);
    left_before_right_end && right_before_left_end
}

pub(super) fn is_valid_iso2(code: &str) -> bool {
    code.len() == 2 && code.bytes().all(|b| b.is_ascii_uppercase())
}

pub(super) fn validate_sha256(field: &str, value: &str) -> Result<(), PinResolutionError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Err(PinResolutionError::InvalidPin(format!(
            "{field} must be 64 lowercase hex characters"
        )));
    }
    Ok(())
}
