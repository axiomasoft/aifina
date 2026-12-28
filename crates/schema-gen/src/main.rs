//! `aifina-schema-gen` CLI entrypoint (`--emit-migrations` and `--check`).

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use aifina_schema_gen::{check_migrations, emit_all_migrations};

fn discover_repo_root() -> Result<PathBuf, String> {
    let is_root = |p: &Path| p.join("Cargo.toml").is_file() && p.join("crates").is_dir();
    if let Ok(env_dir) = std::env::var("AIFINA_REPO_DIR")
        && !env_dir.trim().is_empty()
    {
        let p = PathBuf::from(env_dir);
        if is_root(&p) {
            return Ok(p);
        }
        return Err(format!("invalid AIFINA_REPO_DIR: {}", p.display()));
    }
    let cwd = std::env::current_dir().map_err(|e| e.to_string())?;
    let mut cur: Option<&Path> = Some(cwd.as_path());
    while let Some(dir) = cur {
        if is_root(dir) {
            return Ok(dir.to_path_buf());
        }
        cur = dir.parent();
    }
    let fallback = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    if is_root(&fallback) {
        return fallback.canonicalize().map_err(|e| e.to_string());
    }
    Err("unable to locate AiFina repository root".to_owned())
}

fn run_cli() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let repo_root = discover_repo_root()?;

    let (mode, artifact) = match args.as_slice() {
        [arg] if arg == "--check" => ("--check", check_migrations(&repo_root)?),
        [] => ("--emit-migrations", emit_all_migrations(&repo_root)?),
        [arg] if arg == "--emit-migrations" => {
            ("--emit-migrations", emit_all_migrations(&repo_root)?)
        }
        _ => {
            return Err(format!(
                "unknown arguments {args:?}. Supported: --emit-migrations | --check"
            ));
        }
    };
    println!(
        "aifina-schema-gen {mode}: OK ({} baseline tables, PG19={} bytes, SQLite STRICT={} bytes, 0 drift)",
        artifact.table_count,
        artifact.pg19_sql.len(),
        artifact.sqlite_sql.len()
    );
    Ok(())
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
