//! Generic isolated parser worker without domain extensions (`aifina-parser-sandbox-probe`).
//! The sandbox isolation tests spawn it; production ships `aifina-parser-worker` from the
//! `aifina-parser-worker` crate, which adds the domain parsers.

use aifina_parser_sandbox::worker::{parse_worker_cli_args, run_worker_main_with_schema_dir};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let (limits, schema_dir) = parse_worker_cli_args(&args);

    if let Err(err) = run_worker_main_with_schema_dir(limits, &schema_dir) {
        eprintln!("aifina-parser-sandbox-probe error: {err}");
        std::process::exit(2);
    }
}
