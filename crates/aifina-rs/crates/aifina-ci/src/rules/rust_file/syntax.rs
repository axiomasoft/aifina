use super::*;

pub(super) struct BodySummary {
    pub(super) has_alloc: bool,
}

pub(super) fn quote_like_body_check(node: &ItemFn) -> BodySummary {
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

pub(super) fn has_cfg_test(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("cfg") {
            return false;
        }
        matches!(&attr.meta, Meta::List(ml) if ml.tokens.to_string().contains("test"))
    })
}

pub(super) fn has_test_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path()
            .segments
            .last()
            .is_some_and(|s| s.ident == "test")
    })
}

pub(super) fn has_allow_unsafe_attr(attrs: &[Attribute]) -> bool {
    attrs.iter().any(|attr| {
        attr.path().is_ident("allow")
            && matches!(&attr.meta, Meta::List(ml) if ml.tokens.to_string().contains("unsafe_code"))
    })
}

pub(super) fn has_derive_named(attrs: &[Attribute], target: &str) -> bool {
    attrs.iter().any(|attr| {
        if !attr.path().is_ident("derive") {
            return false;
        }
        matches!(&attr.meta, Meta::List(ml) if ml.tokens.to_string().split(',').any(|t| t.trim() == target))
    })
}

pub(super) fn path_to_string(p: &syn::Path) -> String {
    p.segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::")
}

pub(super) fn type_to_string(ty: &Type) -> String {
    match ty {
        Type::Path(tp) => path_to_string(&tp.path),
        Type::Reference(r) => type_to_string(&r.elem),
        _ => String::new(),
    }
}

pub(super) fn use_tree_to_string(tree: &UseTree) -> String {
    match tree {
        UseTree::Path(p) => format!("{}::{}", p.ident, use_tree_to_string(&p.tree)),
        UseTree::Name(n) => n.ident.to_string(),
        UseTree::Rename(r) => r.ident.to_string(),
        UseTree::Glob(_) => "*".to_owned(),
        UseTree::Group(_) => "{...}".to_owned(),
    }
}

pub(super) fn member_to_string(m: &syn::Member) -> String {
    match m {
        syn::Member::Named(id) => id.to_string(),
        syn::Member::Unnamed(idx) => idx.index.to_string(),
    }
}

pub(super) fn expr_to_compact_text(e: &Expr) -> String {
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

pub(super) fn expr_is_bool_lit(
    args: &syn::punctuated::Punctuated<Expr, syn::token::Comma>,
    expected: bool,
) -> bool {
    args.first().is_some_and(
        |e| matches!(e, Expr::Lit(el) if matches!(&el.lit, Lit::Bool(lb) if lb.value == expected)),
    )
}
