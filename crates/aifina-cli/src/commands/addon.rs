//! Single-document Enterprise starter. Check, dev, pack and MCP share one input snapshot.
use super::sha256_hex;
use crate::{Result, invalid, parse};
use aifina_core::{Money, canonicalize_jcs_bytes};
use aifina_docs::posting_sandbox::{PostingEvent, PostingSandbox};
use aifina_studio::{
    application::overlay_sandbox::{RevisionCommand, effect_topic, local_operation},
    domain::key_ledger_reconciler::{IrKeyLedger, physical_name},
    ui_plugin_l1::{ContributionRegistry, PluginTrustTier, UiPluginContributionV1},
};
use aifina_wasm_host::{DeploymentProfile, WasmHostRuntime};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

mod output;
const IR: &str = "addon.json";
const WASM: &str = "hooks/hook.wasm";
const TEMPLATE: &str = "templates/voucher.typ";
macro_rules! starter {
    ($($path:literal),*) => {
        &[$(($path, include_bytes!(concat!("../../../../examples/extensions/tourism/", $path)) as &[u8])),*]
    };
}
const STARTER: &[(&str, &[u8])] = starter!(
    "addon.json",
    "fixture.json",
    "templates/voucher.typ",
    "hooks/Cargo.toml",
    "hooks/Cargo.lock",
    "hooks/aifina-docs.wit",
    "hooks/src/lib.rs",
    "hooks/hook.wasm"
);

fn jcs(v: &Value) -> Result<Vec<u8>> {
    canonicalize_jcs_bytes(v).map_err(invalid)
}

pub(crate) fn init(name: &str) -> Result<Value> {
    let slug = name.replace('-', "_");
    if slug.is_empty()
        || slug.len() > 41
        || !slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        || slug.ends_with('_')
    {
        return Err(invalid(
            "Use a lowercase add-on name ending in a letter or digit",
        ));
    }
    fs::create_dir(name).map_err(invalid)?;
    for &(path, data) in STARTER {
        let file = Path::new(name).join(path);
        if let Some(dir) = file.parent() {
            fs::create_dir_all(dir).map_err(invalid)?;
        }
        if path == IR {
            let raw = std::str::from_utf8(data)
                .map_err(invalid)?
                .replace("demo.tourism", &format!("demo.{slug}"));
            let mut ast = parse(&raw)?;
            refresh_digest(&mut ast)?;
            fs::write(file, serde_json::to_string_pretty(&ast).map_err(invalid)?)
                .map_err(invalid)?;
        } else {
            fs::write(file, data).map_err(invalid)?;
        }
    }
    fs::write(
        Path::new(name).join(".gitignore"),
        "/dist/\n/hooks/target/\n",
    )
    .map_err(invalid)?;
    Ok(json!({"created":name,"moduleKey":format!("demo.{slug}")}))
}

fn refresh_digest(ast: &mut Value) -> Result<()> {
    let gates = ast["publishGates"]
        .as_object_mut()
        .ok_or_else(|| invalid("publishGates"))?;
    let mut att = gates
        .remove("attestation")
        .filter(Value::is_object)
        .ok_or_else(|| invalid("attestation"))?;
    if !att["signatureEd25519"].is_null() {
        return Err(invalid("Expected an unsigned development IR"));
    }
    att["bundleAstSha256"] = format!("sha256:{}", sha256_hex(&jcs(ast)?)).into();
    ast["publishGates"]["attestation"] = att;
    Ok(())
}

type Files = BTreeMap<&'static str, Vec<u8>>;
fn snapshot(root: &Path) -> Result<Files> {
    let mut files = Files::new();
    for entry in walkdir::WalkDir::new(root).into_iter().filter_entry(|e| {
        e.depth() == 0 || !matches!(e.file_name().to_str(), Some("target" | "dist" | ".git"))
    }) {
        let e = entry.map_err(invalid)?;
        if e.file_type().is_dir() {
            continue;
        }
        let relative = e.path().strip_prefix(root).map_err(invalid)?;
        if e.file_type().is_symlink()
            || relative
                .extension()
                .is_some_and(|x| x.eq_ignore_ascii_case("sql"))
        {
            return Err(invalid(
                "Zero-DDL add-ons forbid SQL migrations (including ALTER TABLE) and links",
            )
            .with_hint("Remove SQL files and links. Declare fields in addon.json."));
        }
        if matches!(
            relative.extension().and_then(|s| s.to_str()),
            Some("wasm" | "cel" | "yaml" | "yml")
        ) && relative != Path::new(WASM)
        {
            return Err(invalid(
                "Declare CEL and UI in addon.json and use only hooks/hook.wasm",
            ));
        }
    }
    for &(name, _) in STARTER {
        let path = root.join(name);
        let meta = path
            .symlink_metadata()
            .map_err(|e| invalid(format!("{name}: {e}")))?;
        if !meta.is_file() || meta.len() > super::MAX_BYTES {
            return Err(invalid(name));
        }
        let data = fs::read(path).map_err(invalid)?;
        if name != WASM {
            let text = std::str::from_utf8(&data).map_err(invalid)?;
            let words = text
                .split(|c: char| !c.is_ascii_alphabetic())
                .filter(|s| !s.is_empty());
            if words
                .clone()
                .zip(words.skip(1))
                .any(|(a, b)| a.eq_ignore_ascii_case("alter") && b.eq_ignore_ascii_case("table"))
            {
                return Err(invalid("ALTER TABLE is forbidden in zero-DDL add-ons")
                    .with_hint("Declare fields in addon.json instead of applying SQL."));
            }
        }
        files.insert(name, data);
    }
    if files["hooks/aifina-docs.wit"] != include_bytes!("../../../../contracts/wit/aifina-docs.wit")
    {
        return Err(invalid("Restore the canonical document posting WIT"));
    }
    Ok(files)
}

fn fixtures(bytes: &[u8], fixture: &Value) -> Result<Value> {
    let runtime =
        WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, true).map_err(invalid)?;
    let guest = PostingSandbox::prepare_checked(&runtime, bytes, "{}".into())?;
    let total: Money = serde_json::from_value(fixture["total"].clone()).map_err(invalid)?;
    let mut runs = Vec::new();
    for minor in [0, 1, 2, 99, 100, 101, total.minor] {
        let amount = Money::new(minor, total.currency).map_err(invalid)?;
        let event = PostingEvent {
            extension: &serde_json::from_value(fixture["extensionId"].clone()).map_err(invalid)?,
            org: &serde_json::from_value(fixture["orgId"].clone()).map_err(invalid)?,
            document: &serde_json::from_value(fixture["documentId"].clone()).map_err(invalid)?,
            total: amount.into(),
            kill_state: Default::default(),
        };
        guest.before_post(&event).map_err(|e| e.problem())?;
        let delta = guest.on_post(&event).map_err(|e| e.problem())?;
        delta.validate(&[]).map_err(|e| e.problem())?;
        let mut debit = 0i128;
        let mut lines = Vec::new();
        for l in delta.lines {
            if l.debit.currency != total.currency
                || l.debit.minor < 0
                || l.credit.minor < 0
                || (l.debit.minor != 0 && l.credit.minor != 0)
            {
                return Err(invalid("Expected single-sided lines in document currency"));
            }
            debit += i128::from(l.debit.minor);
            lines.push(json!({"accountId":l.account_id,"debit":l.debit,"credit":l.credit}));
        }
        if debit != i128::from(minor) {
            return Err(invalid("Voucher postings must cover the document total"));
        }
        runs.push(json!({"total":amount,"lines":lines}));
    }
    Ok(Value::Array(runs))
}

fn renderer_node(node: &Value) -> Result<Value> {
    let mut props = node.get("props").cloned().unwrap_or_else(|| json!({}));
    if !props.is_object() || props.get("component").is_some() || props.get("children").is_some() {
        return Err(invalid("Invalid node props"));
    }
    props["component"] = node["component"].clone();
    if let Some(children) = node["children"].as_array() {
        props["children"] =
            Value::Array(children.iter().map(renderer_node).collect::<Result<_>>()?);
    }
    Ok(props)
}
fn check(files: &Files) -> Result<(Value, Value)> {
    let read = |name: &str| parse(std::str::from_utf8(&files[name]).map_err(invalid)?);
    let mut ast = read(IR)?;
    let fixture = read("fixture.json")?;
    let module = ast["moduleKey"]
        .as_str()
        .ok_or_else(|| invalid("moduleKey"))?
        .to_owned();
    let (key, sandbox) = local_operation("studio.overlay.publish");
    let cmd = RevisionCommand::parse(
        key,
        &json!({"moduleKey":module,"revisionId":"cst_01J00000000000000000000001","expectedGeneration":0,"isSandbox":true,"bundle":ast}),
        sandbox,
    )?;
    let bundle = cmd.bundle()?.ok_or_else(|| invalid("Missing IR"))?;
    let doc = &ast["documents"][0];
    let hook = &doc["proCodeHooks"][0];
    aifina_wasm_host::validate_posting_hook_module(&files[WASM])?;
    if ast["storageTier"] != "zero_ddl_cst"
        || ast["documents"].as_array().map(Vec::len) != Some(1)
        || doc["proCodeHooks"].as_array().map(Vec::len) != Some(1)
        || doc["printTemplates"][0]["typstSourcePath"] != TEMPLATE
        || !bundle.posting_rules().is_empty()
        || hook["sha256Wasm"] != sha256_hex(&files[WASM])
    {
        return Err(invalid("Expected a single zero-DDL document with the pinned posting component and preview template").with_hint("Set documents[0].proCodeHooks[0].sha256Wasm to the SHA-256 of hooks/hook.wasm and keep the starter layout."));
    }
    let ledger: IrKeyLedger = serde_json::from_value(ast["keyLedger"].clone()).map_err(invalid)?;
    let mut tables = BTreeSet::new();
    for (uid, entry) in ledger.entries() {
        let name = physical_name(&module, uid)?;
        aifina_schema_gen::promote_ddl::validate_plg_table_name(&name).map_err(invalid)?;
        if entry.promotion.is_some()
            || (matches!(entry.kind.as_str(), "document" | "catalog") && !tables.insert(name))
        {
            return Err(invalid(
                "Promotions or colliding physical names are forbidden",
            ));
        }
    }
    let registry = ContributionRegistry::default();
    let mut slot = None;
    let extension_ulid =
        serde_json::from_value::<aifina_core::ExtensionId>(fixture["extensionId"].clone())
            .map_err(invalid)?;
    for page in ast["pages"].as_array().ok_or_else(|| invalid("pages"))? {
        let children = page["ui_nodes"]
            .as_array()
            .ok_or_else(|| invalid("ui_nodes"))?
            .iter()
            .map(renderer_node)
            .collect::<Result<Vec<_>>>()?;
        for target in page["slots"].as_array().ok_or_else(|| invalid("slots"))? {
            for node in &children {
                let contribution = UiPluginContributionV1 {
                    extension_ulid: extension_ulid.clone(),
                    extension_slug: module.clone(),
                    module_id: module.clone(),
                    trust_tier: PluginTrustTier::Community,
                    target_slot: target.as_str().ok_or_else(|| invalid("slot"))?.into(),
                    priority: 0,
                    ui_schema_v2: node.clone(),
                };
                slot = Some(registry.register(contribution)?);
            }
        }
        crate::tools::validate_ui(json!({
            "schemaVersion":"aifina.ui/v2","schemaId":module,"entityRef":format!("doc.{}",doc["key"].as_str().ok_or_else(||invalid("key"))?),
            "revisionId":cmd.revision_id,"brandOklch":["0.62","0.14","245"],"title":ast["title"],
            "namedSlots":page["slots"],"root":{"id":"page_root","component":"AfPage","children":children}
        }))?;
    }
    let slot = slot.ok_or_else(|| invalid("Missing UI contribution"))?;
    let runs = fixtures(&files[WASM], &fixture)?;
    refresh_digest(&mut ast)?;

    let report = json!({"moduleKey":module,"tables":tables,"slot":slot,"fixtures":runs,"topic":effect_topic(key,cmd.is_sandbox),"balanced":true,"astDigest":bundle.ast_digest()?});
    Ok((ast, report))
}

// The immutable snapshot can be rendered while Studio compiles its IR schema.
// Do not expose an artifact unless both operations succeeded.
fn preview(root: &Path, files: &Files, persist: bool) -> Result<Value> {
    std::thread::scope(|scope| {
        let worker = scope.spawn(|| output::render(files));
        let (_, mut report) = check(files)?;
        let pdf = worker
            .join()
            .map_err(|_| invalid("Preview worker stopped"))??;
        report["artifact"] = output::artifact(root, pdf, persist)?;
        Ok(report)
    })
}

pub(crate) fn verify_package(path: &Path, ephemeral_key: bool) -> Result<Value> {
    let bytes = fs::read(path).map_err(invalid)?;
    let actual_digest = sha256_hex(&bytes);
    if let Some(stem) = path.file_stem().and_then(|s| s.to_str())
        && stem.len() == 64
        && stem.bytes().all(|b| b.is_ascii_hexdigit())
        && !stem.eq_ignore_ascii_case(&actual_digest)
    {
        return Err(invalid(format!(
            "afpkg filename digest `{stem}` does not match file SHA-256 `{actual_digest}`"
        )));
    }
    let profile = output::PackageProfile::from_env()?;
    output::verify_afpkg_suitability(&bytes, ephemeral_key, &profile)
}

pub(crate) fn run(action: &str, root: &Path) -> Result<Value> {
    let mut files = snapshot(root)?;
    if matches!(action, "dev" | "preview") {
        return preview(root, &files, action == "dev");
    }
    let (ast, report) = check(&files)?;
    match action {
        "pack" => {
            files.insert(IR, jcs(&ast)?);
            output::pack(root, files, &ast, &report)
        }
        "inspect" => Ok(
            json!({"moduleKey":ast["moduleKey"],"catalogs":ast["catalogs"],"documents":ast["documents"],"pages":ast["pages"]}),
        ),
        _ => Ok(report),
    }
}

pub(crate) async fn watch(root: &Path) -> Result<Value> {
    let mut last = None;
    loop {
        let current = snapshot(root);
        let fingerprint = current
            .as_ref()
            .map(|files| {
                files
                    .iter()
                    .map(|(k, v)| (*k, sha256_hex(v)))
                    .collect::<Vec<_>>()
            })
            .map_err(|e| e.detail.clone());
        if last.as_ref() != Some(&fingerprint) {
            let result = current.and_then(|files| preview(root, &files, true));
            match result {
                Ok(v) => println!("{}", crate::canonicalize_jcs_string(&v).map_err(invalid)?),
                Err(e) if last.is_none() => return Err(e),
                Err(e) => eprintln!("{}", crate::canonicalize_jcs_string(&e).map_err(invalid)?),
            }
            last = Some(fingerprint);
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_package_rejects_mismatched_digest_filename() {
        let dir = tempfile::tempdir().expect("tempdir");
        let bad = dir.path().join(format!("{}.afpkg", "0".repeat(64)));
        fs::write(&bad, b"{}").expect("write file");
        let err = verify_package(&bad, false).expect_err("digest mismatch must fail");
        assert!(
            err.detail.contains("does not match file SHA-256"),
            "{}",
            err.detail
        );
    }
}
