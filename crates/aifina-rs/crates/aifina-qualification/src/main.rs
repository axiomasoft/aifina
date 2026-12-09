//! Candidate qualification command line.
#![forbid(unsafe_code)]

fn main() {
    if let Err(error) = aifina_qualification::run(std::env::args().skip(1).collect()) {
        eprintln!("{error}");
        std::process::exit(error.exit_code());
    }
}
