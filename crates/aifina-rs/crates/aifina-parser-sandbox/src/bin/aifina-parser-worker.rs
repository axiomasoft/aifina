//! Standalone single-threaded isolated parser worker binary (`aifina-parser-worker`).

use aifina_parser_sandbox::worker::{WorkerRlimits, run_worker_main};

fn main() {
    let mut limits = WorkerRlimits::default();
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1usize;
    while i + 1 < args.len() {
        match args[i].as_str() {
            "--rlimit-as-bytes" => {
                if let Ok(v) = args[i + 1].parse::<u64>() {
                    limits.rlimit_as_bytes = v;
                }
                i += 2;
            }
            "--rlimit-cpu-secs" => {
                if let Ok(v) = args[i + 1].parse::<u64>() {
                    limits.rlimit_cpu_secs = v;
                }
                i += 2;
            }
            "--rlimit-nofile" => {
                if let Ok(v) = args[i + 1].parse::<u64>() {
                    limits.rlimit_nofile = v;
                }
                i += 2;
            }
            _ => {
                i += 1;
            }
        }
    }

    if let Err(err) = run_worker_main(limits) {
        eprintln!("aifina-parser-worker error: {err}");
        std::process::exit(2);
    }
}
