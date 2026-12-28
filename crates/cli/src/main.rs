//! Developer SDK binary.
#![forbid(unsafe_code)]
#[tokio::main]
async fn main() {
    aifina_core::ensure_product_catalog_registered();
    let args: Vec<_> = std::env::args().skip(1).collect();
    let check = args.starts_with(&["check".into(), "--json".into()]);
    if let Err(e) = aifina_cli::run(args).await {
        let mut wire = serde_json::json!(e);
        if check {
            let patch = match e.code.as_str() {
                "WASM_FLOAT_FORBIDDEN" => {
                    "Rebuild hooks/hook.wasm with integer minor units and update sha256Wasm."
                }
                "aifina.ui_plugin.slot_forbidden" => {
                    "Replace nav.sidebar.after with doc.sales_invoice.tabs in pages[].slots."
                }
                _ if e.detail.contains("zero-float CEL") => {
                    "Replace fractional literals with integer minor units in addon.json."
                }
                _ if e.detail.contains("ledger") => {
                    "Match keyLedger symbols and parentUid to each declaration without changing irUid."
                }
                _ => e
                    .hint
                    .as_deref()
                    .unwrap_or("Correct the reported schema violation in addon.json and retry."),
            };
            wire["suggested_patch"] = patch.into();
        }
        let problem = aifina_core::canonicalize_jcs_string(&wire).unwrap_or_else(|_| e.to_string());
        eprintln!("{problem}");
        std::process::exit(1);
    }
}
