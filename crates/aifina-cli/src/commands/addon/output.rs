use super::*;
use aifina_render::{
    DocKind, PdfaProfile, RenderTypstPdfaRequest, StampMode, TypstTemplateBundle, TypstWorkerPool,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use std::io::Write;

const AFPKG_FORMAT: &str = "afpkg.v1";
const EXPECTED_IR_VERSION: &str = "2.0";
const EXPECTED_UI_SCHEMA_VERSION: &str = "UiSchemaV2";
const EXPECTED_TARGET: &str = "wasm32-wasip2";
const LOCAL_PREVIEW_ONLY_ACTION: &str = "Только для локального просмотра";
const SELECT_TARGET_ACTION: &str = "Выбрать совместимую цель и ключ издателя";
const SUBMIT_ALLOWED_ACTION: &str = "Готово к отправке в выбранную цель";

#[derive(Debug, Clone)]
pub(super) struct PackageProfile {
    pub(super) target_host: String,
    pub(super) expected_target: String,
    pub(super) expected_ir_version: String,
    pub(super) expected_ui_schema_version: String,
    pub(super) expected_wasi_world: String,
    pub(super) allowed_public_keys: Option<BTreeSet<String>>,
}

impl PackageProfile {
    pub(super) fn from_env() -> Result<Self> {
        let env_or = |name: &str, default: &str| match std::env::var(name) {
            Ok(v) if !v.trim().is_empty() => Ok(v.trim().to_owned()),
            Ok(_) | Err(std::env::VarError::NotPresent) => Ok(default.to_owned()),
            Err(e) => Err(invalid(e)),
        };
        let allowed_public_keys = match std::env::var("AIFINA_ADDON_ALLOWED_PUBLISHERS") {
            Ok(raw) => {
                let keys: BTreeSet<String> = raw
                    .split(',')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect();
                Some(keys)
            }
            Err(std::env::VarError::NotPresent) => None,
            Err(e) => return Err(invalid(e)),
        };
        Ok(Self {
            target_host: env_or("AIFINA_ADDON_TARGET_HOST", "default")?,
            expected_target: env_or("AIFINA_ADDON_TARGET_ARCH", EXPECTED_TARGET)?,
            expected_ir_version: env_or("AIFINA_ADDON_TARGET_IR_VERSION", EXPECTED_IR_VERSION)?,
            expected_ui_schema_version: env_or(
                "AIFINA_ADDON_TARGET_UI_SCHEMA",
                EXPECTED_UI_SCHEMA_VERSION,
            )?,
            expected_wasi_world: env_or(
                "AIFINA_ADDON_TARGET_WORLD",
                aifina_studio::CANONICAL_POSTING_HOOK_WORLD,
            )?,
            allowed_public_keys,
        })
    }
}

fn write(root: &Path, name: &str, data: &[u8]) -> Result<String> {
    let dir = root.join("dist");
    fs::create_dir_all(&dir).map_err(invalid)?;
    if dir.is_symlink() {
        return Err(invalid("Expected a local dist directory"));
    }
    let path = dir.join(name);
    let mut tmp = tempfile::NamedTempFile::new_in(&dir).map_err(invalid)?;
    tmp.write_all(data).map_err(invalid)?;
    tmp.persist(&path).map_err(invalid)?;
    Ok(path.display().to_string())
}

fn decode_b64(field: &str, value: &Value) -> Result<Vec<u8>> {
    let encoded = value
        .as_str()
        .ok_or_else(|| invalid(format!("{field} must be a Base64 string")))?;
    STANDARD
        .decode(encoded)
        .map_err(|e| invalid(format!("{field} is not valid Base64: {e}")))
}

pub(super) fn verify_afpkg_suitability(
    bytes: &[u8],
    ephemeral_key: bool,
    profile: &PackageProfile,
) -> Result<Value> {
    let digest = sha256_hex(bytes);
    let doc = parse(std::str::from_utf8(bytes).map_err(invalid)?)?;
    let payload = doc
        .get("payload")
        .filter(|v| v.is_object())
        .ok_or_else(|| invalid("afpkg missing payload object"))?;
    if payload["format"].as_str() != Some(AFPKG_FORMAT) {
        return Err(invalid(format!(
            "expected payload.format `{AFPKG_FORMAT}`, got {}",
            payload["format"]
        )));
    }
    let public_b64 = doc["publicKey"]
        .as_str()
        .ok_or_else(|| invalid("afpkg missing publicKey"))?;
    let public_bytes: [u8; 32] = decode_b64("publicKey", &doc["publicKey"])?
        .try_into()
        .map_err(|_| invalid("publicKey must be 32 bytes"))?;
    let sig_bytes: [u8; 64] = decode_b64("signatureEd25519", &doc["signatureEd25519"])?
        .try_into()
        .map_err(|_| invalid("signatureEd25519 must be 64 bytes"))?;
    let verifying_key = VerifyingKey::from_bytes(&public_bytes).map_err(invalid)?;
    verifying_key
        .verify_strict(&jcs(payload)?, &Signature::from_bytes(&sig_bytes))
        .map_err(|e| invalid(format!("afpkg Ed25519 signature invalid: {e}")))?;

    let files = payload["files"]
        .as_object()
        .filter(|m| !m.is_empty())
        .ok_or_else(|| invalid("afpkg payload.files must be a non-empty object"))?;
    let mut compat_bytes = None;
    for (name, encoded) in files {
        let decoded = decode_b64(name, encoded)?;
        if name == "release-compatibility.json" {
            compat_bytes = Some(decoded);
        }
    }
    let compat_raw =
        compat_bytes.ok_or_else(|| invalid("afpkg missing release-compatibility.json"))?;
    let compat = parse(std::str::from_utf8(&compat_raw).map_err(invalid)?)?;
    let module_key = compat["moduleKey"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("release-compatibility.json missing moduleKey"))?;
    let version = compat["version"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| invalid("release-compatibility.json missing version"))?;
    let ir_version = compat["irVersion"]
        .as_str()
        .ok_or_else(|| invalid("release-compatibility.json missing irVersion"))?;
    let ui_schema = compat["uiSchemaVersion"]
        .as_str()
        .ok_or_else(|| invalid("release-compatibility.json missing uiSchemaVersion"))?;
    let wasi_world = compat["wasiWorld"]
        .as_str()
        .ok_or_else(|| invalid("release-compatibility.json missing wasiWorld"))?;
    let target_arch = compat["target"]
        .as_str()
        .ok_or_else(|| invalid("release-compatibility.json missing target"))?;
    if !compat["tables"].is_array() {
        return Err(invalid("release-compatibility.json missing tables array"));
    }

    let mut reasons = Vec::new();
    if ephemeral_key {
        reasons.push("ephemeral_key");
    }
    if let Some(allowed) = &profile.allowed_public_keys
        && !allowed.contains(public_b64)
    {
        reasons.push("publisher_key_not_allowed");
    }
    if ir_version != profile.expected_ir_version {
        reasons.push("ir_version_mismatch");
    }
    if ui_schema != profile.expected_ui_schema_version {
        reasons.push("ui_schema_version_mismatch");
    }
    if wasi_world != profile.expected_wasi_world {
        reasons.push("wasi_world_mismatch");
    }
    if target_arch != profile.expected_target {
        reasons.push("target_mismatch");
    }

    let (mode, submit_allowed, next_action) = if reasons.is_empty() {
        ("ready_for_submit", true, SUBMIT_ALLOWED_ACTION)
    } else if ephemeral_key {
        ("local_preview_only", false, LOCAL_PREVIEW_ONLY_ACTION)
    } else {
        ("blocked", false, SELECT_TARGET_ACTION)
    };

    Ok(json!({
        "format": AFPKG_FORMAT,
        "digest": digest,
        "moduleKey": module_key,
        "version": version,
        "publicKey": public_b64,
        "ephemeralKey": ephemeral_key,
        "target": {
            "profile": profile.target_host,
            "arch": target_arch,
            "irVersion": ir_version,
            "uiSchemaVersion": ui_schema,
            "wasiWorld": wasi_world,
        },
        "required": {
            "arch": profile.expected_target,
            "irVersion": profile.expected_ir_version,
            "uiSchemaVersion": profile.expected_ui_schema_version,
            "wasiWorld": profile.expected_wasi_world,
        },
        "suitability": {
            "mode": mode,
            "submitAllowed": submit_allowed,
            "uploadAttempts": 0,
            "reasons": reasons,
            "nextAction": next_action,
        },
    }))
}

pub(super) fn pack(root: &Path, mut files: Files, ast: &Value, report: &Value) -> Result<Value> {
    files.insert(
        "release-compatibility.json",
        jcs(&json!({
            "moduleKey":ast["moduleKey"],"version":ast["version"],
            "irVersion":EXPECTED_IR_VERSION,"uiSchemaVersion":EXPECTED_UI_SCHEMA_VERSION,
            "wasiWorld":aifina_studio::CANONICAL_POSTING_HOOK_WORLD,
            "target":EXPECTED_TARGET,"tables":report["tables"]
        }))?,
    );
    let files: BTreeMap<_, _> = files
        .into_iter()
        .map(|(k, v)| (k, STANDARD.encode(v)))
        .collect();
    let payload = json!({"format":AFPKG_FORMAT,"files":files});
    let mut seed = [0; 32];
    let local = match std::env::var("AIFINA_ADDON_SIGNING_KEY") {
        Ok(encoded) => {
            hex::decode_to_slice(encoded, &mut seed).map_err(invalid)?;
            false
        }
        Err(std::env::VarError::NotPresent) => {
            getrandom::fill(&mut seed).map_err(invalid)?;
            true
        }
        Err(e) => return Err(invalid(e)),
    };
    let key = SigningKey::from_bytes(&seed);
    let signature = key.sign(&jcs(&payload)?);
    let public = STANDARD.encode(key.verifying_key().as_bytes());
    let bytes = jcs(
        &json!({"payload":payload,"publicKey":public,"signatureEd25519":STANDARD.encode(signature.to_bytes())}),
    )?;
    let expected_digest = sha256_hex(&bytes);
    let path = write(root, &format!("{expected_digest}.afpkg"), &bytes)?;
    let persisted = fs::read(&path).map_err(invalid)?;
    if sha256_hex(&persisted) != expected_digest {
        return Err(invalid("persisted afpkg digest mismatch"));
    }
    let profile = PackageProfile::from_env()?;
    let mut out = verify_afpkg_suitability(&persisted, local, &profile)?;
    out["package"] = path.into();
    Ok(out)
}

// SQLite's rollback journal copies touched pages only. Keep the fixture baseline
// immutable across previews and discard the overlay even if rendering fails.
pub(super) fn render(files: &Files) -> Result<Vec<u8>> {
    let fixture = parse(std::str::from_utf8(&files["fixture.json"]).map_err(invalid)?)?;
    let id = fixture["documentId"]
        .as_str()
        .ok_or_else(|| invalid("documentId"))?;
    let fixture_jcs = crate::canonicalize_jcs_string(&fixture).map_err(invalid)?;
    let input = aifina_store_sqlite::adapters::onboarding::render_addon_preview_input(
        include_str!("../../../../../migrations/sqlite/0003_sdk_baseline_tables_strict.sql"),
        id,
        &fixture_jcs,
        &files[IR],
    )
    .map_err(invalid)?;
    let pdf = TypstWorkerPool::new(Default::default())
        .map_err(invalid)?
        .compile_pdfa(RenderTypstPdfaRequest {
            doc_id: id.into(),
            revision: 1,
            doc_kind: DocKind::InvoiceToPay,
            stamp_mode: StampMode::None,
            profile: PdfaProfile::Pdfa2uArchival,
            template_bundle: TypstTemplateBundle {
                main_typ: std::str::from_utf8(&files[TEMPLATE])
                    .map_err(invalid)?
                    .into(),
                virtual_files: Default::default(),
                custom_fonts: None,
            },
            inputs_jcs: jcs(&parse(&input)?)?,
            embedded_xml_win1251: None,
        })
        .map_err(invalid)?;
    Ok(pdf.pdf_bytes)
}

pub(super) fn artifact(root: &Path, pdf: Vec<u8>, persist: bool) -> Result<Value> {
    if persist {
        Ok(write(root, "preview.pdf", &pdf)?.into())
    } else {
        Ok(json!({"mimeType":"application/pdf","data":STANDARD.encode(pdf)}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_signed_afpkg(
        seed: [u8; 32],
        format: &str,
        compat: Value,
        raw_file_override: Option<String>,
    ) -> (Vec<u8>, String) {
        let key = SigningKey::from_bytes(&seed);
        let public = STANDARD.encode(key.verifying_key().as_bytes());
        let mut files = BTreeMap::new();
        files.insert(
            "release-compatibility.json",
            STANDARD.encode(jcs(&compat).expect("compat jcs")),
        );
        files.insert(
            "addon.json",
            raw_file_override.unwrap_or_else(|| STANDARD.encode(br#"{"moduleKey":"demo.tours"}"#)),
        );
        let payload = json!({"format": format, "files": files});
        let sig = key.sign(&jcs(&payload).expect("payload jcs"));
        let bytes = jcs(&json!({
            "payload": payload,
            "publicKey": public,
            "signatureEd25519": STANDARD.encode(sig.to_bytes()),
        }))
        .expect("envelope jcs");
        (bytes, public)
    }

    fn valid_compat() -> Value {
        json!({
            "moduleKey": "demo.tours",
            "version": "1.0.0",
            "irVersion": EXPECTED_IR_VERSION,
            "uiSchemaVersion": EXPECTED_UI_SCHEMA_VERSION,
            "wasiWorld": aifina_studio::CANONICAL_POSTING_HOOK_WORLD,
            "target": EXPECTED_TARGET,
            "tables": ["plg_demo_tours_00000001"]
        })
    }

    fn profile_allowing(pub_key: &str) -> PackageProfile {
        let mut allowed = BTreeSet::new();
        allowed.insert(pub_key.to_owned());
        PackageProfile {
            target_host: "prod-catalog".to_owned(),
            expected_target: EXPECTED_TARGET.to_owned(),
            expected_ir_version: EXPECTED_IR_VERSION.to_owned(),
            expected_ui_schema_version: EXPECTED_UI_SCHEMA_VERSION.to_owned(),
            expected_wasi_world: aifina_studio::CANONICAL_POSTING_HOOK_WORLD.to_owned(),
            allowed_public_keys: Some(allowed),
        }
    }

    #[test]
    fn ephemeral_key_is_local_preview_only_and_allowed_publisher_is_ready() {
        let (eph_bytes, eph_pub) =
            build_signed_afpkg([1u8; 32], AFPKG_FORMAT, valid_compat(), None);
        let (pub_bytes, allowed_pub) =
            build_signed_afpkg([2u8; 32], AFPKG_FORMAT, valid_compat(), None);
        let profile = profile_allowing(&allowed_pub);

        let eph = verify_afpkg_suitability(&eph_bytes, true, &profile).expect("ephemeral check");
        assert_eq!(eph["digest"], sha256_hex(&eph_bytes));
        assert_eq!(eph["ephemeralKey"], true);
        assert_eq!(eph["publicKey"], eph_pub);
        assert_eq!(eph["suitability"]["mode"], "local_preview_only");
        assert_eq!(eph["suitability"]["submitAllowed"], false);
        assert_eq!(eph["suitability"]["uploadAttempts"], 0);
        assert_eq!(eph["suitability"]["nextAction"], LOCAL_PREVIEW_ONLY_ACTION);

        let ready = verify_afpkg_suitability(&pub_bytes, false, &profile).expect("ready check");
        assert_eq!(ready["digest"], sha256_hex(&pub_bytes));
        assert_eq!(ready["moduleKey"], "demo.tours");
        assert_eq!(ready["version"], "1.0.0");
        assert_eq!(ready["target"]["profile"], "prod-catalog");
        assert_eq!(
            ready["target"]["wasiWorld"],
            aifina_studio::CANONICAL_POSTING_HOOK_WORLD
        );
        assert_eq!(ready["suitability"]["mode"], "ready_for_submit");
        assert_eq!(ready["suitability"]["submitAllowed"], true);
        assert_eq!(ready["suitability"]["uploadAttempts"], 0);
    }

    #[test]
    fn tampered_publisher_or_host_version_blocks_and_rollback_restores_ready() {
        let (pub_bytes, allowed_pub) =
            build_signed_afpkg([3u8; 32], AFPKG_FORMAT, valid_compat(), None);
        let (other_bytes, _other_pub) =
            build_signed_afpkg([4u8; 32], AFPKG_FORMAT, valid_compat(), None);
        let allowed_profile = profile_allowing(&allowed_pub);

        for _ in 0..2 {
            let blocked_key =
                verify_afpkg_suitability(&other_bytes, false, &allowed_profile).expect("blocked");
            assert_eq!(blocked_key["suitability"]["mode"], "blocked");
            assert_eq!(blocked_key["suitability"]["submitAllowed"], false);
            assert_eq!(
                blocked_key["suitability"]["reasons"],
                json!(["publisher_key_not_allowed"])
            );
            assert_eq!(
                blocked_key["suitability"]["nextAction"],
                SELECT_TARGET_ACTION
            );
        }

        let mut wrong_world = allowed_profile.clone();
        wrong_world.expected_wasi_world = "aifina:docs/doc-posting-hook@9.0.0".to_owned();
        let blocked_world =
            verify_afpkg_suitability(&pub_bytes, false, &wrong_world).expect("world mismatch");
        assert_eq!(blocked_world["suitability"]["mode"], "blocked");
        assert_eq!(blocked_world["suitability"]["submitAllowed"], false);
        assert_eq!(
            blocked_world["suitability"]["reasons"],
            json!(["wasi_world_mismatch"])
        );
        assert_eq!(
            blocked_world["required"]["wasiWorld"],
            "aifina:docs/doc-posting-hook@9.0.0"
        );
        assert_eq!(
            blocked_world["suitability"]["nextAction"],
            SELECT_TARGET_ACTION
        );

        let mut wrong_ir = valid_compat();
        wrong_ir["irVersion"] = json!("1.0");
        wrong_ir["target"] = json!("wasm32-unknown-unknown");
        let (ir_bytes, ir_pub) = build_signed_afpkg([5u8; 32], AFPKG_FORMAT, wrong_ir, None);
        let blocked_ir = verify_afpkg_suitability(&ir_bytes, false, &profile_allowing(&ir_pub))
            .expect("ir mismatch");
        assert_eq!(
            blocked_ir["suitability"]["reasons"],
            json!(["ir_version_mismatch", "target_mismatch"])
        );
        assert_eq!(blocked_ir["required"]["irVersion"], EXPECTED_IR_VERSION);
        assert_eq!(blocked_ir["required"]["arch"], EXPECTED_TARGET);

        // Rollback to allowed profile restores ready_for_submit; ephemeral stays local.
        let restored =
            verify_afpkg_suitability(&pub_bytes, false, &allowed_profile).expect("restored");
        assert_eq!(restored["suitability"]["mode"], "ready_for_submit");
        assert_eq!(restored["suitability"]["submitAllowed"], true);
        let (eph_bytes, _) = build_signed_afpkg([6u8; 32], AFPKG_FORMAT, valid_compat(), None);
        let eph_after =
            verify_afpkg_suitability(&eph_bytes, true, &allowed_profile).expect("ephemeral stays");
        assert_eq!(eph_after["suitability"]["mode"], "local_preview_only");
        assert_eq!(eph_after["suitability"]["submitAllowed"], false);

        // Invalid payload format, invalid Base64, and tampered signature must error.
        let (bad_fmt, _) =
            build_signed_afpkg([7u8; 32], "aifina.local_archive.v1", valid_compat(), None);
        assert!(verify_afpkg_suitability(&bad_fmt, false, &allowed_profile).is_err());
        let (bad_b64, _) = build_signed_afpkg(
            [8u8; 32],
            AFPKG_FORMAT,
            valid_compat(),
            Some("!!!".to_owned()),
        );
        assert!(verify_afpkg_suitability(&bad_b64, false, &allowed_profile).is_err());
        let mut tampered = pub_bytes;
        tampered[12] ^= 0x01;
        assert!(verify_afpkg_suitability(&tampered, false, &allowed_profile).is_err());
    }
}
