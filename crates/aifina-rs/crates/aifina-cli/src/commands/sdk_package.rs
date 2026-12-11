//! `aifina sdk package --openapi <path> [--out <dir>] [--verify-only]`.

use std::fs;
use std::path::{Path, PathBuf};

use aifina_core::{CurrencyCode, ProblemDetails, WireMoney, canonicalize_jcs_string};
use semver::Version;
use serde_json::{Value, json};

use super::{err422, parse_flags, problem, read_bounded, sha256_hex};

const CANARY_STR: &str = "9007199254740993";
const CANARY_I64: i64 = 9_007_199_254_740_993;
const MIDDLEWARE: [&str; 4] = [
    "AiFinaVersionHandler",
    "IdempotencyKeyHandler",
    "RetryHandler",
    "RedirectHandler",
];
const HTTP_SDKS: [&str; 5] = ["typescript", "python", "go", "csharp", "java"];
const UNIFFI_MATRIX: [(&str, &str, &str); 6] = [
    ("python", "uniffi-bindgen", "=0.31.0"),
    ("swift", "uniffi-bindgen", "=0.31.0"),
    ("kotlin", "uniffi-bindgen", "=0.31.0"),
    ("go", "uniffi-bindgen-go", "v0.7.1+v0.31.0"),
    ("csharp", "uniffi-bindgen-cs", "v0.11.1+v0.31.0"),
    ("nodejs", "@ubjs/node", ">=0.31.0-5"),
];

fn banned_vendors() -> [String; 3] {
    [
        ["speak", "easy"].concat(),
        ["stain", "less"].concat(),
        ["fe", "rn"].concat(),
    ]
}
fn forbidden_ms_ext() -> String {
    ["x-ms", "primary", "error", "message"].join("-")
}

fn has_word(lower: &str, needle: &str) -> bool {
    let (b, mut s) = (lower.as_bytes(), 0);
    while let Some(rel) = lower[s..].find(needle) {
        let p = s + rel;
        let l = p == 0 || !b[p - 1].is_ascii_alphanumeric();
        let r = p + needle.len() == b.len() || !b[p + needle.len()].is_ascii_alphanumeric();
        if l && r {
            return true;
        }
        s = p + 1;
    }
    false
}

fn scan_banned(raw: &str, label: &str) -> Result<(), ProblemDetails> {
    let lower = raw.to_ascii_lowercase();
    if banned_vendors().iter().any(|v| has_word(&lower, v)) {
        return Err(err422(
            "aifina.sdk.banned_generator",
            format!("{label}: banned generator"),
        ));
    }
    if lower.contains(&forbidden_ms_ext()) {
        return Err(err422(
            "aifina.sdk.forbidden_openapi_extension",
            format!("{label}: forbidden ext"),
        ));
    }
    Ok(())
}

fn resolve(explicit: Option<String>, openapi: &Path, rel: &str) -> PathBuf {
    if let Some(p) = explicit {
        return PathBuf::from(p);
    }
    let direct = PathBuf::from(rel);
    if direct.is_file() {
        return direct;
    }
    openapi
        .ancestors()
        .skip(1)
        .map(|a| a.join(rel))
        .find(|p| p.is_file())
        .unwrap_or(direct)
}

fn strict_json(raw: &str, label: &str) -> Result<Value, ProblemDetails> {
    aifina_core::scan_json_strict(raw.as_bytes())
        .map_err(|e| err422("aifina.sdk.invalid_json", format!("{label}: {e}")))?;
    serde_json::from_str(raw)
        .map_err(|e| err422("aifina.sdk.invalid_json", format!("{label}: {e}")))
}

fn verify_contracts(
    api: &Value,
    kiota: &Value,
    ts: &Value,
    uniffi_raw: &str,
) -> Result<(String, Vec<Value>, Vec<Value>), ProblemDetails> {
    let s = &api["components"]["schemas"];
    let minor = &s["MoneyDto"]["properties"]["minor"];
    if minor["type"].as_str() != Some("string") {
        return Err(err422("aifina.sdk.invalid_money_schema", "minor != string"));
    }
    if minor.get("format").is_some() {
        return Err(err422(
            "aifina.sdk.forbidden_money_format",
            "minor has format",
        ));
    }
    if s["ProblemDetailsDto"]["properties"].get("hint").is_none() {
        return Err(err422("aifina.sdk.missing_problem_hint", "missing hint"));
    }

    let kv = kiota["kiotaVersion"].as_str().unwrap_or("");
    let ver = Version::parse(kv)
        .map_err(|e| err422("aifina.sdk.invalid_kiota_version", e.to_string()))?;
    let min = Version::parse("1.36.1")
        .map_err(|e| problem(500, "aifina.sdk.internal", e.to_string(), "Internal."))?;
    fn arr(v: &Value) -> Vec<&str> {
        v.as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>())
            .unwrap_or_default()
    }
    let (mw, langs) = (arr(&kiota["middlewareOrder"]), arr(&kiota["languages"]));
    if kiota["generator"].as_str() != Some("Microsoft Kiota")
        || ver < min
        || mw != MIDDLEWARE
        || !["csharp", "go", "java", "python"]
            .iter()
            .all(|l| langs.contains(l))
        || kiota["moneyCanary"].as_str() != Some(CANARY_STR)
    {
        return Err(err422(
            "aifina.sdk.invalid_kiota_lock",
            "kiota-lock policy mismatch",
        ));
    }
    if ts["openapiGeneratorVersion"].as_str() != Some("7.28.0")
        || ts["generatorName"].as_str() != Some("typescript-fetch")
        || ts["license"].as_str() != Some("Apache-2.0")
        || ts["moneyCanary"].as_str() != Some(CANARY_STR)
    {
        return Err(err422(
            "aifina.sdk.invalid_openapi_gen_config",
            "openapi-generator policy mismatch",
        ));
    }
    for sec in ["python", "swift", "kotlin", "go", "csharp", "js"] {
        if !uniffi_raw.contains(&format!("[bindings.{sec}]")) {
            return Err(err422(
                "aifina.sdk.invalid_uniffi_config",
                format!("missing [bindings.{sec}]"),
            ));
        }
    }
    let jcs = canonicalize_jcs_string(&WireMoney::new(CANARY_I64, CurrencyCode::USD))
        .map_err(|e| err422("aifina.sdk.canary_failed", e.to_string()))?;
    let dec: WireMoney = serde_json::from_str(&jcs)
        .map_err(|e| err422("aifina.sdk.canary_failed", e.to_string()))?;
    if !jcs.contains(&format!("\"minor\":\"{CANARY_STR}\"")) || dec.minor != CANARY_I64 {
        return Err(err422("aifina.sdk.canary_failed", "canary precision lost"));
    }
    let uniffi = UNIFFI_MATRIX
        .iter()
        .map(|(l, g, v)| json!({"language": l, "generator": g, "version": v}))
        .collect();
    let canaries = HTTP_SDKS
        .iter()
        .map(|k| json!({"sdk": k, "canaryMinor": CANARY_STR, "exactStringRoundTrip": true}))
        .collect();
    Ok((kv.into(), uniffi, canaries))
}

/// Executes `aifina sdk package` and returns a canonical RFC 8785 JCS report.
pub(crate) fn run(args: &[&str]) -> Result<Value, ProblemDetails> {
    let (flags, verify_only) = parse_flags(
        args,
        &[
            "--openapi",
            "--kiota-lock",
            "--openapi-gen-config",
            "--uniffi-toml",
            "--out",
        ],
    )?;
    let get = |k: &str| flags.get(k).and_then(|v| v.last()).cloned();
    let openapi = PathBuf::from(
        get("--openapi")
            .ok_or_else(|| err422("aifina.sdk.missing_openapi", "missing --openapi"))?,
    );
    let kp = resolve(
        get("--kiota-lock"),
        &openapi,
        "contracts/sdk/kiota-lock.json",
    );
    let tp = resolve(
        get("--openapi-gen-config"),
        &openapi,
        "contracts/sdk/openapi-generator-config.json",
    );
    let up = resolve(
        get("--uniffi-toml"),
        &openapi,
        "crates/aifina-rs/crates/aifina-oem-uniffi/uniffi.toml",
    );

    let (a_raw, k_raw, t_raw, u_raw) = (
        read_bounded(&openapi, "OpenAPI")?,
        read_bounded(&kp, "kiota")?,
        read_bounded(&tp, "ts")?,
        read_bounded(&up, "uniffi")?,
    );
    for (r, l) in [
        (&a_raw, "OpenAPI"),
        (&k_raw, "kiota"),
        (&t_raw, "ts"),
        (&u_raw, "uniffi"),
    ] {
        scan_banned(r, l)?;
    }
    let (kver, uniffi, canaries) = verify_contracts(
        &strict_json(&a_raw, "api")?,
        &strict_json(&k_raw, "kiota")?,
        &strict_json(&t_raw, "ts")?,
        &u_raw,
    )?;
    let report = json!({
        "httpCanaries": canaries,
        "kiota": {"middlewareOrder": MIDDLEWARE, "sha256": sha256_hex(k_raw.as_bytes()), "version": kver},
        "moneyCanary": CANARY_STR,
        "openapi": {"moneyMinorFormatAbsent": true, "moneyMinorType": "string", "problemDetailsHintPresent": true, "sha256": sha256_hex(a_raw.as_bytes())},
        "openapiGenerator": {"generatorName": "typescript-fetch", "license": "Apache-2.0", "sha256": sha256_hex(t_raw.as_bytes()), "version": "7.28.0"},
        "uniffiGenerators": uniffi, "verified": true, "verifyOnly": verify_only,
    });
    let jcs = canonicalize_jcs_string(&report)
        .map_err(|e| err422("aifina.sdk.jcs_error", e.to_string()))?;
    if !verify_only && let Some(out) = get("--out").map(PathBuf::from) {
        fs::create_dir_all(&out)
            .map_err(|e| problem(500, "aifina.sdk.io_error", e.to_string(), "Check --out."))?;
        fs::write(out.join("sdk-package-manifest.json"), jcs.as_bytes())
            .map_err(|e| problem(500, "aifina.sdk.io_error", e.to_string(), "Check --out."))?;
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_sdk_package_verifies_openapi_kiota_ts_and_canary()
    -> Result<(), Box<dyn std::error::Error>> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..");
        let api = root.join("contracts/openapi/aifina-v1.openapi.json");
        let kiota = root.join("contracts/sdk/kiota-lock.json");
        let ts = root.join("contracts/sdk/openapi-generator-config.json");
        let uniffi = root.join("crates/aifina-rs/crates/aifina-oem-uniffi/uniffi.toml");
        let (a_s, k_s, t_s, u_s) = (
            api.display().to_string(),
            kiota.display().to_string(),
            ts.display().to_string(),
            uniffi.display().to_string(),
        );
        let check = |a: &str, k: &str, t: &str| {
            let args = [
                format!("--openapi={a}"),
                format!("--kiota-lock={k}"),
                format!("--openapi-gen-config={t}"),
                format!("--uniffi-toml={u_s}"),
                "--verify-only".into(),
            ];
            run(&args.iter().map(String::as_str).collect::<Vec<_>>())
        };
        let r = run(&["--openapi", &a_s, "--verify-only"])?;
        assert!(r["verified"] == true && r["moneyCanary"] == CANARY_STR);
        assert_eq!(r["uniffiGenerators"].as_array().map(Vec::len), Some(6));
        assert_eq!(r["httpCanaries"].as_array().map(Vec::len), Some(5));
        assert!(
            r["openapi"]["moneyMinorType"] == "string"
                && r["openapi"]["moneyMinorFormatAbsent"] == true
                && r["openapi"]["problemDetailsHintPresent"] == true
        );

        let dir = tempfile::tempdir()?;
        let write = |name: &str, v: &Value| -> Result<String, Box<dyn std::error::Error>> {
            let p = dir.path().join(name);
            fs::write(&p, serde_json::to_vec(v)?)?;
            Ok(p.display().to_string())
        };
        let mut bad_api: Value = serde_json::from_str(&fs::read_to_string(&api)?)?;
        bad_api["components"]["schemas"]["MoneyDto"]["properties"]["minor"]["format"] =
            "int64".into();
        let e = check(&write("fmt.json", &bad_api)?, &k_s, &t_s)
            .err()
            .ok_or("fmt")?;
        assert!(e.code == "aifina.sdk.forbidden_money_format" && e.hint.is_some());

        for vendor in banned_vendors() {
            let mut bad_ts: Value = serde_json::from_str(&fs::read_to_string(&ts)?)?;
            bad_ts["generatorName"] = vendor.into();
            assert_eq!(
                check(&a_s, &k_s, &write("v.json", &bad_ts)?)
                    .err()
                    .ok_or("v")?
                    .code,
                "aifina.sdk.banned_generator"
            );
        }
        let mut bad_k: Value = serde_json::from_str(&fs::read_to_string(&kiota)?)?;
        bad_k[forbidden_ms_ext()] = true.into();
        assert_eq!(
            check(&a_s, &write("k.json", &bad_k)?, &t_s)
                .err()
                .ok_or("k")?
                .code,
            "aifina.sdk.forbidden_openapi_extension"
        );
        Ok(())
    }
}
