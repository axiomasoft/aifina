//! `aifina pack build --pack <iso> [--verify-golden] [--check-wit-semver] [--root <dir>] [--out <dir>]`.
//!
//! 3-level pre-TUF pack verification gate and `.atcp/2.0` 64-chunk CAS manifest emitter.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use aifina_core::{ProblemDetails, TaxId, canonicalize_jcs_bytes, scan_json_strict};
use aifina_ledger::domain::account_determination::{
    AccountDeterminationMatrix, AccountDeterminationRule,
};
use aifina_tax::domain::{
    cel::Predicate,
    pack::{Archive, Manifest},
    posting_rules::{PostingRuleEngine, PostingRuleSpec},
};
use aifina_xml_xsd::libxml2_ffi::validate_xml_against_xsd_libxml2;
use serde_json::{Value, json};
use walkdir::WalkDir;

use super::pack_build_l3::{
    check_typst_fixtures, check_wit_semver_compat, check_xsd_schemas, emit_cas_manifest,
};
use super::{err422, problem, sha256_hex};

struct PackBuildOpts {
    iso: String,
    root: Option<PathBuf>,
    out: Option<PathBuf>,
    verify_golden: bool,
    check_wit_semver: bool,
}

fn parse_opts(args: &[&str]) -> Result<PackBuildOpts, ProblemDetails> {
    let (mut iso, mut root, mut out) = (None, None, None);
    let (mut verify_golden, mut check_wit_semver, mut i) = (false, false, 0);
    while i < args.len() {
        let a = args[i];
        match a {
            "--verify-golden" => verify_golden = true,
            "--check-wit-semver" => check_wit_semver = true,
            "--pack" | "--root" | "--out" => {
                i += 1;
                let v = args
                    .get(i)
                    .copied()
                    .ok_or_else(|| err422("aifina.cli.missing_flag_value", a))?;
                match a {
                    "--pack" => iso = Some(v.to_ascii_lowercase()),
                    "--root" => root = Some(PathBuf::from(v)),
                    "--out" => out = Some(PathBuf::from(v)),
                    _ => {}
                }
            }
            _ if a.starts_with("--pack=") => {
                iso = Some(a.trim_start_matches("--pack=").to_ascii_lowercase());
            }
            _ if a.starts_with("--root=") => {
                root = Some(PathBuf::from(a.trim_start_matches("--root=")));
            }
            _ if a.starts_with("--out=") => {
                out = Some(PathBuf::from(a.trim_start_matches("--out=")));
            }
            _ => return Err(err422("aifina.cli.unknown_flag", a)),
        }
        i += 1;
    }
    let iso = iso
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or_else(|| err422("aifina.pack.missing_iso", "missing --pack <iso>"))?;
    Ok(PackBuildOpts {
        iso,
        root,
        out,
        verify_golden,
        check_wit_semver,
    })
}

fn resolve_repo_root(explicit: Option<PathBuf>, iso: &str) -> Result<PathBuf, ProblemDetails> {
    if let Some(p) = explicit {
        return Ok(p);
    }
    let cwd = std::env::current_dir()
        .map_err(|e| problem(500, "aifina.cli.io_error", e.to_string(), "Check cwd."))?;
    for base in cwd.ancestors() {
        if base.join("packs").join(iso).join("atcp").is_dir() {
            return Ok(base.to_path_buf());
        }
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    for base in manifest.ancestors() {
        if base.join("packs").join(iso).join("atcp").is_dir() {
            return Ok(base.to_path_buf());
        }
    }
    Err(err422(
        "aifina.pack.not_found",
        format!("cannot locate packs/{iso}/atcp"),
    ))
}

fn collect_pack_files(atcp_dir: &Path) -> Result<BTreeMap<String, Vec<u8>>, ProblemDetails> {
    let mut files = BTreeMap::new();
    for entry in WalkDir::new(atcp_dir)
        .max_depth(8)
        .into_iter()
        .filter_entry(|e| e.file_name() != "releases")
    {
        let e = entry.map_err(|err| err422("aifina.pack.walk_error", err.to_string()))?;
        if !e.file_type().is_file() {
            continue;
        }
        let rel = e
            .path()
            .strip_prefix(atcp_dir)
            .map_err(|err| err422("aifina.pack.path_error", err.to_string()))?;
        let key = rel.to_string_lossy().replace('\\', "/");
        if matches!(key.as_str(), "manifest.jcs.json" | "manifest.jcs.sig") {
            continue;
        }
        let bytes = fs::read(e.path())
            .map_err(|err| err422("aifina.pack.read_error", format!("{key}: {err}")))?;
        files.insert(key, bytes);
    }
    Ok(files)
}

fn validate_wasm_zero_float(bytes: &[u8]) -> Result<(), ProblemDetails> {
    let mut features = wasmparser::WasmFeatures::default();
    features.set(wasmparser::WasmFeatures::FLOATS, false);
    wasmparser::Validator::new_with_features(features)
        .validate_all(bytes)
        .map_err(|e| err422("aifina.pack.wasm_float_or_invalid", e.to_string()))?;
    Ok(())
}

fn run_l1_static_checks(
    pack_dir: &Path,
    files: &BTreeMap<String, Vec<u8>>,
) -> Result<(usize, usize, usize, usize), ProblemDetails> {
    let (mut json_count, mut cel_count, mut obyc_count, mut wasm_count) = (0, 0, 0, 0);

    for (path, bytes) in files {
        if !path.ends_with(".json") {
            continue;
        }
        scan_json_strict(bytes)
            .map_err(|e| err422("aifina.pack.invalid_json", format!("{path}: {e}")))?;
        let val: Value = serde_json::from_slice(bytes)
            .map_err(|e| err422("aifina.pack.invalid_json", format!("{path}: {e}")))?;
        json_count += 1;

        if path.ends_with("posting_rules.json") {
            let rules: Vec<PostingRuleSpec> = serde_json::from_value(val.clone())
                .map_err(|e| err422("aifina.pack.invalid_posting_rules", format!("{path}: {e}")))?;
            PostingRuleEngine::compile(rules, 2)
                .map_err(|e| err422("aifina.pack.invalid_cel", format!("{path}: {e}")))?;
            cel_count += 1;
        } else if path.ends_with("account_determination.json") {
            let rules: Vec<AccountDeterminationRule> = serde_json::from_value(val)
                .map_err(|e| err422("aifina.pack.invalid_obyc", format!("{path}: {e}")))?;
            AccountDeterminationMatrix::compile(rules)
                .map_err(|e| err422("aifina.pack.invalid_obyc", format!("{path}: {e}")))?;
            obyc_count += 1;
        } else if path.ends_with("_cel.json")
            && let Some(arr) = val.as_array()
        {
            for item in arr {
                if let Some(expr) = item.get("cel_expr").and_then(Value::as_str) {
                    cel::Program::compile(expr)
                        .map_err(|e| err422("aifina.pack.invalid_cel", format!("{path}: {e}")))?;
                    cel_count += 1;
                }
            }
        }
    }

    if let Some(rules_bytes) = files.get("rules/rules.json") {
        let rules: Vec<Value> = serde_json::from_slice(rules_bytes)
            .map_err(|e| err422("aifina.pack.invalid_rules", e.to_string()))?;
        for r in &rules {
            if let Some(expr) = r.get("condition_cel").and_then(Value::as_str) {
                Predicate::compile(expr)
                    .map_err(|e| err422("aifina.pack.invalid_cel", e.to_string()))?;
                cel_count += 1;
            }
        }
    }

    for entry in WalkDir::new(pack_dir)
        .max_depth(4)
        .into_iter()
        .filter_entry(|e| e.file_name() != "target")
    {
        let e = entry.map_err(|err| err422("aifina.pack.walk_error", err.to_string()))?;
        if e.file_type().is_file() && e.path().extension().is_some_and(|ext| ext == "wasm") {
            let bytes = fs::read(e.path())
                .map_err(|err| err422("aifina.pack.read_error", err.to_string()))?;
            validate_wasm_zero_float(&bytes)?;
            wasm_count += 1;
        }
    }

    Ok((json_count, cel_count, obyc_count, wasm_count))
}

fn load_archive(
    atcp_dir: &Path,
    files: BTreeMap<String, Vec<u8>>,
) -> Result<Archive, ProblemDetails> {
    let manifest_path = atcp_dir.join("manifest.jcs.json");
    let manifest = if manifest_path.is_file() {
        fs::read(&manifest_path)
            .map_err(|e| err422("aifina.pack.missing_manifest", e.to_string()))?
    } else {
        let raw = fs::read(atcp_dir.join("manifest.json"))
            .map_err(|e| err422("aifina.pack.missing_manifest", e.to_string()))?;
        let val: Value = serde_json::from_slice(&raw)
            .map_err(|e| err422("aifina.pack.invalid_manifest", e.to_string()))?;
        canonicalize_jcs_bytes(&val)
            .map_err(|e| err422("aifina.pack.invalid_manifest", e.to_string()))?
    };
    Ok(Archive {
        bytes: Vec::new(),
        manifest,
        signature: Vec::new(),
        files,
        module: None,
    })
}

fn run_l2_golden(archive: &Archive) -> Result<bool, ProblemDetails> {
    let (_manifest, data) = archive.parse()?;
    let rules: BTreeMap<TaxId, _> = data
        .rules
        .into_iter()
        .map(|r| (TaxId::generate(), r))
        .collect();
    archive.golden(&rules, &|schema_name, xsd_str, xml_bytes| {
        let violations =
            validate_xml_against_xsd_libxml2(xml_bytes, xsd_str.as_bytes()).map_err(|e| {
                err422(
                    "aifina.pack.xsd_validation_failed",
                    format!("{schema_name}: {e}"),
                )
            })?;
        if !violations.is_empty() {
            return Err(err422(
                "aifina.pack.golden_xsd_violation",
                format!("{schema_name}: {} violation(s)", violations.len()),
            ));
        }
        Ok(())
    })?;
    Ok(true)
}

/// Executes `aifina pack build` 3-level pre-TUF gate and returns a canonical JCS report.
pub(crate) fn run(args: &[&str]) -> Result<Value, ProblemDetails> {
    let opts = parse_opts(args)?;
    let repo_root = resolve_repo_root(opts.root, &opts.iso)?;
    let pack_dir = repo_root.join("packs").join(&opts.iso);
    let atcp_dir = pack_dir.join("atcp");
    let files = collect_pack_files(&atcp_dir)?;
    if files.is_empty() {
        return Err(err422(
            "aifina.pack.empty",
            format!("no pack files found under {}", atcp_dir.display()),
        ));
    }

    let (json_files, cel_exprs, obyc_matrices, wasm_modules) =
        run_l1_static_checks(&pack_dir, &files)?;
    let archive = load_archive(&atcp_dir, files)?;
    let manifest: Manifest = serde_json::from_slice(&archive.manifest)
        .map_err(|e| err422("aifina.pack.invalid_manifest", e.to_string()))?;

    let golden_verified = if opts.verify_golden {
        run_l2_golden(&archive)?
    } else {
        false
    };
    let wit_contracts_checked = if opts.check_wit_semver {
        check_wit_semver_compat(&repo_root, &pack_dir)?
    } else {
        0
    };
    let typst_fixtures_compiled = check_typst_fixtures(&archive.files)?;
    let xsd_schemas_checked = check_xsd_schemas(&archive.files)?;
    let cas = emit_cas_manifest(&manifest, &archive.files, opts.out.as_deref())?;

    let report = json!({
        "pack": opts.iso,
        "packId": manifest.pack_id,
        "version": manifest.version.to_string(),
        "level1": {
            "jsonFiles": json_files,
            "celExpressions": cel_exprs,
            "obycMatrices": obyc_matrices,
            "wasmZeroFloatModules": wasm_modules,
        },
        "level2": {
            "goldenVerified": golden_verified,
            "minorUnitTolerance": 0,
        },
        "level3": {
            "witContractsChecked": wit_contracts_checked,
            "typstFixturesCompiled": typst_fixtures_compiled,
            "xsdSchemasChecked": xsd_schemas_checked,
            "cas": cas,
        },
        "manifestSha256": sha256_hex(&archive.manifest),
    });
    Ok(report)
}

#[cfg(test)]
#[path = "pack_build_tests.rs"]
mod tests;
