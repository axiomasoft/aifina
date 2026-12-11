//! Exercise the same entry point CI uses, including selection and exact execution counts.
use std::process::Command;

#[test]
fn holding_ru_ae_golden_parity() -> Result<(), Box<dyn std::error::Error>> {
    let output = Command::new(env!("CARGO_BIN_EXE_aifina-ci"))
        .args([
            "statutory-gate",
            "--dbs=sqlite",
            "--target-phases=P04",
            "--family=01",
            "--filter=VAT-SALE-008",
            "--expect-vectors=1",
            "--offline-xsd",
        ])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8(output.stdout)?.contains("1 sealed VAT vectors, 1 regional and 1 AE")
    );
    Ok(())
}

#[tokio::test]
async fn one_kopeck_mismatch_fails_the_runner() -> Result<(), Box<dyn std::error::Error>> {
    use aifina_ci::statutory_gate::{Holding, StatutoryVector};
    let root = aifina_ci::discover_repo_root()?;
    let path =
        root.join("tools/statutory_harness/vectors/01_vat_2026_transition/VAT-SALE-008.json");
    let mut oracle: serde_json::Value = serde_json::from_slice(&std::fs::read(path)?)?;
    oracle["expected_registers"]["tax"]["minor"] = "2201".into();
    let vector: StatutoryVector = serde_json::from_value(oracle)?;
    let case = vector.into_vat_example()?.ok_or("VAT example missing")?;
    let err = aifina_ci::statutory_sqlite(Holding::load(&root, vec![case])?)
        .await
        .expect_err("one kopeck discrepancy");
    assert!(err.to_string().contains("VAT-SALE-008 expected"), "{err}");
    Ok(())
}
