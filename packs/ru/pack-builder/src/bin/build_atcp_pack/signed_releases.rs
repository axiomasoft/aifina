use super::*;
use aifina_core::{ProblemDetails, TaxId};
use aifina_tax::{
    application::activation::check_overlay,
    domain::pack::{Manifest, ParentPack},
};
const OVERLAY: &str = "2026.4.1/ru-reg-77-2026.atcp";
const BASE: &str = "2026.4.1/ru-federal-2026.atcp";
fn instant() -> Result<i64> {
    Ok("2026-12-12T00:00:00Z"
        .parse::<jiff::Timestamp>()?
        .as_millisecond())
}

#[test]
fn signed_repository_has_exact_layout_and_detached_signatures() -> Result<()> {
    let archives = releases()?;
    assert_eq!(archives.len(), 19);
    for (country, n) in [("ru", 40), ("ae", 8)] {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join(country)
            .join("atcp");
        let files = outputs(country, &archives, instant()?)?;
        assert_eq!(files.len(), n);
        inventory(
            &dir.join("releases"),
            &files.keys().map(|p| dir.join(p)).collect(),
        )?;
        for (path, data) in files {
            artifact(&dir.join(path), &data, true)?;
        }
    }
    for a in archives.values() {
        let mut zip = zip::ZipArchive::new(Cursor::new(&a.bytes))?;
        let mut prior = String::new();
        for i in 0..zip.len() {
            let f = zip.by_index(i)?;
            assert!(f.name()?.as_ref() > prior.as_str());
            prior = f.name()?.into_owned();
            assert_eq!(f.compression(), CompressionMethod::Stored);
            assert_eq!(f.unix_mode(), Some(0o100644));
            let t = f.last_modified().ok_or("missing timestamp")?;
            assert_eq!(
                (
                    t.year(),
                    t.month(),
                    t.day(),
                    t.hour(),
                    t.minute(),
                    t.second()
                ),
                (1980, 1, 1, 0, 0, 0)
            );
        }
    }
    let repo = Repository::new(&archives)?;
    let anchor = TrustState::from_anchor(&repo.root)?;
    let a = &archives[BASE];
    let meta = repo.metadata(a)?;
    for (sig, clock, reason) in [
        (&[0; 64][..], instant()?, "manifest signature"),
        (
            &a.signature[..],
            instant()? + 91 * 86_400_000,
            "export age or digest",
        ),
    ] {
        let err = anchor
            .verify(&meta, clock, 0, BASE, &a.bytes, &a.manifest, sig)
            .err()
            .ok_or("untrusted release accepted")?;
        assert_eq!(
            (err.code.as_str(), err.status, err.detail.as_str()),
            ("aifina.tax.tuf_invalid", 422, reason)
        );
    }
    Ok(())
}

fn unauthorized(e: ProblemDetails) {
    assert_eq!(
        (e.code.as_str(), e.status),
        ("aifina.tax.overlay_slot_unauthorized", 422)
    );
}

#[test]
fn authenticated_overlay_cannot_replace_shipment_vat() -> Result<()> {
    let mut archives = releases()?;
    let ru = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let rules: Vec<Value> = serde_json::from_slice(&fs::read(ru.join("atcp/rules/rules.json"))?)?;
    let vat = rules
        .into_iter()
        .find(|r| r["rule_code"] == "ru.vat.22.direct")
        .ok_or("shipment rule")?;
    assert_eq!(
        vat["condition_cel"],
        "doc_type == 'vat_shipment_22' && base_minor != 0"
    );
    let tmp = tempfile::tempdir()?;
    for case in ["authorized", "undeclared", "declared"] {
        let recipes: Vec<Recipe> =
            serde_json::from_slice(&fs::read(ru.join("atcp/baseline/releases.json"))?)?;
        let mut recipe = recipes
            .into_iter()
            .find(|r| r.manifest["targetRegionCode"] == "77")
            .ok_or("region 77")?;
        for (name, src) in &recipe.sources {
            let path = tmp.path().join(src);
            fs::create_dir_all(path.parent().ok_or("source directory")?)?;
            if name == "rules/rules.json" && case != "authorized" {
                fs::write(path, canonicalize_jcs_bytes(&[&vat])?)?;
            } else {
                fs::copy(ru.join(src), path)?;
            }
        }
        if case == "declared" {
            recipe.manifest["populatedSlots"] = json!(["ru.osno.profit.25.rb", "ru.vat.22.direct"]);
        }
        archives.insert(OVERLAY.into(), build(tmp.path(), recipe)?);
        let repo = Repository::new(&archives)?;
        let root = TrustState::from_anchor(&repo.root)?;
        for name in [BASE, OVERLAY] {
            let a = &archives[name];
            root.verify(
                &repo.metadata(a)?,
                instant()?,
                0,
                name,
                &a.bytes,
                &a.manifest,
                &a.signature,
            )?;
        }
        let base = &archives[BASE];
        let (parent, data) = base.parse()?;
        let a = &archives[OVERLAY];
        let m: Manifest = serde_json::from_slice(&a.manifest)?;
        let range = m
            .parent_base_version_range
            .as_deref()
            .ok_or("missing range")?
            .replace(' ', ", ")
            .parse()?;
        let check = check_overlay(
            &parent.version,
            &range,
            &parent.extension_slots,
            &m.populated_slots,
        );
        if case == "declared" {
            unauthorized(check.expect_err("declared VAT slot"));
            continue;
        }
        check?;
        let result = a.compose(
            &m,
            data,
            ParentPack {
                install_id: TaxId::generate(),
                digest: sha(&base.bytes),
                component_digest: parent.wasm_module_sha256,
            },
        );
        if case == "authorized" {
            let effective = result?;
            assert_eq!(
                effective
                    .rules
                    .iter()
                    .filter(|r| r.rule_code == "ru.osno.profit.25.rb")
                    .count(),
                1
            );
        } else {
            unauthorized(result.err().ok_or("undeclared VAT accepted")?);
        }
    }
    Ok(())
}

#[test]
fn release_inventory_refuses_unexpected_entries() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let expected = BTreeSet::from([dir.path().join("release.atcp")]);
    fs::write(dir.path().join("release.atcp"), [])?;
    inventory(dir.path(), &expected)?;
    fs::write(dir.path().join("stray"), [])?;
    assert!(
        inventory(dir.path(), &expected)
            .expect_err("extra")
            .to_string()
            .starts_with("unexpected release entry")
    );
    Ok(())
}

#[test]
fn signer_rejects_non_development_channels_before_source_access() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for channel in ["stable", "production", ""] {
        let recipe = Recipe {
            manifest: json!({"channel":channel}),
            sources: BTreeMap::from([("rules.json".into(), "missing.json".into())]),
        };
        let err = build(dir.path(), recipe)
            .err()
            .ok_or("forbidden channel signed")?;
        assert_eq!(
            err.to_string(),
            "only development releases may use fixture keys"
        );
    }
    Ok(())
}
