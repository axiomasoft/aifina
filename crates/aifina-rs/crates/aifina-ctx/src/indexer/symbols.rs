use super::*;

pub(super) fn collect(rel_file: &str, file: &File, symbols: &mut Vec<SymbolFact>) {
    PublicSymbolVisitor { rel_file, symbols }.visit_file(file);
}

struct PublicSymbolVisitor<'a> {
    rel_file: &'a str,
    symbols: &'a mut Vec<SymbolFact>,
}

impl<'ast> Visit<'ast> for PublicSymbolVisitor<'_> {
    fn visit_item_mod(&mut self, node: &'ast ItemMod) {
        if matches!(node.vis, Visibility::Public(_)) {
            self.symbols.push(SymbolFact {
                kind: "mod".to_owned(),
                name: node.ident.to_string(),
                signature: format!("pub mod {}", node.ident),
                file: self.rel_file.to_owned(),
                line: u32::try_from(node.ident.span().start().line).unwrap_or(1),
            });
        }
        visit::visit_item_mod(self, node);
    }

    fn visit_item_trait(&mut self, node: &'ast ItemTrait) {
        if matches!(node.vis, Visibility::Public(_)) {
            let methods: Vec<String> = node
                .items
                .iter()
                .filter_map(|it| match it {
                    TraitItem::Fn(m) => Some(m.sig.ident.to_string()),
                    _ => None,
                })
                .collect();
            self.symbols.push(SymbolFact {
                kind: "trait".to_owned(),
                name: node.ident.to_string(),
                signature: format!("pub trait {} {{ {} }}", node.ident, methods.join(", ")),
                file: self.rel_file.to_owned(),
                line: u32::try_from(node.ident.span().start().line).unwrap_or(1),
            });
        }
    }

    fn visit_item_struct(&mut self, node: &'ast ItemStruct) {
        if matches!(node.vis, Visibility::Public(_)) {
            self.symbols.push(SymbolFact {
                kind: "struct".to_owned(),
                name: node.ident.to_string(),
                signature: format!("pub struct {}", node.ident),
                file: self.rel_file.to_owned(),
                line: u32::try_from(node.ident.span().start().line).unwrap_or(1),
            });
        }
    }

    fn visit_item_enum(&mut self, node: &'ast ItemEnum) {
        if matches!(node.vis, Visibility::Public(_)) {
            let variants: Vec<String> = node
                .variants
                .iter()
                .take(8)
                .map(|v| v.ident.to_string())
                .collect();
            self.symbols.push(SymbolFact {
                kind: "enum".to_owned(),
                name: node.ident.to_string(),
                signature: format!("pub enum {} {{ {} }}", node.ident, variants.join(", ")),
                file: self.rel_file.to_owned(),
                line: u32::try_from(node.ident.span().start().line).unwrap_or(1),
            });
        }
    }

    fn visit_item_fn(&mut self, node: &'ast ItemFn) {
        if matches!(node.vis, Visibility::Public(_)) {
            let params: Vec<String> = node
                .sig
                .inputs
                .iter()
                .map(|arg| match arg {
                    FnArg::Receiver(_) => "self".to_owned(),
                    FnArg::Typed(PatType { ty, .. }) => compact_type(ty),
                })
                .collect();
            let ret = match &node.sig.output {
                ReturnType::Default => String::new(),
                ReturnType::Type(_, ty) => format!(" -> {}", compact_type(ty)),
            };
            self.symbols.push(SymbolFact {
                kind: "fn".to_owned(),
                name: node.sig.ident.to_string(),
                signature: format!("pub fn {}({}){ret}", node.sig.ident, params.join(", ")),
                file: self.rel_file.to_owned(),
                line: u32::try_from(node.sig.ident.span().start().line).unwrap_or(1),
            });
        }
    }
}

fn compact_type(ty: &Type) -> String {
    match ty {
        Type::Path(tp) => tp
            .path
            .segments
            .iter()
            .map(|s| s.ident.to_string())
            .collect::<Vec<_>>()
            .join("::"),
        Type::Reference(r) => format!("&{}", compact_type(&r.elem)),
        Type::Slice(s) => format!("[{}]", compact_type(&s.elem)),
        _ => "_".to_owned(),
    }
}
