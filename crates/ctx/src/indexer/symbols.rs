use super::*;

pub(super) fn collect(rel_file: &str, file: &File, symbols: &mut Vec<SymbolFact>) {
    PublicSymbolVisitor { rel_file, symbols }.visit_file(file);
    // Explicit facade exports are often the only local definition of an SDK contract.
    if rel_file.ends_with("/src/lib.rs") {
        for item in &file.items {
            if let syn::Item::Use(import) = item
                && matches!(import.vis, Visibility::Public(_))
            {
                collect_export(rel_file, &import.tree, "", symbols);
            }
        }
    }
}

fn collect_export(file: &str, tree: &syn::UseTree, prefix: &str, symbols: &mut Vec<SymbolFact>) {
    use syn::UseTree;
    let (name, path) = match tree {
        UseTree::Path(p) => {
            return collect_export(file, &p.tree, &format!("{prefix}{}::", p.ident), symbols);
        }
        UseTree::Group(group) => {
            for item in &group.items {
                collect_export(file, item, prefix, symbols);
            }
            return;
        }
        UseTree::Name(n) if n.ident != "self" => (&n.ident, format!("{prefix}{}", n.ident)),
        UseTree::Rename(r) if r.rename != "_" => {
            (&r.rename, format!("{prefix}{} as {}", r.ident, r.rename))
        }
        // A glob cannot be resolved without the upstream source.
        _ => return,
    };
    symbols.push(SymbolFact {
        kind: "use".into(),
        name: name.to_string(),
        signature: format!("pub use {path}"),
        file: file.into(),
        line: u32::try_from(name.span().start().line).unwrap_or(1),
    });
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
