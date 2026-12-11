//! Semantic UI Slot `deprecated` demotion guard (`Studio 2.0`).
//!
//! Protects installed extensions and `Module Links` overlays against breaking slot removals:
//! an `Active` semantic UI slot MUST first be demoted to `Deprecated` for at least one published
//! revision before a later revision may remove it, and new extension mounts MUST NOT target a
//! `Deprecated` slot.

use std::collections::BTreeMap;

use aifina_core::ProblemDetails;
use serde::{Deserialize, Serialize};

/// Lifecycle state of a semantic UI extension slot (`UiSchemaV2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticSlotLifecycle {
    /// Active slot accepting extension mounts.
    Active,
    /// Demoted slot scheduled for future removal; existing mounts stay readable, new mounts denied.
    Deprecated,
}

/// Declarative semantic UI slot contract tracked across `UiSchemaV2` revisions.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SemanticSlotSpec {
    /// Canonical dot-separated semantic slot identifier (e.g. `"invoice.header.actions"`).
    pub slot_name: String,
    /// Current lifecycle state (`Active` or `Deprecated`).
    pub lifecycle: SemanticSlotLifecycle,
    /// Revision number at which this slot was demoted to `Deprecated` (mandatory when deprecated).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deprecated_since_version: Option<u32>,
    /// Optional successor slot identifier for automated overlay migration hints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_slot: Option<String>,
}

/// Validates semantic UI slot lifecycle transitions between `previous` and `next` schema revisions.
///
/// Rules:
/// 1. Every `Deprecated` slot in `next` MUST declare `deprecated_since_version`.
/// 2. An `Active` slot present in `previous` MUST NOT be removed directly in `next` — it MUST
///    first be demoted to `Deprecated` in an intervening revision (`409 aifina.studio.slot_demotion_required`).
/// 3. Removing a slot that was already `Deprecated` in `previous` is allowed.
pub fn validate_semantic_slot_transition(
    previous: &[SemanticSlotSpec],
    next: &[SemanticSlotSpec],
) -> Result<(), ProblemDetails> {
    let next_map: BTreeMap<&str, &SemanticSlotSpec> =
        next.iter().map(|s| (s.slot_name.as_str(), s)).collect();

    for spec in next {
        if spec.slot_name.trim().is_empty() {
            return Err(ProblemDetails::from_code(
                "aifina.studio.invalid_slot_spec",
                "semantic UI slot_name must be non-empty",
            )
            .with_status(422));
        }
        if spec.lifecycle == SemanticSlotLifecycle::Deprecated
            && spec.deprecated_since_version.is_none()
        {
            return Err(ProblemDetails::from_code(
                "aifina.studio.invalid_slot_spec",
                format!(
                    "deprecated semantic UI slot `{}` must specify `deprecatedSinceVersion`",
                    spec.slot_name
                ),
            )
            .with_status(422));
        }
    }

    for prev in previous {
        match next_map.get(prev.slot_name.as_str()) {
            None if prev.lifecycle == SemanticSlotLifecycle::Active => {
                return Err(ProblemDetails::from_code(
                    "aifina.studio.slot_demotion_required",
                    format!(
                        "active semantic UI slot `{}` cannot be removed directly; demote to `deprecated` first",
                        prev.slot_name
                    ),
                )
                .with_status(409)
                .with_hint(format!(
                    "Mark slot `{}` with lifecycle `deprecated` and `deprecatedSinceVersion` in this revision before removing it in a subsequent release.",
                    prev.slot_name
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

/// Rejects mounting a new extension overlay onto a `Deprecated` semantic UI slot.
pub fn guard_new_mount_on_slot(
    slots: &[SemanticSlotSpec],
    target_slot: &str,
) -> Result<(), ProblemDetails> {
    let Some(spec) = slots.iter().find(|s| s.slot_name == target_slot) else {
        return Err(ProblemDetails::from_code(
            "aifina.studio.slot_not_found",
            format!("semantic UI slot `{target_slot}` does not exist"),
        )
        .with_status(404));
    };
    if spec.lifecycle == SemanticSlotLifecycle::Deprecated {
        let hint = match &spec.replacement_slot {
            Some(rep) => format!("Migrate extension mount from `{target_slot}` to `{rep}`."),
            None => format!("Slot `{target_slot}` is deprecated and closed to new mounts."),
        };
        return Err(ProblemDetails::from_code(
            "aifina.studio.slot_deprecated",
            format!("cannot register new extension mount on deprecated slot `{target_slot}`"),
        )
        .with_status(409)
        .with_hint(hint));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_slot_cannot_be_removed_without_deprecated_demotion_step() {
        let rev1 = vec![SemanticSlotSpec {
            slot_name: "invoice.header.actions".into(),
            lifecycle: SemanticSlotLifecycle::Active,
            deprecated_since_version: None,
            replacement_slot: None,
        }];

        // Direct removal of an Active slot fails with 409 slot_demotion_required.
        let direct_remove = validate_semantic_slot_transition(&rev1, &[]);
        assert!(matches!(
            direct_remove,
            Err(ref p) if p.status == 409 && p.code == "aifina.studio.slot_demotion_required"
        ));

        // Demoting to Deprecated without deprecated_since_version fails 422.
        let missing_ver = vec![SemanticSlotSpec {
            slot_name: "invoice.header.actions".into(),
            lifecycle: SemanticSlotLifecycle::Deprecated,
            deprecated_since_version: None,
            replacement_slot: Some("invoice.toolbar.primary".into()),
        }];
        assert!(validate_semantic_slot_transition(&rev1, &missing_ver).is_err());

        // Demoting to Deprecated with version succeeds, and blocks new mounts on that slot.
        let rev2 = vec![SemanticSlotSpec {
            slot_name: "invoice.header.actions".into(),
            lifecycle: SemanticSlotLifecycle::Deprecated,
            deprecated_since_version: Some(2),
            replacement_slot: Some("invoice.toolbar.primary".into()),
        }];
        assert!(validate_semantic_slot_transition(&rev1, &rev2).is_ok());
        assert!(matches!(
            guard_new_mount_on_slot(&rev2, "invoice.header.actions"),
            Err(ref p) if p.status == 409 && p.code == "aifina.studio.slot_deprecated"
        ));

        // Removing an already-Deprecated slot in rev3 is permitted.
        assert!(validate_semantic_slot_transition(&rev2, &[]).is_ok());
    }
}
