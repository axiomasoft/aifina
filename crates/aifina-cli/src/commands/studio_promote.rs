//! `aifina studio promote --package=<vendor.module> [--ir <path>] [--out <dir>] [--verify-only]`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aifina_core::{ProblemDetails, canonicalize_jcs_string};
use aifina_schema_gen::promote_ddl::ZeroDowntimeSqlLint;
use aifina_studio::application::bundle_service::AxiomaIrBundle;
use aifina_studio::promote::PluginPhysicalPackageEmitter;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::VerifyingKey;
use serde_json::{Value, json};

use super::{err422, parse_flags, problem, read_bounded, sha256_hex};

fn parse_trust_key(raw: &str) -> Result<(String, VerifyingKey), ProblemDetails> {
    let (id, b64) = raw
        .split_once('=')
        .ok_or_else(|| err422("aifina.promote.invalid_trust_key", raw))?;
    let bytes = STANDARD
        .decode(b64)
        .map_err(|e| err422("aifina.promote.invalid_trust_key", e.to_string()))?;
    let arr: [u8; 32] = bytes
        .try_into()
        .map_err(|_| err422("aifina.promote.invalid_trust_key", "need 32B key"))?;
    let key = VerifyingKey::from_bytes(&arr)
        .map_err(|e| err422("aifina.promote.invalid_trust_key", e.to_string()))?;
    Ok((id.into(), key))
}

fn write_file(dir: &Path, rel: &str, body: &str) -> Result<(), ProblemDetails> {
    let dst = dir.join(rel);
    if let Some(p) = dst.parent() {
        fs::create_dir_all(p).map_err(|e| {
            problem(
                500,
                "aifina.promote.io_error",
                e.to_string(),
                "Check --out.",
            )
        })?;
    }
    fs::write(dst, body).map_err(|e| {
        problem(
            500,
            "aifina.promote.io_error",
            e.to_string(),
            "Check --out.",
        )
    })
}

/// Executes `aifina studio promote` and returns a canonical RFC 8785 JCS report.
pub(crate) fn run(args: &[&str]) -> Result<Value, ProblemDetails> {
    let (flags, verify_only) = parse_flags(
        args,
        &["--package", "--ir", "--out", "--epoch", "--trust-key"],
    )?;
    let first = |k: &str| flags.get(k).and_then(|v| v.last()).cloned();
    let package = first("--package")
        .filter(|p| !p.trim().is_empty())
        .ok_or_else(|| {
            err422(
                "aifina.promote.missing_package",
                "missing --package=<vendor.module>",
            )
        })?;
    let ir_path = PathBuf::from(first("--ir").unwrap_or_else(|| "studio/bundle.ir.json".into()));
    let epoch: i64 = first("--epoch")
        .as_deref()
        .unwrap_or("1")
        .parse()
        .map_err(|_| err422("aifina.promote.invalid_epoch", "epoch must be > 0"))?;
    let mut keys = BTreeMap::new();
    for raw in flags.get("--trust-key").into_iter().flatten() {
        let (id, k) = parse_trust_key(raw)?;
        keys.insert(id, k);
    }

    let raw = read_bounded(&ir_path, "IR bundle")?;
    aifina_core::scan_json_strict(raw.as_bytes())
        .map_err(|e| err422("aifina.promote.invalid_ir_json", e.to_string()))?;
    let bundle = AxiomaIrBundle::parse(raw.as_bytes())?;
    let pkg = PluginPhysicalPackageEmitter.emit(&bundle, &keys, epoch)?;
    if pkg.module_key != package {
        return Err(err422(
            "aifina.promote.package_mismatch",
            format!("{package} != {}", pkg.module_key),
        ));
    }

    let (mut alters, mut entities) = (0usize, Vec::with_capacity(pkg.entities.len()));
    for t in &pkg.entities {
        for sql in [&t.ddl.pg19_sql, &t.ddl.sqlite_sql] {
            ZeroDowntimeSqlLint::check_sql(sql).map_err(|e| err422(e.code(), e.to_string()))?;
            alters += sql.to_ascii_uppercase().matches("ALTER TABLE").count();
        }
        entities.push(json!({
            "entityKind": t.entity_kind, "irUid": t.ir_uid, "logicalKey": t.logical_key,
            "pg19DdlSha256": sha256_hex(t.ddl.pg19_sql.as_bytes()),
            "physicalTableName": t.physical_table_name,
            "sqliteDdlSha256": sha256_hex(t.ddl.sqlite_sql.as_bytes()),
        }));
    }
    if alters > 0 {
        return Err(err422(
            "aifina.promote.forbidden_alter_table",
            "ALTER TABLE found",
        ));
    }
    if !verify_only && let Some(out) = first("--out").map(PathBuf::from) {
        for (rel, body) in [
            ("Cargo.toml", pkg.cargo_toml.as_str()),
            ("src/lib.rs", pkg.rust_lib_rs.as_str()),
            ("ir_keys.json", pkg.ir_keys_json.as_str()),
            ("ui_schema_v2.json", pkg.ui_schema_v2_json.as_str()),
            ("wit_contract.json", pkg.wit_contract_json.as_str()),
        ] {
            write_file(&out, rel, body)?;
        }
        for t in &pkg.entities {
            write_file(
                &out,
                &format!("migrations/pg19/{}.sql", t.physical_table_name),
                &t.ddl.pg19_sql,
            )?;
            write_file(
                &out,
                &format!("migrations/sqlite/{}.sql", t.physical_table_name),
                &t.ddl.sqlite_sql,
            )?;
        }
    }
    let ir_keys: Value = serde_json::from_str(&pkg.ir_keys_json)
        .map_err(|e| err422("aifina.promote.invalid_ir_keys", e.to_string()))?;
    let report = json!({
        "alterTableCount": alters, "bundleAstSha256": pkg.bundle_ast_sha256, "entities": entities,
        "irKeys": ir_keys, "irKeysSha256": sha256_hex(pkg.ir_keys_json.as_bytes()),
        "moduleKey": pkg.module_key, "promotionEpoch": pkg.promotion_epoch,
        "uiSchemaV2Sha256": sha256_hex(pkg.ui_schema_v2_json.as_bytes()),
        "verified": true, "verifyOnly": verify_only, "version": pkg.version,
        "witContractSha256": sha256_hex(pkg.wit_contract_json.as_bytes()),
    });
    canonicalize_jcs_string(&report)
        .map_err(|e| err422("aifina.promote.jcs_error", e.to_string()))?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aifina_core::canonicalize_jcs_bytes;
    use ed25519_dalek::{Signer, SigningKey};

    fn signed_ir(key: &SigningKey) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
        let mut base = crate::tools::schema("axioma-ir-v2")?["examples"][0].clone();
        base["pages"][0]["visibleRules"] = json!({"available": "doc.fuel_cost_minor > 0"});
        let digest = AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&base)?)?.ast_digest()?;
        let att = &mut base["publishGates"]["attestation"];
        att["bundleAstSha256"] = digest.into();
        att.as_object_mut().ok_or("att")?.remove("signatureEd25519");
        att["signatureEd25519"] = STANDARD
            .encode(key.sign(&canonicalize_jcs_bytes(att)?).to_bytes())
            .into();
        Ok(canonicalize_jcs_bytes(&base)?)
    }

    #[test]
    fn cli_studio_promote_emits_verified_plg_package() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let ir = dir.path().join("acme_fleet.ir.json");
        let key = SigningKey::from_bytes(&[19; 32]);
        fs::write(&ir, signed_ir(&key)?)?;
        let trust = format!(
            "axioma_ir_gate_v2={}",
            STANDARD.encode(key.verifying_key().to_bytes())
        );
        let ir_s = ir.to_str().ok_or("utf8")?;

        let report = run(&[
            "--package=acme.fleet",
            "--ir",
            ir_s,
            "--trust-key",
            &trust,
            "--verify-only",
        ])?;
        assert!(canonicalize_jcs_string(&report)?.contains("plg_acme_fleet_00000001"));
        assert_eq!(
            (&report["alterTableCount"], &report["verified"]),
            (&json!(0), &json!(true))
        );
        for ent in report["entities"].as_array().ok_or("entities")? {
            assert_eq!(ent["pg19DdlSha256"].as_str().map(str::len), Some(64));
            assert_eq!(ent["sqliteDdlSha256"].as_str().map(str::len), Some(64));
        }
        assert!(report["irKeys"]["entries"].is_object());

        let untrusted = run(&["--package=acme.fleet", "--ir", ir_s, "--verify-only"])
            .err()
            .ok_or("untrusted verifier accepted")?;
        assert_eq!(
            (
                untrusted.status,
                untrusted.code.as_str(),
                untrusted.detail.as_str()
            ),
            (
                400,
                "axioma.validation.invalid_payload",
                "Untrusted attestation verifier"
            )
        );

        let bad_ir = dir.path().join("bad.ir.json");
        fs::write(&bad_ir, b"{not-json")?;
        let bad = run(&[
            "--package=acme.fleet",
            "--ir",
            bad_ir.to_str().ok_or("utf8")?,
            "--verify-only",
        ])
        .err()
        .ok_or("422")?;
        assert_eq!(bad.status, 422);
        assert!(bad.hint.as_deref().is_some_and(|h| !h.is_empty()));
        Ok(())
    }
}
