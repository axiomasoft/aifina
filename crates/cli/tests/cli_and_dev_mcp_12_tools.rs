//! Independent wire consumer exercising the installed binary and the public catalog.
#[test]
fn hitl_stdio_catalog_and_problem_hint() -> std::io::Result<()> {
    let status = std::process::Command::new("python3")
        .args(["tests/stdio_contract.py", env!("CARGO_BIN_EXE_aifina")])
        .status()?;
    assert!(status.success());
    Ok(())
}

#[test]
fn check_validates_both_studio_suffixes_and_rejects_invalid_forms() -> std::io::Result<()> {
    use std::{fs, process::Command};

    let project = tempfile::tempdir()?;
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_aifina"))
            .current_dir(project.path())
            .args(args)
            .output()
    };
    assert!(run(&["add", "page"])?.status.success());
    let page = project.path().join("studio/page.aifina.yaml");
    let valid = fs::read(&page)?;
    fs::write(project.path().join("studio/page.axioma.yaml"), &valid)?;
    let check = run(&["check", "--json"])?;
    assert!(
        check.status.success(),
        "{}",
        String::from_utf8_lossy(&check.stderr)
    );
    let manifest: serde_json::Value = serde_json::from_slice(&check.stdout)?;
    let files = &manifest["files"];
    assert!(files["studio/page.aifina.yaml"].is_string());
    assert_eq!(
        files["studio/page.aifina.yaml"],
        files["studio/page.axioma.yaml"]
    );

    fs::create_dir(project.path().join("hooks"))?;
    for (name, bytes) in [
        ("hooks/page.aifina.yaml", valid.as_slice()),
        ("studio/page.yaml", &valid),
        ("studio/page.aifina.yaml", b"form: {}"),
        ("studio/page.axioma.yaml", b"\xff"),
    ] {
        let path = project.path().join(name);
        fs::write(&path, bytes)?;
        let rejected = run(&["check", "--json"])?;
        assert_eq!(rejected.status.code(), Some(1), "{name}");
        let problem: serde_json::Value = serde_json::from_slice(&rejected.stderr)?;
        assert_eq!(problem["status"], 400, "{name}: {problem}");
        fs::remove_file(path)?;
    }
    Ok(())
}
