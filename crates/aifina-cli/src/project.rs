use super::*;
use aifina_core::{DocumentId, ExtensionId, Money, OrgId, PrefixedUlid, jcs_sha256_hex};
use aifina_studio::application::bundle_service::AxiomaIrBundle;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};
const WIT: &str = include_str!("../../../contracts/wit/aifina-docs.wit");

fn create(path: &str, bytes: &[u8]) -> Result<()> {
    let p = Path::new(path);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(invalid)?
    }
    fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(p)
        .and_then(|mut f| f.write_all(bytes))
        .map_err(invalid)
}
pub(super) fn validate_module(bytes: &[u8]) -> Result<()> {
    let mut features = wasmparser::WasmFeatures::default();
    features.set(wasmparser::WasmFeatures::FLOATS, false);
    wasmparser::Validator::new_with_features(features)
        .validate_all(bytes)
        .map_err(invalid)?;
    Ok(())
}
fn files() -> Result<Vec<PathBuf>> {
    let mut result = Vec::new();
    for dir in ["studio", "hooks", "fixtures"] {
        if !Path::new(dir).exists() {
            continue;
        }
        for item in walkdir::WalkDir::new(dir)
            .max_depth(8)
            .into_iter()
            .filter_entry(|e| e.file_name() != "target")
        {
            let e = item.map_err(invalid)?;
            if e.file_type().is_file() {
                result.push(e.into_path())
            }
        }
    }
    result.sort();
    Ok(result)
}
fn check() -> Result<Value> {
    let mut entries = BTreeMap::new();
    for path in files()? {
        let name = path
            .to_str()
            .ok_or_else(|| invalid("non UTF-8 project path"))?;
        let bytes = fs::read(tools::file(name)?).map_err(invalid)?;
        match path.extension().and_then(|e| e.to_str()) {
            Some("yaml") => {
                use aifina_studio::domain::invalid as invalid_form;
                if path.parent() != Some(Path::new("studio"))
                    || !(name.ends_with(".aifina.yaml") || name.ends_with(".axioma.yaml"))
                {
                    return Err(invalid_form(
                        "Expected studio/*.aifina.yaml or studio/*.axioma.yaml",
                    ));
                }
                let content = std::str::from_utf8(&bytes).map_err(invalid_form)?;
                aifina_studio::adapters::yaml_loader::load(content)?;
            }
            Some("wit") => {
                wit_parser::Resolve::default()
                    .push_file(&path)
                    .map_err(invalid)?;
            }
            Some("wasm") => validate_module(&bytes)?,
            Some("json") => {
                parse(std::str::from_utf8(&bytes).map_err(invalid)?)?;
            }
            _ => (),
        }
        entries.insert(name.to_owned(), hex::encode(Sha256::digest(&bytes)));
    }
    Ok(json!({"files":entries,"digest":jcs_sha256_hex(&entries).map_err(invalid)?}))
}
pub(super) fn replay(id: &str, path: &Path) -> Result<Value> {
    use aifina_docs::posting_sandbox::{PostingEvent, PostingSandbox};
    use aifina_wasm_host::{DeploymentProfile, WasmHostRuntime};
    let document = DocumentId::parse(id).map_err(invalid)?;
    let data =
        parse(&fs::read_to_string(tools::file(&format!("fixtures/{id}.json"))?).map_err(invalid)?)?;
    let bytes = fs::read(path).map_err(invalid)?;
    validate_module(&bytes)?;
    let runtime =
        WasmHostRuntime::new(DeploymentProfile::OfficeDesktop4GiB, true).map_err(invalid)?;
    let guest = PostingSandbox::prepare(&runtime, &bytes).map_err(invalid)?;
    let event = PostingEvent {
        extension: &serde_json::from_value::<ExtensionId>(data["extension"].clone())
            .map_err(invalid)?,
        org: &serde_json::from_value::<OrgId>(data["org"].clone()).map_err(invalid)?,
        document: &document,
        total: serde_json::from_value::<Money>(data["total"].clone())
            .map_err(invalid)?
            .into(),
        kill_state: Default::default(),
    };
    guest.before_post(&event).map_err(|e| e.problem())?;
    let (delta, instructions, memory) = guest.on_post_profiled(&event).map_err(|e| e.problem())?;
    delta.validate(&[]).map_err(|e| e.problem())?;
    let lines=delta.lines.iter().map(|l|json!({"lineId":l.line_id,"accountId":l.account_id,"debit":l.debit,"credit":l.credit})).collect::<Vec<_>>();
    Ok(
        json!({"lines":lines,"instructionCount":instructions,"memoryUsageKiB":memory,"moduleSizeKiB":bytes.len().div_ceil(1024)}),
    )
}
pub(super) async fn test(dual: bool, filter: Option<&str>, scope: &str) -> Result<Value> {
    let report = check()?;
    aifina_store_sqlite::adapters::sdk::check_baseline().map_err(invalid)?;
    let mut runs = Vec::new();
    let paths = files()?;
    if matches!(scope, "wasm" | "all") {
        for wasm in paths
            .iter()
            .filter(|p| p.extension().is_some_and(|e| e == "wasm"))
        {
            let mut count = 0;
            for id in paths
                .iter()
                .filter_map(|p| p.file_stem()?.to_str())
                .filter(|s| s.starts_with("doc_") && filter.is_none_or(|f| s.contains(f)))
            {
                runs.push(replay(id, wasm)?);
                count += 1;
            }
            if count == 0 {
                return Err(invalid("hook needs a document replay fixture"));
            }
        }
    }
    if dual {
        let url = std::env::var("AIFINA_SDK_PG_URL")
            .map_err(|_| invalid("AIFINA_SDK_PG_URL must connect as axioma_app"))?;
        if !aifina_store_pg::adapters::sdk::check_role(&url)
            .await
            .map_err(invalid)?
        {
            return Err(invalid(
                "PG19 application role with forced tenant isolation required",
            ));
        }
    }
    Ok(json!({"project":report,"dualDb":dual,"hooks":runs}))
}
pub(super) async fn command(argv: &[String]) -> Result<Value> {
    let args: Vec<_> = argv.iter().map(String::as_str).collect();
    use commands::addon;
    match args.as_slice() {
        ["init", "--template=enterprise-addon", name] => return addon::init(name),
        ["check", "--json", path] => return addon::run("check", Path::new(path)),
        ["pack", path] if *path != "build" => return addon::run("pack", Path::new(path)),
        ["dev", "--once"] => return addon::run("dev", Path::new(".")),
        ["dev", "--once", path] => return addon::run("dev", Path::new(path)),
        ["dev", path] => return addon::watch(Path::new(path)).await,
        ["check"] | ["check", "--json"] | ["pack"] | ["dev"]
            if Path::new("addon.json").exists() =>
        {
            if args[0] == "dev" {
                return addon::watch(Path::new(".")).await;
            }
            return addon::run(args[0], Path::new("."));
        }
        ["init"] => {
            create(
                "AGENTS.md",
                b"Validate extensions with aifina check --json and aifina test --dual-db.\n",
            )?;
            create("CLAUDE.md", b"@AGENTS.md\n")?;
            fs::create_dir_all("studio").map_err(invalid)?;
        }
        ["add", "page"] => {
            let form = json!({"form":{"schema_id":"extension.page","revision_id":PrefixedUlid::generate("cst").map_err(invalid)?,"entity_ref":"extension.record","title":"Extension page","nodes":[{"id":"name","component":"AfField","bind":"/name","fieldKind":"text","label":"Name"}]}});
            create(
                "studio/page.aifina.yaml",
                canonicalize_jcs_string(&form).map_err(invalid)?.as_bytes(),
            )?;
        }
        ["add", "hook"] => {
            create("hooks/wit/aifina-docs.wit", WIT.as_bytes())?;
            create("hooks/Cargo.toml",b"[package]\nname='document-hook'\nversion='0.1.0'\nedition='2024'\n[lib]\ncrate-type=['cdylib']\n[dependencies]\nwit-bindgen='0.57.1'\n[workspace]\n")?;
            create("hooks/src/lib.rs",b"wit_bindgen::generate!({world:\"doc-posting-hook\"});\nstruct Hook;\nimpl Guest for Hook {fn before_post(_:DocEvent)->Result<(),PostingError>{Ok(())} fn on_post(_:DocEvent)->Result<PostingDelta,PostingError>{Ok(PostingDelta{lines:Vec::new()})}}\nexport!(Hook);\n")?;
        }
        ["check"] | ["check", "--json"] => return check(),
        ["inspect", "sdk"] => {
            return tools::invoke("aifina_inspect_sdk", &json!({"target":"sdk"})).await;
        }
        ["test"] => return test(false, None, "all").await,
        ["test", "--dual-db"] => return test(true, None, "all").await,
        ["replay", id] => return replay(id, &tools::file("hooks/hook.wasm")?),
        ["upgrade", from, to, "--explain"] => {
            let load =
                |s: &str| AxiomaIrBundle::parse(&fs::read(tools::file(s)?).map_err(invalid)?);
            let old = load(from)?;
            let new = load(to)?;
            new.reconcile(&old)?;
            return Ok(json!({"from":old.ast_digest()?,"to":new.ast_digest()?,"compatible":true}));
        }
        ["pack"] | ["publish"] => {
            let evidence = test(true, None, "all").await?;
            let mut contents = BTreeMap::new();
            let manifest = evidence["project"]["files"]
                .as_object()
                .ok_or_else(|| invalid("missing manifest"))?;
            for (name, digest) in manifest {
                let bytes = fs::read(tools::file(name)?).map_err(invalid)?;
                if digest.as_str() != Some(&hex::encode(Sha256::digest(&bytes))) {
                    return Err(invalid("source changed during packaging"));
                }
                contents.insert(name, hex::encode(bytes));
            }
            if contents.is_empty() {
                return Err(invalid("empty project"));
            }
            let package = canonicalize_jcs_string(&json!({"files":contents,"evidence":evidence}))
                .map_err(invalid)?;
            let digest = jcs_sha256_hex(&package).map_err(invalid)?;
            let dir = if args == ["publish"] {
                std::env::var("AIFINA_SDK_PUBLISH_DIR").map_err(invalid)?
            } else {
                "dist".into()
            };
            let path = format!("{dir}/{digest}.afpkg");
            create(&path, package.as_bytes())?;
            return Ok(json!({"package":path}));
        }
        ["studio", "promote", rest @ ..] => return commands::studio_promote::run(rest),
        ["sdk", "package", rest @ ..] => return commands::sdk_package::run(rest),
        ["pack", "build", rest @ ..] => return commands::pack_build::run(rest),
        ["dev"] => {
            fs::create_dir_all(".aifina").map_err(invalid)?;
            loop {
                let report = check().or_else(|p| serde_json::to_value(p).map_err(invalid))?;
                let raw = canonicalize_jcs_string(&report).map_err(invalid)?;
                aifina_store_sqlite::adapters::sdk::record_inspection(&raw).map_err(invalid)?;
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            }
        }
        _ => {
            return Err(invalid(
                "expected init, add page|hook, dev, check --json, inspect sdk, test, replay, pack, pack build, publish, upgrade, studio promote, sdk package or mcp dev",
            ));
        }
    }
    Ok(json!({"created":args}))
}
