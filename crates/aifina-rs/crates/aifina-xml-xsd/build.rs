//! Hardened static build of vendored patched `libxml2 2.15.4` (schemas-only profile)
//! with C-preprocessor verification of `libxml/xmlversion.h` macros.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn verify_xmlversion_hardening(build_dir: &Path, vendor_include: &Path, out_dir: &Path) {
    const FORBIDDEN_MACROS: &[&str] = &[
        "LIBXML_READER_ENABLED",
        "LIBXML_SCHEMATRON_ENABLED",
        "LIBXML_XINCLUDE_ENABLED",
        "LIBXML_HTTP_ENABLED",
        "LIBXML_FTP_ENABLED",
        "LIBXML_CATALOG_ENABLED",
        "LIBXML_XPATH_ENABLED",
        "LIBXML_RELAXNG_ENABLED",
    ];
    let mut probe = String::from("#include <libxml/xmlversion.h>\n");
    for m in FORBIDDEN_MACROS {
        probe.push_str(&format!(
            "#ifdef {m}\n#error \"SECURITY GATE FAIL: {m}\"\n#endif\n"
        ));
    }
    probe.push_str(
        "#ifndef LIBXML_SCHEMAS_ENABLED\n#error \"LIBXML_SCHEMAS_ENABLED required\"\n#endif\n",
    );
    probe.push_str("int aifina_xmlversion_probe(void) { return 0; }\n");

    let path = out_dir.join("xmlversion_probe.c");
    if let Err(e) = std::fs::write(&path, probe) {
        println!("cargo::error=cannot write xmlversion probe: {e}");
        std::process::exit(1);
    }
    if let Err(e) = cc::Build::new()
        .include(build_dir)
        .include(vendor_include)
        .file(&path)
        .try_compile("xmlversion_probe")
    {
        println!("cargo::error=libxml2 hardening gate failed: {e}");
        std::process::exit(1);
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    let vendor_src = manifest_dir.join("vendor").join("libxml2-2.15.4");
    let build_dir = out_dir.join("libxml2-build");

    println!(
        "cargo::rerun-if-changed={}",
        vendor_src.join("CMakeLists.txt").display()
    );
    println!(
        "cargo::rerun-if-changed={}",
        vendor_src.join("buf.c").display()
    );
    println!(
        "cargo::rerun-if-changed={}",
        vendor_src.join("xmlreader.c").display()
    );
    println!(
        "cargo::rerun-if-changed={}",
        manifest_dir.join("vendor").join("patches").display()
    );

    let configure_status = Command::new("cmake")
        .arg("-S")
        .arg(&vendor_src)
        .arg("-B")
        .arg(&build_dir)
        .arg("-DBUILD_SHARED_LIBS=OFF")
        .arg("-DCMAKE_BUILD_TYPE=Release")
        .arg("-DCMAKE_POSITION_INDEPENDENT_CODE=ON")
        .arg("-DLIBXML2_WITH_SCHEMAS=ON")
        .arg("-DLIBXML2_WITH_THREADS=ON")
        .arg("-DLIBXML2_WITH_HTTP=OFF")
        .arg("-DLIBXML2_WITH_CATALOG=OFF")
        .arg("-DLIBXML2_WITH_READER=OFF")
        .arg("-DLIBXML2_WITH_VALID=OFF")
        .arg("-DLIBXML2_WITH_XPATH=OFF")
        .arg("-DLIBXML2_WITH_XPTR=OFF")
        .arg("-DLIBXML2_WITH_SCHEMATRON=OFF")
        .arg("-DLIBXML2_WITH_XINCLUDE=OFF")
        .arg("-DLIBXML2_WITH_RELAXNG=OFF")
        .arg("-DLIBXML2_WITH_HTML=OFF")
        .arg("-DLIBXML2_WITH_ICONV=OFF")
        .arg("-DLIBXML2_WITH_ICU=OFF")
        .arg("-DLIBXML2_WITH_ZLIB=OFF")
        .arg("-DLIBXML2_WITH_DEBUG=OFF")
        .arg("-DLIBXML2_WITH_MODULES=OFF")
        .arg("-DLIBXML2_WITH_PUSH=OFF")
        .arg("-DLIBXML2_WITH_PROGRAMS=OFF")
        .arg("-DLIBXML2_WITH_TESTS=OFF")
        .status();

    match configure_status {
        Ok(st) if st.success() => {}
        Ok(st) => {
            println!("cargo::error=cmake configure of vendored libxml2-2.15.4 failed: {st}");
            std::process::exit(1);
        }
        Err(e) => {
            println!("cargo::error=failed to spawn cmake: {e}");
            std::process::exit(1);
        }
    }

    let build_status = Command::new("cmake")
        .arg("--build")
        .arg(&build_dir)
        .arg("--target")
        .arg("LibXml2")
        .arg("--parallel")
        .status();

    match build_status {
        Ok(st) if st.success() => {}
        Ok(st) => {
            println!("cargo::error=cmake build of vendored libxml2-2.15.4 failed: {st}");
            std::process::exit(1);
        }
        Err(e) => {
            println!("cargo::error=failed to run cmake --build: {e}");
            std::process::exit(1);
        }
    }

    // Verify xmlversion.h via real C preprocessor probe (catches any accidental feature enablement).
    verify_xmlversion_hardening(&build_dir, &vendor_src.join("include"), &out_dir);

    println!("cargo::rustc-link-search=native={}", build_dir.display());
    if cfg!(target_env = "msvc") {
        println!(
            "cargo::rustc-link-search=native={}",
            build_dir.join("Release").display()
        );
        println!("cargo::rustc-link-lib=static=libxml2s");
    } else {
        println!("cargo::rustc-link-lib=static=xml2");
    }
}
