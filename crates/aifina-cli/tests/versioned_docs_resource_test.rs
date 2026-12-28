//! Integration tests for the installed versioned SDK docs bundle (G36b / Z329).
//!
//! Exercises the compiled `aifina` CLI binary from an empty project directory without
//! network access, covering A2 default reads, legacy A1 rollback reads, MCP parity,
//! incomplete-install failures when resources are deleted, tampered-article rejection,
//! and Z329 candidate drift rejections.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::{Value, json};

const BUNDLE_REV: &str = "b8637fda26e7c3c74be927edff9d8d76bd3b86ce";
const A2_RU_URI: &str = "docs://aifina/A2/ru/ent.order.save/v1.1.0";
const A1_RU_URI: &str = "docs://aifina/A1/ru/ent.order.save/v1.0.0";
const A2_SNAPSHOT_ID: &str = "aifina-a2-docs-index-v1-455fb1e0a33e";
const REQUIRED_FILES: [&str; 6] = [
    "contracts/aifina-a2-docs-index-v1.json",
    "contracts/aifina-a2-agent-index-v1.json",
    "contracts/sales-order-v1.contract.json",
    "docs/aifina/A1/ru/ent-order-save.md",
    "docs/aifina/A2/ru/ent-order-save.md",
    "docs/aifina/A2/en/ent-order-save.md",
];

fn docs_src_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("resources/sdk-docs")
}

fn copy_bundle(dst: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let src = docs_src_dir();
    for rel in REQUIRED_FILES {
        let to = dst.join(rel);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(src.join(rel), to)?;
    }
    Ok(())
}

fn run_cli(
    cwd: &Path,
    docs_dir: Option<&Path>,
    args: &[&str],
    expected_code: i32,
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_aifina"));
    cmd.current_dir(cwd).args(args);
    match docs_dir {
        Some(dir) => {
            cmd.env("AIFINA_SDK_DOCS_DIR", dir);
        }
        None => {
            cmd.env_remove("AIFINA_SDK_DOCS_DIR");
        }
    }
    let out = cmd.output()?;
    assert_eq!(
        out.status.code(),
        Some(expected_code),
        "args={args:?} stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stream = if expected_code == 0 {
        &out.stdout
    } else {
        &out.stderr
    };
    Ok(serde_json::from_slice(stream)?)
}

fn mcp_search(
    cwd: &Path,
    docs_dir: Option<&Path>,
    query: &str,
) -> Result<(bool, Value), Box<dyn std::error::Error>> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_aifina"));
    cmd.current_dir(cwd)
        .args(["mcp", "dev"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped());
    match docs_dir {
        Some(dir) => {
            cmd.env("AIFINA_SDK_DOCS_DIR", dir);
        }
        None => {
            cmd.env_remove("AIFINA_SDK_DOCS_DIR");
        }
    }
    let mut child = cmd.spawn()?;
    let mut stdin = child.stdin.take().ok_or("missing stdin")?;
    let stdout = child.stdout.take().ok_or("missing stdout")?;
    let mut reader = BufReader::new(stdout);

    let mut rpc =
        |id: u64, method: &str, params: Value| -> Result<Value, Box<dyn std::error::Error>> {
            let req = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
            writeln!(stdin, "{req}")?;
            stdin.flush()?;
            let mut line = String::new();
            reader.read_line(&mut line)?;
            Ok(serde_json::from_str(&line)?)
        };

    let _init = rpc(
        0,
        "initialize",
        json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"z329","version":"1"}}),
    )?;
    let call = rpc(
        1,
        "tools/call",
        json!({"name":"aifina_search_docs","arguments":{"query":query,"limit":5}}),
    )?;
    drop(stdin);
    let status = child.wait()?;
    assert!(status.success(), "mcp dev exited with {status}");
    let is_err = call["result"]["isError"].as_bool().unwrap_or(false);
    let text = call["result"]["content"][0]["text"]
        .as_str()
        .ok_or("missing content text")?;
    Ok((is_err, serde_json::from_str(text)?))
}

#[test]
fn clean_project_reads_a2_help_order_fragment_and_matches_mcp()
-> Result<(), Box<dyn std::error::Error>> {
    let clean = tempfile::tempdir()?;

    // Built-in help in an empty project reads A2 without network or repo files.
    let help1 = run_cli(clean.path(), None, &["help"], 0)?;
    let help2 = run_cli(clean.path(), None, &["help"], 0)?;
    assert_eq!(help1["snapshotSha256"], help2["snapshotSha256"]);
    assert_eq!(help1["sdkRelease"], "A2");
    assert_eq!(help1["bundleSourceRev"], BUNDLE_REV);
    assert_eq!(help1["publishAllowed"], false);
    assert_eq!(help1["networkAccess"], false);
    assert_eq!(help1["fallbackToOtherVersion"], false);
    assert_eq!(help1["entries"][0]["canonicalUri"], A2_RU_URI);

    // Search "Куратор" and open "ent.order.save" on A2.
    let search = run_cli(clean.path(), None, &["docs", "search", "Куратор"], 0)?;
    assert_eq!(search["sdkRelease"], "A2");
    assert_eq!(search["language"], "ru");
    assert_eq!(search["readOnly"], true);
    assert_eq!(search["toolInvocationCount"], 0);
    assert_eq!(search["commandExecutionCount"], 0);
    assert_eq!(search["matches"].as_array().map(Vec::len), Some(1));
    let hit = &search["matches"][0];
    assert_eq!(hit["canonicalUri"], A2_RU_URI);
    assert_eq!(hit["requiredAbility"], "doc.primary.draft");
    assert!(hit["httpBinding"].is_null());
    assert_eq!(
        hit["confirmedSlots"],
        json!([
            "doc.sales_invoice.header.right",
            "doc.common.extra_attributes"
        ])
    );
    assert_eq!(hit["fallbackSlot"], "doc.common.extra_attributes");
    assert_eq!(
        hit["forbiddenThirdPartySlots"],
        json!(["nav.sidebar.after"])
    );
    assert_eq!(hit["agentRecord"]["declaredTool"]["callable"], false);
    assert_eq!(
        hit["agentRecord"]["permittedAction"]["executesCommand"],
        false
    );

    let shown = run_cli(clean.path(), None, &["docs", "show", "ent.order.save"], 0)?;
    assert_eq!(shown["canonicalUri"], A2_RU_URI);
    assert_eq!(shown["schemaSha256"], hit["schemaSha256"]);
    assert_eq!(shown["exampleRef"], hit["exampleRef"]);
    assert_eq!(
        shown["exampleRef"]["path"],
        "configs/enterprise/src/orders.rs"
    );
    assert_eq!(shown["exampleRef"]["lineStart"], 41);
    assert_eq!(shown["exampleRef"]["lineEnd"], 56);
    assert!(
        shown["content"]
            .as_str()
            .is_some_and(|s| s.contains("pub(super) async fn save("))
    );

    // Inspect SDK on A2 returns the exact same docsRef alongside slots/commands split.
    let inspected = run_cli(
        clean.path(),
        None,
        &[
            "inspect",
            "sdk",
            "ent.order.save",
            "--version",
            "A2",
            "--include-slots",
            "--include-commands",
        ],
        0,
    )?;
    assert_eq!(inspected["version"], "A2");
    assert_eq!(inspected["docsRef"]["canonicalUri"], A2_RU_URI);
    assert_eq!(inspected["docsRef"]["schemaSha256"], shown["schemaSha256"]);
    assert_eq!(inspected["docsRef"]["exampleRef"], shown["exampleRef"]);
    assert_eq!(inspected["commands"][0]["command"], "ent.order.save");

    // MCP `aifina_search_docs` returns the identical A2 fragment and schema digest.
    let (mcp_err, mcp_out) = mcp_search(clean.path(), None, "Куратор")?;
    assert!(!mcp_err, "{mcp_out}");
    assert_eq!(mcp_out["sdkRelease"], "A2");
    assert_eq!(mcp_out["toolInvocationCount"], 0);
    assert_eq!(mcp_out["commandExecutionCount"], 0);
    assert_eq!(mcp_out["matches"][0]["canonicalUri"], A2_RU_URI);
    assert_eq!(mcp_out["matches"][0]["schemaSha256"], shown["schemaSha256"]);
    assert_eq!(mcp_out["matches"][0]["exampleRef"], shown["exampleRef"]);

    // Missing operation never falls back to A1 or another language.
    let miss = run_cli(clean.path(), None, &["docs", "search", "nonexistent-op"], 0)?;
    assert_eq!(miss["matches"], json!([]));
    assert_eq!(miss["fallbackToOtherVersion"], false);

    // Legacy CLI calls keep exact v1 / A1 behavior without auto-switching to A2.
    let legacy_sdk = run_cli(clean.path(), None, &["inspect", "sdk"], 0)?;
    assert_eq!(legacy_sdk["version"], "v1");
    assert!(legacy_sdk.get("slots").is_none());
    assert!(legacy_sdk.get("commands").is_none());
    assert!(
        legacy_sdk["paths"]
            .as_array()
            .is_some_and(|p| !p.is_empty())
    );

    let a1 = run_cli(
        clean.path(),
        None,
        &["docs", "show", "ent.order.save", "--version", "A1"],
        0,
    )?;
    assert_eq!(a1["sdkRelease"], "A1");
    assert_eq!(a1["canonicalUri"], A1_RU_URI);
    assert_eq!(a1["supportState"], "deprecated");
    assert_eq!(a1["replacement"], "aifina-A2-ru-ent.order.save-v1.1.0");

    // Unsupported language/version fail closed with no silent switch.
    let a1_en = run_cli(
        clean.path(),
        None,
        &[
            "docs",
            "show",
            "ent.order.save",
            "--version",
            "A1",
            "--lang",
            "en",
        ],
        1,
    )?;
    assert_eq!(a1_en["status"], 404);
    assert_eq!(a1_en["code"], "aifina.sdk.description_not_found");

    let bad_ver = run_cli(
        clean.path(),
        None,
        &["docs", "show", "ent.order.save", "--version", "latest"],
        1,
    )?;
    assert_eq!(bad_ver["status"], 422);
    assert_eq!(bad_ver["code"], "aifina.sdk.unsupported_version");

    let bad_lang = run_cli(
        clean.path(),
        None,
        &["docs", "show", "ent.order.save", "--lang", "de"],
        1,
    )?;
    assert_eq!(bad_lang["status"], 422);
    assert_eq!(bad_lang["code"], "aifina.sdk.unsupported_language");
    Ok(())
}

#[test]
fn deleted_resource_reports_incomplete_installation_and_a1_survives_a2_loss()
-> Result<(), Box<dyn std::error::Error>> {
    let clean = tempfile::tempdir()?;
    let bundle_dir = tempfile::tempdir()?;
    copy_bundle(bundle_dir.path())?;

    // Deleting A2 RU article causes explicit 503 incomplete-install across help/docs/inspect/MCP.
    let a2_md = bundle_dir
        .path()
        .join("docs/aifina/A2/ru/ent-order-save.md");
    fs::remove_file(&a2_md)?;
    for args in [
        vec!["help"],
        vec!["docs", "show", "ent.order.save"],
        vec!["docs", "search", "Куратор"],
        vec!["inspect", "sdk", "ent.order.save", "--version", "A2"],
    ] {
        let err = run_cli(clean.path(), Some(bundle_dir.path()), &args, 1)?;
        assert_eq!(err["status"], 503, "{args:?}: {err}");
        assert_eq!(err["code"], "aifina.sdk.docs_resource_incomplete");
        assert!(
            err["detail"]
                .as_str()
                .is_some_and(|d| d.contains("docs/aifina/A2/ru/ent-order-save.md")),
            "{err}"
        );
    }
    let (mcp_err, mcp_body) = mcp_search(clean.path(), Some(bundle_dir.path()), "Куратор")?;
    assert!(mcp_err, "{mcp_body}");
    assert_eq!(mcp_body["code"], "aifina.sdk.docs_resource_incomplete");

    // Intact previous version A1 remains readable when only A2 markdown is missing.
    let a1 = run_cli(
        clean.path(),
        Some(bundle_dir.path()),
        &["docs", "show", "ent.order.save", "--version", "A1"],
        0,
    )?;
    assert_eq!(a1["canonicalUri"], A1_RU_URI);

    // Deleting index/schema files fails closed with exact missing relative path.
    for rel in [
        "contracts/aifina-a2-docs-index-v1.json",
        "contracts/aifina-a2-agent-index-v1.json",
        "contracts/sales-order-v1.contract.json",
    ] {
        let partial = tempfile::tempdir()?;
        copy_bundle(partial.path())?;
        fs::remove_file(partial.path().join(rel))?;
        let err = run_cli(clean.path(), Some(partial.path()), &["help"], 1)?;
        assert_eq!(err["status"], 503, "{rel}: {err}");
        assert_eq!(err["code"], "aifina.sdk.docs_resource_incomplete");
        assert!(
            err["detail"].as_str().is_some_and(|d| d.contains(rel)),
            "{rel}: {err}"
        );
    }

    // Sibling `<exe_dir>/sdk-docs` overrides compile-time resources and fails closed if incomplete.
    let isolated_bin_dir = tempfile::tempdir()?;
    let copied_bin = isolated_bin_dir.path().join("aifina");
    fs::copy(env!("CARGO_BIN_EXE_aifina"), &copied_bin)?;
    let sibling = isolated_bin_dir.path().join("sdk-docs");
    copy_bundle(&sibling)?;
    fs::remove_file(sibling.join("docs/aifina/A2/ru/ent-order-save.md"))?;
    let out = Command::new(&copied_bin)
        .current_dir(clean.path())
        .env_remove("AIFINA_SDK_DOCS_DIR")
        .arg("help")
        .output()?;
    assert_eq!(out.status.code(), Some(1));
    let err: Value = serde_json::from_slice(&out.stderr)?;
    assert_eq!(err["status"], 503);
    assert_eq!(err["code"], "aifina.sdk.docs_resource_incomplete");
    Ok(())
}

#[test]
fn tampered_a2_rejected_and_z329_candidates_block_without_replacing_active_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    let clean = tempfile::tempdir()?;
    let bundle_dir = tempfile::tempdir()?;
    copy_bundle(bundle_dir.path())?;

    // Tamper A2 article: A2 read fails closed; explicit A1 rollback still opens cleanly.
    let a2_md = bundle_dir
        .path()
        .join("docs/aifina/A2/ru/ent-order-save.md");
    let original_a2 = fs::read_to_string(&a2_md)?;
    fs::write(&a2_md, format!("{original_a2}\nTAMPERED\n"))?;
    let corrupt = run_cli(
        clean.path(),
        Some(bundle_dir.path()),
        &["docs", "show", "ent.order.save"],
        1,
    )?;
    assert_eq!(corrupt["status"], 422);
    assert_eq!(corrupt["code"], "aifina.sdk.docs_resource_corrupt");
    assert!(
        corrupt["hint"]
            .as_str()
            .is_some_and(|h| h.contains(A2_RU_URI) && h.contains("A1"))
    );
    let rollback = run_cli(
        clean.path(),
        Some(bundle_dir.path()),
        &["docs", "show", "ent.order.save", "--version", "A1"],
        0,
    )?;
    assert_eq!(rollback["canonicalUri"], A1_RU_URI);

    // Restore A2 article and capture baseline snapshot SHA-256.
    fs::write(&a2_md, &original_a2)?;
    let before = run_cli(clean.path(), Some(bundle_dir.path()), &["help"], 0)?;
    let index_raw = fs::read_to_string(
        bundle_dir
            .path()
            .join("contracts/aifina-a2-docs-index-v1.json"),
    )?;
    let valid_path = clean.path().join("valid.json");
    fs::write(&valid_path, &index_raw)?;
    let ok = run_cli(
        clean.path(),
        Some(bundle_dir.path()),
        &[
            "docs",
            "verify-candidate",
            &valid_path.display().to_string(),
        ],
        0,
    )?;
    assert_eq!(ok["accepted"], true);
    assert_eq!(ok["blocked"], false);
    assert_eq!(ok["snapshotSha256"], before["snapshotSha256"]);

    let base: Value = serde_json::from_str(&index_raw)?;
    type CandidateCase = (&'static str, fn(&mut Value));
    let cases: [CandidateCase; 5] = [
        ("same_name_other_release", |v| {
            v["entries"][1]["sdkRelease"] = json!("A3");
        }),
        ("main_branch_example", |v| {
            v["entries"][1]["sourceRef"] =
                json!("git+https://github.com/axiomasoft/aifina.git?rev=main");
        }),
        ("invented_http_binding", |v| {
            v["entries"][1]["httpBinding"] = json!("POST /api/v1/orders/save");
        }),
        ("broken_schema_digest", |v| {
            v["entries"][1]["schemaRef"]["sha256"] = json!("0".repeat(64));
        }),
        ("publish_allowed_true", |v| {
            v["publishAllowed"] = json!(true);
        }),
    ];

    for (name, mutate) in cases {
        let mut bad = base.clone();
        mutate(&mut bad);
        let p = clean.path().join(format!("{name}.json"));
        fs::write(&p, serde_json::to_vec(&bad)?)?;
        let rej = run_cli(
            clean.path(),
            Some(bundle_dir.path()),
            &["docs", "verify-candidate", &p.display().to_string()],
            1,
        )?;
        assert_eq!(rej["status"], 422, "{name}: {rej}");
        assert_eq!(rej["code"], "aifina.sdk.docs_candidate_rejected", "{name}");
        let detail = rej["detail"].as_str().unwrap_or("");
        assert!(detail.contains("blocked=true"), "{name}: {rej}");
        assert!(detail.contains(A2_SNAPSHOT_ID), "{name}: {rej}");
        assert!(detail.contains(A2_RU_URI), "{name}: {rej}");
    }

    // Active A2 snapshot remains unchanged after every rejected candidate.
    let after = run_cli(clean.path(), Some(bundle_dir.path()), &["help"], 0)?;
    assert_eq!(after["snapshotId"], A2_SNAPSHOT_ID);
    assert_eq!(after["snapshotSha256"], before["snapshotSha256"]);
    Ok(())
}

#[test]
fn cli_sources_have_no_plan_examples_or_llms_full_references()
-> Result<(), Box<dyn std::error::Error>> {
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for entry in walkdir::WalkDir::new(&src_dir) {
        let e = entry?;
        if !e.file_type().is_file() {
            continue;
        }
        let text = fs::read_to_string(e.path())?;
        assert!(
            !text.contains("plan/examples"),
            "{} still references plan/examples",
            e.path().display()
        );
        assert!(
            !text.contains("llms-full"),
            "{} still references llms-full",
            e.path().display()
        );
    }
    Ok(())
}
