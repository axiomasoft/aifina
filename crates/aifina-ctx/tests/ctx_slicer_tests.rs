//! Integration tests for `aifina-ctx` (`build`, `verify-freshness`, `locate <= 2560 B`,
//! `slice <= 12288 B < 150 ms`, byte-for-byte JCS determinism, and fail-closed AST parsing).

use std::path::PathBuf;
use std::time::Instant;

use aifina_core::{PrefixedUlid, canonicalize_jcs_string};
use aifina_ctx::indexer::{
    AST_FACTS_REL_PATH, build_ast_facts, load_ast_facts, locate_query, slice_module,
    verify_freshness, write_ast_facts_atomic,
};
use aifina_ctx::{MAX_LOCATE_BYTES, MAX_SLICE_BYTES};

fn repo_root() -> Result<PathBuf, String> {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .map_err(|e| e.to_string())
}

fn temporary_repo_root() -> Result<PathBuf, String> {
    let id = PrefixedUlid::generate("tst").map_err(|e| e.to_string())?;
    Ok(std::env::temp_dir().join(format!("aifina_ctx_{id}")))
}

#[test]
fn workspace_lookup_tracks_target_dependencies_sdk_exports_and_vue_components()
-> Result<(), Box<dyn std::error::Error>> {
    let root = temporary_repo_root()?;
    for (file, contents) in [
        ("Cargo.toml", "[workspace]\nmembers = ['hooks', 'shared']"),
        ("shared/Cargo.toml", "[package]\nname = 'shared'"),
        (
            "hooks/Cargo.toml",
            "[package]\nname = 'hooks'\n[target.'cfg(target_arch = \"wasm32\")'.dependencies]\ncommon = { package = 'shared', path = '../shared' }",
        ),
        (
            "hooks/src/lib.rs",
            "pub use sdk::{wire::Money, query::Read as Lookup};\nuse sdk::Private;",
        ),
        ("apps/aifina-web/src/Shell.vue", "<template />"),
        ("apps/aifina-web/dist-embed/output.ts", "generated"),
    ] {
        let path = root.join(file);
        std::fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
        std::fs::write(path, contents)?;
    }
    let facts = build_ast_facts(&root)?;
    assert_eq!(facts.crates[0].dependencies, ["shared"]);
    assert_eq!(facts.crates[1].dependents, ["hooks"]);
    let symbols = &facts.crates[0].public_symbols;
    assert_eq!(symbols.len(), 2);
    assert_eq!(symbols[0].name, "Lookup");
    assert_eq!(symbols[0].signature, "pub use sdk::query::Read as Lookup");
    assert_eq!(symbols[1].signature, "pub use sdk::wire::Money");
    assert_eq!(facts.ui_apps[0].stack, "vue3-ts");
    assert_eq!(
        facts.ui_apps[0].source_files,
        ["apps/aifina-web/src/Shell.vue"]
    );
    write_ast_facts_atomic(&root, &facts)?;
    std::fs::write(root.join("apps/aifina-web/dist-embed/output.ts"), "rebuilt")?;
    verify_freshness(&root)?;
    std::fs::write(root.join("apps/aifina-web/src/Shell.vue"), "<script />")?;
    assert!(matches!(
        verify_freshness(&root),
        Err(aifina_ctx::CtxError::Stale(_))
    ));
    std::fs::remove_dir_all(root)?;
    Ok(())
}

#[test]
fn sql_tables_prefer_shipped_declarations_and_track_each_source()
-> Result<(), Box<dyn std::error::Error>> {
    let tmp = temporary_repo_root()?;
    std::fs::create_dir_all(&tmp)?;
    std::fs::write(tmp.join("Cargo.toml"), "[workspace]\nmembers = []\n")?;
    let pg = "migrations/pg/base.sql";
    let sqlite = "migrations/sqlite/base.sql";
    let example = "plan/examples/migrations/sample.sql";
    let sources = [
        (
            pg,
            "-- shipped\nCREATE TABLE IF NOT EXISTS public.shared (org_id TEXT);",
        ),
        (
            sqlite,
            "CREATE TABLE shared (id TEXT);\nCREATE TABLE local_only (owner_org_id TEXT) STRICT;",
        ),
        (
            example,
            "CREATE TABLE shared (id TEXT);\nCREATE TABLE guide_only (id TEXT DEFAULT '--'); -- guide",
        ),
    ];
    for (rel, sql) in sources {
        let path = tmp.join(rel);
        std::fs::create_dir_all(path.parent().ok_or("missing migration parent")?)?;
        std::fs::write(path, sql)?;
    }

    let facts = build_ast_facts(&tmp)?;
    let declarations: Vec<_> = facts
        .tables
        .iter()
        .map(|t| (t.name.as_str(), t.file.as_str(), t.line, t.tenant_scoped))
        .collect();
    assert_eq!(
        declarations,
        [
            ("guide_only", example, 2, false),
            ("local_only", sqlite, 2, false),
            ("shared", pg, 2, true),
        ]
    );
    let lookup: serde_json::Value = serde_json::from_str(&locate_query(&facts, "shared")?)?;
    assert_eq!(lookup["total"], 1);
    assert_eq!(lookup["matches"][0]["file"], pg);
    write_ast_facts_atomic(&tmp, &facts)?;
    for (rel, sql) in sources {
        let path = tmp.join(rel);
        std::fs::write(&path, format!("{sql}\n-- source changed\n"))?;
        assert!(
            matches!(verify_freshness(&tmp), Err(aifina_ctx::CtxError::Stale(_))),
            "{rel}"
        );
        std::fs::write(path, sql)?;
        verify_freshness(&tmp)?;
    }
    std::fs::remove_dir_all(&tmp)?;
    Ok(())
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
    let loc = locate_query(&disk_facts, "BankConnectorPort").map_err(|e| e.to_string())?;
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
    assert!(slice.contains("BankConnectorPort"));
    for (query, owner) in [("WireMoney", "aifina-core"), ("CommandBus", "aifina-ports")] {
        let result = locate_query(&disk_facts, query).map_err(|e| e.to_string())?;
        let lookup: serde_json::Value = serde_json::from_str(&result).map_err(|e| e.to_string())?;
        assert_eq!(lookup["matches"][0]["name"], query);
        assert_eq!(lookup["matches"][0]["crate"], owner);
    }
    Ok(())
}

#[test]
fn verify_freshness_fails_on_mutation_and_ast_parser_fails_closed() -> Result<(), String> {
    let tmp = temporary_repo_root()?;
    std::fs::create_dir_all(tmp.join("crates/aifina-sample/src")).map_err(|e| e.to_string())?;

    std::fs::write(
        tmp.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/aifina-sample\"]\n",
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        tmp.join("crates/aifina-sample/Cargo.toml"),
        "[package]\nname = \"aifina-sample\"\nversion = \"0.1.0\"\n",
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        tmp.join("crates/aifina-sample/src/lib.rs"),
        "pub fn sample_ok() -> i64 { 1 }\n",
    )
    .map_err(|e| e.to_string())?;

    let facts = build_ast_facts(&tmp).map_err(|e| e.to_string())?;
    write_ast_facts_atomic(&tmp, &facts).map_err(|e| e.to_string())?;
    assert!(tmp.join(AST_FACTS_REL_PATH).is_file());
    assert!(verify_freshness(&tmp).is_ok());

    // Mutate indexed source -> verify-freshness MUST fail
    std::fs::write(
        tmp.join("crates/aifina-sample/src/lib.rs"),
        "pub fn sample_ok() -> i64 { 2 }\n",
    )
    .map_err(|e| e.to_string())?;
    assert!(
        verify_freshness(&tmp).is_err(),
        "verify-freshness must fail when indexed source changes"
    );

    // Invalid Rust syntax -> build_ast_facts MUST fail closed
    std::fs::write(
        tmp.join("crates/aifina-sample/src/lib.rs"),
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
