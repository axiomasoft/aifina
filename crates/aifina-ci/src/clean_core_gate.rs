//! Clean Core CI Gate: Core-to-Pack ban, `axioma-*` token ban, cross-store ban,
//! `TaxStorePort` boundary ban, and cross-crate `include_str!` ban.

use std::path::{Component, Path, PathBuf};

use regex::Regex;
use walkdir::WalkDir;

use crate::{CiError, read_utf8_file, relative_slash_path};

const PACK_EXCLUDED_CRATES: &[&str] = &[
    "aifina-server",
    "aifina-testkit",
    "aifina-api",
    "aifina-client-bridge",
    "aifina-store-sqlite",
];

const TAX_STORE_PORT_ALLOWLIST: &[&str] = &[
    "aifina-tax",
    "aifina-store-pg",
    "aifina-store-sqlite",
    "aifina-analytics",
    "aifina-docs",
    "aifina-migration",
    "aifina-ci",
];

const AXIOMA_BANNED_TOKENS_PATTERN: &str = r"(?i)\b(fns|knd|mchd|58n|54fz|63fz|402fz|rsbu|inn|snils|bik|usn|osno|kudir|pbu18|egais|diadoc|saby|proxyma|astral|kontur)\b";

/// Summary report emitted by [`run_clean_core_gate`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanCoreReport {
    /// Number of crate manifests checked for Core-to-Pack and Cross-Store rules.
    pub manifests_checked: usize,
    /// Number of `axioma-*` source files scanned for banned tokens and relative includes.
    pub axioma_files_checked: usize,
}

/// Runs all permanent Clean Core blocking rules against `repo_root`.
pub fn run_clean_core_gate(repo_root: &Path) -> Result<CleanCoreReport, CiError> {
    let mut violations = Vec::new();
    let crates_dir = repo_root.join("crates");
    if !crates_dir.is_dir() {
        return Err(CiError::Gate(format!(
            "missing crates directory at `{}`",
            crates_dir.display()
        )));
    }

    let token_re = Regex::new(AXIOMA_BANNED_TOKENS_PATTERN)
        .map_err(|e| CiError::Gate(format!("invalid clean-core token regex: {e}")))?;
    let include_re = Regex::new(r#"include_str!\(\s*"([^"]+)""#)
        .map_err(|e| CiError::Gate(format!("invalid include_str regex: {e}")))?;
    let tax_port_re = Regex::new(r"\bTaxStorePort\b")
        .map_err(|e| CiError::Gate(format!("invalid TaxStorePort regex: {e}")))?;

    let mut manifests_checked = 0usize;
    let mut axioma_files_checked = 0usize;

    let mut crate_dirs: Vec<PathBuf> = std::fs::read_dir(&crates_dir)
        .map_err(|e| CiError::Io {
            path: crates_dir.display().to_string(),
            source: e,
        })?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    crate_dirs.sort();

    for crate_dir in crate_dirs {
        let Some(crate_name) = crate_dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let manifest_path = crate_dir.join("Cargo.toml");
        if manifest_path.is_file() {
            manifests_checked += 1;
            check_manifest(repo_root, crate_name, &manifest_path, &mut violations)?;
        }

        let is_axioma = crate_name.starts_with("axioma-");
        let allows_tax_port = TAX_STORE_PORT_ALLOWLIST.contains(&crate_name);

        for entry in WalkDir::new(&crate_dir)
            .into_iter()
            .filter_entry(|e| !e.file_type().is_dir() || e.file_name() != "target")
        {
            let entry = entry.map_err(|e| CiError::Gate(format!("walkdir error: {e}")))?;
            if !entry.file_type().is_file() {
                continue;
            }
            let file = entry.path();
            if file.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let rel = relative_slash_path(repo_root, file)?;
            let text = read_utf8_file(file)?;

            if is_axioma {
                axioma_files_checked += 1;
                check_axioma_tokens(&rel, &text, &token_re, &mut violations);
                check_cross_crate_include(
                    &crate_dir,
                    file,
                    &rel,
                    &text,
                    &include_re,
                    &mut violations,
                );
            }
            if !allows_tax_port && tax_port_re.is_match(&text) {
                violations.push(format!(
                    "TaxStorePort imported outside allowlisted crates in `{rel}`"
                ));
            }
        }
    }

    if !violations.is_empty() {
        return Err(CiError::Gate(format!(
            "Clean Core gate failed with {} violation(s):\n{}",
            violations.len(),
            violations.join("\n")
        )));
    }

    Ok(CleanCoreReport {
        manifests_checked,
        axioma_files_checked,
    })
}

fn check_manifest(
    repo_root: &Path,
    crate_name: &str,
    manifest_path: &Path,
    violations: &mut Vec<String>,
) -> Result<(), CiError> {
    let rel = relative_slash_path(repo_root, manifest_path)?;
    let content = read_utf8_file(manifest_path)?;
    let check_pack = (crate_name.starts_with("axioma-") || crate_name.starts_with("aifina-"))
        && !PACK_EXCLUDED_CRATES.contains(&crate_name);

    if check_pack && (content.contains("packs/") || content.contains("aifina-pack-")) {
        violations.push(format!(
            "Core-to-Pack violation in `{rel}`: core crate `{crate_name}` must not depend on packs/*"
        ));
    }
    if crate_name == "aifina-store-sqlite" && content.contains("aifina-store-pg") {
        violations.push(format!(
            "Cross-Store violation in `{rel}`: aifina-store-sqlite must not depend on aifina-store-pg"
        ));
    }
    Ok(())
}

fn check_axioma_tokens(rel: &str, text: &str, token_re: &Regex, violations: &mut Vec<String>) {
    for (idx, line) in text.lines().enumerate() {
        // Known legacy discrepancy: `BankAccountRef::RuBikAcc { bik, .. }` from `aifina-parties`.
        if rel == "crates/axioma-banking/src/domain/mod.rs"
            && line.contains("Self::RuBikAcc { bik,")
        {
            continue;
        }
        if let Some(m) = token_re.find(line) {
            violations.push(format!(
                "Clean Core token `{}` banned in `{rel}:{}`",
                m.as_str(),
                idx + 1
            ));
        }
    }
}

fn check_cross_crate_include(
    crate_dir: &Path,
    file: &Path,
    rel: &str,
    text: &str,
    include_re: &Regex,
    violations: &mut Vec<String>,
) {
    let base = file.parent().unwrap_or(file);
    let norm_crate = normalize_lexical(crate_dir);
    for cap in include_re.captures_iter(text) {
        let Some(target) = cap.get(1).map(|m| m.as_str()) else {
            continue;
        };
        if !target.contains("..") {
            continue;
        }
        let resolved = normalize_lexical(&base.join(target));
        if !resolved.starts_with(&norm_crate) {
            violations.push(format!(
                "Cross-crate relative include_str!(\"{target}\") forbidden in `{rel}`"
            ));
        }
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::run_clean_core_gate;
    use std::path::PathBuf;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn temp_dir(prefix: &str) -> Result<PathBuf, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "aifina_clean_core_{prefix}_{}_{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(dir.join("crates")).map_err(|e| e.to_string())?;
        Ok(dir)
    }

    #[test]
    fn clean_core_gate_passes_on_workspace_and_rejects_violations() -> Result<(), String> {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .map_err(|e| e.to_string())?;
        let report = run_clean_core_gate(&repo_root).map_err(|e| e.to_string())?;
        assert!(report.manifests_checked > 0);
        assert!(report.axioma_files_checked > 0);

        let tmp = temp_dir("neg")?;
        let axioma_src = tmp.join("crates/axioma-sample/src");
        std::fs::create_dir_all(&axioma_src).map_err(|e| e.to_string())?;
        std::fs::write(
            tmp.join("crates/axioma-sample/Cargo.toml"),
            "[package]\nname = \"axioma-sample\"\n[dependencies]\naifina-pack-ru-wasm = { workspace = true }\n",
        )
        .map_err(|e| e.to_string())?;
        std::fs::write(
            axioma_src.join("lib.rs"),
            "use aifina_tax::ports::TaxStorePort;\nconst K: &str = include_str!(\"../../other/x.sql\");\npub fn fns() {}\n",
        )
        .map_err(|e| e.to_string())?;

        let err = run_clean_core_gate(&tmp)
            .err()
            .ok_or_else(|| "expected clean core gate failure".to_owned())?
            .to_string();
        let _ = std::fs::remove_dir_all(&tmp);

        assert!(err.contains("Core-to-Pack violation"));
        assert!(err.contains("Clean Core token `fns`"));
        assert!(err.contains("TaxStorePort imported outside allowlisted crates"));
        assert!(err.contains("Cross-crate relative include_str!"));
        Ok(())
    }

    #[test]
    fn zero_pii_negative_sanitized_db_error_and_redacted_never_leak() {
        use aifina_core::Redacted;
        use aifina_ports::{SanitizedDbError, strip_driver_detail_and_hint};

        let pg_detail_payload = "ERROR: duplicate key value violates unique constraint \"uq_party\"\n\
            DETAIL: Key (inn, snils, full_name)=(7707083893, 112-233-445 95, Ivanov Ivan) already exists.\n\
            HINT: Use ON CONFLICT.\n\
            CONTEXT: PL/pgSQL function inline_code_block line 4";
        let stripped = strip_driver_detail_and_hint(pg_detail_payload);
        for pii in [
            "7707083893",
            "112-233-445 95",
            "Ivanov Ivan",
            "DETAIL:",
            "HINT:",
            "CONTEXT:",
        ] {
            assert!(!stripped.contains(pii), "stripped leaked `{pii}`");
        }

        let err = SanitizedDbError::from_raw_parts(
            Some("23505"),
            Some("uq_party DETAIL: Key (snils)=(112-233-445 95) already exists."),
            Some("pty_party"),
            "INSERT INTO pty_party (snils, fio) VALUES ('112-233-445 95', 'Ivanov Ivan')",
        );
        let rendered = format!("{err} | {err:?} | {:?}", err.to_problem_details());
        for pii in ["112-233-445 95", "Ivanov Ivan", "DETAIL", "Key (snils)"] {
            assert!(!rendered.contains(pii), "SanitizedDbError leaked `{pii}`");
        }

        let secret_snils = Redacted::new("112-233-445 95".to_owned());
        let secret_iban = Redacted::new("AE070331234567890123456".to_owned());
        assert_eq!(format!("{secret_snils}"), "[REDACTED]");
        assert_eq!(format!("{secret_snils:?}"), "[REDACTED]");
        assert_eq!(format!("{secret_iban}"), "[REDACTED]");
        assert_eq!(format!("{secret_iban:?}"), "[REDACTED]");
    }
}
