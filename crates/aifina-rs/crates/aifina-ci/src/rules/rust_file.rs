use super::*;

mod expressions;
mod items;
mod syntax;
use syntax::*;

#[derive(Clone, Copy)]
pub(super) struct RustFileContext {
    is_bindgen: bool,
    is_xlsx_adapter: bool,
    is_colour_math: bool,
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
    pub(super) fn from_rel(rel: &str, scanning_canary: bool) -> Self {
        let lower = rel.to_ascii_lowercase();
        let is_canary = scanning_canary;
        let is_bindgen = lower.contains("aifina-libsqlite3-sys") && lower.contains("bindgen");
        let is_xlsx_adapter = lower.ends_with("aifina-render/src/xlsx_writer.rs");
        // Scoped L01 exception: OKLab/OKLCH conversion needs cube roots and sRGB gamma
        // powers, which have no exact integer form. The file must keep floats out of its
        // public contract; that rework is tracked in QUALITY-PROPOSALS.md.
        let is_colour_math = lower.ends_with("aifina-partners/src/oklch_brand_compiler.rs");
        // aifina-testkit is the shared fixture crate: its setup SQL and refused-statement probes
        // are test code that other crates import instead of compiling it through `#[path]`.
        let is_test_file = !is_canary
            && (lower.contains("/tests/")
                || lower.ends_with("_test.rs")
                || lower.contains("aifina-testkit/src/"));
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
            is_colour_math,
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

pub(super) fn scan_rust_file(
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
                    && !self.ctx.is_colour_math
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

#[cfg(test)]
mod tests {
    use super::RustFileContext;

    #[test]
    fn colour_math_exception_covers_only_the_oklch_compiler() {
        let partners = "crates/aifina-rs/crates/aifina-partners/src";
        let compiler =
            RustFileContext::from_rel(&format!("{partners}/oklch_brand_compiler.rs"), false);
        let sibling = RustFileContext::from_rel(&format!("{partners}/lib.rs"), false);
        assert!(compiler.is_colour_math);
        assert!(!sibling.is_colour_math);
    }
}
