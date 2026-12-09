//! Lossless edits to the Rust title declaration and its YAML IR projection.
use crate::{application::bundle_service::AxiomaIrBundle, domain::invalid};
use aifina_core::{ProblemDetails, canonicalize_jcs_bytes};
use serde_json::Value;
use syn::{Expr, Item, Lit, LitStr};

/// Authored sources and the corresponding canonical IR.
pub struct PatchedSources {
    /// Rust with the selected literal replaced.
    pub rust: String,
    /// YAML with the selected scalar replaced.
    pub yaml: String,
    /// Canonical encoding of the edited YAML, pending attestation.
    pub jcs: Vec<u8>,
}

/// Update the module's top-level TITLE literal and title scalar as one operation.
/// Reject divergent projections. All other IR, including pro-code references and
/// permanent key history, must compare equal after re-parsing the result.
pub fn patch_title(rust: &str, yaml: &str, title: &str) -> Result<PatchedSources, ProblemDetails> {
    let mut expected: Value = oneyaml::from_str(yaml).map_err(invalid)?;
    let old = expected["title"]
        .as_str()
        .ok_or_else(|| invalid("Missing IR title"))?;
    let file: syn::File = syn::parse_str(rust).map_err(invalid)?;
    let mut declarations = file.items.iter().filter_map(|item| match item {
        Item::Const(c) if c.ident == "TITLE" => Some(c),
        _ => None,
    });
    let declaration = declarations
        .next()
        .ok_or_else(|| invalid("Missing Rust TITLE"))?;
    if declarations.next().is_some() {
        return Err(invalid("Ambiguous Rust TITLE"));
    }
    let Expr::Lit(expr) = declaration.expr.as_ref() else {
        return Err(invalid("Expected literal TITLE"));
    };
    let Lit::Str(literal) = &expr.lit else {
        return Err(invalid("Expected string TITLE"));
    };
    if literal.value() != old {
        return Err(invalid("Rust and YAML title differ"));
    }
    let range = literal.span().byte_range();
    let mut rust = rust.to_owned();
    if rust
        .get(range.clone())
        .and_then(|token| syn::parse_str::<LitStr>(token).ok())
        .is_none_or(|text| text.value() != old)
    {
        return Err(invalid("Invalid title source span"));
    }
    rust.replace_range(
        range,
        &LitStr::new(title, proc_macro2::Span::call_site())
            .token()
            .to_string(),
    );
    let mut document = oneyaml::Document::parse(yaml).map_err(invalid)?;
    document.set_path("title", title).map_err(invalid)?;
    let yaml = document.to_string();
    expected["title"] = title.into();
    let actual: Value = oneyaml::from_str(&yaml).map_err(invalid)?;
    if actual != expected {
        return Err(invalid("IR round-trip changed another field"));
    }
    let jcs = canonicalize_jcs_bytes(&actual).map_err(invalid)?;
    AxiomaIrBundle::parse(&jcs)?;
    Ok(PatchedSources { rust, yaml, jcs })
}

#[cfg(test)]
mod tests {
    use crate::{
        application::{
            bundle_service::{AxiomaIrBundle, IR_SCHEMA},
            publish_gatekeeper::ReferenceLock,
        },
        copilot::studio_vibe_agent::StudioVibeAgent,
        domain::invalid,
        ports::PublishGateValidator,
    };
    use aifina_core::{CustomRecordId, ProblemDetails, canonicalize_jcs_bytes};
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::{Value, json};
    use std::{cell::Cell, collections::BTreeMap};

    struct Checks(Cell<usize>);
    impl PublishGateValidator for Checks {
        fn validate(&self, bundle: &AxiomaIrBundle) -> Result<(), ProblemDetails> {
            self.0.set(self.0.get() + 1);
            if bundle.posting_rules().is_empty() || !bundle.has_reports() {
                return Err(invalid("Expected accounting and query checks"));
            }
            Ok(())
        }
    }

    #[test]
    fn posting_hook_ast_patch_and_vibe_gates() -> Result<(), Box<dyn std::error::Error>> {
        let schema: Value = serde_json::from_str(IR_SCHEMA)?;
        let mut ir = schema["examples"][0].clone();
        ir["pages"][0]["visibleRules"] = json!({});
        ir["pages"][0]["slots"] = json!(["doc.waybill.header.right"]);
        ir["moduleLinks"] = json!([]);
        ir["title"] = "Private author".into();
        let body = oneyaml::to_string(&ir)?;
        let yaml = format!("# local annotation\n{body}");
        let rust = "// примечание\nconst TITLE: &str = r#\"Private author\"#; // human edit\nfn waybill_posting_hook() {}\n";
        assert!(StudioVibeAgent::introspect(false, rust, &yaml).is_err());
        let agent = StudioVibeAgent::introspect(true, rust, &yaml)?;
        assert_eq!(
            agent.prompt()?,
            br#"{"catalogs":1,"documents":1,"operation":"replaceTitle"}"#
        );
        for plan in [
            br#"{"operation":"replaceTitle","title":0}"#.as_slice(),
            br#"{"operation":"publish","title":"Fleet"}"#,
            br#"{"operation":"replaceTitle","title":"Fleet","keyLedger":{}}"#,
        ] {
            assert!(agent.plan(plan).is_err());
        }
        let plan = br#"{"operation":"replaceTitle","title":"Fleet"}"#;
        let edit = agent.plan(plan)?.constrained_act()?;
        let patched = edit.sources();
        assert_eq!(
            patched.rust,
            rust.replace("r#\"Private author\"#", "\"Fleet\"")
        );
        assert_eq!(patched.yaml, yaml.replace("Private author", "Fleet"));
        assert!(
            !ir["documents"][0]["proCodeHooks"]
                .as_array()
                .ok_or("pro-code hooks")?
                .is_empty()
        );
        ir["title"] = "Fleet".into();
        assert_eq!(patched.jcs, canonicalize_jcs_bytes(&ir)?);
        let unsigned = AxiomaIrBundle::parse(&patched.jcs)?;
        let key = SigningKey::from_bytes(&[29; 32]);
        let att = &mut ir["publishGates"]["attestation"];
        att["bundleAstSha256"] = unsigned.ast_digest()?.into();
        att.as_object_mut()
            .ok_or("attestation")?
            .remove("signatureEd25519");
        att["signatureEd25519"] = STANDARD
            .encode(key.sign(&canonicalize_jcs_bytes(att)?).to_bytes())
            .into();
        let trusted = BTreeMap::from([("axioma_ir_gate_v2".into(), key.verifying_key())]);
        let checks = Checks(Cell::new(0));
        let lock = ReferenceLock::default();
        let preview = |bundle, keys| {
            edit.sandbox_preview(
                bundle,
                CustomRecordId::from_parts(1, 0, 9),
                &lock,
                &checks,
                keys,
            )
        };
        let bytes = canonicalize_jcs_bytes(&ir)?;
        let signed = AxiomaIrBundle::parse(&bytes)?;
        let overlay = preview(&signed, &trusted)?;
        assert!(overlay.is_sandbox);
        assert_eq!(overlay.bundle_jcs.as_bytes(), bytes);
        assert_eq!(checks.0.get(), 1);
        assert!(preview(&unsigned, &trusted).is_err());
        let untrusted = BTreeMap::new();
        assert!(preview(&signed, &untrusted).is_err());
        ir["title"] = "Unexpected".into();
        let other = AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&ir)?)?;
        assert!(preview(&other, &trusted).is_err());
        Ok(())
    }
}
