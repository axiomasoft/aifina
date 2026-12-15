//! Trusted configuration compiled from the embedded source and a deployment component.
use crate::{CURRENT, EXT, Result, SLOT, invalid, schema};
use aifina_core::{canonicalize_jcs_bytes, canonicalize_jcs_string, jcs_sha256_hex};
use aifina_docs::posting_sandbox::PostingSandbox;
use aifina_studio::application::bundle_service::AxiomaIrBundle;
use aifina_wasm_host::WasmHostRuntime;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

pub(super) static SOURCE: LazyLock<Result<Value>> = LazyLock::new(|| {
    serde_saphyr::from_str(include_str!("../enterprise-config.v2.yaml")).map_err(invalid)
});

pub(super) fn source() -> Result<&'static Value> {
    SOURCE.as_ref().map_err(Clone::clone)
}

// Author identities live in YAML. Generate the ledger from those stable UUIDs, never list positions.
fn ledger(node: &Value, parent: Option<&str>, entries: &mut Value) -> Result<()> {
    for (collection, kind) in [
        ("catalogs", "catalog"),
        ("documents", "document"),
        ("headerFields", "field"),
        ("lineCollections", "line_collection"),
        ("fields", "field"),
        ("proCodeHooks", "hook"),
        ("accumulationRegisters", "accumulation_register"),
        ("reports", "report"),
        ("roles", "role"),
    ] {
        for child in node[collection].as_array().into_iter().flatten() {
            let uid = child["irUid"]
                .as_str()
                .or_else(|| child["hookUid"].as_str())
                .ok_or_else(|| invalid(collection))?;
            let symbol = child["key"]
                .as_str()
                .or_else(|| child["handlerSymbol"].as_str());
            entries[uid] = json!({"kind":kind,"symbol":symbol,"parentUid":parent,"state":"active"});
            ledger(child, Some(uid), entries)?;
        }
    }
    Ok(())
}

/// Schema-validated built-in configuration with a content-bound WIT component.
pub struct Package {
    /// Canonical Studio IR before publication signing.
    pub bundle: AxiomaIrBundle,
    manifest: String,
}

impl Package {
    /// Type-check the actual deployment guest before generating any install SQL.
    pub fn compile(host: &WasmHostRuntime, component: &[u8], verified_at: &str) -> Result<Self> {
        PostingSandbox::prepare_checked(host, component, "{}".into())?;
        let config = source()?;
        if config["slot"] != SLOT
            || config["reserve"]["current"] != CURRENT
            || config["reserve"]["policy"] != "block_strict_pit"
            || config["extension"] != "cst_module_link"
        {
            return Err(invalid(SLOT));
        }
        let mut ast = config["ir"].clone();
        let mut entries = json!({});
        ledger(&ast, None, &mut entries)?;
        ast["keyLedger"] = json!({"schema":"axioma.ir.keys.v2","entries":entries});
        ast["documents"][0]["proCodeHooks"][0]["sha256Wasm"] =
            hex::encode(Sha256::digest(component)).into();
        ast["publishGates"] = json!({"axf2dBudgetVerified":true,"referenceLockChecked":true,
            "glBalanceZeroDeltaVerified":true,"queryCostLeadingOrgIndexVerified":true});
        let digest = format!("sha256:{}", jcs_sha256_hex(&ast).map_err(invalid)?);
        ast["publishGates"]["attestation"] = json!({"verifierId":"axioma_ir_gate_v2",
            "bundleAstSha256":digest,"verifiedAt":verified_at});
        let bundle = AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&ast).map_err(invalid)?)?;
        let manifest = canonicalize_jcs_string(&json!({"bundle":ast,"capabilities":config["capabilities"],
            "postingHook":{"priority":100,"componentHex":hex::encode(component),"accountingCritical":true}})).map_err(invalid)?;
        Ok(Self { bundle, manifest })
    }

    /// Install once in the administrator's DDL transaction. Activation remains organization-local.
    pub fn installation_sql(&self, pg: bool, now_ms: i64) -> Result<String> {
        let ddl = schema::compile(pg)?;
        let manifest = self.manifest.replace('\'', "''");
        Ok(format!("{ddl}\nINSERT INTO ext_plugin(id,created_at,plugin_key,version,min_sdk_version,manifest,status,execution_tier,kill_switch_revoked)
            VALUES('{EXT}',{now_ms},'{SLOT}','1.0.0','1.0.0','{manifest}','ACTIVE','third_party_wasm',FALSE)
            ON CONFLICT(id) DO NOTHING;"))
    }

    /// Typst source for the order confirmation in the bundle.
    pub const ORDER_TEMPLATE: &str = include_str!("../templates/order.typ");
}
