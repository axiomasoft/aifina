//! `aifina-schema-gen` CLI entrypoint (`--emit-migrations` and `--check`).

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aifina_schema_gen::{
    baseline_table_specs, compile_all_pg19_migration, compile_all_sqlite_migration,
    emit_all_migrations,
};

fn discover_repo_root() -> Result<PathBuf, String> {
    if let Ok(env_dir) = std::env::var("AIFINA_REPO_DIR")
        && !env_dir.trim().is_empty()
    {
        let p = PathBuf::from(env_dir);
        if p.join("crates/aifina-rs/Cargo.toml").is_file() {
            return Ok(p);
        }
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut cur: Option<&Path> = Some(cwd.as_path());
    while let Some(dir) = cur {
        if dir.join("crates/aifina-rs/Cargo.toml").is_file() {
            return Ok(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    let fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../..");
    if fallback.join("crates/aifina-rs/Cargo.toml").is_file() {
        return fallback.canonicalize().map_err(|e| e.to_string());
    }
    Err("unable to locate AiFina repository root".to_owned())
}

fn run_cli() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let repo_root = discover_repo_root()?;

    let check = args.iter().any(|a| a == "--check");
    if check || args.is_empty() || args.iter().any(|a| a == "--emit-migrations") {
        type EmitFn = fn(bool) -> Result<String, aifina_schema_gen::SchemaGenError>;
        let specs: [(&str, EmitFn); 5] = [
            ("bank.sql", |pg| {
                let compile = if pg {
                    aifina_schema_gen::DualDbDdlCompiler::compile_pg19
                } else {
                    aifina_schema_gen::DualDbDdlCompiler::compile_sqlite_strict
                };
                aifina_schema_gen::bank_tables::store_tables()
                    .iter()
                    .map(compile)
                    .collect()
            }),
            (
                aifina_schema_gen::ru_tks_tables::MIGRATION,
                aifina_schema_gen::ru_tks_tables::upgrade_sql,
            ),
            (
                aifina_schema_gen::regcloud_tables::MIGRATION,
                aifina_schema_gen::regcloud_tables::upgrade_sql,
            ),
            (
                aifina_schema_gen::ru_usn_tables::MIGRATION,
                aifina_schema_gen::ru_usn_tables::upgrade_sql,
            ),
            (
                aifina_schema_gen::ru_regimes_tables::MIGRATION,
                aifina_schema_gen::ru_regimes_tables::upgrade_sql,
            ),
        ];
        for (file, emit) in specs {
            for (dialect, pg) in [("pg", true), ("sqlite", false)] {
                let dir = if file == "bank.sql" {
                    repo_root.join(format!(
                        "crates/aifina-rs/crates/aifina-store-{dialect}/sql/treasury"
                    ))
                } else {
                    repo_root
                        .join("packs/ru/connector/migrations")
                        .join(dialect)
                };
                let path = dir.join(file);
                let ddl = emit(pg).map_err(|e| e.to_string())?;
                if check {
                    if std::fs::read_to_string(&path).map_err(|e| e.to_string())? != ddl {
                        return Err(format!("schema drift in {}", path.display()));
                    }
                } else {
                    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
                    std::fs::write(path, ddl).map_err(|e| e.to_string())?;
                }
            }
        }
    }
    if check {
        let specs = baseline_table_specs();
        let expected_pg = compile_all_pg19_migration(&specs).map_err(|e| e.to_string())?;
        let expected_sqlite = compile_all_sqlite_migration(&specs).map_err(|e| e.to_string())?;
        let checks = [
            (
                repo_root
                    .join("infra/pg19/migrations/0003_sdk_baseline_tables_paired_force_rls.sql"),
                &expected_pg,
            ),
            (
                repo_root.join("migrations/pg/0003_sdk_baseline_tables_paired_force_rls.sql"),
                &expected_pg,
            ),
            (
                repo_root.join("migrations/sqlite/0003_sdk_baseline_tables_strict.sql"),
                &expected_sqlite,
            ),
        ];
        for (path, expected) in checks {
            let actual = std::fs::read_to_string(&path)
                .map_err(|e| format!("failed to read `{}`: {e}", path.display()))?;
            if &actual != expected {
                return Err(format!(
                    "schema drift detected in `{}`; run `aifina-schema-gen --emit-migrations`",
                    path.display()
                ));
            }
        }
        println!(
            "aifina-schema-gen --check: OK ({} tables verified, 0 drift)",
            specs.len()
        );
        return Ok(());
    }

    if args.is_empty() || args.iter().any(|a| a == "--emit-migrations") {
        let artifact = emit_all_migrations(&repo_root)?;
        println!(
            "aifina-schema-gen --emit-migrations: emitted {} tables (PG19={} bytes, SQLite STRICT={} bytes)",
            artifact.table_count,
            artifact.pg19_sql.len(),
            artifact.sqlite_sql.len()
        );
        return Ok(());
    }

    Err(format!(
        "unknown arguments `{:?}`; supported: --emit-migrations | --check",
        args
    ))
}

fn main() -> ExitCode {
    match run_cli() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("aifina-schema-gen ERROR: {err}");
            ExitCode::FAILURE
        }
    }
}
