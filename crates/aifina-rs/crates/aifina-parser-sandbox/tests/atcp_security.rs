//! Signed target linkage, ZIP inventory, and offline trust boundaries.
use aifina_core::canonicalize_jcs_bytes;
use aifina_parser_sandbox::atcp_archive::{decode_archive, read_pack};
use aifina_tax::{adapters::dispatch::InstallRequest, application::trust::TrustState};
use aifina_testkit::tax_bundle::release;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};
fn pack(files: &[(&str, &[u8])], canonical: bool) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    let mut inventory = Vec::new();
    for &(n, b) in files {
        w.start_file(n, SimpleFileOptions::default())?;
        w.write_all(b)?;
        inventory
            .push(json!({"path":n,"size_bytes":b.len(),"sha256":hex::encode(Sha256::digest(b))}));
    }
    let mut manifest = canonicalize_jcs_bytes(&json!({"contentPackVersion":2,"files":inventory}))?;
    if !canonical {
        manifest.push(b' ');
    }
    w.start_file("manifest.jcs.json", SimpleFileOptions::default())?;
    w.write_all(&manifest)?;
    w.start_file("manifest.jcs.sig", SimpleFileOptions::default())?;
    w.write_all(&[0; 64])?;
    Ok(w.finish()?.into_inner())
}
#[test]
fn archive_allowlist_schema_and_inventory() -> Result<(), Box<dyn std::error::Error>> {
    for name in [
        "Hook.WASM",
        "Hook.WASM/data.json",
        "program.cwasm.json",
        "x.mjs",
        "x.js",
        "x.py",
        "x.lua",
        "x.sh",
        "x.so",
        "x.dll",
        "x.dylib",
        "x.exe",
        "TUF/root.json",
        "data/tuf/root.json",
        "/root.json",
        "../root.json",
    ] {
        assert!(read_pack(&pack(&[(name, b"{}")], true)?).is_err(), "{name}");
    }
    for content in [
        b"<!DOCTYPE x><x/>".as_slice(),
        b"<!ENTITY unsafe 'data'><x/>",
        b"<x schemaLocation = '../y'/>",
        b"<x schemaLocation='/a'/>",
        b"<x schemaLocation='urn:test'/>",
        b"<xsl:template/>",
        b"\xff",
    ] {
        assert!(read_pack(&pack(&[("test.xsd", content)], true)?).is_err());
    }
    assert!(read_pack(&pack(&[("x.json", b"{}"), ("X.json", b"[]")], true)?).is_err());
    assert!(read_pack(&pack(&[("x.json", b"{}")], false)?).is_err());
    assert!(read_pack(&pack(&[("x.typ", b"#import \"@preview/test\"")], true)?).is_err());
    assert!(read_pack(&pack(&[("rules.json", b"[]")], true)?).is_ok());
    Ok(())
}
#[test]
fn role_threshold_target_binding_and_restart_watermark() -> Result<(), Box<dyn std::error::Error>> {
    let at = 1_800_000_000;
    let release = release(at, 1, 101)?;
    let req: InstallRequest = serde_json::from_value(release.request)?;
    let archive = decode_archive(&req.archive, req.module.as_deref())?;
    let state = TrustState::from_anchor(&release.root)?;
    let verify = |state: &TrustState, metadata: &_, ms, bytes: &[u8], sig: &[u8]| {
        state.verify(metadata, ms, 0, &req.target, bytes, &archive.manifest, sig)
    };
    let next = verify(
        &state,
        &req.metadata,
        at * 1000,
        &archive.bytes,
        &archive.signature,
    )?;
    let persisted = serde_json::from_str(&serde_json::to_string(&next)?)?;
    assert!(
        verify(
            &persisted,
            &req.metadata,
            at * 1000 - 1,
            &archive.bytes,
            &archive.signature
        )
        .is_err()
    );
    assert!(
        verify(
            &state,
            &req.metadata,
            (at + 91 * 86400) * 1000,
            &archive.bytes,
            &archive.signature
        )
        .is_err()
    );
    assert!(
        verify(
            &state,
            &req.metadata,
            at * 1000,
            b"unsigned",
            &archive.signature
        )
        .is_err()
    );
    assert!(verify(&state, &req.metadata, at * 1000, &archive.bytes, &[0; 64]).is_err());
    for name in ["timestamp", "snapshot", "targets", "export"] {
        let mut b = serde_json::to_value(&req.metadata)?;
        let mut env: serde_json::Value =
            serde_json::from_str(b[name].as_str().ok_or("missing metadata")?)?;
        env["signed"]["version"] = json!(9);
        b[name] = json!(aifina_core::canonicalize_jcs_string(&env)?);
        assert!(
            verify(
                &state,
                &serde_json::from_value(b)?,
                at * 1000,
                &archive.bytes,
                &archive.signature
            )
            .is_err(),
            "{name}"
        );
    }
    let mut root: serde_json::Value = serde_json::from_str(&release.root)?;
    root["signatures"][1] = root["signatures"][0].clone();
    assert!(TrustState::from_anchor(&aifina_core::canonicalize_jcs_string(&root)?).is_err());
    Ok(())
}

#[test]
fn export_boundary_and_root_rotation_thresholds() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_testkit::tax_bundle::envelope;
    use ed25519_dalek::SigningKey;
    let at = 1_800_000_000;
    let rel = release(at, 1, 101)?;
    let mut req: InstallRequest = serde_json::from_value(rel.request)?;
    let a = decode_archive(&req.archive, req.module.as_deref())?;
    let state = TrustState::from_anchor(&rel.root)?;
    let verify =
        |b: &_, now| state.verify(b, now, 0, &req.target, &a.bytes, &a.manifest, &a.signature);
    let old_a = SigningKey::from_bytes(&[11; 32]);
    let old_b = SigningKey::from_bytes(&[12; 32]);
    let new_a = SigningKey::from_bytes(&[21; 32]);
    let new_b = SigningKey::from_bytes(&[22; 32]);
    let mut r: serde_json::Value = serde_json::from_str(&rel.root)?;
    let root = &mut r["signed"];
    root["version"] = json!(2);
    root["roles"]["root"]["keyids"] = json!(["d", "e", "c"]);
    for (name, k) in [("d", &new_a), ("e", &new_b)] {
        root["keys"][name] = json!({"keytype":"ed25519","scheme":"ed25519","keyval":{"public":hex::encode(k.verifying_key().to_bytes())}});
    }
    for signers in [
        vec![("a", &old_a), ("b", &old_b)],
        vec![("d", &new_a), ("e", &new_b)],
    ] {
        req.metadata.roots = vec![envelope(root.clone(), &signers)?];
        assert!(verify(&req.metadata, at * 1000).is_err());
    }
    req.metadata.roots = vec![envelope(
        root.clone(),
        &[("a", &old_a), ("b", &old_b), ("d", &new_a), ("e", &new_b)],
    )?];
    verify(&req.metadata, at * 1000)?;
    let earlier = at - 2 * 86400;
    let sign = |v| envelope(v, &[("a", &old_a)]);
    req.metadata.export = sign(
        json!({"exportedAtUtc":jiff::Timestamp::from_second(earlier)?.to_string(),"targetSha256":rel.digest}),
    )?;
    // The independently signed timestamp and snapshot must also be live at the export.
    let mut snap: serde_json::Value = serde_json::from_str(&req.metadata.snapshot)?;
    snap["signed"]["expires"] =
        json!(jiff::Timestamp::from_second(earlier + 14 * 86400)?.to_string());
    req.metadata.snapshot = sign(snap["signed"].clone())?;
    let mut ts: serde_json::Value = serde_json::from_str(&req.metadata.timestamp)?;
    ts["signed"]["expires"] = json!(jiff::Timestamp::from_second(earlier + 3 * 86400)?.to_string());
    ts["signed"]["meta"]["snapshot.json"] = json!({"version":1,"length":req.metadata.snapshot.len(),"hashes":{"sha256":hex::encode(Sha256::digest(req.metadata.snapshot.as_bytes()))}});
    req.metadata.timestamp = sign(ts["signed"].clone())?;
    let boundary = (earlier + 90 * 86400) * 1000;
    verify(&req.metadata, boundary)?;
    assert!(verify(&req.metadata, boundary + 1).is_err());
    Ok(())
}
