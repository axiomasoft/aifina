//! Developer SDK binary.
#![forbid(unsafe_code)]
#[tokio::main]
async fn main() {
    aifina_core::ensure_product_catalog_registered();
    if let Err(e) = aifina_cli::run(std::env::args().skip(1).collect()).await {
        let problem = aifina_core::canonicalize_jcs_string(&e).unwrap_or_else(|_| e.to_string());
        eprintln!("{problem}");
        std::process::exit(1);
    }
}
