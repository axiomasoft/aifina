//! Integration tests for `aifina-ctx` (`build`, `verify-freshness`, `locate <= 2560 B`,
//! `slice <= 12288 B < 150 ms`, byte-for-byte JCS determinism, and fail-closed AST parsing).

use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use aifina_core::canonicalize_jcs_string;
use aifina_ctx::indexer::{
    AST_FACTS_REL_PATH, build_ast_facts, load_ast_facts, locate_query, slice_module,
    verify_freshness, write_ast_facts_atomic,
};
use aifina_ctx::{MAX_LOCATE_BYTES, MAX_SLICE_BYTES};

fn repo_root() -> Result<PathBuf, String> {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../..")
        .canonicalize()
        .map_err(|e| e.to_string())
}

#[test]
fn ast_facts_build_is_byte_deterministic_and_within_budgets() -> Result<(), String> {
    let root = repo_root()?;

    let facts_a = build_ast_facts(&root).map_err(|e| e.to_string())?;
    let facts_b = build_ast_facts(&root).map_err(|e| e.to_string())?;
    let jcs_a = canonicalize_jcs_string(&facts_a).map_err(|e| e.to_string())?;
    let jcs_b = canonicalize_jcs_string(&facts_b).map_err(|e| e.to_string())?;
    assert_eq!(jcs_a, jcs_b, "two builds must be byte-for-byte identical");
    assert!(!jcs_a.contains("/home/"), "must contain 0 absolute paths");

    // Verify generated artifact on disk matches and passes verify-freshness < 1s
    let fresh_start = Instant::now();
    let sha = verify_freshness(&root).map_err(|e| e.to_string())?;
    assert_eq!(sha, facts_a.source_tree_sha256);
    assert!(
        fresh_start.elapsed().as_millis() < 1000,
        "verify-freshness exceeded 1s budget"
    );

    let disk_facts = load_ast_facts(&root).map_err(|e| e.to_string())?;
    assert_eq!(disk_facts, facts_a);

    // L1 locate <= 2560 bytes
    let loc = locate_query(&disk_facts, "CommandBus").map_err(|e| e.to_string())?;
    assert!(
        loc.len() <= MAX_LOCATE_BYTES,
        "locate exceeded {MAX_LOCATE_BYTES} bytes: {}",
        loc.len()
    );
    assert!(loc.contains("aifina-ports"));

    // L2 slice aifina-ports <= 12288 bytes in < 150 ms
    let slice_start = Instant::now();
    let slice = slice_module(&disk_facts, "aifina-ports").map_err(|e| e.to_string())?;
    let slice_ms = slice_start.elapsed().as_millis();
    assert!(
        slice.len() <= MAX_SLICE_BYTES,
        "slice exceeded {MAX_SLICE_BYTES} bytes: {}",
        slice.len()
    );
    assert!(slice_ms < 150, "slice took {slice_ms} ms (>= 150 ms)");
    assert!(slice.contains("CommandBus"));
    assert!(slice.contains("SemanticQuery"));
    Ok(())
}

#[test]
fn verify_freshness_fails_on_mutation_and_ast_parser_fails_closed() -> Result<(), String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_nanos();
    let tmp = std::env::temp_dir().join(format!("aifina_ctx_test_{}_{nanos}", std::process::id()));
    std::fs::create_dir_all(tmp.join("crates/aifina-rs/crates/aifina-sample/src"))
        .map_err(|e| e.to_string())?;

    std::fs::write(
        tmp.join("crates/aifina-rs/Cargo.toml"),
        "[workspace]\nmembers = [\"crates/aifina-sample\"]\n",
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        tmp.join("crates/aifina-rs/crates/aifina-sample/Cargo.toml"),
        "[package]\nname = \"aifina-sample\"\nversion = \"0.1.0\"\n",
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        tmp.join("crates/aifina-rs/crates/aifina-sample/src/lib.rs"),
        "pub fn sample_ok() -> i64 { 1 }\n",
    )
    .map_err(|e| e.to_string())?;

    let facts = build_ast_facts(&tmp).map_err(|e| e.to_string())?;
    write_ast_facts_atomic(&tmp, &facts).map_err(|e| e.to_string())?;
    assert!(tmp.join(AST_FACTS_REL_PATH).is_file());
    assert!(verify_freshness(&tmp).is_ok());

    // Mutate indexed source -> verify-freshness MUST fail
    std::fs::write(
        tmp.join("crates/aifina-rs/crates/aifina-sample/src/lib.rs"),
        "pub fn sample_ok() -> i64 { 2 }\n",
    )
    .map_err(|e| e.to_string())?;
    assert!(
        verify_freshness(&tmp).is_err(),
        "verify-freshness must fail when indexed source changes"
    );

    // Invalid Rust syntax -> build_ast_facts MUST fail closed
    std::fs::write(
        tmp.join("crates/aifina-rs/crates/aifina-sample/src/lib.rs"),
        "pub fn broken( {",
    )
    .map_err(|e| e.to_string())?;
    assert!(
        build_ast_facts(&tmp).is_err(),
        "build_ast_facts must fail closed on syn::Error"
    );

    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}
