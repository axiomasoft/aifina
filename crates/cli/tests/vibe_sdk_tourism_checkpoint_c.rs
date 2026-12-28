//! Exercise the supported add-on workflow through the installed CLI.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command, time::Instant};
type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn run(root: &Path, args: &[&str], exit: i32) -> Result<Value> {
    let out = Command::new(env!("CARGO_BIN_EXE_aifina"))
        .current_dir(root)
        .args(args)
        .output()?;
    assert_eq!(out.status.code(), Some(exit), "{out:?}");
    Ok(serde_json::from_slice(if exit == 0 {
        &out.stdout
    } else {
        &out.stderr
    })?)
}

#[test]
fn voucher_posting() -> Result {
    let dir = tempfile::tempdir()?;
    run(
        dir.path(),
        &["init", "--template=enterprise-addon", "journey"],
        0,
    )?;
    let root = dir.path().join("journey");
    let start = Instant::now();
    let report = run(&root, &["check", "--json"], 0)?;
    eprintln!("check {:?}", start.elapsed());
    assert!(start.elapsed().as_secs() < 2);
    assert_eq!(report["moduleKey"], "demo.journey");
    assert_eq!(
        report["tables"],
        json!(["plg_demo_journey_00000001", "plg_demo_journey_00000004"])
    );
    assert_eq!(report["slot"], "doc.sales_invoice.tabs");
    assert_eq!(
        report["fixtures"][1]["lines"],
        json!([
            {"accountId":"acc_01J00000000000000000000001","debit":{"minor":"1","currency":"RUB"},"credit":{"minor":"0","currency":"RUB"}},
            {"accountId":"acc_01J00000000000000000000002","debit":{"minor":"0","currency":"RUB"},"credit":{"minor":"1","currency":"RUB"}}
        ])
    );
    let start = Instant::now();
    let dev = run(&root, &["dev", "--once"], 0)?;
    eprintln!("dev {:?}", start.elapsed());
    assert!(start.elapsed().as_secs() < 1);
    assert_eq!(dev["topic"], "studio.overlay.schema.publish");
    assert!(fs::read(root.join("dist/preview.pdf"))?.starts_with(b"%PDF-"));
    Ok(())
}

#[test]
fn signed_release() -> Result {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signature, VerifyingKey};
    let temp = tempfile::tempdir()?;
    run(
        temp.path(),
        &["init", "--template=enterprise-addon", "tours"],
        0,
    )?;
    let root = temp.path().join("tours");
    let report = run(&root, &["pack"], 0)?;
    let package: Value = serde_json::from_slice(&fs::read(
        root.join(report["package"].as_str().ok_or("path")?),
    )?)?;
    let decode = |field: &Value| -> Result<Vec<u8>> {
        Ok(STANDARD.decode(field.as_str().ok_or("base64")?)?)
    };
    let key = VerifyingKey::from_bytes(
        &decode(&package["publicKey"])?
            .try_into()
            .map_err(|_| "public key")?,
    )?;
    key.verify_strict(
        &aifina_core::canonicalize_jcs_bytes(&package["payload"])?,
        &Signature::from_slice(&decode(&package["signatureEd25519"])?)?,
    )?;
    let files = &package["payload"]["files"];
    let compatibility: Value =
        serde_json::from_slice(&decode(&files["release-compatibility.json"])?)?;
    assert_eq!(
        compatibility["wasiWorld"],
        "aifina:docs/doc-posting-hook@1.0.0"
    );
    assert_eq!(compatibility["moduleKey"], "demo.tours");
    assert_eq!(
        &decode(&files["hooks/hook.wasm"])?[..8],
        b"\0asm\x0d\0\x01\0"
    );
    Ok(())
}

#[test]
fn rejected_inputs() -> Result {
    let temp = tempfile::tempdir()?;
    run(
        temp.path(),
        &["init", "--template=enterprise-addon", "tours"],
        0,
    )?;
    let root = temp.path().join("tours");
    let rejected = |status, code: &str| -> Result {
        let p = run(&root, &["check", "--json"], 1)?;
        assert_eq!(p["status"], status, "{p}");
        assert_eq!(p["code"], code, "{p}");
        assert!(p["suggested_patch"].as_str().is_some_and(|s| !s.is_empty()));
        Ok(())
    };
    fs::write(
        root.join("migration.SQL"),
        "alter /* core */ table fin_entry add x text",
    )?;
    rejected(422, "aifina.validation.invalid_payload")?;
    fs::remove_file(root.join("migration.SQL"))?;
    let ir = root.join("addon.json");
    let raw = fs::read_to_string(&ir)?;
    for (from, to, status, code) in [
        (
            "doc.price_minor > 0",
            "doc.price_minor > 0.1",
            400,
            "axioma.validation.invalid_payload",
        ),
        (
            "doc.sales_invoice.tabs",
            "nav.sidebar.after",
            403,
            "aifina.ui_plugin.slot_forbidden",
        ),
        ("AfField", "AfPage", 422, "axioma.studio.unallowed_child"),
        (
            "\"symbol\": \"tour\"",
            "\"symbol\": \"absent\"",
            400,
            "axioma.validation.invalid_payload",
        ),
    ] {
        fs::write(&ir, raw.replace(from, to))?;
        rejected(status, code)?;
    }
    fs::write(&ir, raw)?;
    fs::write(
        root.join("hooks/hook.wasm"),
        b"\0asm\x01\0\0\0\x01\x04\x01`\0\0\x03\x02\x01\0\x0a\x08\x01\x06\0B\x01\xbf\x1a\x0b",
    )?;
    rejected(422, "WASM_FLOAT_FORBIDDEN")
}
