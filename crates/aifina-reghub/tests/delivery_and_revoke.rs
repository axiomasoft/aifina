//! Tests for PubHub `LiveModules` restoration and kill-switch epoch revocation.
use aifina_core::ExtensionId;
use aifina_reghub::delivery::LiveModules;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn active_module_row(module_key: &str, release_id: &ExtensionId, generation: i64) -> Value {
    json!({
        "releaseId": release_id,
        "generation": generation,
        "digest": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
        "bundle": {
            "moduleKey": module_key,
            "pages": [
                {
                    "slots": ["doc.common.extra_attributes"],
                    "ui_nodes": [
                        {
                            "component": "AfCard",
                            "label": "Historical Widget"
                        }
                    ]
                }
            ]
        }
    })
}

#[test]
fn restore_recovers_single_active_slot_and_stop_fences_revoked_epoch() {
    let release_id = ExtensionId::generate();
    let row = active_module_row("billing.helper", &release_id, 1);
    let epochs = BTreeMap::from([("billing.helper".to_owned(), 1)]);

    let live = LiveModules::restore(&[row]).expect("restore active module");
    let guard = live
        .coordinator
        .acquire_in_flight("billing.helper")
        .expect("active module should accept in-flight work");
    drop(guard);

    let contributions = live.ui.resolve_slot("doc.common.extra_attributes", &epochs);
    assert_eq!(contributions.len(), 1);
    assert_eq!(contributions[0].module_id, "billing.helper");

    // Revoke bumps epoch and trips both coordinator and UI registry.
    live.stop("billing.helper", 2);

    assert!(
        live.coordinator
            .acquire_in_flight("billing.helper")
            .is_err(),
        "revoked module must forbid new in-flight work"
    );
    let revoked_epochs = BTreeMap::from([("billing.helper".to_owned(), 2)]);
    assert!(
        live.ui
            .resolve_slot("doc.common.extra_attributes", &revoked_epochs)
            .is_empty(),
        "revoked module UI contribution must be hidden"
    );
}

#[test]
fn restore_after_restart_is_idempotent_for_identical_snapshot() {
    let release_id = ExtensionId::generate();
    let row = active_module_row("tax.helper", &release_id, 3);
    let epochs = BTreeMap::from([("tax.helper".to_owned(), 3)]);

    let first = LiveModules::restore(std::slice::from_ref(&row)).expect("first restore");
    let second = LiveModules::restore(&[row]).expect("second restore");

    assert_eq!(
        first
            .ui
            .resolve_slot("doc.common.extra_attributes", &epochs)
            .len(),
        second
            .ui
            .resolve_slot("doc.common.extra_attributes", &epochs)
            .len()
    );
    assert_eq!(
        first
            .ui
            .resolve_slot("doc.common.extra_attributes", &epochs)
            .len(),
        1,
        "restart restore must leave strictly one active UI contribution"
    );
    assert!(first.coordinator.acquire_in_flight("tax.helper").is_ok());
}
