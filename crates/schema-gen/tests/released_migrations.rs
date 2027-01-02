//! Exercise the actual release CLI in isolation from the checkout.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(root: &Path, mode: &str) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_aifina-schema-gen"))
        .env("AIFINA_REPO_DIR", root)
        .arg(mode)
        .output()
}

#[test]
fn reproduce_and_verify_every_published_migration() -> Result<(), Box<dyn std::error::Error>> {
    let sandbox = tempfile::tempdir()?;
    let root = sandbox.path();
    fs::create_dir(root.join("crates"))?;
    fs::write(root.join("Cargo.toml"), "[workspace]\n")?;
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut paths = vec![
        "infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql".to_owned(),
        "migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql".to_owned(),
        "migrations/sqlite/0003_sdk_baseline_tables_strict.sql".to_owned(),
    ];
    for dialect in ["pg", "sqlite"] {
        paths.push(format!("crates/store-{dialect}/sql/treasury/bank.sql"));
        for file in [
            aifina_schema_gen::ru_usn_tables::MIGRATION,
            aifina_schema_gen::ru_regimes_tables::MIGRATION,
            aifina_schema_gen::regcloud_tables::MIGRATION,
            aifina_schema_gen::ru_tks_tables::MIGRATION,
            aifina_schema_gen::sdk_domain_tables::MIGRATION,
        ] {
            paths.push(format!("migrations/{dialect}/{file}"));
        }
    }
    let missing = run(root, "--check")?;
    assert!(!missing.status.success());
    assert!(!root.join("infra").exists());
    for mode in ["--emit-migrations", "--check"] {
        let result = run(root, mode)?;
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
    }
    for dialect in ["pg", "sqlite"] {
        assert!(!root.join(format!("crates/aifina-store-{dialect}")).exists());
    }
    for path in paths {
        assert!(
            fs::read(root.join(&path))? == fs::read(source.join(&path))?,
            "{path}"
        );
    }
    Ok(())
}

#[test]
fn drift_prevents_overwrite_and_partial_recovery() -> Result<(), Box<dyn std::error::Error>> {
    let sandbox = tempfile::tempdir()?;
    let root = sandbox.path();
    fs::write(root.join("Cargo.toml"), "[workspace]\n")?;
    let release = aifina_schema_gen::emit_all_migrations(root)?;
    assert_eq!(release.table_count, 388);
    let bank = root.join("crates/store-sqlite/sql/treasury/bank.sql");
    let original = fs::read(&bank)?;
    let mut changed = original.clone();
    changed.push(b' ');
    fs::write(&bank, &changed)?;
    let result = run(root, "--check")?;
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains(&format!("bank.sql at byte {}", original.len()))
    );
    let mirror = root.join("infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql");
    fs::remove_file(&mirror)?;
    assert!(!run(root, "--emit-migrations")?.status.success());
    assert!(!mirror.exists());
    assert!(fs::read(&bank)? == changed);
    fs::write(&bank, original)?;
    assert!(run(root, "--emit-migrations")?.status.success());
    assert!(fs::read_to_string(&mirror)? == release.pg19_sql);
    Ok(())
}
