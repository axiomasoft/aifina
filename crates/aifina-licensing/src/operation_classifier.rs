//! SPI trait `OperationClassifier` decoupling `aifina-licensing` state-machine enforcement
//! from product-specific HTTP routes and `CommandBus` operation keys.

use crate::op_registry::{
    OperationLicenseClass, classify_command_operation, classify_http_operation,
};

/// Domain-neutral SPI trait classifying HTTP endpoints and `CommandBus` keys into
/// [`OperationLicenseClass`] tiers for 3-plane entitlement enforcement.
pub trait OperationClassifier: Send + Sync {
    /// Classifies an HTTP `(method, path)` pair strictly server-side.
    fn classify_http(&self, method: &str, path: &str) -> OperationLicenseClass;

    /// Classifies a `CommandBus` `command_key` strictly server-side.
    fn classify_command(&self, command_key: &str) -> OperationLicenseClass;
}

/// Default AiFina accounting product [`OperationClassifier`].
#[derive(Debug, Default, Clone, Copy)]
pub struct AifinaOperationClassifier;

impl OperationClassifier for AifinaOperationClassifier {
    fn classify_http(&self, method: &str, path: &str) -> OperationLicenseClass {
        classify_http_operation(method, path)
    }

    fn classify_command(&self, command_key: &str) -> OperationLicenseClass {
        classify_command_operation(command_key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct CustomVerticalClassifier;
    impl OperationClassifier for CustomVerticalClassifier {
        fn classify_http(&self, method: &str, path: &str) -> OperationLicenseClass {
            if method.eq_ignore_ascii_case("GET") {
                OperationLicenseClass::ReadOrExport
            } else if path.starts_with("/api/v1/pos/") {
                OperationLicenseClass::SlotScopedMutation {
                    required_slot: "conf:pos_terminal",
                }
            } else {
                OperationLicenseClass::StandardCommercialMutation
            }
        }

        fn classify_command(&self, command_key: &str) -> OperationLicenseClass {
            if command_key.starts_with("pos.") {
                OperationLicenseClass::SlotScopedMutation {
                    required_slot: "conf:pos_terminal",
                }
            } else {
                OperationLicenseClass::StandardCommercialMutation
            }
        }
    }

    #[test]
    fn operation_classifier_spi_supports_default_and_custom_verticals() {
        let aifina: &dyn OperationClassifier = &AifinaOperationClassifier;
        assert_eq!(
            aifina.classify_http("GET", "/api/v1/org/entitlements"),
            OperationLicenseClass::EntitlementDiagnostics
        );
        assert_eq!(
            aifina.classify_command("ledger.red_storno"),
            OperationLicenseClass::StatutoryCompletion { slot_hint: None }
        );

        let custom: &dyn OperationClassifier = &CustomVerticalClassifier;
        assert_eq!(
            custom.classify_http("POST", "/api/v1/pos/check/close"),
            OperationLicenseClass::SlotScopedMutation {
                required_slot: "conf:pos_terminal"
            }
        );
        assert_eq!(
            custom.classify_command("pos.shift.close"),
            OperationLicenseClass::SlotScopedMutation {
                required_slot: "conf:pos_terminal"
            }
        );
    }
}
