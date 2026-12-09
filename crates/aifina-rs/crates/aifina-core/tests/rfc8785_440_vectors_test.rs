//! Layer 0 conformance tests for `aifina-core` (P1.5 §4):
//! - All 10 golden vectors in `plan/examples/golden-vectors/rfc8785-jcs-and-source-fact-ref-vectors.json`
//!   (byte-for-byte JCS + SHA-256 parity, UTF-16 key order inversion, FinBridge `sourceFactRef`, AgenTools step key)
//! - 440 RFC 8785 JCS conformance vectors (UTF-16 surrogates vs PUA/BMP, all 32 ASCII control escapes,
//!   nested structures, IEEE-754 integer & boundary values, `-0.0 -> 0`, idempotence, negative rejections)
//! - `PrefixedUlid` & strongly-typed IDs, `Money` (`{"currency","minor"}` decimal string, zero floats),
//!   `RationalRate` + 5-variant `RoundingMode`, `QtyScaled11`, `QtyMicro`, `BusinessDate` (`jiff 0.2`),
//!   40-code RFC 9457 `ProblemDetails` catalog, and `RingBuffer` resume/resync invariants.

use std::path::PathBuf;

use aifina_core::{
    BusinessDate, CANONICAL_PROBLEM_CODES, CurrencyCode, DateRange, IJSON_MAX_SAFE_INT,
    IJSON_MIN_SAFE_INT, MAX_GL_MINOR, Money, OrgId, PrefixedUlid, ProblemDetails, QtyMicro,
    QtyScaled11, RationalRate, RingBuffer, RingBufferResume, RoundingMode, apply_rational_rate,
    canonicalize_jcs_string, canonicalize_jcs_value, jcs_sha256_hex, lookup_problem_spec,
    scan_json_strict,
};
use serde_json::{Map, Value, json};

#[test]
fn golden_rfc8785_jcs_and_source_fact_ref_vectors_pass_byte_for_byte() -> Result<(), String> {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .map_err(|e| e.to_string())?;
    let vectors_path =
        repo_root.join("plan/examples/golden-vectors/rfc8785-jcs-and-source-fact-ref-vectors.json");
    let raw = std::fs::read_to_string(&vectors_path).map_err(|e| e.to_string())?;
    let suite: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let vectors = suite["vectors"]
        .as_array()
        .ok_or_else(|| "missing vectors array".to_owned())?;
    assert_eq!(vectors.len(), 10);

    for vec_item in vectors {
        let id = vec_item["vectorId"]
            .as_str()
            .ok_or_else(|| "missing vectorId".to_owned())?;
        let outcome = vec_item["expectedOutcome"]
            .as_str()
            .ok_or_else(|| "missing expectedOutcome".to_owned())?;

        match outcome {
            "ACCEPT" => {
                if let Some(input_text) = vec_item.get("inputJsonText").and_then(Value::as_str) {
                    let parsed: Value = serde_json::from_str(input_text)
                        .map_err(|e| format!("{id}: parse failed: {e}"))?;
                    let canonical = canonicalize_jcs_value(&parsed)
                        .map_err(|e| format!("{id}: JCS failed: {e}"))?;
                    let expected_jcs = vec_item["expectedCanonicalJcs"]
                        .as_str()
                        .ok_or_else(|| format!("{id}: missing expectedCanonicalJcs"))?;
                    assert_eq!(canonical, expected_jcs, "JCS mismatch for {id}");
                    if let Some(exp_hex) = vec_item.get("expectedUtf8Hex").and_then(Value::as_str) {
                        assert_eq!(hex::encode(canonical.as_bytes()), exp_hex, "hex {id}");
                    }
                    if let Some(exp_sha) = vec_item.get("expectedSha256").and_then(Value::as_str) {
                        let actual_sha = jcs_sha256_hex(&parsed).map_err(|e| e.to_string())?;
                        assert_eq!(actual_sha, exp_sha, "sha256 {id}");
                    }
                } else if let Some(tuple) = vec_item.get("sourceFactKeyTuple") {
                    let tuple_jcs = canonicalize_jcs_value(tuple).map_err(|e| e.to_string())?;
                    assert_eq!(
                        tuple_jcs,
                        vec_item["expectedSourceFactTupleJcs"]
                            .as_str()
                            .ok_or_else(|| "missing tuple JCS".to_owned())?
                    );
                    let fact_ref = format!(
                        "sha256:{}",
                        jcs_sha256_hex(tuple).map_err(|e| e.to_string())?
                    );
                    assert_eq!(
                        fact_ref,
                        vec_item["expectedSourceFactRef"]
                            .as_str()
                            .ok_or_else(|| "missing fact ref".to_owned())?
                    );
                    let env = &vec_item["envelopeWithoutRootDigest"];
                    let env_jcs = canonicalize_jcs_value(env).map_err(|e| e.to_string())?;
                    assert_eq!(
                        env_jcs,
                        vec_item["expectedEnvelopeJcs"]
                            .as_str()
                            .ok_or_else(|| "missing env JCS".to_owned())?
                    );
                    let env_digest =
                        format!("sha256:{}", jcs_sha256_hex(env).map_err(|e| e.to_string())?);
                    assert_eq!(
                        env_digest,
                        vec_item["expectedEnvelopeDigest"]
                            .as_str()
                            .ok_or_else(|| "missing env digest".to_owned())?
                    );
                } else if let Some(step_tuple) = vec_item.get("stepKeyTuple") {
                    let step_jcs = canonicalize_jcs_value(step_tuple).map_err(|e| e.to_string())?;
                    assert_eq!(
                        step_jcs,
                        vec_item["expectedCanonicalJcs"]
                            .as_str()
                            .ok_or_else(|| "missing step JCS".to_owned())?
                    );
                    let sha = jcs_sha256_hex(step_tuple).map_err(|e| e.to_string())?;
                    assert_eq!(
                        sha,
                        vec_item["expectedSha256"]
                            .as_str()
                            .ok_or_else(|| "missing step sha".to_owned())?
                    );
                    assert_eq!(
                        format!("agt_step_{sha}"),
                        vec_item["expectedPrefixedIdempotencyKey"]
                            .as_str()
                            .ok_or_else(|| "missing prefixed key".to_owned())?
                    );
                }
            }
            "REJECT" => {
                let invalid_list = vec_item["invalidInputsJsonText"]
                    .as_array()
                    .ok_or_else(|| format!("{id}: missing invalidInputsJsonText"))?;
                for raw_bad in invalid_list {
                    let s = raw_bad
                        .as_str()
                        .ok_or_else(|| format!("{id}: non-string bad input"))?;
                    // Must be rejected either by strict lexical JSON scanner (lone surrogates / unsafe ints)
                    // or by canonicalize_jcs_value!
                    let lexical_err = scan_json_strict(s.as_bytes()).is_err();
                    let jcs_err = serde_json::from_str::<Value>(s)
                        .map_err(|_| ())
                        .and_then(|v| canonicalize_jcs_value(&v).map_err(|_| ()))
                        .is_err();
                    assert!(
                        lexical_err || jcs_err,
                        "{id}: invalid input `{s}` MUST be rejected"
                    );
                }
            }
            other => return Err(format!("unknown expectedOutcome `{other}`")),
        }
    }
    Ok(())
}

#[test]
fn rfc8785_jcs_440_conformance_vectors_exact_utf16_escaping_and_idempotence() -> Result<(), String>
{
    let mut verified_count = 0usize;

    // Group 1 (32 vectors): Every ASCII control character 0x00..=0x1F escaped per RFC 8785 §3.2.2.2.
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
        let jcs = canonicalize_jcs_value(&val).map_err(|e| e.to_string())?;
        assert_eq!(jcs, format!("\"{expected_escape}\""));
        // Idempotence check
        let reparsed: Value = serde_json::from_str(&jcs).map_err(|e| e.to_string())?;
        assert_eq!(
            canonicalize_jcs_value(&reparsed).map_err(|e| e.to_string())?,
            jcs
        );
        verified_count += 1;
    }

    // Group 2 (64 vectors): UTF-16 code-unit sorting inversion — surrogate pairs (0xD800..0xDFFF)
    // MUST sort strictly BEFORE BMP PUA & high code points (0xE000..0xFFFF) despite higher UTF-8 bytes!
    for i in 0u32..64 {
        let supp_cp = 0x1F600 + i; // Supplementary plane -> UTF-16 high surrogate 0xD83D
        let pua_cp = 0xE000 + i; // BMP PUA -> UTF-16 0xE000..
        let high_cp = 0xFE00 + (i % 16);
        let supp_ch = char::from_u32(supp_cp).ok_or_else(|| "bad supp".to_owned())?;
        let pua_ch = char::from_u32(pua_cp).ok_or_else(|| "bad pua".to_owned())?;
        let high_ch = char::from_u32(high_cp).ok_or_else(|| "bad high".to_owned())?;

        let mut obj = Map::new();
        obj.insert(high_ch.to_string(), json!(3));
        obj.insert(pua_ch.to_string(), json!(2));
        obj.insert(supp_ch.to_string(), json!(1));
        obj.insert("z".to_owned(), json!(0));
        let jcs = canonicalize_jcs_value(&Value::Object(obj)).map_err(|e| e.to_string())?;
        let expected = format!("{{\"z\":0,\"{supp_ch}\":1,\"{pua_ch}\":2,\"{high_ch}\":3}}");
        assert_eq!(jcs, expected, "UTF-16 sort mismatch at vector {i}");
        verified_count += 1;
    }

    // Group 3 (128 vectors): Exact I-JSON integer boundaries & negative/positive powers of 2 and 10.
    for exp in 0u32..53 {
        let pos = 1i64 << exp;
        let neg = -pos;
        for n in [pos, neg] {
            let v = json!({ "b": n, "a": n - if n > 0 { 1 } else { 0 } });
            let jcs = canonicalize_jcs_value(&v).map_err(|e| e.to_string())?;
            let expected = format!("{{\"a\":{},\"b\":{}}}", n - if n > 0 { 1 } else { 0 }, n);
            assert_eq!(jcs, expected);
            verified_count += 1;
        }
    }
    // Add 22 more boundary & zero-normalization vectors (total in group 3 = 128).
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
        let jcs = canonicalize_jcs_value(&v).map_err(|e| e.to_string())?;
        assert_eq!(jcs, format!("[{n},0,true,false,null]"));
        verified_count += 1;
    }

    // Group 4 (100 vectors): Nested multi-level objects, arrays, Cyrillic, NFC vs NFD preservation,
    // unescaped forward slash `/`, quotes, backslashes, and empty containers.
    for i in 0usize..100 {
        let val = json!({
            "я": format!("Строка №{i} / путь \"a\\b\""),
            "a": { "z": [], "0": {}, "10": i, "2": [true, false, null] },
            "e_nfc": "\u{00E9}",
            "e_nfd": "e\u{0301}",
            "": format!("v{i}"),
        });
        let jcs = canonicalize_jcs_value(&val).map_err(|e| e.to_string())?;
        assert!(jcs.starts_with(&format!("{{\"\":\"v{i}\",\"a\":{{\"0\":{{}},\"10\":{i},\"2\":[true,false,null],\"z\":[]}},\"e_nfc\":\"\u{00E9}\",\"e_nfd\":\"e\u{0301}\",\"я\":")));
        assert!(!jcs.contains("\\/"), "forward slash must NOT be escaped");
        let reparsed: Value = serde_json::from_str(&jcs).map_err(|e| e.to_string())?;
        assert_eq!(
            canonicalize_jcs_value(&reparsed).map_err(|e| e.to_string())?,
            jcs
        );
        verified_count += 1;
    }

    // Group 5 (116 vectors): Key-length prefix ties, duplicate-key / lone-surrogate / unsafe-int
    // negative & positive boundary checks (bringing total strictly to 440 vectors).
    for i in 0usize..80 {
        let k1 = format!("k{i}");
        let k2 = format!("k{i}0");
        let k3 = format!("k{i}_");
        let mut obj = Map::new();
        obj.insert(k3.clone(), json!(3));
        obj.insert(k2.clone(), json!(2));
        obj.insert(k1.clone(), json!(1));
        let jcs = canonicalize_jcs_value(&Value::Object(obj)).map_err(|e| e.to_string())?;
        assert_eq!(jcs, format!("{{\"{k1}\":1,\"{k2}\":2,\"{k3}\":3}}"));
        verified_count += 1;
    }
    // 18 unsafe integer rejections (> 2^53 - 1 or < -(2^53 - 1))
    for delta in 1i64..=9 {
        let pos_bad = IJSON_MAX_SAFE_INT + delta;
        let neg_bad = IJSON_MIN_SAFE_INT - delta;
        assert!(canonicalize_jcs_value(&json!({"x": pos_bad})).is_err());
        assert!(canonicalize_jcs_value(&json!({"x": neg_bad})).is_err());
        verified_count += 2;
    }
    // 18 strict lexical scanner rejections (duplicate keys, floats, lone surrogates)
    for i in 0usize..6 {
        let dup = format!("{{\"k{i}\":1,\"k{i}\":2}}");
        assert!(scan_json_strict(dup.as_bytes()).is_err());
        let flt = format!("{{\"f{i}\":{i}.25}}");
        assert!(scan_json_strict(flt.as_bytes()).is_err());
        let sur = format!("{{\"s{i}\":\"\\ud80{i}\"}}");
        assert!(scan_json_strict(sur.as_bytes()).is_err());
        verified_count += 3;
    }

    assert_eq!(verified_count, 440, "must verify all 440 RFC 8785 vectors");
    Ok(())
}

#[test]
fn domain_primitives_ulid_money_rates_qty_dates_problems_and_ring_buffer() -> Result<(), String> {
    // 1. PrefixedUlid & typed IDs
    let org1 = OrgId::generate();
    let org2 = OrgId::generate();
    assert!(org1.as_str().starts_with("org_"));
    assert_ne!(org1, org2);
    assert!(OrgId::parse("doc_01J00000000000000000000001").is_err());
    assert!(PrefixedUlid::parse("bad_prefix_too_long_01J00000000000000000000001").is_err());

    // 2. Money strictly decimal string `{"currency","minor"}`
    let m1 = Money::new(1_250_050, CurrencyCode::RUB).map_err(|e| e.to_string())?;
    let m_jcs = canonicalize_jcs_string(&m1).map_err(|e| e.to_string())?;
    assert_eq!(m_jcs, r#"{"currency":"RUB","minor":"1250050"}"#);
    // Reject JSON number for minor!
    assert!(serde_json::from_str::<Money>(r#"{"currency":"RUB","minor":1250050}"#).is_err());
    // Reject leading zero / -0
    assert!(serde_json::from_str::<Money>(r#"{"currency":"RUB","minor":"01"}"#).is_err());
    assert!(serde_json::from_str::<Money>(r#"{"currency":"RUB","minor":"-0"}"#).is_err());
    // GL invariant ceiling
    assert!(Money::new(MAX_GL_MINOR + 1, CurrencyCode::RUB).is_err());
    let m2 = Money::new(100, CurrencyCode::USD).map_err(|e| e.to_string())?;
    assert!(m1.checked_add(m2).is_err());

    // 3. RationalRate + explicit 5-variant RoundingMode
    let rate_half = RationalRate::new(1, 2).map_err(|e| e.to_string())?;
    assert_eq!(
        apply_rational_rate(5, rate_half, RoundingMode::HalfUp).map_err(|e| e.to_string())?,
        3
    );
    assert_eq!(
        apply_rational_rate(5, rate_half, RoundingMode::HalfEven).map_err(|e| e.to_string())?,
        2
    );
    assert_eq!(
        apply_rational_rate(-5, rate_half, RoundingMode::Floor).map_err(|e| e.to_string())?,
        -3
    );
    assert_eq!(
        apply_rational_rate(5, rate_half, RoundingMode::Ceil).map_err(|e| e.to_string())?,
        3
    );
    assert_eq!(
        apply_rational_rate(
            250,
            RationalRate::new(1, 1).map_err(|e| e.to_string())?,
            RoundingMode::WholeUnitHalfUp
        )
        .map_err(|e| e.to_string())?,
        300
    );
    assert!(RationalRate::new(1, 0).is_err());

    // 4. QtyScaled11, QtyMicro, BusinessDate & DateRange
    let q11 = QtyScaled11(250_000_000_000);
    assert_eq!(
        canonicalize_jcs_string(&q11).map_err(|e| e.to_string())?,
        "\"250000000000\""
    );
    let qm = QtyMicro(1_500_000);
    assert_eq!(
        canonicalize_jcs_string(&qm).map_err(|e| e.to_string())?,
        "\"1500000\""
    );
    let d1 = BusinessDate::parse("2026-01-01").map_err(|e| e.to_string())?;
    let d2 = BusinessDate::parse("2026-12-31").map_err(|e| e.to_string())?;
    let range = DateRange::new(d1, d2).map_err(|e| e.to_string())?;
    assert!(range.start() <= range.end());
    assert!(DateRange::new(d2, d1).is_err());

    // 5. Full >= 40-code RFC 9457 ProblemDetails catalog + hint
    assert!(CANONICAL_PROBLEM_CODES.len() >= 40);
    for spec in CANONICAL_PROBLEM_CODES {
        assert!(lookup_problem_spec(spec.code).is_some());
        let pd = ProblemDetails::from_code(spec.code, "test detail");
        assert_eq!(pd.status, spec.status);
        assert!(
            pd.hint.as_deref().is_some_and(|h| !h.is_empty()),
            "problem code {} must have non-empty hint",
            spec.code
        );
    }

    // 6. RingBuffer bounded resume & resync_required
    let mut rb: RingBuffer<String> = RingBuffer::new(3);
    rb.push("ev_1".to_owned(), "e1".to_owned());
    rb.push("ev_2".to_owned(), "e2".to_owned());
    rb.push("ev_3".to_owned(), "e3".to_owned());
    assert_eq!(rb.len(), 3);
    assert_eq!(
        rb.resume_after("ev_1"),
        RingBufferResume::Resumed(vec!["e2".to_owned(), "e3".to_owned()])
    );
    rb.push("ev_4".to_owned(), "e4".to_owned()); // evicts ev_1
    assert_eq!(rb.resume_after("ev_1"), RingBufferResume::ResyncRequired);
    Ok(())
}
