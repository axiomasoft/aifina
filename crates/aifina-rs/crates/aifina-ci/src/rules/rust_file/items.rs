use super::*;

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
            && !self.ctx.allows_sql_client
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
        self.check_expression(expr);
    }
}
