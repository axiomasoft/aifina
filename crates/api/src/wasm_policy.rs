//! Server limits and HTTP inputs for development-only WASM plugin loading.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use aifina_core::ProblemDetails;
use aifina_wasm_host::{HOOK_FUEL_BUDGET, PluginCapabilityWhitelist};
use serde::{Deserialize, Serialize};

/// Dynamic plugin loading is disabled.
pub const WASM_DEV_PROFILE_REQUIRED_CODE: &str = "aifina.wasm.dev_profile_required";
/// A requested capability falls outside the server whitelist.
pub const WASM_CAPABILITY_EXCEEDS_LIMIT_CODE: &str = "aifina.wasm.capability_exceeds_server_limit";
/// The configured or requested fuel budget is zero.
pub const WASM_INVALID_FUEL_BUDGET_CODE: &str = "aifina.wasm.invalid_fuel_budget";
/// The requested fuel budget exceeds the server maximum.
pub const WASM_FUEL_BUDGET_EXCEEDED_CODE: &str = "aifina.wasm.fuel_budget_exceeded";
/// A plugin with the same module identifier is already registered.
pub const WASM_MODULE_ALREADY_REGISTERED_CODE: &str = "aifina.wasm.module_already_registered";
/// A plugin command key conflicts with an existing or duplicate command.
pub const WASM_COMMAND_CONFLICT_CODE: &str = "aifina.wasm.command_conflict";
/// A plugin register key conflicts with an existing or duplicate register.
pub const WASM_REGISTER_CONFLICT_CODE: &str = "aifina.wasm.register_conflict";

/// Pre-validates module ID, command keys, and register keys BEFORE mutating host registries.
pub fn prevalidate_wasm_registration(
    module_id: &str,
    commands: &[String],
    registers: &[String],
    existing_module_ids: &[String],
    existing_commands: &[String],
    existing_registers: &[String],
) -> Result<(), ProblemDetails> {
    if existing_module_ids.iter().any(|id| id == module_id) {
        return Err(ProblemDetails::from_code(
            WASM_MODULE_ALREADY_REGISTERED_CODE,
            format!("module `{module_id}` is already registered"),
        )
        .with_status(409));
    }
    check_unique_keys(
        commands,
        existing_commands,
        WASM_COMMAND_CONFLICT_CODE,
        "command",
    )?;
    check_unique_keys(
        registers,
        existing_registers,
        WASM_REGISTER_CONFLICT_CODE,
        "register",
    )?;
    Ok(())
}

fn check_unique_keys(
    incoming: &[String],
    existing: &[String],
    code: &'static str,
    kind: &str,
) -> Result<(), ProblemDetails> {
    let mut seen = BTreeSet::new();
    for key in incoming {
        if !seen.insert(key.as_str()) {
            return Err(ProblemDetails::from_code(
                code,
                format!("duplicate plugin {kind} `{key}`"),
            )
            .with_status(409));
        }
        if existing.iter().any(|e| e == key) {
            return Err(ProblemDetails::from_code(
                code,
                format!("{kind} `{key}` is already registered"),
            )
            .with_status(409));
        }
    }
    Ok(())
}

/// Returns the same denial at admission, in the handler and for direct runtime loads.
#[must_use]
pub fn dev_profile_required_error() -> ProblemDetails {
    ProblemDetails::from_code(
        WASM_DEV_PROFILE_REQUIRED_CODE,
        "dynamic WASM plugin loading requires an enabled development profile",
    )
    .with_status(403)
}

/// Server-owned limits fixed at SDK runtime construction.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DevWasmPluginPolicy {
    /// Explicitly allow dynamic plugin loading in development.
    pub enabled: bool,
    /// Maximum fuel per hook, also used when the caller omits the budget.
    pub max_fuel_budget: u64,
    /// Entity keys available for read callbacks.
    pub allowed_readable_entities: BTreeSet<String>,
    /// Register keys available for query callbacks.
    pub allowed_queryable_registers: BTreeSet<String>,
}

impl Default for DevWasmPluginPolicy {
    fn default() -> Self {
        Self {
            enabled: false,
            max_fuel_budget: HOOK_FUEL_BUDGET,
            allowed_readable_entities: BTreeSet::new(),
            allowed_queryable_registers: BTreeSet::new(),
        }
    }
}

impl DevWasmPluginPolicy {
    /// Validates the entire request and binds the approved capabilities to the host's epoch.
    pub fn validate_request(
        &self,
        requested_entities: &BTreeSet<String>,
        requested_registers: &BTreeSet<String>,
        requested_fuel: Option<u64>,
        expected_policy_epoch: u64,
    ) -> Result<(PluginCapabilityWhitelist, u64), ProblemDetails> {
        if !self.enabled {
            return Err(dev_profile_required_error());
        }
        if self.max_fuel_budget == 0 {
            return Err(ProblemDetails::from_code(
                WASM_INVALID_FUEL_BUDGET_CODE,
                "server maxFuelBudget must be greater than zero",
            )
            .with_status(403));
        }
        let fuel = requested_fuel.unwrap_or(self.max_fuel_budget);
        if fuel == 0 {
            return Err(ProblemDetails::from_code(
                WASM_INVALID_FUEL_BUDGET_CODE,
                "fuelBudget must be greater than zero",
            )
            .with_status(422));
        }
        if fuel > self.max_fuel_budget {
            return Err(ProblemDetails::from_code(
                WASM_FUEL_BUDGET_EXCEEDED_CODE,
                "fuelBudget exceeds the server maximum",
            )
            .with_status(422));
        }
        if !requested_entities.is_subset(&self.allowed_readable_entities)
            || !requested_registers.is_subset(&self.allowed_queryable_registers)
        {
            return Err(ProblemDetails::from_code(
                WASM_CAPABILITY_EXCEEDS_LIMIT_CODE,
                "requested entity reads or register queries exceed the server whitelist",
            )
            .with_status(403));
        }
        Ok((
            PluginCapabilityWhitelist {
                readable_entities: requested_entities.clone(),
                queryable_registers: requested_registers.clone(),
                expected_policy_epoch,
                revoked: false,
            },
            fuel,
        ))
    }

    /// Applies the same limits to direct runtime calls while preserving revocation.
    pub fn validate_runtime_load(
        &self,
        whitelist: &PluginCapabilityWhitelist,
        requested_fuel: Option<u64>,
    ) -> Result<(PluginCapabilityWhitelist, u64), ProblemDetails> {
        let (mut validated, fuel) = self.validate_request(
            &whitelist.readable_entities,
            &whitelist.queryable_registers,
            requested_fuel,
            whitelist.expected_policy_epoch,
        )?;
        validated.revoked = whitelist.revoked;
        Ok((validated, fuel))
    }
}

/// Development plugin upload.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoadWasmPluginRequest {
    /// Standard base64-encoded WASM component.
    pub wasm_base64: String,
    /// Requested capabilities, empty when omitted.
    #[serde(default)]
    pub whitelist: Option<DevWasmWhitelistRequest>,
    /// Requested fuel per hook.
    #[serde(default)]
    pub fuel_budget: Option<u64>,
}

/// Client-selectable capabilities. The host controls the policy epoch and revocation.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DevWasmWhitelistRequest {
    /// Entity keys to read.
    #[serde(default)]
    pub readable_entities: BTreeSet<String>,
    /// Register keys to query.
    #[serde(default)]
    pub queryable_registers: BTreeSet<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> DevWasmPluginPolicy {
        DevWasmPluginPolicy {
            enabled: true,
            max_fuel_budget: 100,
            allowed_readable_entities: BTreeSet::from(["item".into(), "order".into()]),
            allowed_queryable_registers: BTreeSet::from(["stock".into(), "sales".into()]),
        }
    }

    #[test]
    fn missing_configuration_disables_loading_before_fuel_validation() {
        let policy: DevWasmPluginPolicy = serde_json::from_str("{}").expect("empty config");
        assert!(!policy.enabled);
        assert_eq!(policy.max_fuel_budget, HOOK_FUEL_BUDGET);
        assert!(policy.allowed_readable_entities.is_empty());
        assert!(policy.allowed_queryable_registers.is_empty());
        let err = policy
            .validate_runtime_load(&PluginCapabilityWhitelist::default(), Some(0))
            .expect_err("disabled");
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, WASM_DEV_PROFILE_REQUIRED_CODE)
        );
    }

    #[test]
    fn fuel_limits_distinguish_server_and_client_errors() {
        let mut policy = policy();
        let empty = BTreeSet::new();
        for fuel in [None, Some(100)] {
            let (_, effective) = policy
                .validate_request(&empty, &empty, fuel, 1)
                .expect("at limit");
            assert_eq!(effective, 100);
        }
        for (fuel, code) in [
            (0, WASM_INVALID_FUEL_BUDGET_CODE),
            (101, WASM_FUEL_BUDGET_EXCEEDED_CODE),
        ] {
            let err = policy
                .validate_request(&empty, &empty, Some(fuel), 1)
                .expect_err("invalid fuel");
            assert_eq!((err.status, err.code.as_str()), (422, code));
        }
        policy.max_fuel_budget = 0;
        let err = policy
            .validate_request(&empty, &empty, None, 1)
            .expect_err("zero server limit");
        assert_eq!(
            (err.status, err.code.as_str()),
            (403, WASM_INVALID_FUEL_BUDGET_CODE)
        );
    }

    #[test]
    fn excess_entity_or_register_rejects_the_whole_request() {
        for (entity, register) in [("other", "stock"), ("item", "other")] {
            let err = policy()
                .validate_request(
                    &BTreeSet::from([entity.into()]),
                    &BTreeSet::from([register.into()]),
                    None,
                    1,
                )
                .expect_err("outside whitelist");
            assert_eq!(
                (err.status, err.code.as_str()),
                (403, WASM_CAPABILITY_EXCEEDS_LIMIT_CODE)
            );
        }
    }

    #[test]
    fn approved_subset_keeps_epoch_fuel_and_runtime_revocation() {
        let entities = BTreeSet::from(["item".into()]);
        let registers = BTreeSet::from(["stock".into()]);
        let (mut whitelist, fuel) = policy()
            .validate_request(&entities, &registers, Some(42), 7)
            .expect("subset");
        assert_eq!(whitelist.readable_entities, entities);
        assert_eq!(whitelist.queryable_registers, registers);
        assert_eq!(whitelist.expected_policy_epoch, 7);
        assert!(!whitelist.revoked);
        assert_eq!(fuel, 42);
        whitelist.revoked = true;
        let validated = policy()
            .validate_runtime_load(&whitelist, Some(fuel))
            .expect("within limits");
        assert_eq!(validated, (whitelist, 42));
    }

    #[test]
    fn upload_rejects_unknown_fields_at_both_levels() {
        for body in [
            r#"{"wasmBase64":"AA==","extra":true}"#,
            r#"{"wasmBase64":"AA==","whitelist":{"expectedPolicyEpoch":7}}"#,
            r#"{"wasmBase64":"AA==","whitelist":{"revoked":false}}"#,
        ] {
            assert!(serde_json::from_str::<LoadWasmPluginRequest>(body).is_err());
        }
    }
}
