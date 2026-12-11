//! Validated physical Rust Edition 2024 module + expand-only Dual-DB DDL emitter.

use std::collections::BTreeMap;

use aifina_core::{ProblemDetails, canonicalize_jcs_bytes, canonicalize_jcs_string};
use aifina_schema_gen::{
    LogicalType,
    promote_ddl::{
        CompiledPromoteDdl, DynamicColumnSpec, DynamicIndexSpec, DynamicTableSpec,
        compile_promote_ddl,
    },
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, VerifyingKey};
use serde_json::{Value, json};

use crate::application::bundle_service::{AxiomaIrBundle, items};
use crate::domain::key_ledger_reconciler::{IrKeyLedger, IrKeyState, physical_name};
use crate::promote::cutover_verifier::{bad_req, promote_problem};

/// Single promoted physical entity target emitted from an attested [`AxiomaIrBundle`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmittedEntityTarget {
    /// Immutable UUIDv7 identity.
    pub ir_uid: String,
    /// Current logical key (`key`/`symbol`); renaming never triggers `ALTER TABLE RENAME`.
    pub logical_key: String,
    /// Declaration kind (`catalog` or `document`).
    pub entity_kind: String,
    /// Deterministic physical table name (`plg_<short>_<uid8>`, `<= 63B`).
    pub physical_table_name: String,
    /// Compiled expand-only PG 19 + SQLite `STRICT` DDL.
    pub ddl: CompiledPromoteDdl,
}

/// Generated Rust Edition 2024 plugin module package + expand-only Dual-DB DDL bundle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmittedPhysicalPackage {
    /// Owning module key.
    pub module_key: String,
    /// Bundle semantic version.
    pub version: String,
    /// Strictly positive module epoch for `plg_module_epoch`.
    pub promotion_epoch: i64,
    /// Canonical bundle AST digest covered by signed `PublishAttestation`.
    pub bundle_ast_sha256: String,
    /// Deterministic promoted physical tables and expand-only DDL.
    pub entities: Vec<EmittedEntityTarget>,
    /// Generated Rust Edition 2024 `#![forbid(unsafe_code)]` module `Cargo.toml`.
    pub cargo_toml: String,
    /// Generated Rust Edition 2024 `#![forbid(unsafe_code)]` module `src/lib.rs`.
    pub rust_lib_rs: String,
    /// Canonical RFC 8785 JCS `UiSchemaV2` pages exported for Thin Flutter + Thin React 19.
    pub ui_schema_v2_json: String,
    /// WIT guest contract descriptor binding `contracts/wit/aifina-docs.wit` (`INFRA_RETRYABLE`).
    pub wit_contract_json: String,
    /// Canonical RFC 8785 JCS `ir_keys.json` preserving immutable UUIDv7 -> `plg_*` bindings.
    pub ir_keys_json: String,
}

/// Validates signed `PublishAttestation` + `IrKeyLedger` and emits expand-only physical packages.
#[derive(Clone, Copy, Debug, Default)]
pub struct PluginPhysicalPackageEmitter;

impl PluginPhysicalPackageEmitter {
    /// Verifies attestation signature, reconciles `IrKeyLedger`, and emits Rust 2024 + Dual-DB DDL.
    pub fn emit(
        &self,
        bundle: &AxiomaIrBundle,
        trusted_keys: &BTreeMap<String, VerifyingKey>,
        promotion_epoch: i64,
    ) -> Result<EmittedPhysicalPackage, ProblemDetails> {
        if promotion_epoch <= 0 {
            return Err(bad_req(
                "aifina.promote.invalid_epoch",
                "promotion_epoch must be > 0",
                "Pass a strictly positive monotonic promotion_epoch.",
            ));
        }
        let digest = verify_attestation(bundle, trusted_keys)?;
        let ast = &bundle.ast;
        let module_key = ast["moduleKey"].as_str().ok_or_else(|| {
            bad_req(
                "aifina.promote.missing_module",
                "missing moduleKey",
                "Set moduleKey.",
            )
        })?;
        let version = ast["version"].as_str().unwrap_or("1.0.0");
        let ledger: IrKeyLedger = serde_json::from_value(ast["keyLedger"].clone())
            .map_err(|e| bad_req("aifina.promote.invalid_key_ledger", e, "Fix keyLedger."))?;

        let mut entities = Vec::new();
        for (group, kind) in [("catalogs", "catalog"), ("documents", "document")] {
            for entity in items(ast, group) {
                let ir_uid = entity["irUid"].as_str().ok_or_else(|| {
                    bad_req(
                        "aifina.promote.missing_ir_uid",
                        "missing irUid",
                        "Assign UUIDv7.",
                    )
                })?;
                let logical_key = entity["key"].as_str().ok_or_else(|| {
                    bad_req(
                        "aifina.promote.missing_entity_key",
                        "missing key",
                        "Assign key.",
                    )
                })?;
                let phys = physical_name(module_key, ir_uid)?;
                let spec = build_table_spec(
                    entity,
                    ir_uid,
                    &phys,
                    &ir_uid[28..],
                    promotion_epoch,
                    &ledger,
                );
                let ddl = compile_promote_ddl(&spec).map_err(|e| {
                    bad_req(
                        "aifina.promote.ddl_compile_failed",
                        e,
                        "Fix promoted DDL spec.",
                    )
                })?;
                entities.push(EmittedEntityTarget {
                    ir_uid: ir_uid.into(),
                    logical_key: logical_key.into(),
                    entity_kind: kind.into(),
                    physical_table_name: phys,
                    ddl,
                });
            }
        }
        if entities.is_empty() {
            return Err(bad_req(
                "aifina.promote.empty_bundle",
                "no promotable entities",
                "Add catalog/document.",
            ));
        }

        let jcs = |v: &Value| {
            canonicalize_jcs_string(v)
                .map_err(|e| bad_req("aifina.promote.jcs_error", e, "Ensure valid JCS."))
        };
        let mut ir_keys = serde_json::Map::new();
        for (uid, e) in ledger.entries() {
            let st = match e.state {
                IrKeyState::Active => "active",
                IrKeyState::DualWritePromoting => "dual_write_promoting",
                IrKeyState::DeprecatedReadonly => "deprecated_readonly",
                IrKeyState::RetiredTombstone => "retired_tombstone",
            };
            ir_keys.insert(
                uid.clone(),
                json!({"kind": e.kind, "logicalKey": e.symbol, "state": st, "physicalTableName": physical_name(module_key, uid)?}),
            );
        }
        let ir_keys_json =
            jcs(&json!({"schema": ledger.schema(), "moduleKey": module_key, "entries": ir_keys}))?;
        let ui_schema_v2_json = jcs(
            &json!({"schema": "aifina.ui.schema.v2", "moduleKey": module_key, "pages": ast["pages"]}),
        )?;
        let wit_contract_json = jcs(&json!({
            "witPath": "contracts/wit/aifina-docs.wit",
            "world": "aifina:docs/doc-posting-hook@1.0.0",
            "timeout_outcome": "INFRA_RETRYABLE",
            "fuelLimit": 10_000_000_u64,
        }))?;
        let cargo_toml = format!(
            "[package]\nname = \"plg-{}\"\nversion = \"{version}\"\nedition = \"2024\"\nrust-version = \"1.99.1\"\n",
            module_key.replace('.', "-")
        );
        let consts: String = entities
            .iter()
            .map(|e| {
                format!(
                    "/// Table for `{}`.\npub const TABLE_{}: &str = \"{}\";\n",
                    e.logical_key,
                    e.logical_key.to_ascii_uppercase(),
                    e.physical_table_name
                )
            })
            .collect();
        let rust_lib_rs = format!(
            "//! Generated physical plugin module for `{module_key}`.\n#![forbid(unsafe_code)]\n\
             /// WIT posting hook contract (`timeout_outcome: INFRA_RETRYABLE`).\n\
             pub const WIT_CONTRACT_PATH: &str = \"contracts/wit/aifina-docs.wit\";\n\
             /// Timeout classification for WASI 0.2 guest hooks.\n\
             pub const TIMEOUT_OUTCOME: &str = \"INFRA_RETRYABLE\";\n\
             /// Active `UiSchemaV2` contract marker.\n\
             pub const UI_SCHEMA_VERSION: &str = \"UiSchemaV2\";\n{consts}"
        );
        Ok(EmittedPhysicalPackage {
            module_key: module_key.into(),
            version: version.into(),
            promotion_epoch,
            bundle_ast_sha256: digest,
            entities,
            cargo_toml,
            rust_lib_rs,
            ui_schema_v2_json,
            wit_contract_json,
            ir_keys_json,
        })
    }
}

fn verify_attestation(
    bundle: &AxiomaIrBundle,
    trusted_keys: &BTreeMap<String, VerifyingKey>,
) -> Result<String, ProblemDetails> {
    let digest = bundle.ast_digest()?;
    let att = &bundle.ast["publishGates"]["attestation"];
    if att["bundleAstSha256"].as_str() != Some(digest.as_str()) {
        return Err(bad_req(
            "aifina.promote.attestation_digest_mismatch",
            "AST digest mismatch",
            "Re-sign bundle.",
        ));
    }
    let key = att["verifierId"]
        .as_str()
        .and_then(|id| trusted_keys.get(id))
        .ok_or_else(|| {
            promote_problem(
                403,
                "aifina.promote.untrusted_attestation",
                "untrusted verifierId",
                "Trust verifier key.",
            )
        })?;
    let sig_b64 = att["signatureEd25519"].as_str().ok_or_else(|| {
        bad_req(
            "aifina.promote.missing_signature",
            "missing signatureEd25519",
            "Attach Ed25519 signature.",
        )
    })?;
    let raw = STANDARD
        .decode(sig_b64)
        .map_err(|e| bad_req("aifina.promote.invalid_signature", e, "Fix base64."))?;
    let sig = Signature::from_slice(&raw)
        .map_err(|e| bad_req("aifina.promote.invalid_signature", e, "Need 64B Ed25519."))?;
    let mut signed = att.clone();
    if let Some(obj) = signed.as_object_mut() {
        obj.remove("signatureEd25519");
    }
    let msg = canonicalize_jcs_bytes(&signed)
        .map_err(|e| bad_req("aifina.promote.jcs_error", e, "Valid JCS required."))?;
    key.verify_strict(&msg, &sig).map_err(|e| {
        promote_problem(
            403,
            "aifina.promote.invalid_attestation_signature",
            e.to_string(),
            "Re-sign attestation.",
        )
    })?;
    Ok(digest)
}

fn build_table_spec(
    entity: &Value,
    ir_uid: &str,
    phys: &str,
    uid8: &str,
    promotion_epoch: i64,
    ledger: &IrKeyLedger,
) -> DynamicTableSpec {
    let mut cols = vec![
        DynamicColumnSpec::not_null("org_id", LogicalType::PrefixedUlid),
        DynamicColumnSpec::not_null("id", LogicalType::PrefixedUlid),
        DynamicColumnSpec::not_null("is_sandbox", LogicalType::BoolFlag),
        DynamicColumnSpec::not_null("entity_key", LogicalType::CanonicalText),
        DynamicColumnSpec::not_null("amount_minor", LogicalType::MoneyMinorI64),
        DynamicColumnSpec::not_null("currency_code", LogicalType::CanonicalText),
        DynamicColumnSpec::not_null("data_json", LogicalType::SearchableJson),
        DynamicColumnSpec::not_null("updated_at_ms", LogicalType::UnixEpochMsI64),
        DynamicColumnSpec::nullable("superseded_by_id", LogicalType::PrefixedUlid),
    ];
    let mut has_sensitive = false;
    for f in items(entity, "fields").chain(items(entity, "headerFields")) {
        has_sensitive |= f["isSensitive"] == true;
        let Some(key) = f["key"].as_str() else {
            continue;
        };
        let col_name = format!("f_{key}");
        match f["kind"].as_str().unwrap_or("text") {
            "ref_ulid" => cols.extend(DynamicColumnSpec::polymorphic_ref(Some(&col_name), true)),
            k => {
                let ty = match k {
                    "money_minor" => LogicalType::MoneyMinorI64,
                    "qty_scaled11" => LogicalType::QtyScaled11,
                    "qty_micro" => LogicalType::QtyMicroI64,
                    "date" => LogicalType::BusinessDate,
                    "bool" => LogicalType::BoolFlag,
                    _ => LogicalType::CanonicalText,
                };
                cols.push(DynamicColumnSpec::nullable(col_name, ty));
            }
        }
    }
    for e in ledger.entries().values() {
        if e.parent_uid.as_deref() == Some(ir_uid) && e.state == IrKeyState::DeprecatedReadonly {
            let dep = format!("dep_{}", e.symbol);
            if !cols.iter().any(|c| c.name == dep) {
                cols.push(DynamicColumnSpec::nullable(dep, LogicalType::CanonicalText));
            }
        }
    }
    if has_sensitive {
        cols.push(DynamicColumnSpec::not_null(
            "is_sensitive",
            LogicalType::BoolFlag,
        ));
    }
    DynamicTableSpec {
        schema: "public".into(),
        table_name: phys.into(),
        ir_uid: ir_uid.into(),
        module_epoch: promotion_epoch,
        columns: cols,
        primary_key: vec!["org_id".into(), "id".into()],
        indexes: vec![DynamicIndexSpec {
            name: format!("ix_{uid8}_0"),
            columns: vec!["org_id".into(), "is_sandbox".into(), "updated_at_ms".into()],
            unique: false,
            where_clause: None,
        }],
        allow_in_sandbox: true,
        direction_column: None,
        sensitive_column: has_sensitive.then(|| "is_sensitive".into()),
    }
}
