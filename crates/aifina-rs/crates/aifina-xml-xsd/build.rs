//! Hardened static build of patched `libxml2 2.15.4` (schemas-only profile)
//! unpacked from an external tarball into `OUT_DIR` (never inside the git repo),
//! with `vendor/patches/*.patch` applied and C-preprocessor verification of
//! `libxml/xmlversion.h` macros, or system `pkg-config` fallback when absent.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::UNIX_EPOCH;

fn fail(msg: &str) -> ! {
    println!("cargo::error={msg}");
    std::process::exit(1);
}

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
    if let Err(e) = fs::write(&path, probe) {
        fail(&format!("cannot write xmlversion probe: {e}"));
    }
    if let Err(e) = cc::Build::new()
        .include(build_dir)
        .include(vendor_include)
        .file(&path)
        .try_compile("xmlversion_probe")
    {
        fail(&format!("libxml2 hardening gate failed: {e}"));
    }
}

fn collect_sorted_patches(patches_dir: &Path) -> Vec<PathBuf> {
    if !patches_dir.is_dir() {
        return Vec::new();
    }
    let entries = match fs::read_dir(patches_dir) {
        Ok(rd) => rd,
        Err(e) => fail(&format!(
            "cannot read patches dir {}: {e}",
            patches_dir.display()
        )),
    };
    let mut patches = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(en) => en,
            Err(e) => fail(&format!("cannot iterate patches dir: {e}")),
        };
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|s| s.to_str()) == Some("patch") {
            patches.push(path);
        }
    }
    patches.sort();
    patches
}

fn compute_stamp(tarball_path: &Path, patches: &[PathBuf]) -> String {
    let mut stamp = format!("tarball={}\n", tarball_path.display());
    if let Ok(meta) = fs::metadata(tarball_path) {
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        stamp.push_str(&format!("len={} mtime={mtime}\n", meta.len()));
    }
    for patch in patches {
        let mtime = fs::metadata(patch)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos());
        let len = fs::metadata(patch).map_or(0, |m| m.len());
        stamp.push_str(&format!(
            "patch={} len={len} mtime={mtime}\n",
            patch.display()
        ));
    }
    stamp
}

fn locate_unpacked_src(extract_root: &Path) -> PathBuf {
    let expected = extract_root.join("libxml2-2.15.4");
    if expected.join("CMakeLists.txt").is_file() {
        return expected;
    }
    if extract_root.join("CMakeLists.txt").is_file() {
        return extract_root.to_path_buf();
    }
    let entries = match fs::read_dir(extract_root) {
        Ok(rd) => rd,
        Err(e) => fail(&format!("cannot scan {}: {e}", extract_root.display())),
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() && path.join("CMakeLists.txt").is_file() {
            return path;
        }
    }
    fail(&format!(
        "unpacked libxml2 archive in {} contains no CMakeLists.txt",
        extract_root.display()
    ));
}

fn patch_has_hunks(patch_path: &Path) -> bool {
    let content = match fs::read_to_string(patch_path) {
        Ok(c) => c,
        Err(e) => fail(&format!(
            "cannot read patch file {}: {e}",
            patch_path.display()
        )),
    };
    let has_minus = content.lines().any(|line| line.starts_with("--- "));
    let has_plus = content.lines().any(|line| line.starts_with("+++ "));
    has_minus && has_plus
}

fn apply_patches(vendor_src: &Path, patches: &[PathBuf]) {
    for patch_path in patches {
        if !patch_has_hunks(patch_path) {
            continue;
        }
        let already_applied = Command::new("patch")
            .arg("-p1")
            .arg("-R")
            .arg("--dry-run")
            .arg("--batch")
            .arg("--silent")
            .arg("-d")
            .arg(vendor_src)
            .arg("-i")
            .arg(patch_path)
            .status();

        if let Ok(st) = already_applied
            && st.success()
        {
            continue;
        }

        let apply_status = Command::new("patch")
            .arg("-p1")
            .arg("-N")
            .arg("--batch")
            .arg("-d")
            .arg(vendor_src)
            .arg("-i")
            .arg(patch_path)
            .status();

        match apply_status {
            Ok(st) if st.success() => {}
            Ok(st) => fail(&format!(
                "patch {} failed with status {st}",
                patch_path.display()
            )),
            Err(e) => fail(&format!(
                "failed to spawn `patch` for {}: {e}",
                patch_path.display()
            )),
        }
    }
}

fn prepare_tarball_source(tarball_path: &Path, patches_dir: &Path, out_dir: &Path) -> PathBuf {
    println!("cargo::rerun-if-changed={}", tarball_path.display());
    let patches = collect_sorted_patches(patches_dir);
    for p in &patches {
        println!("cargo::rerun-if-changed={}", p.display());
    }

    let extract_root = out_dir.join("libxml2-src");
    let stamp_path = out_dir.join("libxml2-unpack.stamp");
    let desired_stamp = compute_stamp(tarball_path, &patches);

    if let Ok(existing_stamp) = fs::read_to_string(&stamp_path)
        && existing_stamp == desired_stamp
        && extract_root.is_dir()
    {
        let existing_src = locate_unpacked_src(&extract_root);
        if existing_src.join("CMakeLists.txt").is_file() {
            return existing_src;
        }
    }

    if extract_root.exists()
        && let Err(e) = fs::remove_dir_all(&extract_root)
    {
        fail(&format!("cannot clean {}: {e}", extract_root.display()));
    }
    if let Err(e) = fs::create_dir_all(&extract_root) {
        fail(&format!("cannot create {}: {e}", extract_root.display()));
    }

    let tar_status = Command::new("tar")
        .arg("-xf")
        .arg(tarball_path)
        .arg("-C")
        .arg(&extract_root)
        .status();

    match tar_status {
        Ok(st) if st.success() => {}
        Ok(st) => fail(&format!(
            "tar extraction of {} failed: {st}",
            tarball_path.display()
        )),
        Err(e) => fail(&format!("failed to spawn tar: {e}")),
    }

    let vendor_src = locate_unpacked_src(&extract_root);
    apply_patches(&vendor_src, &patches);

    if let Err(e) = fs::write(&stamp_path, desired_stamp) {
        fail(&format!(
            "cannot write unpack stamp {}: {e}",
            stamp_path.display()
        ));
    }
    vendor_src
}

fn ensure_clean_cmake_cache_if_stale(build_dir: &Path, vendor_src: &Path) {
    let cache_path = build_dir.join("CMakeCache.txt");
    if !cache_path.exists() {
        return;
    }
    let expected = vendor_src.to_string_lossy();
    let matches_src = fs::read_to_string(&cache_path)
        .ok()
        .and_then(|contents| {
            contents
                .lines()
                .find_map(|line| line.strip_prefix("CMAKE_HOME_DIRECTORY:INTERNAL="))
                .map(|cached| cached.trim() == expected.as_ref())
        })
        .unwrap_or(false);

    if !matches_src && let Err(e) = fs::remove_dir_all(build_dir) {
        fail(&format!(
            "cannot clean stale cmake build dir {}: {e}",
            build_dir.display()
        ));
    }
}

fn build_static_from_tarball(tarball_path: &Path, manifest_dir: &Path, out_dir: &Path) {
    let patches_dir = manifest_dir.join("vendor").join("patches");
    let vendor_src = prepare_tarball_source(tarball_path, &patches_dir, out_dir);
    let build_dir = out_dir.join("libxml2-build");
    ensure_clean_cmake_cache_if_stale(&build_dir, &vendor_src);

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
        Ok(st) => fail(&format!("cmake configure of libxml2-2.15.4 failed: {st}")),
        Err(e) => fail(&format!("failed to spawn cmake: {e}")),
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
        Ok(st) => fail(&format!("cmake build of libxml2-2.15.4 failed: {st}")),
        Err(e) => fail(&format!("failed to run cmake --build: {e}")),
    }

    // Verify xmlversion.h via real C preprocessor probe (catches any accidental feature enablement).
    verify_xmlversion_hardening(&build_dir, &vendor_src.join("include"), out_dir);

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

fn link_system_pkg_config() {
    let output = Command::new("pkg-config")
        .arg("--libs")
        .arg("libxml-2.0")
        .output();

    let output = match output {
        Ok(out) if out.status.success() => out,
        Ok(out) => {
            let stderr = String::from_utf8_lossy(&out.stderr);
            fail(&format!(
                "no external libxml2 tarball found and `pkg-config --libs libxml-2.0` failed ({}): {}",
                out.status,
                stderr.trim()
            ));
        }
        Err(e) => fail(&format!(
            "no external libxml2 tarball found and failed to spawn `pkg-config`: {e}"
        )),
    };

    let flags = String::from_utf8_lossy(&output.stdout);
    let mut linked = false;
    for token in flags.split_whitespace() {
        if let Some(dir) = token.strip_prefix("-L")
            && !dir.is_empty()
        {
            println!("cargo::rustc-link-search=native={dir}");
        } else if let Some(lib) = token.strip_prefix("-l")
            && !lib.is_empty()
        {
            println!("cargo::rustc-link-lib={lib}");
            linked = true;
        }
    }
    if !linked {
        fail("`pkg-config --libs libxml-2.0` produced no `-l` library flags");
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap_or_default());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap_or_default());
    if manifest_dir.as_os_str().is_empty() || out_dir.as_os_str().is_empty() {
        fail("CARGO_MANIFEST_DIR and OUT_DIR must be set");
    }

    println!("cargo::rerun-if-env-changed=AIFINA_LIBXML2_TARBALL");
    println!(
        "cargo::rerun-if-changed={}",
        manifest_dir.join("vendor").join("patches").display()
    );

    if let Some(env_val) = env::var_os("AIFINA_LIBXML2_TARBALL")
        && !env_val.is_empty()
    {
        let tarball = PathBuf::from(env_val);
        if !tarball.is_file() {
            fail(&format!(
                "AIFINA_LIBXML2_TARBALL does not exist: {}",
                tarball.display()
            ));
        }
        build_static_from_tarball(&tarball, &manifest_dir, &out_dir);
        return;
    }

    for name in [
        "AIFINA_SUPERVISOR_STATE_DIR",
        "XDG_STATE_HOME",
        "HOME",
        "PKG_CONFIG_PATH",
        "PKG_CONFIG_LIBDIR",
    ] {
        println!("cargo::rerun-if-env-changed={name}");
    }
    let state_dir = env::var_os("AIFINA_SUPERVISOR_STATE_DIR")
        .map(PathBuf::from)
        .or_else(|| {
            let state = env::var_os("XDG_STATE_HOME")
                .map(PathBuf::from)
                .or_else(|| {
                    env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state"))
                })?;
            Some(state.join("aifina-supervisor"))
        });
    if let Some(state) = state_dir {
        let cache = state.join("vendor-cache");
        for name in ["libxml2-2.15.4.tar.xz", "libxml2-2.15.4.tar.gz"] {
            let path = cache.join(name);
            if path.is_file() {
                build_static_from_tarball(&path, &manifest_dir, &out_dir);
                return;
            }
        }
    }
    link_system_pkg_config();
}
