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
const LOCAL_ARCHIVE_FORMAT: &str = "aifina.local_archive.v1";
const LOCAL_ARCHIVE_EXT: &str = "local-archive.json";
const REBUILD_NEXT_ACTION: &str = "Открыть исходный проект и пересобрать";
const REBUILD_HINT: &str = "Открыть исходный проект и пересобрать: open the source project with addon.json and run `aifina pack <project_dir>` to build a verifiable afpkg.v1 package.";

fn local_archive_error(code: &'static str, detail: impl Into<String>) -> ProblemDetails {
    ProblemDetails::from_code(code, detail.into())
        .with_status(422)
        .with_hint(REBUILD_HINT)
}

fn is_hex_file_map(value: Option<&Value>) -> Result<usize> {
    let files = value
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| {
            local_archive_error(
                "aifina.validation.invalid_payload",
                "expected non-empty files hex map",
            )
        })?;
    for (name, encoded) in files {
        let raw_hex = encoded.as_str().ok_or_else(|| {
            local_archive_error(
                "aifina.validation.invalid_payload",
                format!("archive entry `{name}` is not a hex string"),
            )
        })?;
        hex::decode(raw_hex).map_err(|_| {
            local_archive_error(
                "aifina.validation.invalid_payload",
                format!("archive entry `{name}` is not valid hex"),
            )
        })?;
    }
    Ok(files.len())
}

/// Inspect a local archive strictly by JSON content (never trusting its file suffix).
/// Supports both `aifina.local_archive.v1` and legacy `{"files": <hex>, "evidence": ...}` archives.
pub(super) fn classify_local_archive(raw: &str) -> Result<Value> {
    let doc = parse(raw)?;
    let obj = doc.as_object().ok_or_else(|| {
        local_archive_error(
            "aifina.validation.invalid_payload",
            "expected JSON object archive",
        )
    })?;
    match obj.get("format").and_then(Value::as_str) {
        Some(LOCAL_ARCHIVE_FORMAT) => {
            let count = is_hex_file_map(obj.get("files"))?;
            if !obj.contains_key("evidence") {
                return Err(local_archive_error(
                    "aifina.validation.invalid_payload",
                    "local archive missing evidence section",
                ));
            }
            Ok(json!({
                "format": LOCAL_ARCHIVE_FORMAT,
                "legacyFormat": false,
                "catalogEligible": false,
                "publishAllowed": false,
                "uploadAttempts": 0,
                "nextAction": REBUILD_NEXT_ACTION,
                "rebuildHint": REBUILD_HINT,
                "fileCount": count,
                "files": obj["files"],
                "evidence": obj["evidence"],
            }))
        }
        Some(other) => Err(local_archive_error(
            "aifina.sdk.unexpected_archive_format",
            format!("expected local files/evidence archive, got format `{other}`"),
        )),
        None if obj.contains_key("files") && obj.contains_key("evidence") => {
            let count = is_hex_file_map(obj.get("files"))?;
            Ok(json!({
                "format": LOCAL_ARCHIVE_FORMAT,
                "legacyFormat": true,
                "catalogEligible": false,
                "publishAllowed": false,
                "uploadAttempts": 0,
                "nextAction": REBUILD_NEXT_ACTION,
                "rebuildHint": REBUILD_HINT,
                "fileCount": count,
                "files": obj["files"],
                "evidence": obj["evidence"],
            }))
        }
        None => Err(local_archive_error(
            "aifina.sdk.unexpected_archive_format",
            "unrecognized archive content; refusing to infer format from file suffix",
        )),
    }
}

fn read_local_archive(path: &Path) -> Result<Value> {
    let raw = fs::read_to_string(path).map_err(|e| {
        local_archive_error(
            "aifina.validation.invalid_payload",
            format!(
                "cannot read archive `{}` as UTF-8 JSON: {e}",
                path.display()
            ),
        )
    })?;
    let mut info = classify_local_archive(&raw)?;
    info["path"] = json!(path.display().to_string());
    Ok(info)
}

fn reject_archive_for_catalog(path: Option<&Path>) -> Result<Value> {
    let detected = match path {
        None => LOCAL_ARCHIVE_FORMAT.to_owned(),
        Some(p) => match read_local_archive(p) {
            Ok(info) if info["legacyFormat"] == true => "legacy_files_evidence_hex".to_owned(),
            Ok(_) => LOCAL_ARCHIVE_FORMAT.to_owned(),
            Err(err) => err.detail,
        },
    };
    let target = path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "current_project".to_owned());
    Err(local_archive_error(
        "aifina.sdk.local_archive_not_publishable",
        format!(
            "cannot publish or build catalog package from `{target}` ({detected}); uploadAttempts=0"
        ),
    ))
}

fn build_local_archive_payload(
    contents: &BTreeMap<String, String>,
    evidence: &Value,
) -> Result<(String, String)> {
    let package = canonicalize_jcs_string(&json!({
        "format": LOCAL_ARCHIVE_FORMAT,
        "catalogEligible": false,
        "publishAllowed": false,
        "nextAction": REBUILD_NEXT_ACTION,
        "files": contents,
        "evidence": evidence,
    }))
    .map_err(invalid)?;
    let digest = jcs_sha256_hex(&package).map_err(invalid)?;
    Ok((digest, package))
}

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
        ["pack", path] if *path != "build" && Path::new(path).is_file() => {
            return reject_archive_for_catalog(Some(Path::new(path)));
        }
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
        ["help"] | ["--help"] | ["-h"] => {
            return docs_resource::help_report(
                &docs_resource::resolve_docs_root(),
                docs_resource::DEFAULT_SDK_RELEASE,
                docs_resource::DEFAULT_LANGUAGE,
            );
        }
        ["help", rest @ ..] => {
            let (flags, _) = commands::parse_flags(rest, &["--version", "--lang"])?;
            return docs_resource::help_report(
                &docs_resource::resolve_docs_root(),
                flag_or(&flags, "--version", docs_resource::DEFAULT_SDK_RELEASE),
                flag_or(&flags, "--lang", docs_resource::DEFAULT_LANGUAGE),
            );
        }
        ["docs", "search", query, rest @ ..] => {
            let (flags, _) = commands::parse_flags(rest, &["--version", "--lang", "--limit"])?;
            let limit = flag_or(&flags, "--limit", "10")
                .parse::<usize>()
                .map_err(invalid)?;
            return docs_resource::search_docs(
                &docs_resource::resolve_docs_root(),
                query,
                limit,
                flag_or(&flags, "--version", docs_resource::DEFAULT_SDK_RELEASE),
                flag_or(&flags, "--lang", docs_resource::DEFAULT_LANGUAGE),
            );
        }
        ["docs", "show", operation_key, rest @ ..] => {
            let (flags, _) = commands::parse_flags(rest, &["--version", "--lang"])?;
            return docs_resource::show_operation(
                &docs_resource::resolve_docs_root(),
                operation_key,
                flag_or(&flags, "--version", docs_resource::DEFAULT_SDK_RELEASE),
                flag_or(&flags, "--lang", docs_resource::DEFAULT_LANGUAGE),
            );
        }
        ["docs", "verify-candidate", path] => {
            return docs_resource::verify_candidate(
                &docs_resource::resolve_docs_root(),
                Path::new(path),
            );
        }
        ["inspect", "sdk"] => {
            return tools::invoke("aifina_inspect_sdk", &json!({"target":"sdk"})).await;
        }
        ["inspect", "sdk", target, rest @ ..] => {
            let (flags, include_slots, include_commands) = parse_inspect_flags(rest)?;
            let mut payload = json!({
                "target": target,
                "includeSlots": include_slots,
                "includeCommands": include_commands,
            });
            if let Some(v) = flags.get("--version").and_then(|vs| vs.last()) {
                payload["version"] = json!(v);
            }
            if let Some(l) = flags.get("--lang").and_then(|vs| vs.last()) {
                payload["language"] = json!(l);
            }
            if let Some(r) = flags.get("--role").and_then(|vs| vs.last()) {
                payload["role"] = json!(r);
            }
            return tools::invoke("aifina_inspect_sdk", &payload).await;
        }
        ["inspect", "archive", path] => return read_local_archive(Path::new(path)),
        ["inspect", "package", path] => return addon::verify_package(Path::new(path), false),
        ["inspect", "package", path, "--ephemeral"] => {
            return addon::verify_package(Path::new(path), true);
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
        ["pack"] => {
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
                contents.insert(name.clone(), hex::encode(bytes));
            }
            if contents.is_empty() {
                return Err(invalid("empty project"));
            }
            let (digest, package) = build_local_archive_payload(&contents, &evidence)?;
            let path = format!("dist/{digest}.{LOCAL_ARCHIVE_EXT}");
            create(&path, package.as_bytes())?;
            return Ok(json!({
                "package": path,
                "format": LOCAL_ARCHIVE_FORMAT,
                "catalogEligible": false,
                "publishAllowed": false,
                "uploadAttempts": 0,
                "nextAction": REBUILD_NEXT_ACTION,
                "rebuildHint": REBUILD_HINT,
            }));
        }
        ["publish"] => return reject_archive_for_catalog(None),
        ["publish", path] => return reject_archive_for_catalog(Some(Path::new(path))),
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
                "expected help, docs search|show|verify-candidate, init, add page|hook, dev, check --json, inspect sdk|archive, test, replay, pack, pack build, publish, upgrade, studio promote, sdk package or mcp dev",
            ));
        }
    }
    Ok(json!({"created":args}))
}

fn flag_or<'a>(flags: &'a BTreeMap<String, Vec<String>>, key: &str, default: &'a str) -> &'a str {
    flags
        .get(key)
        .and_then(|v| v.last())
        .map_or(default, String::as_str)
}

fn parse_inspect_flags(args: &[&str]) -> Result<(BTreeMap<String, Vec<String>>, bool, bool)> {
    let (mut flags, mut include_slots, mut include_commands, mut i) =
        (BTreeMap::<String, Vec<String>>::new(), false, false, 0);
    while i < args.len() {
        match args[i] {
            "--include-slots" => include_slots = true,
            "--include-commands" => include_commands = true,
            k @ ("--version" | "--lang" | "--role") => {
                i += 1;
                let v = args
                    .get(i)
                    .copied()
                    .ok_or_else(|| invalid(format!("missing value for {k}")))?;
                flags.entry(k.to_owned()).or_default().push(v.to_owned());
            }
            other
                if other.starts_with("--version=")
                    || other.starts_with("--lang=")
                    || other.starts_with("--role=") =>
            {
                let (k, v) = other.split_once('=').ok_or_else(|| invalid(other))?;
                flags.entry(k.to_owned()).or_default().push(v.to_owned());
            }
            other => return Err(invalid(format!("unknown flag: {other}"))),
        }
        i += 1;
    }
    Ok((flags, include_slots, include_commands))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_contents() -> BTreeMap<String, String> {
        let mut contents = BTreeMap::new();
        contents.insert(
            "studio/page.aifina.yaml".to_owned(),
            hex::encode(b"form: {}"),
        );
        contents
    }

    #[test]
    fn local_archive_marks_v1_and_reads_legacy_hex() {
        let evidence = json!({"project": {"files": {}}, "dualDb": true, "hooks": []});
        let (digest, encoded) =
            build_local_archive_payload(&sample_contents(), &evidence).expect("build archive");
        assert!(!digest.is_empty());

        let v1 = classify_local_archive(&encoded).expect("read v1 local archive");
        assert_eq!(v1["format"], LOCAL_ARCHIVE_FORMAT);
        assert_eq!(v1["legacyFormat"], false);
        assert_eq!(v1["catalogEligible"], false);
        assert_eq!(v1["publishAllowed"], false);
        assert_eq!(v1["uploadAttempts"], 0);
        assert_eq!(v1["nextAction"], REBUILD_NEXT_ACTION);
        assert_eq!(v1["fileCount"], 1);

        let legacy_raw = canonicalize_jcs_string(&json!({
            "files": sample_contents(),
            "evidence": evidence,
        }))
        .expect("legacy json");
        let legacy = classify_local_archive(&legacy_raw).expect("read legacy local archive");
        assert_eq!(legacy["format"], LOCAL_ARCHIVE_FORMAT);
        assert_eq!(legacy["legacyFormat"], true);
        assert_eq!(legacy["catalogEligible"], false);
        assert_eq!(legacy["publishAllowed"], false);
        assert_eq!(legacy["uploadAttempts"], 0);
        assert_eq!(legacy["nextAction"], REBUILD_NEXT_ACTION);
    }

    #[test]
    fn local_archive_ignores_suffix_and_rejects_wrong_types() {
        let dir = tempfile::tempdir().expect("tempdir");
        let renamed_legacy = dir.path().join("renamed-legacy.afpkg");
        let legacy_raw = json!({
            "files": sample_contents(),
            "evidence": {"dualDb": true}
        })
        .to_string();
        fs::write(&renamed_legacy, &legacy_raw).expect("write renamed legacy");

        // Local read still succeeds even after renaming to `.afpkg`.
        let local = read_local_archive(&renamed_legacy).expect("local read after rename");
        assert_eq!(local["legacyFormat"], true);
        assert_eq!(local["catalogEligible"], false);

        // Catalog build / publish must reject even with `.afpkg` suffix and repeat deterministically.
        for _ in 0..2 {
            let err = reject_archive_for_catalog(Some(&renamed_legacy))
                .expect_err("legacy renamed .afpkg must be rejected");
            assert_eq!(err.status, 422);
            assert_eq!(err.code, "aifina.sdk.local_archive_not_publishable");
            assert!(err.detail.contains("legacy_files_evidence_hex"));
            assert!(err.detail.contains("uploadAttempts=0"));
            assert!(
                err.hint
                    .as_deref()
                    .unwrap_or("")
                    .contains(REBUILD_NEXT_ACTION)
            );
        }

        // Wrong format (`afpkg.v1`), invalid hex, and non-JSON garbage must fail classification.
        for bad in [
            r#"{"format":"afpkg.v1","files":{}}"#,
            r#"{"format":"aifina.local_archive.v1","files":{"a":"not-hex"},"evidence":{}}"#,
            r#"{"format":"aifina.local_archive.v1","files":{},"evidence":{}}"#,
            r#"{"format":"aifina.local_archive.v1","files":{"a":"00"}}"#,
            r#"{"other":true}"#,
            "not-json",
        ] {
            let err = classify_local_archive(bad).expect_err("invalid archive must fail");
            assert_eq!(err.status, 422, "{bad}");
        }
    }

    #[tokio::test]
    async fn publish_and_pack_file_reject_without_writes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let renamed_v1 = dir.path().join("archive.afpkg");
        let (_, encoded) =
            build_local_archive_payload(&sample_contents(), &json!({"dualDb": true}))
                .expect("build archive");
        fs::write(&renamed_v1, &encoded).expect("write archive");
        let path_str = renamed_v1.display().to_string();

        let publish_dir = dir.path().join("publish_out");
        fs::create_dir_all(&publish_dir).expect("create publish dir");

        for argv in [
            vec!["publish".to_owned()],
            vec!["publish".to_owned(), path_str.clone()],
            vec!["pack".to_owned(), path_str.clone()],
        ] {
            for _ in 0..2 {
                let err = command(&argv)
                    .await
                    .expect_err("must refuse catalog publish");
                assert_eq!(err.status, 422);
                assert_eq!(err.code, "aifina.sdk.local_archive_not_publishable");
                assert!(
                    err.hint
                        .as_deref()
                        .unwrap_or("")
                        .contains(REBUILD_NEXT_ACTION)
                );
            }
        }
        let entries: Vec<_> = fs::read_dir(&publish_dir)
            .expect("read publish dir")
            .collect();
        assert!(
            entries.is_empty(),
            "zero artifacts must be written to publish dir"
        );
    }
}
