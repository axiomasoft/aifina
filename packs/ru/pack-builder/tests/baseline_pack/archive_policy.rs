use super::*;
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use aifina_tax_host::atcp_archive::decode_archive;
use aifina_wasm_host::{PolicyViolation as Policy, validate_wasm_policy};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::io::{Cursor, Write};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

type Entries<'a> = Vec<(String, &'a [u8])>;
fn container(
    entries: &Entries<'_>,
    method: CompressionMethod,
    edit: impl FnOnce(&mut Value),
) -> Result<Vec<u8>> {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut files = Vec::new();
    for (name, data) in entries {
        zip.start_file(
            name.as_str(),
            SimpleFileOptions::default().compression_method(method),
        )?;
        zip.write_all(data)?;
        files.push(
            json!({"path":name,"size_bytes":data.len(),"sha256":hex::encode(Sha256::digest(data))}),
        );
    }
    let mut manifest = json!({"contentPackVersion":2,"files":files});
    edit(&mut manifest);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.start_file("manifest.jcs.json", options)?;
    zip.write_all(&canonicalize_jcs_bytes(&manifest)?)?;
    zip.start_file("manifest.jcs.sig", options)?;
    zip.write_all(&[0; 64])?;
    Ok(zip.finish()?.into_inner())
}
fn stored(entries: &Entries<'_>) -> Result<Vec<u8>> {
    container(entries, CompressionMethod::Stored, |_| {})
}
fn refusal<T>(result: std::result::Result<T, ProblemDetails>, detail: &str) -> Result<()> {
    let err = result.err().ok_or("unsafe archive accepted")?;
    assert_eq!(
        (err.code.as_str(), err.status),
        ("aifina.tax.atcp_p9_violation", 422)
    );
    assert!(
        err.detail.contains(detail),
        "expected {detail}, got {}",
        err.detail
    );
    Ok(())
}
#[test]
fn transport_and_inventory_refusals() -> Result<()> {
    let entries: Entries = vec![("data.json".into(), b"{}")];
    let bytes = stored(&entries)?;
    let encoded = STANDARD.encode(&bytes);
    let ok = decode_archive(&encoded, Some("YWJj"))?;
    assert_eq!(ok.module.as_deref(), Some(b"abc".as_slice()));
    assert_eq!(ok.archive.files["data.json"], b"{}");
    refusal(decode_archive("!", None), "Invalid")?;
    refusal(decode_archive(&encoded, Some("!")), "Invalid")?;
    refusal(
        decode_archive(&"A".repeat((16usize << 20).div_ceil(3) * 4 + 1), None),
        "compressed size",
    )?;
    for (field, value, detail) in [
        ("size_bytes", json!(3), "file integrity mismatch"),
        ("sha256", json!("00".repeat(32)), "file integrity mismatch"),
        ("path", json!("missing.json"), "missing file"),
    ] {
        let raw = container(&entries, CompressionMethod::Stored, |m| {
            m["files"][0][field] = value
        })?;
        refusal(read_pack(&raw), detail)?;
    }
    for extra in [false, true] {
        let bytes = container(&entries, CompressionMethod::Stored, |m| {
            if extra {
                m["files"] = json!([]);
            } else {
                m["files"]
                    .as_array_mut()
                    .expect("inventory")
                    .push(json!({"path":"second.json","size_bytes":1,"sha256":"00"}));
            }
        })?;
        refusal(read_pack(&bytes), "incorrect manifest inventory")?;
    }
    Ok(())
}

#[test]
fn paths_schema_and_template_policy() -> Result<()> {
    for (name, data, detail) in [
        ("../file.json", "{}", "path traversal"),
        (
            "file.xsd",
            "<xs:import schemaLocation='https://invalid.example/x'/>",
            "external schema reference",
        ),
        (
            "file.typ",
            "#import \"@preview/test:1.0.0\"",
            "external template package",
        ),
        ("file.exe.json", "{}", "invalid or duplicate pack path"),
        ("file.WaSm.json", "{}", "invalid or duplicate pack path"),
        ("file.cwasm", "{}", "invalid or duplicate pack path"),
        ("file.js/data.json", "{}", "invalid or duplicate pack path"),
        ("file.json", "{}", ""),
        ("file.xsd", "<xs:schema/>", ""),
        ("file.typ", "= Invoice", ""),
    ] {
        let bytes = stored(&vec![(name.into(), data.as_bytes())])?;
        if detail.is_empty() {
            read_pack(&bytes)?;
        } else {
            refusal(read_pack(&bytes), detail)?;
        }
    }
    let mut bytes = stored(&vec![("a.json".into(), b"{}"), ("A.json".into(), b"[]")])?;
    refusal(read_pack(&bytes), "invalid or duplicate pack path")?;
    // ZipWriter prevents identical names. Change both ZIP headers before intake.
    for i in 0..bytes.len() - 6 {
        if bytes[i..].starts_with(b"A.json") {
            bytes[i] = b'a';
        }
    }
    refusal(read_pack(&bytes), "duplicate archive entry name")?;
    Ok(())
}

#[test]
fn inclusive_container_entry_and_json_limits() -> Result<()> {
    let mut entries: Entries = (0..2046)
        .map(|i| (format!("{i}.json"), b"[]".as_slice()))
        .collect();
    read_pack(&stored(&entries)?)?;
    entries.push(("extra.json".into(), b"[]"));
    refusal(read_pack(&stored(&entries)?), "2049 entries")?;
    for depth in [24, 25] {
        let data = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
        let raw = stored(&vec![("data.json".into(), data.as_bytes())])?;
        if depth == 24 {
            read_pack(&raw)?;
        } else {
            refusal(read_pack(&raw), "JSON nesting exceeds 24")?;
        }
    }
    let size = 16 << 20;
    let overhead = stored(&vec![("font.ttf".into(), b"0")])?.len() - 1 + 7;
    let raw = stored(&vec![("font.ttf".into(), &vec![0; size - overhead])])?;
    assert_eq!(raw.len(), size);
    read_pack(&raw)?;
    let mut too_big = raw;
    too_big.push(0);
    refusal(read_pack(&too_big), "compressed size")?;
    Ok(())
}

#[test]
fn decompressed_limits_before_and_after_entry_boundary() -> Result<()> {
    let deflate = |entries: &Entries<'_>| container(entries, CompressionMethod::Deflated, |_| {});
    refusal(
        read_pack(&deflate(&vec![("font.ttf".into(), &vec![0; 1 << 20])])?),
        "compression ratio",
    )?;
    // Keep the compressed stream well below 16 MiB and its ratio below 100:1.
    let size = 64 << 20;
    let mut data = vec![0; size + 1];
    for (i, chunk) in data[..size]
        .as_chunks_mut::<1024>()
        .0
        .iter_mut()
        .enumerate()
    {
        chunk[..32].copy_from_slice(&Sha256::digest(i.to_le_bytes()));
    }
    // The total includes a 149-byte JCS manifest and the 64-byte signature.
    // A single entry at the ceiling passes its own check before the manifest overflows.
    for (n, detail) in [
        (size - 213, ""),
        (size - 212, "total unpacked limit"),
        (size, "at entry 'manifest.jcs.json'"),
        (size + 1, "single-entry limit"),
    ] {
        let entries: Entries = vec![("a.ttf".into(), &data[..n])];
        let raw = deflate(&entries)?;
        assert!((size / 100..16 << 20).contains(&raw.len()));
        if detail.is_empty() {
            read_pack(&raw)?;
        } else {
            refusal(read_pack(&raw), detail)?;
        }
    }
    Ok(())
}

#[test]
fn guest_policy_distinguishes_invalid_inputs() -> Result<()> {
    const LIMIT: usize = 16 << 20;
    let check = |bytes: &[u8]| validate_wasm_policy(bytes, LIMIT, true);
    check(b"\0asm\x01\0\0\0")?;
    // A valid core module padded with one unnamed custom section.
    let mut at_limit = b"\0asm\x01\0\0\0\0\xf3\xff\xff\x07\0".to_vec();
    at_limit.resize(LIMIT, 0);
    check(&at_limit)?;
    at_limit.push(0);
    assert_eq!(
        check(&at_limit),
        Err(Policy::BinaryTooLarge {
            actual: LIMIT + 1,
            limit: LIMIT
        })
    );
    assert_eq!(
        check(b"\x7fELFcompiled"),
        Err(Policy::UntrustedPrecompiledRejected)
    );
    assert!(matches!(
        check(b"\0asm\xff\0\0\0"),
        Err(Policy::InvalidBinary(_))
    ));
    assert_eq!(
        check(b"\0asm\x01\0\0\0\x01\x05\x01\x60\x01\x7d\x00"),
        Err(Policy::FloatTypeForbidden { ty: "F32" })
    );
    let opcode =
        b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x03\x02\x01\0\x0a\x0a\x01\x08\0\x43\0\0\0\0\x1a\x0b";
    assert!(matches!(
        check(opcode),
        Err(Policy::FloatOpcodeForbidden { func_index: 0, .. })
    ));
    let import = b"\0asm\x01\0\0\0\x01\x04\x01\x60\0\0\x02\x13\x01\x0dwasi_unstable\x01x\0\0";
    assert_eq!(
        check(import),
        Err(Policy::ForbiddenImport {
            import_name: "wasi_unstable".into()
        })
    );
    let ru = std::fs::read(ru_guest_path())?;
    let ae = include_bytes!("../../../../ae/ae.wasm");
    for guest in [&ru[..], ae.as_slice()] {
        check(guest)?;
        let err = TaxPackHost::from_verified_source(
            guest,
            &"0".repeat(64),
            "org_01J00000000000000000000001",
            0,
        )
        .err()
        .ok_or("wrong digest accepted")?;
        assert_eq!(
            (err.code.as_str(), err.status, err.detail.as_str()),
            (
                "aifina.tax.component_failed",
                422,
                "component digest mismatch"
            )
        );
    }
    Ok(())
}

/// Same lookup as aifina-testkit `resolve_ru_wasm_bytes`: CI builds the guest into the default
/// target dir and sets no variable. Duplicated because pack-builder must not depend on the testkit (R1).
fn ru_guest_path() -> std::path::PathBuf {
    if let Some(path) = std::env::var_os("AIFINA_RU_VAT_COMPONENT").filter(|p| !p.is_empty()) {
        return path.into();
    }
    let target = std::env::var_os("CARGO_TARGET_DIR").map_or_else(
        || std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../target"),
        std::path::PathBuf::from,
    );
    target.join("wasm32-wasip2/release/aifina_pack_ru_wasm.wasm")
}
