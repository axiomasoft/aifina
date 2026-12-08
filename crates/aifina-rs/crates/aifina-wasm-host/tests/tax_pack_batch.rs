//! The same WIT guest handles a compact XML filing and bounded streaming chunks.
use aifina_wasm_host::tax_pack_host::TaxPackHost;
use sha2::{Digest, Sha256};
#[test]
fn signed_source_stream_matches_compact_output() -> Result<(), Box<dyn std::error::Error>> {
    let wasm = aifina_testkit::tax_bundle::country_component()?;
    let sha = hex::encode(Sha256::digest(&wasm));
    let mut guest =
        TaxPackHost::from_verified_source(&wasm, &sha, "org_01J00000000000000000000001", 1000)?;
    assert!(guest.run_period_procedure("rollup", "[]")?.is_empty());
    let compact = guest.compile_return("general", "1", "2026-03", &[], "[]")?;
    assert_eq!(compact.payload_bytes, b"<return/>");
    for chunks in [
        vec![("main", "[1,2,3]")],
        vec![("main", "[1]"), ("main", "[2,3]")],
    ] {
        let mut bytes = Vec::new();
        guest.stream_return("general", "1", "2026-03", "{}", &[], chunks, |b| {
            bytes.extend_from_slice(b);
            Ok(())
        })?;
        assert_eq!(bytes, compact.payload_bytes);
    }
    for length in [2, 2001] {
        let input = serde_json::json!({"input":{"rows":vec![1;length]},"deltas":[]});
        let bytes = aifina_tax::ports::CountryTaxPackRunner::compile_return(
            &mut guest,
            "general",
            "1",
            "2026-03",
            &[("net".into(), -7)],
            &aifina_core::canonicalize_jcs_string(&input)?,
        )?;
        assert_eq!(bytes, b"<return>-7</return>");
    }
    let long = serde_json::to_string(&vec![1; 2001])?;
    assert!(
        guest
            .stream_return(
                "general",
                "1",
                "2026-03",
                "{}",
                &[],
                [("main", long.as_str())],
                |_| Ok(())
            )
            .is_err()
    );
    assert!(
        TaxPackHost::from_verified_source(
            &wasm,
            &"0".repeat(64),
            "org_01J00000000000000000000001",
            1000
        )
        .is_err()
    );
    Ok(())
}
