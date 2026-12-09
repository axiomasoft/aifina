use super::*;

impl RustAstVisitor<'_> {
    pub(super) fn check_expression(&mut self, expr: &Expr) {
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
                    Lit::Float(lf)
                        if !self.in_test_item
                            && !self.ctx.is_bindgen
                            && !self.ctx.is_colour_math =>
                    {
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
                        // This fixture enumerates statements that both stores must reject.
                        if !self.in_test_item
                            && self.rel
                                != "crates/aifina-rs/crates/aifina-testkit/src/tax_guards.rs"
                            && self.patterns.sql_temporal_dml.is_match(&s)
                        {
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
                if !self.in_test_item
                    && !self.ctx.is_bindgen
                    && !self.ctx.is_xlsx_adapter
                    && !self.ctx.is_colour_math =>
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
                    && !self.ctx.allows_sql_client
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
                    && !self.ctx.allows_sql_client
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
