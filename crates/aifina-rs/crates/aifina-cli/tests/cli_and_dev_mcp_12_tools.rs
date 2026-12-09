//! Independent wire consumer exercising the installed binary and the public catalog.
#[test]
fn hitl_stdio_catalog_and_problem_hint() -> std::io::Result<()> {
    let status = std::process::Command::new("python3")
        .args(["tests/stdio_contract.py", env!("CARGO_BIN_EXE_aifina")])
        .status()?;
    assert!(status.success());
    Ok(())
}
