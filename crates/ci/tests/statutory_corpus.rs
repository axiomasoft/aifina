//! Exercise the real CLI against independent, unversioned copies of the sealed tree.
use aifina_core::canonicalize_jcs_bytes;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};
use walkdir::WalkDir;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
const HARNESS: &str = "tools/statutory_harness";
const SALE: &str = "vectors/01_vat_2026_transition/VAT-SALE-008.json";
const ROOT: &str = "30c6c4330c8e255f8e3d8100cd0387c6ef9d661b4dda5cb52e95eb6794431a6f";

fn fold(dir: &Path, lock: &Value) -> Result<String> {
    let mut leaves = Vec::new();
    let mut paths = lock["vectors"]
        .as_object()
        .ok_or("missing leaves")?
        .keys()
        .collect::<Vec<_>>();
    paths.sort();
    assert_eq!(paths.len(), 324);
    for path in paths {
        let hash = Sha256::digest(fs::read(dir.join(path))?);
        assert_eq!(hex::encode(hash), lock["vectors"][path], "{path}");
        leaves.push(hash);
    }
    while leaves.len() > 1 {
        if leaves.len() % 2 == 1 {
            leaves.push(leaves[leaves.len() - 1]);
        }
        for i in 0..leaves.len() / 2 {
            let mut pair = [0; 64];
            pair[..32].copy_from_slice(&leaves[2 * i]);
            pair[32..].copy_from_slice(&leaves[2 * i + 1]);
            leaves[i] = Sha256::digest(pair);
        }
        leaves.truncate(leaves.len() / 2);
    }
    Ok(hex::encode(leaves[0]))
}
fn baseline(dir: &Path) -> Result<Value> {
    let bytes = fs::read(dir.join("vectors.lock.json"))?;
    assert_eq!(
        hex::encode(Sha256::digest(&bytes)),
        "f26b0506293fdebd7f14d206fcdc04ca657a0f6d82fbb913387677a552854be1"
    );
    let lock: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(lock["merkleRootSha256"], ROOT);
    assert_eq!(fold(dir, &lock)?, ROOT);
    Ok(lock)
}
fn run(root: &Path, expected: Option<&str>) -> Result<()> {
    let out = Command::new(env!("CARGO_BIN_EXE_aifina-ci"))
        .current_dir(root)
        .env("AIFINA_REPO_DIR", root)
        .args([
            "verify-corpus-lock",
            "--manifest",
            "tools/statutory_harness/vectors.lock.json",
            "--expect-total",
            "324",
        ])
        .output()?;
    let error = String::from_utf8(out.stderr)?;
    if let Some(reason) = expected {
        assert_eq!(out.status.code(), Some(42), "{error}");
        assert!(
            error.contains("ERR_STATUTORY_CORPUS_TAMPERED") && error.contains(reason),
            "{error}"
        );
    } else {
        assert!(out.status.success(), "{error}");
    }
    Ok(())
}
#[test]
fn sealed_leaves_and_semantic_refusals() -> Result<()> {
    let repo = aifina_ci::discover_repo_root()?;
    let source = repo.join(HARNESS);
    baseline(&source)?;
    for (case, reason) in [
        ("amount", "SHA-256 mismatch"),
        ("missing", "\"legal_provenance\" is a required property"),
        ("newline", "noncanonical JSON"),
        (
            "future",
            "future act 2026-07-04 for \"ru-federal-2026@2026.4.1\"",
        ),
        ("root", "invalid quotas, phase split or Merkle root"),
        ("supplement", "incomplete XSD inventory"),
        ("schema", "invalid XSD inventory entry"),
        ("extra", "unlisted XSD"),
        ("family", "unexpected corpus entry"),
        ("lock", "unrecognized XSD lock"),
        #[cfg(unix)]
        ("symlink", "invalid XSD inventory entry"),
    ] {
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        fs::copy(repo.join("Cargo.toml"), root.join("Cargo.toml"))?;
        fs::create_dir(root.join("crates"))?;
        let dir = root.join(HARNESS);
        for entry in WalkDir::new(&source) {
            let e = entry?;
            if e.file_type().is_symlink() {
                continue;
            }
            let path = dir.join(e.path().strip_prefix(&source)?);
            if e.file_type().is_dir() {
                fs::create_dir_all(path)?;
            } else {
                assert!(e.file_type().is_file());
                fs::copy(e.path(), path)?;
            }
        }
        run(root, None)?;
        let mut lock = baseline(&dir)?;
        let path = dir.join(SALE);
        let mut v: Value = serde_json::from_slice(&fs::read(&path)?)?;
        let supplement = dir.join("xsd_mirror/NO_NDS.8_1_003_01_05_12_01.xsd");
        match case {
            "supplement" => fs::remove_file(supplement)?,
            "schema" => fs::write(supplement, b"<schema/>")?,
            "extra" => fs::write(dir.join("xsd_mirror/unlisted.xsd"), b"<schema/>")?,
            "family" => fs::create_dir(dir.join("vectors/extra"))?,
            "lock" => fs::write(dir.join("xsd_mirror/xsd_manifest.lock.json"), b"{}")?,
            #[cfg(unix)]
            "symlink" => {
                let target = root.join("outside.xsd");
                fs::rename(&supplement, &target)?;
                std::os::unix::fs::symlink(target, supplement)?;
            }
            "root" => lock["merkleRootSha256"] = "0".repeat(64).into(),
            _ => {
                match case {
                    "amount" => v["expected_registers"]["tax"]["minor"] = "2201".into(),
                    "missing" => {
                        v.as_object_mut()
                            .ok_or("vector")?
                            .remove("legal_provenance");
                    }
                    "future" => {
                        v["legal_provenance"][0]["number"] = "228-ФЗ".into();
                        v["legal_provenance"][0]["date"] = "2026-07-04".into();
                    }
                    "newline" => (),
                    _ => return Err("unknown case".into()),
                }
                let mut bytes = canonicalize_jcs_bytes(&v)?;
                if case == "newline" {
                    bytes.push(b'\n');
                }
                fs::write(path, &bytes)?;
                if case != "amount" {
                    lock["vectors"][SALE] = hex::encode(Sha256::digest(bytes)).into();
                    lock["merkleRootSha256"] = fold(&dir, &lock)?.into();
                }
            }
        }
        fs::write(
            dir.join("vectors.lock.json"),
            canonicalize_jcs_bytes(&lock)?,
        )?;
        run(root, Some(reason))?;
    }
    baseline(&source)?;
    Ok(())
}
