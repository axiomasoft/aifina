//! Signed target linkage, ZIP inventory, and offline trust boundaries.
use aifina_core::canonicalize_jcs_bytes;
use aifina_parser_sandbox::atcp_archive::{DecodedPack, read_pack};
use aifina_tax::{
    adapters::dispatch::InstallRequest, application::trust::TrustState, domain::pack::Archive,
};
use aifina_testkit::tax_bundle::release;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};
/// The tax engine's archive view of a decoded transport pack.
fn decode_archive(
    encoded: &str,
    module: Option<&str>,
) -> Result<Archive, aifina_core::ProblemDetails> {
    let DecodedPack {
        bytes,
        archive,
        module,
    } = aifina_parser_sandbox::atcp_archive::decode_archive(encoded, module)?;
    Ok(Archive {
        bytes,
        manifest: archive.manifest,
        signature: archive.signature,
        files: archive.files,
        module,
    })
}
fn raw_zip(files: &[(&str, &[u8])]) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let mut w = ZipWriter::new(Cursor::new(Vec::new()));
    for &(n, b) in files {
        w.start_file(n, SimpleFileOptions::default())?;
        w.write_all(b)?;
    }
    Ok(w.finish()?.into_inner())
}
fn pack(files: &[(&str, &[u8])], canonical: bool) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    let inventory: Vec<_> = files
        .iter()
        .map(|&(n, b)| json!({"path":n,"size_bytes":b.len(),"sha256":hex::encode(Sha256::digest(b))}))
        .collect();
    let mut manifest = canonicalize_jcs_bytes(&json!({"contentPackVersion":2,"files":inventory}))?;
    if !canonical {
        manifest.push(b' ');
    }
    let mut all = files.to_vec();
    all.extend([
        ("manifest.jcs.json", manifest.as_slice()),
        ("manifest.jcs.sig", &[0; 64]),
    ]);
    raw_zip(&all)
}
#[test]
fn archive_allowlist_schema_and_inventory() -> Result<(), Box<dyn std::error::Error>> {
    let assert_p9 = |res: Result<_, aifina_core::ProblemDetails>,
                     label: &str|
     -> Result<(), Box<dyn std::error::Error>> {
        let err = res
            .err()
            .ok_or_else(|| format!("expected P9 refusal for {label}"))?;
        assert_eq!(err.code, "aifina.tax.atcp_p9_violation", "{label}: {err:?}");
        Ok(())
    };
    const BAD_PATHS: &str = "Hook.WASM Hook.WASM/data.json program.cwasm.json calc.js x.mjs x.py x.lua x.sh x.so x.dll x.dylib x.exe TUF/root.json data/tuf/root.json ../../etc/passwd /root.json ../root.json";
    for name in BAD_PATHS.split_whitespace() {
        assert_p9(read_pack(&pack(&[(name, b"{}")], true)?), name)?;
    }
    for content in [
        b"<!DOCTYPE x><x/>".as_slice(),
        b"<!ENTITY unsafe 'data'><x/>",
        b"<xs:import schemaLocation='http://evil.example/a.xsd'/>",
        b"<x schemaLocation = '../y'/>",
        b"<x schemaLocation='/a'/>",
        b"<x schemaLocation='urn:test'/>",
        b"<xsl:template/>",
        b"\xff",
    ] {
        assert_p9(read_pack(&pack(&[("test.xsd", content)], true)?), "xsd")?;
    }
    let deep = |n: usize| format!("{}1{}", "[".repeat(n), "]".repeat(n));
    assert!(read_pack(&pack(&[("ok.json", deep(24).as_bytes())], true)?).is_ok());
    for (label, bytes) in [
        (
            "dup-case",
            pack(&[("x.json", b"{}"), ("X.json", b"[]")], true)?,
        ),
        ("noncanonical", pack(&[("x.json", b"{}")], false)?),
        (
            "typst-preview",
            pack(&[("x.typ", b"#import \"@preview/test\"")], true)?,
        ),
        (
            "json-depth-25",
            pack(&[("deep.json", deep(25).as_bytes())], true)?,
        ),
    ] {
        assert_p9(read_pack(&bytes), label)?;
    }
    let mut bomb = ZipWriter::new(Cursor::new(Vec::new()));
    bomb.start_file(
        "bomb.json",
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated),
    )?;
    let zeros = vec![b' '; 64 * 1024];
    for _ in 0..1040 {
        bomb.write_all(&zeros)?;
    }
    assert_p9(read_pack(&bomb.finish()?.into_inner()), "zip-bomb")?;
    let manifest = canonicalize_jcs_bytes(
        &json!({"contentPackVersion":2,"files":[{"path":"rules.json","size_bytes":2,"sha256":hex::encode(Sha256::digest(b"[]"))}]}),
    )?;
    assert_p9(
        read_pack(&raw_zip(&[
            ("rules.json", b"[]"),
            ("unlisted.json", b"{}"),
            ("manifest.jcs.json", &manifest),
            ("manifest.jcs.sig", &[0; 64]),
        ])?),
        "unlisted",
    )?;
    assert_p9(
        read_pack(&raw_zip(&[
            ("rules.json", b"{}"),
            ("manifest.jcs.json", &manifest),
            ("manifest.jcs.sig", &[0; 64]),
        ])?),
        "tampered-sha",
    )?;
    assert!(read_pack(&pack(&[("rules.json", b"[]")], true)?).is_ok());
    let rel = release(1_800_000_000, 1, 101)?;
    let req: InstallRequest = serde_json::from_value(rel.request)?;
    let mut parsed = decode_archive(&req.archive, req.module.as_deref())?;
    let mut rules: serde_json::Value =
        serde_json::from_slice(parsed.files.get("rules.json").ok_or("missing rules")?)?;
    rules[0]["condition_cel"] = json!(format!(
        "{}base_minor > 0{}",
        "!(".repeat(16),
        ")".repeat(16)
    ));
    parsed
        .files
        .insert("rules.json".into(), canonicalize_jcs_bytes(&rules)?);
    assert_eq!(
        parsed
            .parse()
            .err()
            .ok_or("expected CEL depth refusal")?
            .code,
        "aifina.tax.cel_dos_limit_exceeded"
    );
    Ok(())
}
#[test]
fn role_threshold_target_binding_and_restart_watermark() -> Result<(), Box<dyn std::error::Error>> {
    let at = 1_800_000_000;
    let rel = release(at, 1, 101)?;
    let req: InstallRequest = serde_json::from_value(rel.request)?;
    let a = decode_archive(&req.archive, req.module.as_deref())?;
    let st = TrustState::from_anchor(&rel.root)?;
    let v = |s: &TrustState, m: &_, ms, b: &[u8], sig: &[u8]| {
        s.verify(m, ms, 0, &req.target, b, &a.manifest, sig)
    };
    let next = v(&st, &req.metadata, at * 1000, &a.bytes, &a.signature)?;
    let pers: TrustState = serde_json::from_str(&serde_json::to_string(&next)?)?;
    assert!(v(&pers, &req.metadata, at * 1000 - 1, &a.bytes, &a.signature).is_err());
    assert!(
        v(
            &st,
            &req.metadata,
            (at + 91 * 86400) * 1000,
            &a.bytes,
            &a.signature
        )
        .is_err()
    );
    assert!(v(&st, &req.metadata, at * 1000, b"unsigned", &a.signature).is_err());
    assert!(v(&st, &req.metadata, at * 1000, &a.bytes, &[0; 64]).is_err());
    for name in ["timestamp", "snapshot", "targets", "export"] {
        let mut b = serde_json::to_value(&req.metadata)?;
        let mut env: serde_json::Value = serde_json::from_str(b[name].as_str().ok_or("missing")?)?;
        env["signed"]["version"] = json!(9);
        b[name] = json!(aifina_core::canonicalize_jcs_string(&env)?);
        let m = serde_json::from_value(b)?;
        assert!(
            v(&st, &m, at * 1000, &a.bytes, &a.signature).is_err(),
            "{name}"
        );
    }
    let mut root: serde_json::Value = serde_json::from_str(&rel.root)?;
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
    for s in [
        [("a", &old_a), ("b", &old_b)],
        [("d", &new_a), ("e", &new_b)],
    ] {
        req.metadata.roots = vec![envelope(root.clone(), &s)?];
        assert!(verify(&req.metadata, at * 1000).is_err());
    }
    let both = [("a", &old_a), ("b", &old_b), ("d", &new_a), ("e", &new_b)];
    req.metadata.roots = vec![envelope(root.clone(), &both)?];
    verify(&req.metadata, at * 1000)?;
    let earlier = at - 2 * 86400;
    let sign = |v| envelope(v, &[("a", &old_a)]);
    let ts_str = |s| jiff::Timestamp::from_second(s).map(|t| t.to_string());
    let exp_v = json!({"exportedAtUtc": ts_str(earlier)?, "targetSha256": rel.digest});
    req.metadata.export = sign(exp_v)?;
    let mut snap: serde_json::Value = serde_json::from_str(&req.metadata.snapshot)?;
    snap["signed"]["expires"] = json!(ts_str(earlier + 14 * 86400)?);
    req.metadata.snapshot = sign(snap["signed"].clone())?;
    let mut ts: serde_json::Value = serde_json::from_str(&req.metadata.timestamp)?;
    ts["signed"]["expires"] = json!(ts_str(earlier + 3 * 86400)?);
    let sn_sha = hex::encode(Sha256::digest(req.metadata.snapshot.as_bytes()));
    ts["signed"]["meta"]["snapshot.json"] =
        json!({"version":1,"length":req.metadata.snapshot.len(),"hashes":{"sha256":sn_sha}});
    req.metadata.timestamp = sign(ts["signed"].clone())?;
    let boundary = (earlier + 90 * 86400) * 1000;
    verify(&req.metadata, boundary)?;
    assert!(verify(&req.metadata, boundary + 1).is_err());
    Ok(())
}
