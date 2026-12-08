//! Regression coverage for GNU patch's reverse-diff auto-detection during the static build.
#[path = "../build_support/vendor_patch.rs"]
mod vendor_patch;

#[test]
fn patch_applies_on_clean_source_and_accepts_only_the_expected_result()
-> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("settings");
    let patch = dir.path().join("change.diff");
    std::fs::write(
        &patch,
        "--- a/settings\n+++ b/settings\n@@ -1 +1 @@\n-mode=basic\n+mode=strict\n",
    )?;
    std::fs::write(&source, "mode=basic\n")?;
    vendor_patch::apply(dir.path(), &patch)?;
    assert_eq!(std::fs::read_to_string(&source)?, "mode=strict\n");
    vendor_patch::apply(dir.path(), &patch)?;
    assert_eq!(std::fs::read_to_string(&source)?, "mode=strict\n");

    std::fs::write(&source, "mode=unknown\n")?;
    assert!(vendor_patch::apply(dir.path(), &patch).is_err());
    assert_eq!(std::fs::read_to_string(&source)?, "mode=unknown\n");
    Ok(())
}
