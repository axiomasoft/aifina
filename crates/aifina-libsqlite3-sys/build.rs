//! Static compilation build script for `sqlite3mc 2.7.1` (SQLite `3.54.1`, ChaCha20-Poly1305,
//! 0 OpenSSL) with optional `fallback-sqlcipher` (`sqlcipher-src = "=421.0.0"` + LibTomCrypt).
//!
//! Enforces `RUSTSEC-2026-0459` / `CVE-2026-119375` (`SQLITE_VERSION_NUMBER >= 3_054_000`) and
//! mandatory SHA-256 verification when `AIFINA_SQLITE3MC_VENDOR_DIR` is supplied.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn parse_semver3(ver: &str) -> (u32, u32, u32) {
    let mut it = ver.split('.').map(|s| {
        s.chars()
            .take_while(char::is_ascii_digit)
            .collect::<String>()
            .parse::<u32>()
            .expect("invalid semver component")
    });
    (
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
        it.next().unwrap_or(0),
    )
}

fn verify_min_sqlite_version(header: &Path, source: &Path) {
    let hdr = fs::read_to_string(header).expect("unable to read SQLite amalgamation header");
    let ver_line = hdr
        .lines()
        .find(|l| l.starts_with("#define SQLITE_VERSION_NUMBER"))
        .expect("SQLITE_VERSION_NUMBER macro missing in header");
    let ver_num: u32 = ver_line
        .split_whitespace()
        .nth(2)
        .and_then(|s| s.parse().ok())
        .expect("failed to parse SQLITE_VERSION_NUMBER");
    assert!(
        ver_num >= 3_054_000,
        "SECURITY GATE FAILED (RUSTSEC-2026-0459 / CVE-2026-119375): SQLITE_VERSION_NUMBER={ver_num} < 3054000"
    );
    assert!(
        source.is_file(),
        "amalgamation source missing: {}",
        source.display()
    );
}

#[cfg(feature = "sqlite3mc")]
fn verify_vendor_sha256(amalgamation_c: &Path) {
    use sha2::{Digest, Sha256};

    let expected = env::var("AIFINA_SQLITE3MC_SHA256")
        .expect("AIFINA_SQLITE3MC_SHA256 is mandatory when AIFINA_SQLITE3MC_VENDOR_DIR is set");
    let bytes = fs::read(amalgamation_c).expect("missing vendored sqlite3mc_amalgamation.c");
    let actual = format!("{:x}", Sha256::digest(&bytes));
    assert_eq!(
        actual,
        expected.to_ascii_lowercase(),
        "SHA-256 mismatch on vendored sqlite3mc_amalgamation.c"
    );
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/bindgen_3_54_1.rs");
    println!("cargo:rerun-if-env-changed=AIFINA_SQLITE3MC_VENDOR_DIR");
    println!("cargo:rerun-if-env-changed=AIFINA_SQLITE3MC_SHA256");

    let target = env::var("TARGET").expect("TARGET not set");
    let target_os = env::var("CARGO_CFG_TARGET_OS").expect("CARGO_CFG_TARGET_OS not set");
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_features = env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default();

    // `rusqlite` pulls default features via Cargo feature unification, so `fallback-sqlcipher`
    // takes strict precedence over `sqlite3mc`.
    let use_sc = env::var_os("CARGO_FEATURE_FALLBACK_SQLCIPHER").is_some();
    let use_mc = env::var_os("CARGO_FEATURE_SQLITE3MC").is_some() && !use_sc;
    assert!(
        use_mc || use_sc,
        "No codec feature enabled: `sqlite3mc` (default) or `fallback-sqlcipher` is mandatory"
    );

    let mut cfg = cc::Build::new();
    cfg.opt_level(3)
        .warnings(false)
        .define("NDEBUG", None)
        // Mandatory SQLite 3.54.1 hardening flags (v2/05 §1.2, parity with PG 19)
        .define("SQLITE_DQS", "0")
        .define("SQLITE_TEMP_STORE", "3")
        .define("SQLITE_USE_URI", "1")
        .define("SQLITE_DEFAULT_FOREIGN_KEYS", "1")
        .define("SQLITE_OMIT_LOAD_EXTENSION", "1")
        .define("SQLITE_OMIT_SHARED_CACHE", "1")
        .define("SQLITE_OMIT_DEPRECATED", "1")
        .define("SQLITE_SECURE_DELETE", "1")
        .define("SQLITE_THREADSAFE", "1")
        .define("SQLITE_DEFAULT_MEMSTATUS", "0")
        .define("SQLITE_DEFAULT_WAL_SYNCHRONOUS", "1")
        .define("SQLITE_LIKE_DOESNT_MATCH_BLOBS", "1")
        .define("SQLITE_ENABLE_FTS5", "1")
        .define("SQLITE_ENABLE_RTREE", "1")
        .define("SQLITE_ENABLE_MATH_FUNCTIONS", "1")
        .define("SQLITE_ENABLE_COLUMN_METADATA", "1")
        .define("SQLITE_ENABLE_STAT4", "1")
        .define("SQLITE_MAX_VARIABLE_NUMBER", "32766")
        .define("SQLITE_MAX_EXPR_DEPTH", "2000");

    match target_os.as_str() {
        "windows" => {
            cfg.define("SQLITE_OS_WIN", "1")
                .define("_CRT_SECURE_NO_WARNINGS", None)
                .define("WIN32_LEAN_AND_MEAN", None);
            if target_env == "msvc" {
                cfg.flag("/O2").flag("/utf-8").flag("/guard:cf");
                if target_features.contains("crt-static") {
                    cfg.static_crt(true);
                }
            }
            println!("cargo:rustc-link-lib=advapi32");
            println!("cargo:rustc-link-lib=bcrypt");
        }
        "macos" => {
            cfg.define("SQLITE_OS_UNIX", "1")
                .define("HAVE_USLEEP", "1")
                .define("HAVE_FDATASYNC", "1")
                .define("HAVE_GMTIME_R", "1")
                .pic(true);
        }
        "ios" => {
            cfg.define("SQLITE_OS_UNIX", "1")
                .define("HAVE_USLEEP", "1")
                .define("HAVE_GMTIME_R", "1")
                .define("HAVE_GETHOSTUUID", "0")
                .define("SQLITE_ENABLE_LOCKING_STYLE", "0")
                .pic(true);
        }
        "linux" => {
            cfg.define("SQLITE_OS_UNIX", "1")
                .define("HAVE_USLEEP", "1")
                .define("HAVE_FDATASYNC", "1")
                .define("HAVE_GMTIME_R", "1")
                .define("HAVE_LOCALTIME_R", "1")
                .pic(true);
            if target_env != "musl" {
                println!("cargo:rustc-link-lib=pthread");
                println!("cargo:rustc-link-lib=m");
            }
        }
        "android" => {
            cfg.define("SQLITE_OS_UNIX", "1")
                .define("HAVE_USLEEP", "1")
                .define("HAVE_FDATASYNC", "1")
                .define("HAVE_GMTIME_R", "1")
                .define("HAVE_LOCALTIME_R", "1")
                .pic(true);
            println!("cargo:rustc-link-lib=log");
            println!("cargo:rustc-link-lib=m");
        }
        other => panic!("Unsupported AiFina target_os: {other} ({target})"),
    }

    #[cfg(feature = "sqlite3mc")]
    if use_mc {
        let (src_dir, c_file, h_file) = if let Ok(vendor) = env::var("AIFINA_SQLITE3MC_VENDOR_DIR")
        {
            let dir = PathBuf::from(vendor);
            println!("cargo:rerun-if-changed={}", dir.display());
            let c_path = dir.join("sqlite3mc_amalgamation.c");
            verify_vendor_sha256(&c_path);
            (
                dir,
                "sqlite3mc_amalgamation.c".to_string(),
                "sqlite3mc_amalgamation.h".to_string(),
            )
        } else {
            assert!(
                parse_semver3(sqlite3mc_src::SQLITE_VERSION) >= (3, 54, 0),
                "Refusing SQLite < 3.54.0 (CVE-2026-119375): {}",
                sqlite3mc_src::SQLITE_VERSION
            );
            assert!(
                parse_semver3(sqlite3mc_src::SQLITE3MC_VERSION) >= (2, 7, 1),
                "Refusing sqlite3mc < 2.7.1: {}",
                sqlite3mc_src::SQLITE3MC_VERSION
            );
            (
                sqlite3mc_src::source_dir().to_path_buf(),
                sqlite3mc_src::SOURCE_FILE.to_string(),
                sqlite3mc_src::HEADER_FILE.to_string(),
            )
        };

        verify_min_sqlite_version(&src_dir.join(&h_file), &src_dir.join(&c_file));

        cfg.include(&src_dir)
            .file(src_dir.join(&c_file))
            .define("CODEC_TYPE", "CODEC_TYPE_CHACHA20")
            .define("SQLITE3MC_USE_OS_RNG", "1")
            .define("SQLITE3MC_SECURE_MEMORY", "1")
            .define("SQLITE3MC_OMIT_AES_HARDWARE_SUPPORT", "1")
            .define("HAVE_CIPHER_CHACHA20", "1")
            .define("HAVE_CIPHER_RC4", "0")
            .compile("sqlite3");
    }

    #[cfg(feature = "fallback-sqlcipher")]
    if use_sc {
        assert!(
            parse_semver3(sqlcipher_src::SQLITE_VERSION) >= (3, 54, 0),
            "Refusing SQLite < 3.54.0 (RUSTSEC-2026-0502): {}",
            sqlcipher_src::SQLITE_VERSION
        );
        let dir = sqlcipher_src::source_dir();
        let ltc_inc = dir.join(sqlcipher_src::LIBTOMCRYPT_INCLUDE_DIR);
        verify_min_sqlite_version(
            &dir.join(sqlcipher_src::HEADER_FILE),
            &dir.join(sqlcipher_src::SOURCE_FILE),
        );

        let ltc_defs: &[(&str, Option<&str>)] = &[
            ("LTC_SOURCE", None),
            ("LTC_NO_ASM", None),
            ("LTC_NO_TEST", None),
            ("LTC_NO_PROTOTYPES", None),
            ("LTC_RIJNDAEL", None),
            ("LTC_CBC_MODE", None),
            ("LTC_SHA1", None),
            ("LTC_SHA256", None),
            ("LTC_SHA512", None),
            ("LTC_HMAC", None),
            ("LTC_PKCS_5", None),
            ("LTC_FORTUNA", None),
            ("LTC_DEVRANDOM", None),
            ("LTC_RNG_GET_BYTES", None),
        ];

        let mut ltc = cc::Build::new();
        ltc.opt_level(3).warnings(false).include(&ltc_inc);
        for (k, v) in ltc_defs {
            ltc.define(k, *v);
        }
        for src in sqlcipher_src::LIBTOMCRYPT_SOURCES {
            ltc.file(dir.join(src));
        }
        ltc.compile("tomcrypt_aifina");

        cfg.include(&dir)
            .include(&ltc_inc)
            .file(dir.join(sqlcipher_src::SOURCE_FILE))
            .define("SQLITE_HAS_CODEC", "1")
            .define("SQLCIPHER_CRYPTO_LIBTOMCRYPT", None)
            .define("SQLITE_EXTRA_INIT", "sqlcipher_extra_init")
            .define("SQLITE_EXTRA_SHUTDOWN", "sqlcipher_extra_shutdown");
        for (k, v) in ltc_defs {
            cfg.define(k, *v);
        }
        cfg.compile("sqlite3");
    }

    println!("cargo:rustc-link-lib=static=sqlite3");
}
