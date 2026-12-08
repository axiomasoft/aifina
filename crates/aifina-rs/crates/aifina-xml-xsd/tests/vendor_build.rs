//! Regression coverage for the patched libxml2 build and its configured header.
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

#[cfg(unix)]
#[test]
fn vendored_header_requires_exact_version_and_schema_profile() -> Result<(), std::io::Error> {
    let temp = tempfile::tempdir()?;
    let include = temp.path().join("libxml");
    std::fs::create_dir(&include)?;
    let header = include.join("xmlversion.h");
    let schemas = "#define LIBXML_SCHEMAS_ENABLED\n";
    let reader = "#define LIBXML_SCHEMAS_ENABLED\n#define LIBXML_READER_ENABLED\n";
    let http_stubs = "#define LIBXML_SCHEMAS_ENABLED\n#define LIBXML_HTTP_STUBS_ENABLED\n";
    for (version, features, error) in [
        (21504, schemas, None),
        (21503, schemas, Some("LIBXML_VERSION 21504")),
        (21505, schemas, Some("LIBXML_VERSION 21504")),
        (21504, "", Some("LIBXML_SCHEMAS_ENABLED required")),
        (21504, reader, Some("LIBXML_READER_ENABLED forbidden")),
        (
            21504,
            http_stubs,
            Some("LIBXML_HTTP_STUBS_ENABLED forbidden"),
        ),
    ] {
        std::fs::write(
            &header,
            format!("#define LIBXML_VERSION {version}\n{features}"),
        )?;
        let output = std::process::Command::new("cc")
            .args(["-fsyntax-only", "-I"])
            .arg(temp.path())
            .arg(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/build_support/xmlversion_probe.c"
            ))
            .output()?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.success(), error.is_none(), "{stderr}");
        if let Some(expected) = error {
            assert!(stderr.contains(expected), "{stderr}");
        }
    }
    Ok(())
}
