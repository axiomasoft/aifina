use super::{SqliteLocalCommandBus, problem_from_core, write_problem};
use crate::api::ProblemDetailsDto;
use aifina_core::{ProblemDetails, TenantCtx, canonicalize_jcs_string};
use aifina_store_sqlite::{
    licensing::SqliteEntitlementStore, standalone_db_opener::LocalImmediateTx,
};
use std::path::Path;
use std::sync::Arc;

pub(super) fn load_sqlite_entitlement_store(
    app_data_dir: &Path,
) -> Result<Option<Arc<aifina_store_sqlite::licensing::SqliteEntitlementStore>>, ProblemDetailsDto>
{
    let keys_path = app_data_dir.join("axlic-verifying-keys.json");
    let raw_keys = if keys_path.exists() {
        Some(std::fs::read_to_string(&keys_path).map_err(|e| {
            ProblemDetailsDto::from_parts(
                503,
                "urn:aifina:problem:infra:upstream_unavailable",
                "aifina.infra.upstream_unavailable",
                "Licensing Key Ring Read Failed",
                format!("failed to read {}: {e}", keys_path.display()),
                None,
            )
        })?)
    } else if let Ok(p) = std::env::var("AIFINA_AXLIC_VERIFYING_KEYS_PATH") {
        Some(std::fs::read_to_string(&p).map_err(|e| {
            ProblemDetailsDto::from_parts(
                503,
                "urn:aifina:problem:infra:upstream_unavailable",
                "aifina.infra.upstream_unavailable",
                "Licensing Key Ring Read Failed",
                format!("failed to read `{p}`: {e}"),
                None,
            )
        })?)
    } else {
        std::env::var("AIFINA_AXLIC_VERIFYING_KEYS_JSON").ok()
    };

    let Some(keys_json) = raw_keys else {
        return Ok(None);
    };
    let ring =
        aifina_licensing::TrustedKeyRing::from_json_str(&keys_json).map_err(problem_from_core)?;
    let local_instance_id = std::env::var("AIFINA_INSTANCE_ID").ok();
    let hw_path = app_data_dir.join("hw-traits.json");
    let local_hw_traits = if hw_path.exists() {
        let raw = std::fs::read_to_string(&hw_path).map_err(|e| {
            ProblemDetailsDto::from_parts(
                503,
                "urn:aifina:problem:infra:upstream_unavailable",
                "aifina.infra.upstream_unavailable",
                "Hardware Traits Read Failed",
                format!("failed to read {}: {e}", hw_path.display()),
                None,
            )
        })?;
        aifina_licensing::parse_hw_traits_json(&raw).map_err(problem_from_core)?
    } else if let Ok(p) = std::env::var("AIFINA_HW_TRAITS_PATH") {
        let raw = std::fs::read_to_string(&p).map_err(|e| {
            ProblemDetailsDto::from_parts(
                503,
                "urn:aifina:problem:infra:upstream_unavailable",
                "aifina.infra.upstream_unavailable",
                "Hardware Traits Read Failed",
                format!("failed to read `{p}`: {e}"),
                None,
            )
        })?;
        aifina_licensing::parse_hw_traits_json(&raw).map_err(problem_from_core)?
    } else if let Ok(raw) = std::env::var("AIFINA_HW_TRAITS_JSON") {
        aifina_licensing::parse_hw_traits_json(&raw).map_err(problem_from_core)?
    } else {
        aifina_licensing::probe_local_hw_traits()
    };
    let store = aifina_store_sqlite::licensing::SqliteEntitlementStore::try_new(
        aifina_store_sqlite::licensing::SqliteLicensingConfig {
            verifying_keys: ring,
            custom_schema_json: None,
            local_instance_id,
            local_hw_traits: Some(local_hw_traits),
        },
    )
    .map_err(problem_from_core)?;
    Ok(Some(Arc::new(store)))
}

fn extract_axlic_raw_json(payload: &serde_json::Value) -> Result<String, ProblemDetails> {
    if let Some(s) = payload.get("rawAxlicJson").and_then(|v| v.as_str()) {
        return Ok(s.to_owned());
    }
    if let Some(env_val) = payload.get("envelope") {
        if let Some(s) = env_val.as_str() {
            return Ok(s.to_owned());
        }
        return canonicalize_jcs_string(env_val).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid envelope JSON: {e}"),
            )
        });
    }
    if payload.get("envelopeVersion").is_some() {
        return canonicalize_jcs_string(payload).map_err(|e| {
            ProblemDetails::from_code(
                "aifina.validation.invalid_payload",
                format!("invalid envelope JSON: {e}"),
            )
        });
    }
    Err(ProblemDetails::from_code(
        "aifina.validation.invalid_payload",
        "missing `envelope` or `rawAxlicJson` for lic.envelope.override",
    ))
}

impl SqliteLocalCommandBus {
    pub(super) async fn admit(
        &self,
        tx: LocalImmediateTx,
        ctx: &TenantCtx,
        key: &str,
        payload: &serde_json::Value,
        now_secs: i64,
    ) -> Result<(LocalImmediateTx, Option<i64>), ProblemDetails> {
        use aifina_licensing::OperationLicenseClass::{
            ControlPlaneNonCommercial, EntitlementDiagnostics, ReadOrExport,
        };
        use aifina_store_sqlite::licensing::state::{SqliteActivateReject, SqliteLicenseReject};

        if matches!(
            aifina_licensing::classify_command_operation(key),
            EntitlementDiagnostics | ReadOrExport | ControlPlaneNonCommercial
        ) && key != "lic.envelope.override"
        {
            return Ok((tx, None));
        }
        let store = self.entitlement_store.as_ref().ok_or_else(|| {
            ProblemDetails::from_code(
                "aifina.infra.upstream_unavailable",
                "missing .axlic verifying keys (axlic-verifying-keys.json)",
            )
            .with_status(503)
        })?;
        let conn = tx.conn().map_err(write_problem)?;
        let result = if key == "lic.envelope.override" {
            store
                .activate_axlic_on_conn(conn, ctx, &extract_axlic_raw_json(payload)?, now_secs)
                .map(|_| None)
        } else {
            store
                .enforce_command_on_conn(conn, ctx.org_id.as_str(), key, payload, now_secs)
                .map_err(|error| match error {
                    SqliteLicenseReject::Problem(p) => SqliteActivateReject::Problem(p),
                    SqliteLicenseReject::Tamper {
                        scope_key,
                        hwm,
                        reason,
                        problem,
                    } => SqliteActivateReject::Tamper {
                        scope_key,
                        hwm,
                        reason,
                        problem,
                    },
                })
        };
        let rejected = match result {
            Ok(epoch) => return Ok((tx, epoch)),
            Err(SqliteActivateReject::Problem(p)) => return Err(p),
            Err(rejected) => rejected,
        };
        drop(tx);
        let mut protective = self
            .host
            .begin_immediate_write()
            .await
            .map_err(write_problem)?;
        aifina_ports::DualDbSqlTx::verify_org(&mut protective, ctx).await?;
        let conn = protective.conn().map_err(write_problem)?;
        let problem = match rejected {
            SqliteActivateReject::Tamper {
                scope_key,
                hwm,
                reason,
                problem,
            } => {
                SqliteEntitlementStore::persist_tamper_on_conn(
                    conn, &scope_key, hwm, &reason, now_secs,
                )?;
                problem
            }
            SqliteActivateReject::ConflictQuarantine {
                scope_key,
                reason,
                problem,
            } => {
                SqliteEntitlementStore::persist_conflict_quarantine_on_conn(
                    conn, &scope_key, &reason, now_secs,
                )?;
                problem
            }
            SqliteActivateReject::Problem(problem) => return Err(problem),
        };
        protective.commit().map_err(write_problem)?;
        Err(problem)
    }
}

#[cfg(test)]
pub(super) fn entitlement(slot: &str) -> Result<String, Box<dyn std::error::Error>> {
    use aifina_licensing::versioned::{TrustedKeyRing, axlic_issuer::sign_payload_value_as_axlic};
    use aifina_testkit::license;
    use serde_json::{Value, json};
    let signer = license::test_signing_key();
    let mut activation: Value = serde_json::from_str(&license::signed_license_until(
        &signer,
        2,
        "2029-12-31T23:59:59Z",
    )?)?;
    let signed = &mut activation["envelope"];
    let tariff = &mut signed["payload"]["planeCTariffler"];
    tariff["tarifflerPolicyEpoch"] = json!(2);
    tariff["activeSlots"]
        .as_array_mut()
        .ok_or("license slots")?
        .push(json!(slot));
    let key_id = signed["keyId"].as_str().ok_or("license key")?;
    let mut ring = TrustedKeyRing::empty();
    ring.insert(key_id, signer.verifying_key());
    let verified = sign_payload_value_as_axlic(key_id, &signer, &signed["payload"], &ring)?;
    signed["signatureEd25519"] = json!(verified.envelope.signature_ed25519);
    Ok(canonicalize_jcs_string(&activation)?)
}
