//! Admission of a signed PubHub delivery and reconstruction of its live slots.
use crate::{FLAG_ACTIVE, FourBarrierKillSwitchCoordinator, KillReason, PluginSlotState};
use aifina_core::{
    ExtensionId, PartyId, ProblemDetails, TenantCtx, canonicalize_jcs_bytes, scan_json_strict,
};
use aifina_studio::{CANONICAL_POSTING_HOOK_WORLD, ui_plugin_l1::*};
use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU8, AtomicU32},
    },
};

pub(crate) type Result<T> = std::result::Result<T, ProblemDetails>;
pub(crate) fn invalid(_: impl std::fmt::Display) -> ProblemDetails {
    ProblemDetails::from_code(
        "aifina.validation.invalid_payload",
        "Invalid PubHub delivery",
    )
    .with_status(422)
}
pub(crate) fn denied() -> ProblemDetails {
    ProblemDetails::from_code("aifina.auth.permission_denied", "Module grant denied")
        .with_status(403)
}
fn verify(key: &VerifyingKey, body: &Value, sig: &Value) -> Result<()> {
    let raw = B64
        .decode(sig.as_str().ok_or_else(denied)?)
        .map_err(|_| denied())?;
    key.verify_strict(
        &canonicalize_jcs_bytes(body).map_err(invalid)?,
        &Signature::from_slice(&raw).map_err(|_| denied())?,
    )
    .map_err(|_| denied())
}
fn parse(bytes: &[u8]) -> Result<Value> {
    scan_json_strict(bytes).map_err(invalid)?;
    serde_json::from_slice(bytes).map_err(invalid)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Notice {
    pub(crate) module_id: String,
    pub(crate) release_id: ExtensionId,
    pub(crate) afpkg_sha256: String,
    #[serde(default)]
    pub(crate) scopes: Vec<String>,
    pub(crate) delivery_id: Option<String>,
}
impl Notice {
    pub(crate) fn signed(
        ctx: &TenantCtx,
        key: &VerifyingKey,
        bytes: &[u8],
        action: &str,
    ) -> Result<(Self, Value)> {
        let doc = parse(bytes)?;
        let p = &doc["payload"];
        verify(key, p, &doc["signatureEd25519"])?;
        if p["action"] != action || p["orgId"] != ctx.org_id.as_str() {
            return Err(denied());
        }
        Ok((
            serde_json::from_value(p.clone()).map_err(invalid)?,
            p.clone(),
        ))
    }
}
pub(crate) struct Package {
    pub(crate) notice: Notice,
    pub(crate) package: ExtensionId,
    pub(crate) vendor: PartyId,
    pub(crate) title: String,
    pub(crate) version: String,
    pub(crate) ast: Value,
}
impl Package {
    pub(crate) fn open(
        ctx: &TenantCtx,
        key: &VerifyingKey,
        grant: &[u8],
        bytes: &[u8],
    ) -> Result<Self> {
        let (notice, p) = Notice::signed(ctx, key, grant, "install")?;
        if let Some(id) = &notice.delivery_id {
            aifina_core::PrefixedUlid::parse_with_prefix("dlv", id).map_err(invalid)?;
        }
        if hex::encode(Sha256::digest(bytes)) != notice.afpkg_sha256 {
            return Err(denied());
        }
        let doc = parse(bytes)?;
        let payload = &doc["payload"];
        if doc["publicKey"] != p["publisherKey"] || payload["format"] != "afpkg.v1" {
            return Err(denied());
        }
        let pk = B64
            .decode(doc["publicKey"].as_str().ok_or_else(denied)?)
            .map_err(invalid)?;
        let publisher = VerifyingKey::from_bytes(pk.as_slice().try_into().map_err(invalid)?)
            .map_err(invalid)?;
        verify(&publisher, payload, &doc["signatureEd25519"])?;
        let files = payload["files"]
            .as_object()
            .ok_or_else(|| invalid("files"))?;
        if files.keys().any(|k| {
            k.to_ascii_lowercase().ends_with(".sql") || k.contains("..") || k.starts_with('/')
        }) {
            return Err(invalid("file"));
        }
        let file = |name: &str| {
            B64.decode(
                files
                    .get(name)
                    .and_then(Value::as_str)
                    .ok_or_else(|| invalid(name))?,
            )
            .map_err(invalid)
        };
        let mut ast = parse(&file("addon.json")?)?;
        let compat = parse(&file("release-compatibility.json")?)?;
        if ast["storageTier"] != "zero_ddl_cst"
            || ast["moduleKey"] != notice.module_id
            || compat["moduleKey"] != notice.module_id
            || compat["version"] != ast["version"]
            || compat["irVersion"] != "2.0"
            || compat["uiSchemaVersion"] != "UiSchemaV2"
            || compat["wasiWorld"] != CANONICAL_POSTING_HOOK_WORLD
            || compat["target"] != "wasm32-wasip2"
        {
            return Err(invalid("compatibility"));
        }
        for hook in ast["documents"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|d| d["proCodeHooks"].as_array())
            .flatten()
        {
            if hook["sha256Wasm"] != hex::encode(Sha256::digest(file("hooks/hook.wasm")?)) {
                return Err(invalid("wasm"));
            }
        }
        // The CLI ships an unsigned gate attestation. PubHub countersigns it after moderation.
        let att = ast
            .get_mut("publishGates")
            .and_then(|v| v.get_mut("attestation"))
            .and_then(Value::as_object_mut)
            .ok_or_else(|| invalid("attestation"))?;
        att.insert("signatureEd25519".into(), p["attestationSignature"].clone());
        let package = serde_json::from_value(p["packageId"].clone()).map_err(invalid)?;
        let vendor = serde_json::from_value(p["vendorId"].clone()).map_err(invalid)?;
        let title = serde_json::from_value(ast["title"].clone()).map_err(invalid)?;
        let version = serde_json::from_value(ast["version"].clone()).map_err(invalid)?;
        register(&ContributionRegistry::default(), &notice.release_id, &ast)?;
        Ok(Self {
            notice,
            package,
            vendor,
            title,
            version,
            ast,
        })
    }
}
fn register(ui: &ContributionRegistry, id: &ExtensionId, ast: &Value) -> Result<()> {
    let module = ast["moduleKey"].as_str().ok_or_else(|| invalid("module"))?;
    for page in ast["pages"].as_array().into_iter().flatten() {
        for slot in page["slots"].as_array().into_iter().flatten() {
            for node in page["ui_nodes"].as_array().into_iter().flatten() {
                ui.register(UiPluginContributionV1 {
                    extension_ulid: id.clone(),
                    extension_slug: module.into(),
                    module_id: module.into(),
                    trust_tier: PluginTrustTier::Community,
                    target_slot: slot.as_str().ok_or_else(|| invalid("slot"))?.into(),
                    priority: 0,
                    ui_schema_v2: node.clone(),
                })?;
            }
        }
    }
    Ok(())
}

/// One organization's published UI and WASM admission snapshot.
pub struct LiveModules {
    /// Coordinator shared with HTTP and the WASM host.
    pub coordinator: Arc<FourBarrierKillSwitchCoordinator>,
    /// Slots fenced by the same runtime flags.
    pub ui: ContributionRegistry,
}
impl LiveModules {
    /// Restore the admitted heads returned by the host's active-module query.
    pub fn restore(rows: &[Value]) -> Result<Self> {
        let mut slots = HashMap::new();
        let ui = ContributionRegistry::default();
        for row in rows {
            let ast = &row["bundle"];
            register(
                &ui,
                &serde_json::from_value(row["releaseId"].clone()).map_err(invalid)?,
                ast,
            )?;
            let id = ast["moduleKey"].as_str().ok_or_else(|| invalid("module"))?;
            let generation = row["generation"].as_i64().ok_or_else(|| invalid("epoch"))?;
            let flag = Arc::new(AtomicU8::new(FLAG_ACTIVE));
            ui.bind_kill_flag(id, flag.clone());
            ui.apply_module_epoch(PlgModuleEpoch {
                module_id: id.into(),
                generation,
                state: ModuleEpochStatus::Active,
            });
            let mut sha = [0; 32];
            hex::decode_to_slice(
                row["digest"].as_str().ok_or_else(|| invalid("digest"))?,
                &mut sha,
            )
            .map_err(invalid)?;
            slots.insert(
                id.into(),
                PluginSlotState::Active {
                    generation: generation.try_into().map_err(invalid)?,
                    artifact_sha256: sha,
                    runtime_flag: flag,
                    in_flight: Arc::new(AtomicU32::new(0)),
                },
            );
        }
        Ok(Self {
            coordinator: Arc::new(FourBarrierKillSwitchCoordinator::new(slots)),
            ui,
        })
    }
    /// Synchronously stop ingress, in-flight WASM and UI contributions for a revoked release.
    pub fn stop(&self, module: &str, generation: i64) {
        if self.coordinator.acquire_in_flight(module).is_ok() {
            self.coordinator.trip(module, KillReason::SecurityRevoked);
        }
        self.ui.apply_module_epoch(PlgModuleEpoch {
            module_id: module.into(),
            generation,
            state: ModuleEpochStatus::SecurityRevoked,
        });
    }
}
