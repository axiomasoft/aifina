//! Reproduce versioned migrations without using checked-in files as compiler input.
use std::{borrow::Cow, path::Path};

use crate::{
    DualDbDdlCompiler, RlsCompiledArtifact, SchemaGenError, baseline_table_specs,
    compile_all_pg19_migration, compile_all_sqlite_migration, release_identifiers, release_parity,
};

fn baseline() -> Result<RlsCompiledArtifact, SchemaGenError> {
    let specs = baseline_table_specs();
    let (pg19_sql, pg_added) =
        release_parity::published(compile_all_pg19_migration(&specs)?, true)?;
    let (sqlite_sql, sqlite_added) =
        release_parity::published(compile_all_sqlite_migration(&specs)?, false)?;
    if pg_added != sqlite_added || pg_added > specs.len() {
        return Err(SchemaGenError::InvalidTableSpec {
            table: "0003".into(),
            detail: "inconsistent forward installers".into(),
        });
    }
    Ok(RlsCompiledArtifact {
        pg19_sql,
        sqlite_sql,
        table_count: specs.len() - pg_added,
    })
}

fn bank(pg: bool) -> Result<String, SchemaGenError> {
    let compile = if pg {
        DualDbDdlCompiler::compile_pg19
    } else {
        DualDbDdlCompiler::compile_sqlite_strict
    };
    crate::bank_tables::store_tables()
        .iter()
        .map(compile)
        .collect()
}

type Compile = fn(bool) -> Result<String, SchemaGenError>;

// Number of original length-only SQLite declarations, independently per release.
const UPGRADES: [(&str, Compile, usize); 6] = [
    ("bank.sql", bank, 63),
    (
        crate::ru_usn_tables::MIGRATION,
        crate::ru_usn_tables::upgrade_sql,
        18,
    ),
    (
        crate::ru_regimes_tables::MIGRATION,
        crate::ru_regimes_tables::upgrade_sql,
        10,
    ),
    (
        crate::regcloud_tables::MIGRATION,
        crate::regcloud_tables::upgrade_sql,
        20,
    ),
    (
        crate::ru_tks_tables::MIGRATION,
        crate::ru_tks_tables::upgrade_sql,
        13,
    ),
    (
        crate::sdk_domain_tables::MIGRATION,
        crate::sdk_domain_tables::upgrade_sql,
        0,
    ),
];

fn process(root: &Path, emit: bool) -> Result<RlsCompiledArtifact, String> {
    let artifact = baseline().map_err(|e| format!("0003: {e}"))?;
    let mut files = vec![
        (
            root.join("infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql"),
            Cow::Borrowed(artifact.pg19_sql.as_str()),
        ),
        (
            root.join("migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"),
            Cow::Borrowed(artifact.pg19_sql.as_str()),
        ),
        (
            root.join("migrations/sqlite/0003_sdk_baseline_tables_strict.sql"),
            Cow::Borrowed(artifact.sqlite_sql.as_str()),
        ),
    ];
    for (file, compile, checks) in UPGRADES {
        for (dialect, pg) in [("pg", true), ("sqlite", false)] {
            let dir = if file == "bank.sql" {
                root.join(format!("crates/aifina-store-{dialect}/sql/treasury"))
            } else {
                root.join("migrations").join(dialect)
            };
            let mut sql = compile(pg).map_err(|e| format!("{dialect}/{file}: {e}"))?;
            if !pg {
                sql = release_identifiers::published(&sql, checks)
                    .map_err(|e| format!("{file}: {e}"))?;
            }
            files.push((dir.join(file), Cow::Owned(sql)));
        }
    }
    // Preflight every existing file before creating any missing ones.
    let mut missing = Vec::new();
    for (path, expected) in files {
        match std::fs::read(&path) {
            Ok(actual) if actual == expected.as_bytes() => {}
            Ok(actual) => {
                let offset = actual
                    .iter()
                    .zip(expected.bytes())
                    .position(|(&a, b)| a != b)
                    .unwrap_or(actual.len().min(expected.len()));
                return Err(format!(
                    "schema drift in {} at byte {offset}. Restore the published file and use a forward migration for new DDL.",
                    path.display()
                ));
            }
            Err(e) if emit && e.kind() == std::io::ErrorKind::NotFound => {
                missing.push((path, expected))
            }
            Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
        }
    }
    for (path, expected) in missing {
        use std::io::Write;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::File::create_new(&path)
            .and_then(|mut f| f.write_all(expected.as_bytes()))
            .map_err(|e| format!("failed to create {}: {e}", path.display()))?;
    }
    Ok(artifact)
}

/// Check the published migrations byte for byte without modifying the repository.
pub fn check_migrations(repo_root: &Path) -> Result<RlsCompiledArtifact, String> {
    process(repo_root, false)
}

/// Reproduce missing release files. Never overwrite a differing migration.
pub fn emit_all_migrations(repo_root: &Path) -> Result<RlsCompiledArtifact, String> {
    process(repo_root, true)
}
