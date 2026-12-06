//! `aifina-ctx` CLI binary (`build`, `verify-freshness`, `locate`, `slice`).

#![forbid(unsafe_code)]

use std::process::ExitCode;

use aifina_ctx::indexer::{
    build_ast_facts, load_ast_facts, locate_query, slice_module, verify_freshness,
    write_ast_facts_atomic,
};
use aifina_ctx::{CtxError, discover_repo_root};

fn main() -> ExitCode {
    match run_cli() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("aifina-ctx ERROR: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_cli() -> Result<(), CtxError> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        return Err(CtxError::InvalidArgs(
            "usage: aifina-ctx <build|verify-freshness|locate <query>|slice <module>>".to_owned(),
        ));
    };
    let repo_root = discover_repo_root()?;

    match cmd {
        "build" => {
            let facts = build_ast_facts(&repo_root)?;
            let out_path = write_ast_facts_atomic(&repo_root, &facts)?;
            println!(
                "aifina-ctx build: wrote {} ({} crates, {} tables, sha256={})",
                out_path.display(),
                facts.crates.len(),
                facts.tables.len(),
                facts.source_tree_sha256
            );
            Ok(())
        }
        "verify-freshness" => {
            let sha = verify_freshness(&repo_root)?;
            println!("aifina-ctx verify-freshness: FRESH (sourceTreeSha256={sha})");
            Ok(())
        }
        "locate" => {
            let query = args.get(1).ok_or_else(|| {
                CtxError::InvalidArgs("usage: aifina-ctx locate <query>".to_owned())
            })?;
            let facts = load_ast_facts(&repo_root)?;
            let out = locate_query(&facts, query)?;
            println!("{out}");
            Ok(())
        }
        "slice" => {
            let module = args.get(1).ok_or_else(|| {
                CtxError::InvalidArgs("usage: aifina-ctx slice <module>".to_owned())
            })?;
            let facts = load_ast_facts(&repo_root)?;
            let out = slice_module(&facts, module)?;
            println!("{out}");
            Ok(())
        }
        other => Err(CtxError::InvalidArgs(format!(
            "unknown subcommand `{other}`"
        ))),
    }
}
