//! Static Anti-Decay Analysis Engine (`L01..L17` + Country-Token Ban + Reuse First + Thin UI).
//!
//! All Rust files are parsed fail-closed via `syn::parse_file` + `syn::visit::Visit`
//! (zero regex-only shortcuts for structural Rust rules).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use regex::Regex;
use syn::spanned::Spanned;
use syn::visit::{self, Visit};
use syn::{
    Attribute, BinOp, Expr, Fields, File, FnArg, Item, ItemEnum, ItemFn, ItemImpl, ItemMod,
    ItemStruct, ItemType, ItemUse, Lit, Meta, PatType, ReturnType, Stmt, Type, UseTree, Visibility,
};
use walkdir::WalkDir;

use crate::corpus_and_writeset::check_workspace_dag_and_deny;
use crate::pooler_tx_lint::scan_file_for_pooler_tx;
use crate::{CiError, LintHit, read_utf8_file, relative_slash_path, sort_hits};

mod clients;
mod rust_file;
mod sql;
mod test_modules;

use clients::{
    scan_canary_cargo_toml, scan_dart_file, scan_package_json, scan_pubspec_yaml, scan_ts_file,
};
use rust_file::scan_rust_file;
pub use sql::run_ddl_parity_check;
use sql::scan_sql_file;

const REUSE_FIRST_BANNED_FILES: [&str; 5] = [
    "gost_verify.rs",
    "cades_enhancer.rs",
    "xsd_offline_validator.rs",
    "xlsx_zip64_stream.rs",
    "aifina-ffi/src/lib.rs",
];

const CORE_DOMAIN_CRATES: [&str; 12] = [
    "aifina-core",
    "aifina-ports",
    "aifina-authz",
    "aifina-org",
    "aifina-parties",
    "aifina-ledger",
    "aifina-tax",
    "aifina-stock",
    "aifina-assets",
    "aifina-treasury",
    "aifina-docs",
    "aifina-analytics",
];

const NON_CORE_DOMAIN_STRICT_CRATES: [&str; 9] = [
    "aifina-org",
    "aifina-parties",
    "aifina-ledger",
    "aifina-tax",
    "aifina-stock",
    "aifina-assets",
    "aifina-treasury",
    "aifina-docs",
    "aifina-analytics",
];

const PII_FIELD_NAMES: [&str; 8] = [
    "fio",
    "full_name",
    "snils",
    "passport",
    "passport_series",
    "passport_number",
    "inn_fl",
    "card_pan",
];

struct CompiledPatterns {
    country_latin: Regex,
    country_cyrillic: Regex,
    country_rates_and_kbk: Regex,
    kbk_20: Regex,
    mcp_forbidden_arg: Regex,
    dart_money_float: Regex,
    ts_money_number: Regex,
    ts_any: Regex,
    sql_autoincrement: Regex,
    sql_temporal_dml: Regex,
    sql_rounding_default: Regex,
    sql_create_table: Regex,
    sql_guard_select_downgrade: Regex,
}

impl CompiledPatterns {
    fn new() -> Result<Self, CiError> {
        let c = |pat: &str| {
            Regex::new(pat).map_err(|e| CiError::Gate(format!("invalid regex `{pat}`: {e}")))
        };
        Ok(Self {
            country_latin: c(
                r"(?i)\b(fns|knd|oktmo|kbk|usn|osno|ausn|psn|kudir|ens|ndfl|fsbu|pbu|ru|76\.av|68\.90)\b",
            )?,
            country_cyrillic: c(r"(?:ФНС|КНД|УСН|ОСНО|КУДиР|ЕНС|76\.АВ)")?,
            country_rates_and_kbk: c(r"(?:22/122|5/105|7/107|27093|2979000)")?,
            kbk_20: c(r"^\d{20}$")?,
            mcp_forbidden_arg: c(
                r"(^|_)(org|tenant|actor|subject|persona|rls|trusted|impersonat)(_|$)|(^|_)(company_id|account_id|tenant_account_id|role_id|active_role|on_behalf|placement_epoch|policy_epoch)(_|$)|^(orgId|tenantId|actorId|activeRoleId|subjectId|rlsContext|companyId|accountId|onBehalfOf)$",
            )?,
            dart_money_float: c(
                r"\b(?:double|num)\s+[A-Za-z0-9_]*(?:amount|price|minor|money|total|vat|tax|sum|balance)[A-Za-z0-9_]*\b",
            )?,
            ts_money_number: c(
                r"\b[A-Za-z0-9_]*(?:amount|price|minor|money|total|vat|tax|sum|balance)[A-Za-z0-9_]*\s*:\s*number\b",
            )?,
            ts_any: c(r"(?::\s*any\b|\bas\s+any\b)")?,
            sql_autoincrement: c(r"(?i)\bAUTOINCREMENT\b")?,
            sql_temporal_dml: c(
                r"(?i)^\s*(?:UPDATE|DELETE\s+FROM)\s+(?:public\.)?(?:fin_journal_entry|fin_journal_line|fin_posting_group|tax_ledger_entry|sys_audit_[a-z0-9_]+)\b",
            )?,
            sql_rounding_default: c(r"(?i)\brounding_mode\b[^,\n;]*\bDEFAULT\b")?,
            sql_create_table: c(
                r"(?i)\bCREATE\s+TABLE\s+(?:IF\s+NOT\s+EXISTS\s+)?(?:([a-z_][a-z0-9_]*)\.)?([a-z_][a-z0-9_]*)\b",
            )?,
            sql_guard_select_downgrade: c(
                r"(?i)\bCREATE\s+POLICY\s+axg_guard_scope\b[^;]*\bFOR\s+(?:SELECT|INSERT|UPDATE|DELETE)\b",
            )?,
        })
    }
}

/// Runs the full Anti-Decay CI linter (`L01..L17` + `T13`) over `scan_root`.
/// When `scan_root` is the repository root (contains `crates/aifina-rs/Cargo.toml`), also runs
/// workspace DAG + `deny.toml` (`L09`) and skips `tools/ci_canary_fixtures/`.
pub fn lint_path(scan_root: &Path) -> Result<Vec<LintHit>, CiError> {
    let patterns = CompiledPatterns::new()?;
    let mut hits = Vec::new();
    let is_repo_root = scan_root.join("crates/aifina-rs/Cargo.toml").is_file();
    let scanning_canary = scan_root
        .components()
        .any(|c| c.as_os_str() == "ci_canary_fixtures");

    if is_repo_root {
        let ws_hits = check_workspace_dag_and_deny(&scan_root.join("crates/aifina-rs"))?;
        hits.extend(ws_hits);
    }

    let mut files: Vec<PathBuf> = Vec::new();
    for entry in WalkDir::new(scan_root).into_iter().filter_entry(|entry| {
        !entry.file_type().is_dir()
            || !matches!(
                entry.file_name().to_str(),
                Some("target" | ".git" | ".dart_tool" | "build" | "node_modules" | "dist")
            )
    }) {
        let entry = entry.map_err(|e| CiError::Gate(format!("walkdir error: {e}")))?;
        if entry.file_type().is_dir() {
            continue;
        }
        let path = entry.path();
        let s = path.to_string_lossy().replace('\\', "/");
        if !scanning_canary
            && (s.contains("/tools/ci_canary_fixtures/") || s.contains("/crates/aifina-ci/"))
        {
            continue;
        }
        if is_repo_root
            && !(s.contains("/crates/aifina-rs/crates/")
                || s.contains("/apps/aifina-client/")
                || s.contains("/apps/aifina-web/")
                || s.contains("/packs/")
                || s.contains("/configs/")
                || s.contains("/plan/examples/migrations/"))
        {
            continue;
        }
        files.push(path.to_path_buf());
    }
    files.sort();
    let cfg_test_files = test_modules::cfg_test_module_files(&files)?;

    for path in files {
        let rel = relative_slash_path(scan_root, &path)?;
        if rel == "expected_canary_hits.json" {
            continue;
        }
        // Pooler Tx Lint (`T13`) for `.sql` and `.rs`
        scan_file_for_pooler_tx(scan_root, &path, &mut hits)?;

        // Banned Reuse-First filename check (`L17`)
        for banned in REUSE_FIRST_BANNED_FILES {
            if rel.ends_with(banned) {
                hits.push(LintHit {
                    line: 1,
                    relative_file: rel.clone(),
                    rule_code: "L17".to_owned(),
                    message: format!("banned hand-rolled wheel file `{banned}` detected"),
                });
            }
        }

        // Flutter Web banned file check (`L12`)
        if let Some(fname) = path.file_name().and_then(|n| n.to_str())
            && (fname == "main_web.dart"
                || fname == "flutter_bootstrap.js"
                || fname.ends_with(".dart.js")
                || fname.contains("skwasm"))
        {
            hits.push(LintHit {
                line: 1,
                relative_file: rel.clone(),
                rule_code: "L12".to_owned(),
                message: format!("forbidden Flutter Web artifact `{fname}`"),
            });
            continue;
        }

        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        match ext {
            "rs" => {
                let cfg_test = cfg_test_files.contains(&path);
                scan_rust_file(&rel, &path, &patterns, scanning_canary, cfg_test, &mut hits)?;
            }
            "sql" => scan_sql_file(&rel, &path, &patterns, &mut hits)?,
            "dart" => scan_dart_file(&rel, &path, &patterns, &mut hits)?,
            "ts" | "tsx" => scan_ts_file(&rel, &path, &patterns, &mut hits)?,
            "yaml" if rel.ends_with("pubspec.yaml") => scan_pubspec_yaml(&rel, &path, &mut hits)?,
            "json" if rel.ends_with("package.json") => scan_package_json(&rel, &path, &mut hits)?,
            "toml" if rel.ends_with("Cargo.toml") && scanning_canary => {
                scan_canary_cargo_toml(&rel, &path, &mut hits)?;
            }
            _ => {}
        }
    }

    sort_hits(&mut hits);
    Ok(hits)
}
