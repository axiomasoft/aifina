//! Standalone single-threaded isolated parser worker binary (`aifina-parser-worker`).

use aifina_parser_sandbox::worker::{parse_worker_cli_args, run_worker_main_with_extensions};
use aifina_parser_worker::MigrationExtension;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (limits, schema_dir) = parse_worker_cli_args(&args);

    if let Err(err) = run_worker_main_with_extensions(limits, &schema_dir, &[&MigrationExtension]) {
        eprintln!("aifina-parser-worker error: {err}");
        std::process::exit(2);
    }
}
