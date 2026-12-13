//! A separate test executable ensures the include is attempted on the first compilation.
#[test]
fn first_schema_cannot_include_local_files() -> std::io::Result<()> {
    use aifina_xml_xsd::libxml2_ffi::validate_xml_against_xsd_libxml2 as validate;
    let path = std::env::temp_dir().join(format!("offline-{}.xsd", std::process::id()));
    let schema = r#"<xs:schema xmlns:xs="http://www.w3.org/2001/XMLSchema">"#;
    let local = format!(r#"{schema}<xs:element name="root"/></xs:schema>"#);
    std::fs::File::create_new(&path)
        .and_then(|mut f| std::io::Write::write_all(&mut f, local.as_bytes()))?;
    let outer = format!(
        r#"{schema}<xs:include schemaLocation="{}"/></xs:schema>"#,
        path.display()
    );
    let result = validate(b"<root/>", outer.as_bytes());
    std::fs::remove_file(path)?;
    assert!(matches!(result, Err(e) if e == "xsd_compile_failed"));
    assert!(validate(b"<root/>", local.as_bytes()).is_ok_and(|v| v.is_empty()));
    Ok(())
}
