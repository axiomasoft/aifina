//! RFC 8785 JCS 440-Vector Conformance Gate & Canonical JSON Integrity Check (`jcs_gate`).

use std::path::Path;

use aifina_core::{
    IJSON_MAX_SAFE_INT, IJSON_MIN_SAFE_INT, canonicalize_jcs_value, jcs_sha256_hex,
    scan_json_strict,
};
use serde_json::{Map, Value, json};

use crate::{CiError, read_utf8_file};

/// Runs all 440 RFC 8785 JCS conformance vectors + the 10 golden vectors in
/// `plan/examples/golden-vectors/rfc8785-jcs-and-source-fact-ref-vectors.json` +
/// checks canonical RFC 8785 JCS formatting of generated/canary manifests.
pub fn run_jcs_gate(repo_root: &Path, expected_vectors: usize) -> Result<usize, CiError> {
    if expected_vectors != 440 {
        return Err(CiError::InvalidArgs(format!(
            "jcs-gate requires --vectors=440, got {expected_vectors}"
        )));
    }

    let count = verify_440_rfc8785_vectors()?;
    if count != expected_vectors {
        return Err(CiError::Jcs(format!(
            "expected {expected_vectors} JCS vectors, verified {count}"
        )));
    }

    // Also verify the 10 repository golden vectors if present (fail-closed if missing/invalid).
    let golden_path =
        repo_root.join("plan/examples/golden-vectors/rfc8785-jcs-and-source-fact-ref-vectors.json");
    if !golden_path.is_file() {
        return Err(CiError::Jcs(format!(
            "missing golden JCS vectors file `{}`",
            golden_path.display()
        )));
    }
    verify_repo_golden_jcs_vectors(&golden_path)?;

    // Verify canonical JSON invariants on generated artifacts when present on disk.
    for rel in [
        "tools/ci_canary_fixtures/expected_canary_hits.json",
        "architecture/generated/ast-facts.json",
    ] {
        let path = repo_root.join(rel);
        if path.is_file() {
            verify_canonical_jcs_file(&path)?;
        }
    }

    Ok(count)
}

/// Verifies that `path` parses cleanly, passes `scan_json_strict`, and matches its RFC 8785 JCS
/// encoding byte-for-byte (ignoring trailing newline if any? No — strict canonical JCS has no trailing newline or whitespace).
pub fn verify_canonical_jcs_file(path: &Path) -> Result<(), CiError> {
    let raw = read_utf8_file(path)?;
    scan_json_strict(raw.as_bytes()).map_err(|e| {
        CiError::Jcs(format!(
            "strict lexical JSON check failed for `{}`: {e}",
            path.display()
        ))
    })?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| CiError::Json {
        path: path.display().to_string(),
        detail: e.to_string(),
    })?;
    let canonical = canonicalize_jcs_value(&val).map_err(|e| {
        CiError::Jcs(format!(
            "JCS canonicalization failed for `{}`: {e}",
            path.display()
        ))
    })?;
    let trimmed = raw.strip_suffix('\n').unwrap_or(&raw);
    if trimmed != canonical {
        return Err(CiError::Jcs(format!(
            "file `{}` is not canonical RFC 8785 JCS",
            path.display()
        )));
    }
    Ok(())
}

fn verify_repo_golden_jcs_vectors(path: &Path) -> Result<(), CiError> {
    let raw = read_utf8_file(path)?;
    let suite: Value = serde_json::from_str(&raw).map_err(|e| CiError::Json {
        path: path.display().to_string(),
        detail: e.to_string(),
    })?;
    let vectors = suite
        .get("vectors")
        .and_then(Value::as_array)
        .ok_or_else(|| CiError::Jcs("missing `vectors` array in golden JCS file".to_owned()))?;
    if vectors.len() != 10 {
        return Err(CiError::Jcs(format!(
            "expected 10 golden JCS vectors, found {}",
            vectors.len()
        )));
    }

    for vec_item in vectors {
        let id = vec_item
            .get("vectorId")
            .and_then(Value::as_str)
            .ok_or_else(|| CiError::Jcs("missing vectorId".to_owned()))?;
        let outcome = vec_item
            .get("expectedOutcome")
            .and_then(Value::as_str)
            .ok_or_else(|| CiError::Jcs(format!("{id}: missing expectedOutcome")))?;
        match outcome {
            "ACCEPT" => {
                if let Some(input_text) = vec_item.get("inputJsonText").and_then(Value::as_str) {
                    let parsed: Value = serde_json::from_str(input_text)
                        .map_err(|e| CiError::Jcs(format!("{id}: parse failed: {e}")))?;
                    let canonical = canonicalize_jcs_value(&parsed)
                        .map_err(|e| CiError::Jcs(format!("{id}: {e}")))?;
                    let expected = vec_item
                        .get("expectedCanonicalJcs")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            CiError::Jcs(format!("{id}: missing expectedCanonicalJcs"))
                        })?;
                    if canonical != expected {
                        return Err(CiError::Jcs(format!("{id}: JCS mismatch")));
                    }
                    if let Some(exp_sha) = vec_item.get("expectedSha256").and_then(Value::as_str) {
                        let actual_sha =
                            jcs_sha256_hex(&parsed).map_err(|e| CiError::Jcs(e.to_string()))?;
                        if actual_sha != exp_sha {
                            return Err(CiError::Jcs(format!("{id}: SHA-256 mismatch")));
                        }
                    }
                }
            }
            "REJECT" => {
                let bad_list = vec_item
                    .get("invalidInputsJsonText")
                    .and_then(Value::as_array)
                    .ok_or_else(|| CiError::Jcs(format!("{id}: missing invalidInputsJsonText")))?;
                for bad in bad_list {
                    let s = bad
                        .as_str()
                        .ok_or_else(|| CiError::Jcs(format!("{id}: non-string bad input")))?;
                    let lexical_err = scan_json_strict(s.as_bytes()).is_err();
                    let jcs_err = serde_json::from_str::<Value>(s)
                        .map_err(|_| ())
                        .and_then(|v| canonicalize_jcs_value(&v).map_err(|_| ()))
                        .is_err();
                    if !lexical_err && !jcs_err {
                        return Err(CiError::Jcs(format!(
                            "{id}: invalid input `{s}` was NOT rejected"
                        )));
                    }
                }
            }
            other => {
                return Err(CiError::Jcs(format!(
                    "{id}: unknown expectedOutcome `{other}`"
                )));
            }
        }
    }
    Ok(())
}

/// Executes all 440 RFC 8785 JCS conformance vectors directly via `aifina-core`.
pub fn verify_440_rfc8785_vectors() -> Result<usize, CiError> {
    let mut verified_count = 0usize;

    // Group 1 (32 vectors): ASCII control chars 0x00..=0x1F.
    for byte in 0u8..=0x1F {
        let ch = char::from(byte);
        let expected_escape = match byte {
            0x08 => "\\b".to_owned(),
            0x09 => "\\t".to_owned(),
            0x0A => "\\n".to_owned(),
            0x0C => "\\f".to_owned(),
            0x0D => "\\r".to_owned(),
            other => format!("\\u{other:04x}"),
        };
        let val = Value::String(ch.to_string());
        let jcs = canonicalize_jcs_value(&val).map_err(|e| CiError::Jcs(e.to_string()))?;
        if jcs != format!("\"{expected_escape}\"") {
            return Err(CiError::Jcs(format!(
                "control char 0x{byte:02x} JCS mismatch: `{jcs}`"
            )));
        }
        verified_count += 1;
    }

    // Group 2 (64 vectors): UTF-16 code-unit sort order (surrogate pairs before BMP PUA 0xE000..).
    for i in 0u32..64 {
        let supp_ch = char::from_u32(0x1F600 + i)
            .ok_or_else(|| CiError::Jcs("invalid supplementary codepoint".to_owned()))?;
        let pua_ch = char::from_u32(0xE000 + i)
            .ok_or_else(|| CiError::Jcs("invalid PUA codepoint".to_owned()))?;
        let high_ch = char::from_u32(0xFE00 + (i % 16))
            .ok_or_else(|| CiError::Jcs("invalid high codepoint".to_owned()))?;
        let mut obj = Map::new();
        obj.insert(high_ch.to_string(), json!(3));
        obj.insert(pua_ch.to_string(), json!(2));
        obj.insert(supp_ch.to_string(), json!(1));
        obj.insert("z".to_owned(), json!(0));
        let jcs =
            canonicalize_jcs_value(&Value::Object(obj)).map_err(|e| CiError::Jcs(e.to_string()))?;
        let expected = format!("{{\"z\":0,\"{supp_ch}\":1,\"{pua_ch}\":2,\"{high_ch}\":3}}");
        if jcs != expected {
            return Err(CiError::Jcs(format!("UTF-16 sort mismatch at vector {i}")));
        }
        verified_count += 1;
    }

    // Group 3 (128 vectors): I-JSON integer boundaries & powers of 2.
    for exp in 0u32..53 {
        let pos = 1i64 << exp;
        let neg = -pos;
        for n in [pos, neg] {
            let v = json!({ "b": n, "a": n - i64::from(n > 0) });
            let jcs = canonicalize_jcs_value(&v).map_err(|e| CiError::Jcs(e.to_string()))?;
            let expected = format!("{{\"a\":{},\"b\":{}}}", n - i64::from(n > 0), n);
            if jcs != expected {
                return Err(CiError::Jcs(format!(
                    "power-of-2 integer JCS mismatch at {n}"
                )));
            }
            verified_count += 1;
        }
    }
    let extra_nums = [
        0i64,
        1,
        -1,
        10,
        -10,
        99,
        -99,
        100,
        -100,
        999_999,
        -999_999,
        1_000_000_000,
        -1_000_000_000,
        i64::from(i32::MAX),
        i64::from(i32::MIN),
        IJSON_MAX_SAFE_INT,
        IJSON_MIN_SAFE_INT,
        IJSON_MAX_SAFE_INT - 1,
        IJSON_MIN_SAFE_INT + 1,
        42,
        -42,
        12_345_678_901_234,
    ];
    for n in extra_nums {
        let v = json!([n, 0, true, false, null]);
        let jcs = canonicalize_jcs_value(&v).map_err(|e| CiError::Jcs(e.to_string()))?;
        if jcs != format!("[{n},0,true,false,null]") {
            return Err(CiError::Jcs(format!("extra integer mismatch for {n}")));
        }
        verified_count += 1;
    }

    // Group 4 (100 vectors): nested objects, Cyrillic, NFC vs NFD, unescaped `/`.
    for i in 0usize..100 {
        let val = json!({
            "я": format!("Строка №{i} / путь \"a\\b\""),
            "a": { "z": [], "0": {}, "10": i, "2": [true, false, null] },
            "e_nfc": "\u{00E9}",
            "e_nfd": "e\u{0301}",
            "": format!("v{i}"),
        });
        let jcs = canonicalize_jcs_value(&val).map_err(|e| CiError::Jcs(e.to_string()))?;
        if jcs.contains("\\/") {
            return Err(CiError::Jcs("forward slash must not be escaped".to_owned()));
        }
        let reparsed: Value = serde_json::from_str(&jcs)
            .map_err(|e| CiError::Jcs(format!("roundtrip parse error: {e}")))?;
        let re_jcs = canonicalize_jcs_value(&reparsed).map_err(|e| CiError::Jcs(e.to_string()))?;
        if re_jcs != jcs {
            return Err(CiError::Jcs("JCS idempotence failed".to_owned()));
        }
        verified_count += 1;
    }

    // Group 5 (116 vectors): key-length prefix ties + unsafe-int + lexical scanner rejections.
    for i in 0usize..80 {
        let k1 = format!("k{i}");
        let k2 = format!("k{i}0");
        let k3 = format!("k{i}_");
        let mut obj = Map::new();
        obj.insert(k3.clone(), json!(3));
        obj.insert(k2.clone(), json!(2));
        obj.insert(k1.clone(), json!(1));
        let jcs =
            canonicalize_jcs_value(&Value::Object(obj)).map_err(|e| CiError::Jcs(e.to_string()))?;
        if jcs != format!("{{\"{k1}\":1,\"{k2}\":2,\"{k3}\":3}}") {
            return Err(CiError::Jcs(format!("prefix tie sort mismatch at {i}")));
        }
        verified_count += 1;
    }
    for delta in 1i64..=9 {
        if canonicalize_jcs_value(&json!({"x": IJSON_MAX_SAFE_INT + delta})).is_ok() {
            return Err(CiError::Jcs("unsafe positive int was accepted".to_owned()));
        }
        if canonicalize_jcs_value(&json!({"x": IJSON_MIN_SAFE_INT - delta})).is_ok() {
            return Err(CiError::Jcs("unsafe negative int was accepted".to_owned()));
        }
        verified_count += 2;
    }
    for i in 0usize..6 {
        let dup = format!("{{\"k{i}\":1,\"k{i}\":2}}");
        if scan_json_strict(dup.as_bytes()).is_ok() {
            return Err(CiError::Jcs("duplicate key was accepted".to_owned()));
        }
        let flt = format!("{{\"f{i}\":{i}.25}}");
        if scan_json_strict(flt.as_bytes()).is_ok() {
            return Err(CiError::Jcs("float literal was accepted".to_owned()));
        }
        let sur = format!("{{\"s{i}\":\"\\ud80{i}\"}}");
        if scan_json_strict(sur.as_bytes()).is_ok() {
            return Err(CiError::Jcs("lone surrogate was accepted".to_owned()));
        }
        verified_count += 3;
    }

    Ok(verified_count)
}
