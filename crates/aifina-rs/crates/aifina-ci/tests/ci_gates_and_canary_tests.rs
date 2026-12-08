//! Integration tests for `aifina-ci` (`L01..L17`, Country-Token Ban, Reuse First, Thin UI,
//! Kahn DAG, Canary `EXIT 11`, Zero-Skip `EXIT 12`, JSON Schema, `T13`, `aifina-gate.sh`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use aifina_ci::corpus_and_writeset::{run_kahn_toposort, verify_write_set};
use aifina_ci::jcs_gate::run_jcs_gate;
use aifina_ci::json_schema_gate::run_json_schema_gate;
use aifina_ci::pooler_tx_lint::{run_pooler_tx_lint, scan_sql_fragment_for_pooler_violations};
use aifina_ci::rules::lint_path;
use aifina_ci::zero_skip::{
    ZeroSkipSummary, enforce_zero_skip_summary, parse_cargo_test_output,
    scan_sources_for_test_skips,
};
use aifina_ci::{ALL_CANONICAL_RULES, EXIT_CANARY_SILENT_FAILURE, EXIT_ZERO_SKIP_VIOLATION};

struct TempWorkspace {
    dir: PathBuf,
}

impl TempWorkspace {
    fn new(prefix: &str) -> Result<Self, String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let pid = std::process::id();
        let dir = std::env::temp_dir().join(format!("aifina_ci_test_{prefix}_{pid}_{nanos}"));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        Ok(Self { dir })
    }

    fn write(&self, rel: &str, content: &str) -> Result<PathBuf, String> {
        let p = self.dir.join(rel);
        if let Some(parent) = p.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&p, content).map_err(|e| e.to_string())?;
        Ok(p)
    }
}

impl Drop for TempWorkspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn repo_root() -> Result<PathBuf, String> {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .map_err(|e| e.to_string())
}

fn aifina_ci_bin() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let debug_dir = exe
        .parent()
        .and_then(Path::parent)
        .ok_or_else(|| "cannot resolve target/debug".to_owned())?;
    let bin = debug_dir.join("aifina-ci");
    if bin.is_file() {
        return Ok(bin);
    }
    let root = repo_root()?;
    let status = Command::new("cargo")
        .args(["build", "--manifest-path"])
        .arg(root.join("crates/aifina-rs/Cargo.toml"))
        .args(["-p", "aifina-ci"])
        .status()
        .map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("failed to build aifina-ci binary".to_owned());
    }
    Ok(bin)
}

#[test]
fn clean_vs_violating_samples_cover_all_17_rules_plus_reuse_first_and_country_ban()
-> Result<(), String> {
    let tmp = TempWorkspace::new("rules_17")?;
    // Clean Rust domain sample -> 0 hits
    tmp.write(
        "crates/aifina-tax/src/clean.rs",
        "pub struct TaxAmount { pub minor: i64 }\npub enum RoundingMode { HalfUp }\n",
    )?;
    // Clean Flutter Thin UI sample -> 0 hits
    tmp.write(
        "apps/aifina-client/lib/clean.dart",
        "class CleanAmount { final int amountMinor; const CleanAmount(this.amountMinor); }\n",
    )?;
    // Clean SQL sample -> 0 hits
    tmp.write(
        "migrations/clean.sql",
        "CREATE TABLE tax_clean (id TEXT PRIMARY KEY, org_id TEXT NOT NULL);\nALTER TABLE tax_clean ENABLE ROW LEVEL SECURITY;\nALTER TABLE tax_clean FORCE ROW LEVEL SECURITY;\n",
    )?;

    let clean_hits = lint_path(&tmp.dir).map_err(|e| e.to_string())?;
    assert!(
        clean_hits.is_empty(),
        "expected 0 clean hits, got {clean_hits:?}"
    );

    // Now test violating samples in ci_canary_fixtures-named directory
    let bad = TempWorkspace::new("ci_canary_fixtures")?;
    let canary_dir = bad.dir.join("ci_canary_fixtures");
    std::fs::create_dir_all(&canary_dir).map_err(|e| e.to_string())?;
    let write_bad = |name: &str, body: &str| -> Result<(), String> {
        std::fs::write(canary_dir.join(name), body).map_err(|e| e.to_string())
    };

    write_bad("l01_bad.rs", "pub struct Bad { pub total: f64 }\n")?;
    write_bad(
        "l02_bad.rs",
        "pub enum RoundingMode { HalfUp }\nimpl Default for RoundingMode { fn default() -> Self { Self::HalfUp } }\n",
    )?;
    write_bad(
        "country_token_in_tax_bad.rs",
        "pub fn r() -> &'static str { \"ФНС\" }\n",
    )?;
    write_bad("l04_bad.sql", "DELETE FROM fin_journal_entry;\n")?;
    write_bad(
        "l05_bad.rs",
        "pub struct Pdp; impl Pdp { pub fn can() -> bool { true } }\npub fn f() -> bool { Pdp::can() }\n",
    )?;
    write_bad(
        "l06_bad.rs",
        "pub fn q() -> &'static str { \"SELECT SUM(amount_minor) FROM fin_journal_line\" }\n",
    )?;
    write_bad(
        "thin_ui_direct_db_bad.dart",
        "import 'package:drift/drift.dart';\n",
    )?;
    write_bad(
        "l08_bad.rs",
        "use rusqlite::Connection;\npub fn c(_: &Connection) {}\n",
    )?;
    write_bad("l09_bad.rs", "pub fn u() -> u8 { unsafe { 1 } }\n")?;
    write_bad(
        "l10_bad.rs",
        "pub fn j(x: &str) -> Result<String, serde_json::Error> { serde_json::to_string(x) }\n",
    )?;
    write_bad(
        "l11_bad.dart",
        "import 'package:trina_grid/trina_grid.dart';\n",
    )?;
    write_bad("l12_bad.dart", "import 'dart:js';\n")?;
    write_bad(
        "l13_bad.rs",
        "pub fn build_mcp_input_schema() -> &'static str { \"tenant_id\" }\n",
    )?;
    write_bad(
        "l14_bad.rs",
        "pub struct UntrustedData(pub String);\npub fn send_to_llm(_: &str) {}\npub fn p(d: UntrustedData) { send_to_llm(&d.0); }\n",
    )?;
    write_bad(
        "l15_bad.sql",
        "CREATE TABLE fin_x (id TEXT, org_id TEXT);\n",
    )?;
    write_bad(
        "l16_bad.sql",
        "CREATE TABLE tax_x (id TEXT, passport_series TEXT);\n",
    )?;
    write_bad(
        "l17_bad.rs",
        "pub struct WasmLimits { pub max_timeout_ms: u64 }\npub fn l() -> WasmLimits { WasmLimits { max_timeout_ms: 500 } }\n",
    )?;

    // Also test Reuse First > 250 LOC infra without ADR -> L17
    let mut big_crypto = String::new();
    for i in 0..260 {
        big_crypto.push_str(&format!("pub fn wheel_step_{i}() -> u64 {{ {i} }}\n"));
    }
    write_bad("reuse_first_crypto_wheel.rs", &big_crypto)?;

    let hits = lint_path(&canary_dir).map_err(|e| e.to_string())?;
    for rule in ALL_CANONICAL_RULES {
        assert!(
            hits.iter().any(|h| h.rule_code == rule),
            "rule {rule} failed to trigger on violating fixture! hits={hits:?}"
        );
    }
    assert!(
        hits.iter()
            .any(|h| h.relative_file == "reuse_first_crypto_wheel.rs" && h.rule_code == "L17"),
        "Reuse First >250 LOC without ADR must trigger L17"
    );
    Ok(())
}

#[test]
fn fail_closed_on_invalid_rust_syntax() -> Result<(), String> {
    let tmp = TempWorkspace::new("bad_syntax")?;
    tmp.write("broken.rs", "pub fn incomplete( {")?;
    let err = match lint_path(&tmp.dir) {
        Ok(hits) => return Err(format!("invalid Rust AST must fail closed, got {hits:?}")),
        Err(e) => e,
    };
    assert!(
        err.to_string().contains("AST parse error"),
        "expected AST parse error, got {err}"
    );
    Ok(())
}

#[test]
fn kahn_dag_detector_rejects_cycles_and_accepts_acyclic_graph() {
    let mut acyclic_adj = BTreeMap::new();
    acyclic_adj.insert("core".to_owned(), vec!["ports".to_owned()]);
    acyclic_adj.insert("ports".to_owned(), vec!["tax".to_owned()]);
    acyclic_adj.insert("tax".to_owned(), vec![]);
    let mut deg = BTreeMap::from([
        ("core".to_owned(), 0),
        ("ports".to_owned(), 1),
        ("tax".to_owned(), 1),
    ]);
    assert_eq!(
        run_kahn_toposort(&acyclic_adj, &mut deg),
        Ok(vec![
            "core".to_owned(),
            "ports".to_owned(),
            "tax".to_owned()
        ])
    );

    let mut cyclic_adj = BTreeMap::new();
    cyclic_adj.insert("a".to_owned(), vec!["b".to_owned()]);
    cyclic_adj.insert("b".to_owned(), vec!["a".to_owned()]);
    let mut cdeg = BTreeMap::from([("a".to_owned(), 1), ("b".to_owned(), 1)]);
    assert!(run_kahn_toposort(&cyclic_adj, &mut cdeg).is_err());
}

#[test]
fn canary_gate_passes_under_10s_and_exits_11_on_missing_or_shifted_line() -> Result<(), String> {
    let root = repo_root()?;
    let bin = aifina_ci_bin()?;
    let expect_file = root.join("tools/ci_canary_fixtures/expected_canary_hits.json");

    // 1. Live canary gate must pass in < 10s
    let start = std::time::Instant::now();
    let out = Command::new(&bin)
        .args(["canary", "--expect-file"])
        .arg(&expect_file)
        .current_dir(&root)
        .output()
        .map_err(|e| e.to_string())?;
    assert!(
        out.status.success(),
        "canary gate failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        start.elapsed().as_secs() < 10,
        "canary gate exceeded 10s budget"
    );

    // 2. Shifted line number in expected manifest -> MUST exit 11
    let tmp = TempWorkspace::new("canary_shift")?;
    let raw = std::fs::read_to_string(&expect_file).map_err(|e| e.to_string())?;
    let shifted = raw.replacen("\"line\":2", "\"line\":99", 1);
    let bad_manifest = tmp.write("shifted.json", &shifted)?;
    let bad_out = Command::new(&bin)
        .args(["canary", "--expect-file"])
        .arg(&bad_manifest)
        .current_dir(&root)
        .output()
        .map_err(|e| e.to_string())?;
    assert_eq!(
        bad_out.status.code(),
        Some(EXIT_CANARY_SILENT_FAILURE),
        "shifted line must return EXIT 11, got {:?}",
        bad_out.status.code()
    );

    // 3. Missing hit -> MUST exit 11
    let mut parsed: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    if let Some(arr) = parsed
        .get_mut("hits")
        .and_then(serde_json::Value::as_array_mut)
    {
        arr.pop();
    }
    let missing_manifest = tmp.write(
        "missing.json",
        &serde_json::to_string(&parsed).map_err(|e| e.to_string())?,
    )?;
    let miss_out = Command::new(&bin)
        .args(["canary", "--expect-file"])
        .arg(&missing_manifest)
        .current_dir(&root)
        .output()
        .map_err(|e| e.to_string())?;
    assert_eq!(miss_out.status.code(), Some(EXIT_CANARY_SILENT_FAILURE));
    Ok(())
}

#[test]
fn zero_skip_exits_12_on_ignored_attribute_skipped_report_or_zero_tests() -> Result<(), String> {
    // 1. Static #[ignore] scan
    let tmp = TempWorkspace::new("zero_skip")?;
    tmp.write(
        "tests/ignored_test.rs",
        "#[test]\n#[ignore]\nfn bad_skip() {}\n",
    )?;
    let skips = scan_sources_for_test_skips(&tmp.dir).map_err(|e| e.to_string())?;
    assert!(!skips.is_empty(), "must detect #[ignore]");

    // 2. CLI EXIT 12 on synthetic #[ignore]
    let bin = aifina_ci_bin()?;
    let root = repo_root()?;
    let out = Command::new(&bin)
        .args(["zero-skip", "--scan-dir"])
        .arg(&tmp.dir)
        .current_dir(&root)
        .output()
        .map_err(|e| e.to_string())?;
    assert_eq!(out.status.code(), Some(EXIT_ZERO_SKIP_VIOLATION));

    // 3. Report with 1 ignored -> EXIT 12
    assert!(parse_cargo_test_output("test result: ok. 5 passed; 0 failed; 1 ignored;").is_err());
    // 4. Report with 0 executed -> EXIT 12
    assert!(
        enforce_zero_skip_summary(&ZeroSkipSummary {
            executed: 0,
            passed: 0,
            failed: 0,
            skipped: 0,
        })
        .is_err()
    );
    // 5. Clean report -> Ok
    assert!(parse_cargo_test_output("test result: ok. 5 passed; 0 failed; 0 ignored;").is_ok());
    Ok(())
}

#[test]
fn json_schema_jcs_pooler_tx_and_write_set_gates_work() -> Result<(), String> {
    let root = repo_root()?;
    let schema_count = run_json_schema_gate(&root).map_err(|e| e.to_string())?;
    assert!(schema_count >= 10);

    let jcs_count = run_jcs_gate(&root, 440).map_err(|e| e.to_string())?;
    assert_eq!(jcs_count, 440);

    // T13 pooler_tx_lint: catches session violations, allows SET LOCAL / set_config(..., true) / pg_advisory_xact_lock_shared
    let mut bad_hits = Vec::new();
    let bad_sql = "SET axioma.org_id = 'org_1';\nSELECT set_config('axioma.org_id', 'x', false);\nPREPARE p1 AS SELECT 1;\nEXECUTE p1;\nCREATE TEMP TABLE tmp_bad (id INT);\nLISTEN ch;\nSELECT pg_advisory_lock(1);\n";
    scan_sql_fragment_for_pooler_violations("bad.sql", 1, bad_sql, &mut bad_hits)
        .map_err(|e| e.to_string())?;
    assert_eq!(bad_hits.len(), 7, "expected 7 T13 hits, got {bad_hits:?}");

    let mut clean_hits = Vec::new();
    let clean_sql = "SET LOCAL statement_timeout = '15000ms';\nSELECT set_config('axioma.org_id', 'org_1', true), pg_advisory_xact_lock_shared(1);\nCREATE TEMP TABLE tmp_ok (id INT) ON COMMIT DROP;\n";
    scan_sql_fragment_for_pooler_violations("clean.sql", 1, clean_sql, &mut clean_hits)
        .map_err(|e| e.to_string())?;
    assert!(clean_hits.is_empty(), "unexpected T13 hits: {clean_hits:?}");

    let repo_hits = run_pooler_tx_lint(&root).map_err(|e| e.to_string())?;
    assert!(
        repo_hits.is_empty(),
        "unexpected repository T13 hits: {repo_hits:?}"
    );

    // D6-2 write-set guard: forbids golden-vectors mutation, allows expansion inside repo
    let card = root.join("plan/phases/phase-01-monorepo-rust-engine-and-ci-chassis/P1.7-anti-decay-ci-17-lints-canary-parity-and-ctx.md");
    assert!(
        verify_write_set(
            &root,
            &card,
            &[],
            Some(&["tools/statutory_harness/vectors.lock.json".to_owned()]),
        )
        .is_err()
    );
    assert!(
        verify_write_set(
            &root,
            &card,
            &["crates/aifina-rs/Cargo.toml".to_owned()],
            Some(&["crates/aifina-rs/Cargo.toml".to_owned()]),
        )
        .is_ok()
    );
    Ok(())
}

#[test]
fn pooler_lint_allows_only_database_side_control_plane_publishers() -> Result<(), String> {
    let ddl = "CREATE FUNCTION aifina_cp.publish() RETURNS void LANGUAGE plpgsql AS $signal$
BEGIN
    PERFORM pg_notify('invalidate','{}');
    LISTEN channel_name;
END;
$signal$;
SELECT pg_notify('unexpected','{}');
CREATE FUNCTION public.publish() RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    PERFORM pg_notify('unexpected','{}');
END;
$$;";
    let mut hits = Vec::new();
    scan_sql_fragment_for_pooler_violations("control_plane.sql", 1, ddl, &mut hits)
        .map_err(|e| e.to_string())?;
    assert_eq!(
        hits.iter().map(|hit| hit.line).collect::<Vec<_>>(),
        [4, 7, 10]
    );
    hits.clear();
    scan_sql_fragment_for_pooler_violations("runtime.rs", 1, ddl, &mut hits)
        .map_err(|e| e.to_string())?;
    assert_eq!(
        hits.iter().map(|hit| hit.line).collect::<Vec<_>>(),
        [3, 4, 7, 10]
    );
    Ok(())
}

fn collect_transitive_ancestors(plan_dir: &Path, target: &str) -> Result<String, String> {
    use std::collections::{BTreeSet, VecDeque};
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::from([target.to_owned()]);
    while let Some(id) = queue.pop_front() {
        let mut found = None;
        for phase_entry in std::fs::read_dir(plan_dir.join("phases")).map_err(|e| e.to_string())? {
            let phase_dir = phase_entry.map_err(|e| e.to_string())?.path();
            if !phase_dir.is_dir() {
                continue;
            }
            for card_entry in std::fs::read_dir(&phase_dir).map_err(|e| e.to_string())? {
                let p = card_entry.map_err(|e| e.to_string())?.path();
                if p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(&format!("{id}-")) && n.ends_with(".md"))
                {
                    found = Some(p);
                    break;
                }
            }
            if found.is_some() {
                break;
            }
        }
        let card_path = found.ok_or_else(|| format!("card `{id}` not found in plan/phases"))?;
        let text = std::fs::read_to_string(&card_path).map_err(|e| e.to_string())?;
        if let Some(dep_line) = text
            .lines()
            .find(|l| l.starts_with("| **Concrete Dependencies** |"))
        {
            let mut rest = dep_line;
            while let Some(pos) = rest.find('P') {
                let sub = &rest[pos..];
                let tok: String = sub
                    .chars()
                    .take_while(|c| *c == 'P' || c.is_ascii_digit() || *c == '.')
                    .collect();
                if tok.starts_with('P')
                    && tok.contains('.')
                    && tok != id
                    && visited.insert(tok.clone())
                {
                    queue.push_back(tok);
                }
                rest = &rest[pos + 1..];
            }
        }
    }
    visited.insert("P1.7".to_owned());
    visited.remove(target);
    Ok(visited.into_iter().collect::<Vec<_>>().join(" "))
}

#[test]
fn aifina_gate_print_plan_validates_dag_across_phases_and_fails_on_missing_parent()
-> Result<(), String> {
    let root = repo_root()?;
    let plan_dir = root.join("plan");
    let gate = root.join("tools/bin/aifina-gate.sh");

    for card in ["P1.7", "P2.2", "P4.5", "P5.1", "P10.6", "P12.5"] {
        let accepted = collect_transitive_ancestors(&plan_dir, card)?;
        let out = Command::new(&gate)
            .arg("--print-plan")
            .env("AIFINA_GATE_CARD", card)
            .env("AIFINA_ACCEPTED_CARDS", &accepted)
            .env("AIFINA_PLAN_DIR", &plan_dir)
            .output()
            .map_err(|e| e.to_string())?;
        assert!(
            out.status.success(),
            "--print-plan failed for {card} (accepted={accepted}): {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // Broken DAG (P2.2 without P2.1) -> MUST exit 2
    let bad = Command::new(&gate)
        .arg("--print-plan")
        .env("AIFINA_GATE_CARD", "P2.2")
        .env("AIFINA_ACCEPTED_CARDS", "P1.7")
        .env("AIFINA_PLAN_DIR", &plan_dir)
        .output()
        .map_err(|e| e.to_string())?;
    assert_eq!(bad.status.code(), Some(2), "broken DAG must exit 2");
    Ok(())
}
