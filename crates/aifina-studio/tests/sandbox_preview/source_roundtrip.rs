//! Exercise the public patcher against the independently authored schema example.
use super::*;
use aifina_studio::{
    application::publish_gatekeeper::prepare_revision, sync::ast_patcher::patch_title,
};

#[test]
fn seeded_title_sequences_preserve_surrounding_source_and_ir() -> Result {
    const TITLES: [&str; 5] = ["North", "Парк", "東京 🚚", "Café", "Δοκιμή"];
    let mut seed = 0x5eed_u32;
    for case in 0..200 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let old = format!("Depot {case}");
        let mut ir = fixture(&old, 1 + (seed as usize % 3))?;
        let body = ir.as_object_mut().ok_or("IR")?;
        body.remove("title");
        let body = oneyaml::to_string(body)?;
        let note = format!("# {case} · title: ignored\n");
        let (prefix, suffix) = if seed & 1 == 0 {
            (note, format!("\n{body}\n# end\n"))
        } else {
            (format!("{body}\n{note}"), "\n# end\n".to_owned())
        };
        let quote = ["", "'", "\""][case % 3];
        let mut yaml = format!("{prefix}title: {quote}{old}{quote}{suffix}");
        let before = format!(
            "// {case} · Ω\nmod nested {{ const TITLE: &str = \"fixed\"; }}\nconst TITLE: &str = "
        );
        let after = "; // keep\nfn waybill_posting_hook() {}\n";
        let mut rust = if seed & 2 == 0 {
            format!("{before}r#\"{old}\"#{after}")
        } else {
            format!("{before}\"{old}\"{after}")
        };
        let next = TITLES[(seed >> 8) as usize % TITLES.len()];
        for title in [next, next, old.as_str()] {
            let edit = patch_title(&rust, &yaml, title)?;
            assert_eq!(edit.rust, format!("{before}\"{title}\"{after}"));
            let scalar = edit
                .yaml
                .strip_prefix(&format!("{prefix}title: "))
                .and_then(|s| s.strip_suffix(&suffix))
                .ok_or("surrounding YAML changed")?;
            assert_eq!(oneyaml::from_str::<String>(scalar)?, title);
            ir["title"] = title.into();
            let expected = canonicalize_jcs_bytes(&ir)?;
            assert_eq!(edit.jcs, expected);
            let projected: Value = oneyaml::from_str(&edit.yaml)?;
            assert_eq!(
                AxiomaIrBundle::parse(&canonicalize_jcs_bytes(&projected)?)?.jcs()?,
                expected
            );
            rust = edit.rust;
            yaml = edit.yaml;
        }
    }
    Ok(())
}

#[test]
fn malformed_sources_and_structural_plans_are_atomic() -> Result {
    let source = Sources::new(ALICE, 1)?;
    let agent = source.session()?;
    for op in ["renameKey", "deleteField", "replaceHook", "movePage"] {
        let plan = canonicalize_jcs_bytes(&json!({"operation":op,"title":"Fleet"}))?;
        rejected(agent.plan(&plan), INVALID)?;
        source.unchanged(&agent, 1)?;
    }
    for (rust, yaml) in [
        ("const TITLE =", source.yaml.as_str()),
        ("const TITLE: &str = make();", &source.yaml),
        (&source.rust, "title: ["),
        (&source.rust, "other: missing"),
    ] {
        rejected(patch_title(rust, yaml, "Fleet"), INVALID)?;
        source.unchanged(&agent, 1)?;
    }
    Ok(())
}

#[test]
fn signed_structural_revisions_reconcile_permanent_identities() -> Result {
    const FIELD: &str = "01963a90-1100-7000-8000-000000000002";
    let previous = bundle(&signed(fixture(ALICE, 1)?, 29)?)?;
    let keys = BTreeMap::from([(
        VERIFIER.into(),
        STANDARD
            .decode("6NpjpAymh8h8/OBcskp4bH51zEnHDbVXPwJvHGqGzqo=")?
            .as_slice()
            .try_into()?,
    )]);
    let gate = LayoutGate::default();
    let admit = |candidate: &AxiomaIrBundle| {
        prepare_revision(
            candidate,
            Some(&previous),
            &ReferenceLock::default(),
            &gate,
            &keys,
        )
    };
    let mut renamed = fixture(ALICE, 1)?;
    renamed["catalogs"][0]["fields"][0]["key"] = json!("registration");
    renamed["keyLedger"]["entries"][FIELD]["symbol"] = json!("registration");
    let candidate = signed(renamed, 29)?;
    assert_eq!(
        admit(&bundle(&candidate)?)?,
        canonicalize_jcs_bytes(&candidate)?
    );
    let mut replaced = fixture(ALICE, 1)?;
    let entries = replaced["keyLedger"]["entries"]
        .as_object_mut()
        .ok_or("ledger")?;
    let field = entries.remove(FIELD).ok_or("field")?;
    let other = "01963a90-1100-7000-8000-000000000010";
    entries.insert(other.into(), field);
    replaced["catalogs"][0]["fields"][0]["irUid"] = json!(other);
    assert_eq!(
        rejected(admit(&bundle(&signed(replaced, 29)?)?), INVALID)?,
        "Historical identity removed"
    );
    assert_eq!(gate.calls.get(), 1);
    Ok(())
}
