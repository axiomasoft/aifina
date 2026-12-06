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
    Attribute, BinOp, Expr, Fields, File, FnArg, Ident, Item, ItemEnum, ItemFn, ItemImpl, ItemMod,
    ItemStruct, ItemType, ItemUse, Lit, Meta, PatType, ReturnType, Stmt, Type, UseTree, Visibility,
};
use walkdir::WalkDir;

use crate::corpus_and_writeset::check_workspace_dag_and_deny;
use crate::pooler_tx_lint::scan_file_for_pooler_tx;
use crate::{CiError, LintHit, read_utf8_file, relative_slash_path, sort_hits};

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
    for entry in WalkDir::new(scan_root).into_iter() {
        let entry = entry.map_err(|e| CiError::Gate(format!("walkdir error: {e}")))?;
        if entry.file_type().is_dir() {
            continue;
        }
        let path = entry.path();
        let s = path.to_string_lossy().replace('\\', "/");
        if s.contains("/target/")
            || s.contains("/.git/")
            || s.contains("/.dart_tool/")
            || s.contains("/build/")
            || s.contains("/node_modules/")
            || s.contains("/dist/")
        {
            continue;
        }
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
            "rs" => scan_rust_file(&rel, &path, &patterns, scanning_canary, &mut hits)?,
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

#[derive(Clone, Copy)]
struct RustFileContext {
    is_bindgen: bool,
    is_xlsx_adapter: bool,
    is_test_file: bool,
    is_domain_core: bool,
    is_strict_domain: bool,
    is_tax_or_country_banned: bool,
    is_api_or_bridge: bool,
    is_store_crate: bool,
    is_analytics_crate: bool,
    is_wasm_host: bool,
    is_studio: bool,
    is_canary: bool,
}

impl RustFileContext {
    fn from_rel(rel: &str, scanning_canary: bool) -> Self {
        let lower = rel.to_ascii_lowercase();
        let is_canary = scanning_canary;
        let is_bindgen = lower.contains("aifina-libsqlite3-sys") && lower.contains("bindgen");
        let is_xlsx_adapter = lower.ends_with("aifina-render/src/xlsx_writer.rs");
        let is_test_file = !is_canary && (lower.contains("/tests/") || lower.ends_with("_test.rs"));
        let is_domain_core = CORE_DOMAIN_CRATES.iter().any(|c| lower.contains(c))
            || lower.starts_with("packs/")
            || lower.starts_with("configs/");
        let is_strict_domain = NON_CORE_DOMAIN_STRICT_CRATES
            .iter()
            .any(|c| lower.contains(c));
        let is_tax_or_country_banned = (lower.contains("aifina-tax/src/")
            || NON_CORE_DOMAIN_STRICT_CRATES
                .iter()
                .any(|c| lower.contains(c))
            || (is_canary && (lower.contains("country_token") || lower.contains("l03"))))
            && !lower.starts_with("packs/");
        let is_api_or_bridge = lower.contains("aifina-api/src/")
            || lower.contains("aifina-client-bridge/src/")
            || (is_canary
                && (lower.contains("l05") || lower.contains("l10") || lower.contains("l13")));
        let is_store_crate = lower.contains("aifina-store-pg")
            || lower.contains("aifina-store-sqlite")
            || lower.contains("aifina-libsqlite3-sys")
            || lower.contains("aifina-schema-gen")
            || lower.contains("aifina-vopr")
            || lower.contains("aifina-launcher/src/slot_ab_coordinator.rs")
            || lower.contains("aifina-client-bridge/src/core.rs");
        let is_analytics_crate = lower.contains("aifina-analytics") || is_store_crate;
        let is_wasm_host =
            lower.contains("aifina-wasm-host") || (is_canary && lower.contains("l17"));
        let is_studio = lower.contains("aifina-studio") || (is_canary && lower.contains("l07"));

        Self {
            is_bindgen,
            is_xlsx_adapter,
            is_test_file,
            is_domain_core,
            is_strict_domain,
            is_tax_or_country_banned,
            is_api_or_bridge,
            is_store_crate,
            is_analytics_crate,
            is_wasm_host,
            is_studio,
            is_canary,
        }
    }
}

fn scan_rust_file(
    rel: &str,
    path: &Path,
    patterns: &CompiledPatterns,
    scanning_canary: bool,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    // Fail-closed Rust AST parsing via `syn::parse_file`.
    let parsed: File = syn::parse_file(&content).map_err(|e| CiError::AstParse {
        path: rel.to_owned(),
        detail: e.to_string(),
    })?;

    let ctx = RustFileContext::from_rel(rel, scanning_canary);

    // L17 Reuse First Guard (> 250 non-empty LOC low-level infra without ADR or approved crate)
    check_reuse_first_loc(rel, &content, &parsed, ctx, hits);

    let mut visitor = RustAstVisitor {
        rel,
        ctx,
        patterns,
        hits,
        in_test_item: ctx.is_test_file,
        in_loop_depth: 0,
        fn_has_allocation: false,
        fn_uses_untrusted_data: false,
        fn_has_spotlighting_or_bounds: false,
        fn_untrusted_call_line: None,
        in_mcp_context: false,
    };
    visitor.visit_file(&parsed);
    Ok(())
}

fn check_reuse_first_loc(
    rel: &str,
    content: &str,
    parsed: &File,
    ctx: RustFileContext,
    hits: &mut Vec<LintHit>,
) {
    if ctx.is_bindgen || ctx.is_test_file || rel.ends_with("/build.rs") {
        return;
    }
    let non_empty_lines = content.lines().filter(|l| !l.trim().is_empty()).count();
    if non_empty_lines <= 250 {
        return;
    }

    let lower_rel = rel.to_ascii_lowercase();
    if lower_rel.contains("aifina-parser-sandbox") {
        return;
    }
    let is_low_level_infra_file = lower_rel.contains("crypto")
        || lower_rel.contains("cades")
        || lower_rel.contains("xsd")
        || lower_rel.contains("xml")
        || lower_rel.contains("xlsx")
        || lower_rel.contains("zip")
        || lower_rel.contains("pdf")
        || lower_rel.contains("reuse_first");
    if !is_low_level_infra_file {
        return;
    }

    let has_adr_ref = content.contains("ADR-")
        || content.contains("specs/v2/")
        || content.contains("00-ARCHITECTURE-OVERRIDE");
    let uses_approved_crate = has_approved_infra_use(parsed);

    if !has_adr_ref && !uses_approved_crate {
        hits.push(LintHit {
            line: 1,
            relative_file: rel.to_owned(),
            rule_code: "L17".to_owned(),
            message: format!(
                "Reuse First violation: low-level infra module has {non_empty_lines} LOC (> 250) without ADR reference or approved Reuse-First crate"
            ),
        });
    }
}

fn has_approved_infra_use(parsed: &File) -> bool {
    const APPROVED_ROOTS: [&str; 12] = [
        "rust_xlsxwriter",
        "calamine",
        "typst",
        "typst_pdf",
        "lopdf",
        "quick_xml",
        "uppsala",
        "cryptoki",
        "cms",
        "x509_cert",
        "streebog",
        "rmcp",
    ];
    for item in &parsed.items {
        if let Item::Use(u) = item
            && let UseTree::Path(p) = &u.tree
            && APPROVED_ROOTS.contains(&p.ident.to_string().as_str())
        {
            return true;
        }
    }
    false
}

struct RustAstVisitor<'a> {
    rel: &'a str,
    ctx: RustFileContext,
    patterns: &'a CompiledPatterns,
    hits: &'a mut Vec<LintHit>,
    in_test_item: bool,
    in_loop_depth: usize,
    fn_has_allocation: bool,
    fn_uses_untrusted_data: bool,
    fn_has_spotlighting_or_bounds: bool,
    fn_untrusted_call_line: Option<u32>,
    in_mcp_context: bool,
}

impl<'a> RustAstVisitor<'a> {
    fn push(&mut self, line: usize, rule_code: &str, message: impl Into<String>) {
        self.hits.push(LintHit {
            line: u32::try_from(line).unwrap_or(1).max(1),
            relative_file: self.rel.to_owned(),
            rule_code: rule_code.to_owned(),
            message: message.into(),
        });
    }

    fn check_country_tokens_in_text(&mut self, line: usize, text: &str, check_words: bool) {
        if self.ctx.is_tax_or_country_banned {
            if check_words && self.patterns.country_latin.is_match(text) {
                self.push(
                    line,
                    "L03",
                    format!("country/tax token `{text}` forbidden in universal core / aifina-tax"),
                );
                return;
            }
            if self.patterns.country_cyrillic.is_match(text) {
                self.push(
                    line,
                    "L03",
                    format!("Cyrillic statutory token `{text}` forbidden outside packs/ru"),
                );
                return;
            }
        }
        if (self.ctx.is_tax_or_country_banned || self.ctx.is_domain_core)
            && (self.patterns.country_rates_and_kbk.is_match(text)
                || self.patterns.kbk_20.is_match(text.trim()))
        {
            self.push(
                line,
                "L03",
                format!("hardcoded statutory rate/KBK `{text}` forbidden outside packs/<iso>"),
            );
        }
    }

    fn check_type_for_violations(&mut self, ty: &Type, check_public_value: bool) {
        match ty {
            Type::Path(tp) => {
                let path_str = path_to_string(&tp.path);
                let last_seg = tp
                    .path
                    .segments
                    .last()
                    .map(|s| s.ident.to_string())
                    .unwrap_or_default();
                let line = tp.path.span().start().line;

                // L01: No f32 / f64 in Rust domain / API / bridge / packs / canary
                if !self.in_test_item
                    && !self.ctx.is_bindgen
                    && !self.ctx.is_xlsx_adapter
                    && (last_seg == "f32" || last_seg == "f64")
                {
                    self.push(
                        line,
                        "L01",
                        format!("floating-point type `{last_seg}` forbidden by Zero-Float law"),
                    );
                }

                // L10: No untyped serde_json::Value in public domain signatures
                if check_public_value
                    && (self.ctx.is_strict_domain
                        || (self.ctx.is_canary && self.rel.contains("l10")))
                    && (path_str == "serde_json::Value" || path_str == "Value")
                {
                    self.push(
                        line,
                        "L10",
                        "untyped `serde_json::Value` forbidden in public domain signature",
                    );
                }

                // Recurse into generic arguments
                for seg in &tp.path.segments {
                    if let syn::PathArguments::AngleBracketed(ab) = &seg.arguments {
                        for arg in &ab.args {
                            if let syn::GenericArgument::Type(inner_ty) = arg {
                                self.check_type_for_violations(inner_ty, check_public_value);
                            }
                        }
                    }
                }
            }
            Type::Reference(r) => self.check_type_for_violations(&r.elem, check_public_value),
            Type::Slice(s) => self.check_type_for_violations(&s.elem, check_public_value),
            Type::Array(a) => self.check_type_for_violations(&a.elem, check_public_value),
            Type::Tuple(t) => {
                for elem in &t.elems {
                    self.check_type_for_violations(elem, check_public_value);
                }
            }
            Type::Ptr(p) => self.check_type_for_violations(&p.elem, check_public_value),
            _ => {}
        }
    }
}

impl<'ast> Visit<'ast> for RustAstVisitor<'_> {
    fn visit_attribute(&mut self, _attr: &'ast Attribute) {
        // Skip #[doc = "..."] and other attribute token trees so doc comments are not
        // misclassified as executable string literals; attributes are inspected directly
        // via `node.attrs` on items.
    }

    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        let was_test = self.in_test_item;
        if has_cfg_test(&node.attrs) {
            self.in_test_item = true;
        }
        visit::visit_item_mod(self, node);
        self.in_test_item = was_test;
    }

    fn visit_item_use(&mut self, node: &'ast ItemUse) {
        let line = node.span().start().line;
        let tree_str = use_tree_to_string(&node.tree);

        // L08: Raw SQL outside stores
        if !self.in_test_item
            && !self.ctx.is_store_crate
            && (tree_str == "sqlx"
                || tree_str.starts_with("sqlx::")
                || tree_str == "rusqlite"
                || tree_str.starts_with("rusqlite::"))
        {
            self.push(
                line,
                "L08",
                format!("raw SQL client `{tree_str}` forbidden outside aifina-store-*"),
            );
        }

        // L09: Banned crates in imports
        for banned in [
            "chrono",
            "duckdb",
            "gost3410",
            "sea_orm",
            "rquickjs",
            "cel_interpreter",
            "serde_yaml",
            "serde_yml",
        ] {
            if tree_str == banned || tree_str.starts_with(&format!("{banned}::")) {
                self.push(line, "L09", format!("import of banned crate `{banned}`"));
            }
        }

        // L10: Banned serde_jcs 0.1
        if tree_str == "serde_jcs" || tree_str.starts_with("serde_jcs::") {
            self.push(
                line,
                "L10",
                "`serde_jcs` is banned; use `aifina_core::canonicalize_jcs_*`",
            );
        }

        // L06: DuckDB forbidden on M1
        if !self.in_test_item && (tree_str == "duckdb" || tree_str.starts_with("duckdb::")) {
            self.push(
                line,
                "L06",
                "`duckdb` is forbidden on M1; use SemanticQuery",
            );
        }

        // L17: WASI Preview 1 forbidden
        if self.ctx.is_wasm_host && (tree_str.contains("preview1") || tree_str.contains("wasi_p1"))
        {
            self.push(
                line,
                "L17",
                "WASI Preview 0/1 forbidden; use WASI 0.2 (`p2`) only",
            );
        }

        visit::visit_item_use(self, node);
    }

    fn visit_item_struct(&mut self, node: &'ast ItemStruct) {
        let line = node.ident.span().start().line;
        let name = node.ident.to_string();
        let is_pub = matches!(node.vis, Visibility::Public(_));

        if self.ctx.is_tax_or_country_banned {
            self.check_country_tokens_in_text(line, &name, true);
        }

        // L02: RoundingMode must NOT derive Default
        if name == "RoundingMode" && has_derive_named(&node.attrs, "Default") {
            self.push(
                line,
                "L02",
                "`RoundingMode` must NOT derive `Default`; every rule must specify explicit RoundingMode",
            );
        }

        let is_ledger_or_audit_struct = name.starts_with("Fin")
            || name.starts_with("Tax")
            || name.starts_with("SysAudit")
            || name.starts_with("Agt")
            || name.starts_with("Imp")
            || (self.ctx.is_canary && self.rel.contains("l16"));

        if let Fields::Named(fields) = &node.fields {
            for field in &fields.named {
                let f_line = field.span().start().line;
                if let Some(ident) = &field.ident {
                    let fname = ident.to_string();
                    if is_ledger_or_audit_struct && PII_FIELD_NAMES.contains(&fname.as_str()) {
                        self.push(
                            f_line,
                            "L16",
                            format!("PII field `{fname}` forbidden in `{name}` ledger/audit/staging struct"),
                        );
                    }
                    if self.ctx.is_tax_or_country_banned {
                        self.check_country_tokens_in_text(f_line, &fname, true);
                    }
                }
                self.check_type_for_violations(&field.ty, is_pub);
            }
        } else if let Fields::Unnamed(fields) = &node.fields {
            for field in &fields.unnamed {
                self.check_type_for_violations(&field.ty, is_pub);
            }
        }
        visit::visit_item_struct(self, node);
    }

    fn visit_item_enum(&mut self, node: &'ast ItemEnum) {
        let line = node.ident.span().start().line;
        let name = node.ident.to_string();
        let is_pub = matches!(node.vis, Visibility::Public(_));

        if name == "RoundingMode" && has_derive_named(&node.attrs, "Default") {
            self.push(
                line,
                "L02",
                "`RoundingMode` must NOT derive `Default`; every rule must specify explicit RoundingMode",
            );
        }
        if self.ctx.is_tax_or_country_banned {
            self.check_country_tokens_in_text(line, &name, true);
        }
        for variant in &node.variants {
            match &variant.fields {
                Fields::Named(f) => {
                    for field in &f.named {
                        self.check_type_for_violations(&field.ty, is_pub);
                    }
                }
                Fields::Unnamed(f) => {
                    for field in &f.unnamed {
                        self.check_type_for_violations(&field.ty, is_pub);
                    }
                }
                Fields::Unit => {}
            }
        }
        visit::visit_item_enum(self, node);
    }

    fn visit_item_impl(&mut self, node: &'ast ItemImpl) {
        if let Some((_, trait_path, _)) = &node.trait_ {
            let trait_name = path_to_string(trait_path);
            let self_ty = type_to_string(&node.self_ty);
            if (trait_name == "Default" || trait_name.ends_with("::Default"))
                && (self_ty == "RoundingMode" || self_ty.ends_with("::RoundingMode"))
            {
                self.push(
                    node.span().start().line,
                    "L02",
                    "`impl Default for RoundingMode` is forbidden; require explicit RoundingMode",
                );
            }
        }
        visit::visit_item_impl(self, node);
    }

    fn visit_item_type(&mut self, node: &'ast ItemType) {
        let is_pub = matches!(node.vis, Visibility::Public(_));
        self.check_type_for_violations(&node.ty, is_pub);
        visit::visit_item_type(self, node);
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        let was_test = self.in_test_item;
        if has_cfg_test(&node.attrs) || has_test_attr(&node.attrs) {
            self.in_test_item = true;
        }
        if !self.in_test_item
            && (self.ctx.is_domain_core || self.ctx.is_canary)
            && has_allow_unsafe_attr(&node.attrs)
        {
            self.push(
                node.span().start().line,
                "L09",
                "#[allow(unsafe_code)] is forbidden in domain crates",
            );
        }

        let is_pub = matches!(node.vis, Visibility::Public(_));
        let fn_name = node.sig.ident.to_string();
        let fn_line = node.sig.ident.span().start().line;
        if self.ctx.is_tax_or_country_banned {
            self.check_country_tokens_in_text(fn_line, &fn_name, true);
        }

        let was_mcp = self.in_mcp_context;
        if fn_name.contains("mcp")
            || fn_name.contains("tool_schema")
            || fn_name.contains("input_schema")
        {
            self.in_mcp_context = true;
        }

        let prev_has_alloc = self.fn_has_allocation;
        let prev_uses_untrusted = self.fn_uses_untrusted_data;
        let prev_has_spotlight = self.fn_has_spotlighting_or_bounds;
        let prev_untrusted_call_line = self.fn_untrusted_call_line;

        let body_text = quote_like_body_check(node);
        self.fn_has_allocation = body_text.has_alloc;
        self.fn_uses_untrusted_data = false;
        self.fn_has_spotlighting_or_bounds = false;
        self.fn_untrusted_call_line = None;

        for input in &node.sig.inputs {
            if let FnArg::Typed(PatType { ty, .. }) = input {
                self.check_type_for_violations(ty, is_pub);
                let ty_s = type_to_string(ty);
                if ty_s.contains("UntrustedData") {
                    self.fn_uses_untrusted_data = true;
                }
            }
        }
        if let ReturnType::Type(_, ty) = &node.sig.output {
            self.check_type_for_violations(ty, is_pub);
        }

        visit::visit_item_fn(self, node);

        if !self.in_test_item
            && self.fn_uses_untrusted_data
            && !self.fn_has_spotlighting_or_bounds
            && let Some(call_line) = self.fn_untrusted_call_line
        {
            self.push(
                usize::try_from(call_line).unwrap_or(fn_line),
                "L14",
                "UntrustedData passed to prompt/tool execution without SpotlightingEncoder or FrozenPlanBounds",
            );
        }

        self.fn_has_allocation = prev_has_alloc;
        self.fn_uses_untrusted_data = prev_uses_untrusted;
        self.fn_has_spotlighting_or_bounds = prev_has_spotlight;
        self.fn_untrusted_call_line = prev_untrusted_call_line;
        self.in_mcp_context = was_mcp;
        self.in_test_item = was_test;
    }

    fn visit_stmt(&mut self, stmt: &'ast Stmt) {
        if let Stmt::Local(local) = stmt
            && let syn::Pat::Type(pt) = &local.pat
        {
            self.check_type_for_violations(&pt.ty, false);
            if type_to_string(&pt.ty).contains("UntrustedData") {
                self.fn_uses_untrusted_data = true;
            }
        }
        visit::visit_stmt(self, stmt);
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::Unsafe(u) if !self.in_test_item && !self.ctx.is_bindgen => {
                if self.ctx.is_domain_core || self.ctx.is_canary {
                    self.push(
                        u.unsafe_token.span().start().line,
                        "L09",
                        "unsafe block forbidden in domain crates (`unsafe_code = \"forbid\"`)",
                    );
                }
            }
            Expr::ForLoop(_) | Expr::While(_) | Expr::Loop(_) => {
                self.in_loop_depth += 1;
                visit::visit_expr(self, expr);
                self.in_loop_depth = self.in_loop_depth.saturating_sub(1);
                return;
            }
            Expr::Lit(el) => {
                let line = el.lit.span().start().line;
                match &el.lit {
                    Lit::Float(lf) if !self.in_test_item && !self.ctx.is_bindgen => {
                        self.push(
                            line,
                            "L01",
                            format!("float literal `{}` forbidden by Zero-Float law", lf.token()),
                        );
                    }
                    Lit::Str(ls) => {
                        let s = ls.value();
                        if !self.in_test_item {
                            self.check_country_tokens_in_text(line, &s, true);
                        }
                        if !self.in_test_item && self.patterns.sql_autoincrement.is_match(&s) {
                            self.push(
                                line,
                                "L04",
                                "AUTOINCREMENT forbidden in SQL; use PrefixedUlid",
                            );
                        }
                        if !self.in_test_item && self.patterns.sql_temporal_dml.is_match(&s) {
                            self.push(
                                line,
                                "L04",
                                "direct UPDATE/DELETE on WORM/temporal ledger table forbidden",
                            );
                        }
                        if !self.in_test_item
                            && !self.ctx.is_analytics_crate
                            && (self.ctx.is_domain_core
                                || self.ctx.is_api_or_bridge
                                || (self.ctx.is_canary && self.rel.contains("l06")))
                        {
                            let up = s.to_ascii_uppercase();
                            if up.contains("SELECT ")
                                && (up.contains("FIN_JOURNAL_") || up.contains("TAX_LEDGER_"))
                                && (up.contains("SUM(")
                                    || up.contains("GROUP BY")
                                    || up.contains("ROLLUP")
                                    || up.contains("CUBE"))
                            {
                                self.push(
                                    line,
                                    "L06",
                                    "direct analytical aggregation over journal/ledger tables forbidden outside SemanticQuery",
                                );
                            }
                        }
                        if !self.in_test_item
                            && self.in_mcp_context
                            && self.patterns.mcp_forbidden_arg.is_match(&s)
                        {
                            self.push(
                                line,
                                "L13",
                                format!("forbidden context argument `{s}` in MCP inputSchema"),
                            );
                        }
                    }
                    Lit::Int(li) if !self.in_test_item => {
                        let digits = li.base10_digits();
                        if (self.ctx.is_tax_or_country_banned || self.ctx.is_domain_core)
                            && (digits == "27093"
                                || digits == "2979000"
                                || self.patterns.kbk_20.is_match(digits))
                        {
                            self.push(
                                line,
                                "L03",
                                format!(
                                    "hardcoded tax literal `{digits}` forbidden outside packs/<iso>"
                                ),
                            );
                        }
                    }
                    _ => {}
                }
            }
            Expr::Cast(cast)
                if !self.in_test_item && !self.ctx.is_bindgen && !self.ctx.is_xlsx_adapter =>
            {
                let ty_s = type_to_string(&cast.ty);
                if ty_s == "f32" || ty_s == "f64" {
                    self.push(
                        cast.ty.span().start().line,
                        "L01",
                        format!("float cast `as {ty_s}` forbidden by Zero-Float law"),
                    );
                }
            }
            Expr::Binary(bin) if !self.in_test_item && matches!(bin.op, BinOp::Div(_)) => {
                let lhs_s = expr_to_compact_text(&bin.left);
                if (lhs_s.contains("money") || lhs_s.contains("Money") || lhs_s.contains("minor"))
                    && !self.rel.ends_with("aifina-core/src/money.rs")
                    && !self.rel.ends_with("aifina-render/src/xlsx_writer.rs")
                {
                    self.push(
                        bin.op.span().start().line,
                        "L02",
                        "direct integer division on monetary minor units forbidden; use MoneyAllocation / apply_rational_rate with explicit RoundingMode",
                    );
                }
            }
            Expr::Call(call) => {
                let line = call.func.span().start().line;
                let callee = expr_to_compact_text(&call.func);

                if !self.in_test_item
                    && callee.contains("div_rounded_i128")
                    && self.in_loop_depth > 0
                    && !self.fn_has_allocation
                {
                    self.push(
                        line,
                        "L02",
                        "div_rounded_i128 called inside loop without MoneyAllocation (Largest-Remainder)",
                    );
                }

                if !self.in_test_item
                    && !self.ctx.is_store_crate
                    && (callee.starts_with("sqlx::") || callee.starts_with("rusqlite::"))
                {
                    self.push(
                        line,
                        "L08",
                        format!("raw SQL call `{callee}` forbidden outside aifina-store-*"),
                    );
                }

                if !self.in_test_item
                    && self.ctx.is_api_or_bridge
                    && (callee.contains("Pdp::can")
                        || callee.contains("store_pg::insert")
                        || callee.contains("store_pg::write")
                        || callee.contains("store_sqlite::insert"))
                {
                    self.push(
                        line,
                        "L05",
                        format!("write/PDP call `{callee}` bypasses CommandBus"),
                    );
                }

                if !self.in_test_item
                    && (self.ctx.is_domain_core || self.ctx.is_api_or_bridge)
                    && (callee == "serde_json::to_string"
                        || callee == "serde_json::to_string_pretty"
                        || callee == "serde_json::to_vec")
                {
                    self.push(
                        line,
                        "L10",
                        format!("non-canonical `{callee}` forbidden on wire/domain seam; use RFC 8785 JCS"),
                    );
                }

                if callee.contains("SpotlightingEncoder") || callee.contains("FrozenPlanBounds") {
                    self.fn_has_spotlighting_or_bounds = true;
                }
                if callee.contains("send_to_llm")
                    || callee.contains("build_prompt")
                    || callee.contains("execute_prompt")
                    || callee.contains("invoke_mcp_tool")
                {
                    self.fn_untrusted_call_line = Some(u32::try_from(line).unwrap_or(1));
                }

                if self.ctx.is_wasm_host && callee.contains("wasi_p1") {
                    self.push(
                        line,
                        "L17",
                        "WASI preview 1 is forbidden; use WASI 0.2 (`p2`)",
                    );
                }
            }
            Expr::MethodCall(mc) => {
                let line = mc.method.span().start().line;
                let method = mc.method.to_string();
                let recv = expr_to_compact_text(&mc.receiver);

                if method == "map" {
                    self.in_loop_depth += 1;
                    visit::visit_expr_method_call(self, mc);
                    self.in_loop_depth = self.in_loop_depth.saturating_sub(1);
                    return;
                }
                if !self.in_test_item
                    && method == "can"
                    && recv.to_ascii_lowercase().contains("pdp")
                    && self.ctx.is_api_or_bridge
                {
                    self.push(
                        line,
                        "L05",
                        "direct `pdp.can(...)` check in API/bridge bypasses CommandBus PEP",
                    );
                }
                if method.contains("spotlight") || method.contains("freeze_bounds") {
                    self.fn_has_spotlighting_or_bounds = true;
                }
                if method == "send_to_llm" || method == "execute_prompt" || method == "build_prompt"
                {
                    self.fn_untrusted_call_line = Some(u32::try_from(line).unwrap_or(1));
                }
                if self.ctx.is_wasm_host {
                    if method == "cranelift_nan_canonicalization"
                        && expr_is_bool_lit(&mc.args, false)
                    {
                        self.push(
                            line,
                            "L17",
                            "cranelift_nan_canonicalization(false) is forbidden",
                        );
                    }
                    if method == "wasm_relaxed_simd" && expr_is_bool_lit(&mc.args, true) {
                        self.push(line, "L17", "wasm_relaxed_simd(true) is forbidden");
                    }
                }
            }
            Expr::Struct(es) => {
                let name = path_to_string(&es.path);
                let line = es.path.span().start().line;
                if name.contains("StudioBudget")
                    || name.contains("UiBudget")
                    || (self.ctx.is_studio && name.contains("FormLayout"))
                {
                    for f in &es.fields {
                        let fname = member_to_string(&f.member);
                        if let Expr::Lit(el) = &f.expr
                            && let Lit::Int(li) = &el.lit
                            && let Ok(val) = li.base10_parse::<u64>()
                        {
                            if (fname == "sections" || fname == "section_count") && val > 9 {
                                self.push(f.span().start().line, "L07", format!("Managed Form section count {val} exceeds AXF v1 budget (<= 9)"));
                            }
                            if fname == "nesting_depth" && val > 2 {
                                self.push(
                                    f.span().start().line,
                                    "L07",
                                    format!(
                                        "Managed Form nesting depth {val} exceeds budget (<= 2)"
                                    ),
                                );
                            }
                            if fname == "primary_actions" && val > 1 {
                                self.push(
                                    f.span().start().line,
                                    "L07",
                                    format!(
                                        "Managed Form primary actions {val} exceeds budget (<= 1)"
                                    ),
                                );
                            }
                        }
                    }
                }
                if name.contains("CommandDescriptor")
                    || name.contains("PrivilegeSpec")
                    || name.contains("ToolMeta")
                {
                    let mut is_critical = false;
                    let mut ai_forbidden_false_line: Option<usize> = None;
                    for f in &es.fields {
                        let fname = member_to_string(&f.member);
                        if (fname == "name" || fname == "ability" || fname == "command_id")
                            && let Expr::Lit(el) = &f.expr
                            && let Lit::Str(ls) = &el.lit
                        {
                            let v = ls.value().to_ascii_lowercase();
                            if v.contains("payment")
                                || v.contains("ukep")
                                || v.contains("sign")
                                || v.contains("tax_submit")
                                || v.contains("bank")
                            {
                                is_critical = true;
                            }
                        }
                        if fname == "ai_forbidden"
                            && let Expr::Lit(el) = &f.expr
                            && let Lit::Bool(lb) = &el.lit
                            && !lb.value
                        {
                            ai_forbidden_false_line = Some(f.span().start().line);
                        }
                    }
                    if is_critical && let Some(bad_line) = ai_forbidden_false_line {
                        self.push(
                            bad_line,
                            "L13",
                            "critical payment/bank/UKEP command MUST enforce `ai_forbidden: true`",
                        );
                    }
                }
                if self.ctx.is_wasm_host
                    && (name.contains("WasmLimits") || name.contains("SandboxQuota"))
                {
                    for f in &es.fields {
                        let fname = member_to_string(&f.member);
                        if let Expr::Lit(el) = &f.expr
                            && let Lit::Int(li) = &el.lit
                            && let Ok(val) = li.base10_parse::<u64>()
                        {
                            if fname == "max_fuel" && val > 10_000_000 {
                                self.push(
                                    f.span().start().line,
                                    "L17",
                                    format!("WASM max_fuel {val} exceeds 10_000_000 limit"),
                                );
                            }
                            if fname == "max_memory_bytes" && val > 64 * 1024 * 1024 {
                                self.push(
                                    f.span().start().line,
                                    "L17",
                                    format!("WASM max_memory_bytes {val} exceeds 64 MiB limit"),
                                );
                            }
                            if fname == "max_timeout_ms" && val > 15 {
                                self.push(
                                    f.span().start().line,
                                    "L17",
                                    format!("WASM max_timeout_ms {val} exceeds 15 ms limit"),
                                );
                            }
                        }
                    }
                }
                let _ = line;
            }
            Expr::Path(ep) => {
                let p = path_to_string(&ep.path);
                let line = ep.path.span().start().line;
                if p.contains("SpotlightingEncoder") || p.contains("FrozenPlanBounds") {
                    self.fn_has_spotlighting_or_bounds = true;
                }
                if !self.in_test_item
                    && !self.ctx.is_store_crate
                    && (p.starts_with("sqlx::") || p.starts_with("rusqlite::"))
                {
                    self.push(
                        line,
                        "L08",
                        format!("raw SQL path `{p}` forbidden outside aifina-store-*"),
                    );
                }
                if p.starts_with("serde_jcs::") {
                    self.push(
                        line,
                        "L10",
                        "`serde_jcs` is banned; use `aifina_core::canonicalize_jcs_*`",
                    );
                }
            }
            _ => {}
        }
        visit::visit_expr(self, expr);
    }
}

fn scan_sql_file(
    rel: &str,
    path: &Path,
    patterns: &CompiledPatterns,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    let is_sqlite = content.contains("STRICT;")
        || content.contains("STRICT, WITHOUT ROWID")
        || rel.contains("0004_");

    let mut tenant_tables: Vec<(usize, String)> = Vec::new();
    let mut current_table: Option<(usize, String, bool, bool)> = None;

    for (idx, raw_line) in content.lines().enumerate() {
        let line_num = idx + 1;
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with("--") {
            continue;
        }
        let code_part = raw_line.split_once("--").map_or(raw_line, |(c, _)| c);

        if patterns.sql_autoincrement.is_match(code_part) {
            hits.push(LintHit {
                line: u32::try_from(line_num).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L04".to_owned(),
                message: "AUTOINCREMENT is forbidden; use PrefixedUlid".to_owned(),
            });
        }
        if patterns.sql_temporal_dml.is_match(code_part) {
            hits.push(LintHit {
                line: u32::try_from(line_num).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L04".to_owned(),
                message: "direct UPDATE/DELETE on WORM/temporal ledger table is forbidden"
                    .to_owned(),
            });
        }
        if patterns.sql_guard_select_downgrade.is_match(code_part) {
            hits.push(LintHit {
                line: u32::try_from(line_num).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L15".to_owned(),
                message: "axioma_ledger_guard policy `axg_guard_scope` MUST be `FOR ALL`, never downgraded (`M13`)".to_owned(),
            });
        }

        if let Some(caps) = patterns.sql_create_table.captures(code_part) {
            let schema = caps.get(1).map(|m| m.as_str().to_ascii_lowercase());
            let tbl = caps
                .get(2)
                .map(|m| m.as_str().to_owned())
                .unwrap_or_default();
            let is_control_plane = schema.as_deref() == Some("aifina_cp");
            current_table = Some((line_num, tbl, false, is_control_plane));
        }
        if let Some((start_line, ref tbl, ref mut has_org_id, is_control_plane)) = current_table {
            let low = code_part.to_ascii_lowercase();
            if tbl.contains("tax_rule") && patterns.sql_rounding_default.is_match(code_part) {
                hits.push(LintHit {
                    line: u32::try_from(line_num).unwrap_or(1),
                    relative_file: rel.to_owned(),
                    rule_code: "L02".to_owned(),
                    message: "`tax_rule.rounding_mode` MUST NOT have a SQL DEFAULT".to_owned(),
                });
            }
            if tbl.starts_with("fin_")
                || tbl.starts_with("tax_")
                || tbl.starts_with("sys_audit_")
                || tbl.starts_with("agt_")
                || tbl.starts_with("imp_")
            {
                let col_region = code_part
                    .split_once('(')
                    .map_or(code_part, |(_, after)| after);
                for seg in col_region.split(',') {
                    let first_tok = seg
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if PII_FIELD_NAMES.contains(&first_tok.as_str()) {
                        hits.push(LintHit {
                            line: u32::try_from(line_num).unwrap_or(1),
                            relative_file: rel.to_owned(),
                            rule_code: "L16".to_owned(),
                            message: format!("PII column `{first_tok}` forbidden in table `{tbl}`"),
                        });
                    }
                }
            }
            if low.contains("org_id") {
                *has_org_id = true;
            }
            if code_part.contains(';') {
                if *has_org_id && !is_sqlite && !is_control_plane {
                    tenant_tables.push((start_line, tbl.clone()));
                }
                current_table = None;
            }
        }
    }

    // L15: Check paired FORCE RLS on PG tenant tables (`org_id`)
    if !is_sqlite {
        let upper_content = content.to_ascii_uppercase();
        let compact_content: String = content.chars().filter(|c| !c.is_whitespace()).collect();
        for (tbl_line, tbl_name) in tenant_tables {
            let tbl_up = tbl_name.to_ascii_uppercase();
            let has_install = compact_content
                .contains(&format!("install_paired_force_rls('{tbl_name}'"))
                || compact_content
                    .contains(&format!("install_paired_force_rls('public','{tbl_name}'"))
                || compact_content.contains(&format!("install_paired_force_rls(\"{tbl_name}\""))
                || ((upper_content
                    .contains(&format!("ALTER TABLE {tbl_up} ENABLE ROW LEVEL SECURITY"))
                    || upper_content.contains(&format!(
                        "ALTER TABLE PUBLIC.{tbl_up} ENABLE ROW LEVEL SECURITY"
                    )))
                    && (upper_content
                        .contains(&format!("ALTER TABLE {tbl_up} FORCE ROW LEVEL SECURITY"))
                        || upper_content.contains(&format!(
                            "ALTER TABLE PUBLIC.{tbl_up} FORCE ROW LEVEL SECURITY"
                        ))));
            if !has_install {
                hits.push(LintHit {
                    line: u32::try_from(tbl_line).unwrap_or(1),
                    relative_file: rel.to_owned(),
                    rule_code: "L15".to_owned(),
                    message: format!(
                        "tenant table `{tbl_name}` lacks paired ENABLE + FORCE ROW LEVEL SECURITY"
                    ),
                });
            }
        }
    }

    Ok(())
}

fn scan_dart_file(
    rel: &str,
    path: &Path,
    patterns: &CompiledPatterns,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    for (idx, raw_line) in content.lines().enumerate() {
        let line_num = u32::try_from(idx + 1).unwrap_or(1);
        let trimmed = raw_line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        if patterns.dart_money_float.is_match(raw_line) {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L01".to_owned(),
                message: "Dart `double`/`num` forbidden for monetary fields".to_owned(),
            });
        }
        if trimmed.contains("package:sqlite3")
            || trimmed.contains("package:drift")
            || trimmed.contains("package:postgres")
            || trimmed.contains("package:serverpod")
            || trimmed.contains("package:local_auth")
        {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L07".to_owned(),
                message: "direct database/serverpod/local_auth import forbidden in Thin Flutter UI"
                    .to_owned(),
            });
        }
        if trimmed.contains("package:trina_grid") || trimmed.contains("trina_grid_lean") {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L11".to_owned(),
                message: "trina_grid forbidden; use two_dimensional_scrollables behind AxDataGrid"
                    .to_owned(),
            });
        }
        if trimmed.contains("dart:js")
            || trimmed.contains("dart:html")
            || trimmed.contains("package:js")
            || trimmed.contains("package:web/")
            || trimmed.contains("windowManager.destroy(")
        {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L12".to_owned(),
                message: "Flutter Web / JS interop / windowManager.destroy() forbidden in Thin Native Flutter UI".to_owned(),
            });
        }
    }
    Ok(())
}

fn scan_ts_file(
    rel: &str,
    path: &Path,
    patterns: &CompiledPatterns,
    hits: &mut Vec<LintHit>,
) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    for (idx, raw_line) in content.lines().enumerate() {
        let line_num = u32::try_from(idx + 1).unwrap_or(1);
        let trimmed = raw_line.trim();
        if trimmed.starts_with("//") {
            continue;
        }
        if patterns.ts_money_number.is_match(raw_line) {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L01".to_owned(),
                message: "TS `number` forbidden for monetary fields; use decimal string".to_owned(),
            });
        }
        if patterns.ts_any.is_match(raw_line) {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L10".to_owned(),
                message: "TS `any` forbidden in Thin React 19 UI".to_owned(),
            });
        }
        if raw_line.contains("ag-grid-community")
            || raw_line.contains("ag-grid-enterprise")
            || raw_line.contains("AgGridReact")
        {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L11".to_owned(),
                message: "AG Grid forbidden; use @tanstack/react-table + @tanstack/react-virtual"
                    .to_owned(),
            });
        }
        if raw_line.contains("better-sqlite3") || raw_line.contains("from 'pg'") {
            hits.push(LintHit {
                line: line_num,
                relative_file: rel.to_owned(),
                rule_code: "L07".to_owned(),
                message: "direct DB client forbidden in Thin React 19 UI".to_owned(),
            });
        }
    }
    Ok(())
}

fn scan_pubspec_yaml(rel: &str, path: &Path, hits: &mut Vec<LintHit>) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    for (idx, raw_line) in content.lines().enumerate() {
        let trimmed = raw_line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        let key = trimmed.split(':').next().unwrap_or("").trim();
        if matches!(
            key,
            "sqlite3" | "drift" | "postgres" | "serverpod" | "build_runner"
        ) {
            hits.push(LintHit {
                line: u32::try_from(idx + 1).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L07".to_owned(),
                message: format!("banned dependency `{key}` in Thin Flutter UI pubspec.yaml"),
            });
        }
        if matches!(key, "trina_grid" | "trina_grid_lean") {
            hits.push(LintHit {
                line: u32::try_from(idx + 1).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L11".to_owned(),
                message: format!("banned grid dependency `{key}` in pubspec.yaml"),
            });
        }
    }
    Ok(())
}

fn scan_package_json(rel: &str, path: &Path, hits: &mut Vec<LintHit>) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    for (idx, raw_line) in content.lines().enumerate() {
        if raw_line.contains("ag-grid-community") || raw_line.contains("ag-grid-enterprise") {
            hits.push(LintHit {
                line: u32::try_from(idx + 1).unwrap_or(1),
                relative_file: rel.to_owned(),
                rule_code: "L11".to_owned(),
                message: "banned AG Grid dependency in apps/aifina-web/package.json".to_owned(),
            });
        }
    }
    Ok(())
}

fn scan_canary_cargo_toml(rel: &str, path: &Path, hits: &mut Vec<LintHit>) -> Result<(), CiError> {
    let content = read_utf8_file(path)?;
    let parsed: toml::Value = toml::from_str(&content).map_err(|e| CiError::TomlParse {
        path: rel.to_owned(),
        detail: e.to_string(),
    })?;
    if let Some(deps) = parsed.get("dependencies").and_then(toml::Value::as_table) {
        for dep in deps.keys() {
            if matches!(
                dep.as_str(),
                "chrono" | "duckdb" | "serde_jcs" | "gost3410" | "sea-orm"
            ) {
                hits.push(LintHit {
                    line: 1,
                    relative_file: rel.to_owned(),
                    rule_code: "L09".to_owned(),
                    message: format!("banned dependency `{dep}` in Cargo.toml"),
                });
            }
        }
    }
    Ok(())
}

struct BodySummary {
    has_alloc: bool,
}

fn quote_like_body_check(node: &ItemFn) -> BodySummary {
    struct AllocChecker {
        has_alloc: bool,
    }
    impl<'ast> Visit<'ast> for AllocChecker {
        fn visit_expr(&mut self, e: &'ast Expr) {
            match e {
                Expr::Call(c) => {
                    let s = expr_to_compact_text(&c.func);
                    if s.contains("allocate") || s.contains("MoneyAllocation") {
                        self.has_alloc = true;
                    }
                }
                Expr::MethodCall(m) => {
                    let name = m.method.to_string();
                    if name.contains("allocate") {
                        self.has_alloc = true;
                    }
                }
                _ => {}
            }
            visit::visit_expr(self, e);
        }
    }
    let mut c = AllocChecker { has_alloc: false };
    c.visit_block(&node.block);
    BodySummary {
        has_alloc: c.has_alloc,
    }
}

fn has_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        matches!(&attr.meta, Meta::List(ml) if ml.tokens.to_string().contains("test"))
    })
}

fn has_test_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path()
            .segments
            .last()
            .is_some_and(|s| s.ident == "test")
    })
}

fn has_allow_unsafe_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("allow")
            && matches!(&attr.meta, Meta::List(ml) if ml.tokens.to_string().contains("unsafe_code"))
    })
}

fn has_derive_named(attrs: &[Attribute], target: &str) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("derive") {
            return false;
        }
        matches!(&attr.meta, Meta::List(ml) if ml.tokens.to_string().split(',').any(|t| t.trim() == target))
    })
}

fn path_to_string(p: &syn::Path) -> String {
    p.segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

fn type_to_string(ty: &Type) -> String {
    match ty {
        Type::Path(tp) => path_to_string(&tp.path),
        Type::Reference(r) => type_to_string(&r.elem),
        _ => String::new(),
    }
}

fn use_tree_to_string(tree: &UseTree) -> String {
    match tree {
        UseTree::Path(p) => format!("{}::{}", p.ident, use_tree_to_string(&p.tree)),
        UseTree::Name(n) => n.ident.to_string(),
        UseTree::Rename(r) => r.ident.to_string(),
        UseTree::Glob(_) => "*".to_owned(),
        UseTree::Group(_) => "{...}".to_owned(),
    }
}

fn member_to_string(m: &syn::Member) -> String {
    match m {
        syn::Member::Named(id) => id.to_string(),
        syn::Member::Unnamed(idx) => idx.index.to_string(),
    }
}

fn expr_to_compact_text(e: &Expr) -> String {
    match e {
        Expr::Path(ep) => path_to_string(&ep.path),
        Expr::Field(ef) => format!(
            "{}.{}",
            expr_to_compact_text(&ef.base),
            member_to_string(&ef.member)
        ),
        Expr::Reference(er) => expr_to_compact_text(&er.expr),
        _ => String::new(),
    }
}

fn expr_is_bool_lit(
    args: &syn::punctuated::Punctuated<Expr, syn::token::Comma>,
    expected: bool,
) -> bool {
    args.first().is_some_and(
        |e| matches!(e, Expr::Lit(el) if matches!(&el.lit, Lit::Bool(lb) if lb.value == expected)),
    )
}

/// Validates `0001..0004` DDL migrations for `T01..T14` dialect parity (`ddl-parity`).
pub fn run_ddl_parity_check(repo_root: &Path) -> Result<usize, CiError> {
    let mig_dir = repo_root.join("plan/examples/migrations");
    if !mig_dir.is_dir() {
        return Err(CiError::Gate(format!(
            "missing reference migrations dir `{}`",
            mig_dir.display()
        )));
    }
    let mut checked = 0usize;
    let mut sql_files = BTreeSet::new();
    for entry in WalkDir::new(&mig_dir).max_depth(1) {
        let entry = entry.map_err(|e| CiError::Gate(e.to_string()))?;
        let p = entry.path();
        if entry.file_type().is_file() && p.extension().and_then(|e| e.to_str()) == Some("sql") {
            sql_files.insert(p.to_path_buf());
        }
    }
    if sql_files.is_empty() {
        return Err(CiError::Gate(
            "no SQL migration files found for ddl-parity".to_owned(),
        ));
    }

    let patterns = CompiledPatterns::new()?;
    let mut all_hits = Vec::new();
    for path in &sql_files {
        let rel = relative_slash_path(repo_root, path)?;
        scan_sql_file(&rel, path, &patterns, &mut all_hits)?;
        scan_file_for_pooler_tx(repo_root, path, &mut all_hits)?;
        let content = read_utf8_file(path)?;
        let low = content.to_ascii_lowercase();
        for banned_type in [" double precision", " float8", " float4"] {
            if low.contains(banned_type) {
                return Err(CiError::Gate(format!(
                    "DDL parity violation in `{rel}`: floating SQL type `{}` is forbidden",
                    banned_type.trim()
                )));
            }
        }
        if rel.contains("0004_")
            && (!content.contains("STRICT") || !content.contains("fin_entry_seal"))
        {
            return Err(CiError::Gate(format!(
                "SQLite migration `{rel}` missing STRICT or fin_entry_seal invariant"
            )));
        }
        checked += 1;
    }
    if !all_hits.is_empty() {
        return Err(CiError::Gate(format!(
            "DDL parity lint violations: {:?}",
            all_hits
        )));
    }
    Ok(checked)
}

#[allow(dead_code)]
fn _unused_ident_helper(_id: &Ident) {}
