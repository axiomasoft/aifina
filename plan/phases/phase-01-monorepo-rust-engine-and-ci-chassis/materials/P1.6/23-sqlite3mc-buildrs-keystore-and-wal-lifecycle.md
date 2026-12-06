# P1.6 · Материал #23 — `sqlite3mc 2.7.1` (`build.rs`), 3-слотовый Keystore, `OsSecretStorePort` на 5 ОС и жизненный цикл WAL

> **Карточка задачи:** [`P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md`](../../P1.6-sqlite3mc-standalone-client-and-tuf-autoupdate.md)
> **Нормативные спецификации:** [`v2/05 §1–2`](../../../../specs/v2/05-dual-db-sqlite3mc-offline-sync-and-vopr.md) · [`v2/01 §4.1`](../../../../specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md) · [`DDL 00 §2`](../../../../specs/ddl/00-conventions-types-triggers-and-rls-templates.md) · [`Cargo.workspace.toml`](../../../../examples/rust/Cargo.workspace.toml)
> **Назначение:** Самодостаточный механический чертёж для сборки `crates/aifina-libsqlite3-sys`, `crates/aifina-store-sqlite` и WAL-хуков `crates/aifina-client-bridge` без OpenSSL на всех 5 ОС, с закрытием `RUSTSEC-2026-0459` / `CVE-2026-119375` / `RUSTSEC-2026-0502` и бага `rusqlite #1923/#1924`.

---

## 1. Карта файлов, крейтов и точных пинов

### 1.1. Целевые файлы (`P1.6 §2 Locked Write Set`)

| Путь в `/home/vostrikov/projects/aifina` | Роль модуля | Политика `unsafe` |
| --- | --- | --- |
| `crates/aifina-rs/Cargo.toml` | `[patch.crates-io] libsqlite3-sys = { path = "crates/aifina-libsqlite3-sys" }` + пины `[workspace.dependencies]` | workspace lints |
| `crates/aifina-rs/crates/aifina-libsqlite3-sys/Cargo.toml` | Единственный владелец `links = "sqlite3"` (`[package] name = "libsqlite3-sys"`, `version = "0.40.0"`) | `unsafe_code = "deny"` |
| `crates/aifina-rs/crates/aifina-libsqlite3-sys/build.rs` | Статическая сборка `sqlite3mc 2.7.1` (SQLite `3.54.1`) + SHA-256 vendor check + feature `fallback-sqlcipher` | safe build script |
| `crates/aifina-rs/crates/aifina-libsqlite3-sys/src/lib.rs` + `src/bindgen_3_54_1.rs` | Предсгенерированные FFI-биндинги SQLite `3.54.1` + `sqlite3_key_v2`/`sqlite3_rekey_v2` (0 `libclang`) | `unsafe_code = "deny"` |
| `crates/aifina-rs/crates/aifina-store-sqlite/Cargo.toml` | `rusqlite = "=0.43.0"` (без `bundled`), target-gated `OsSecretStorePort` крейты | `unsafe_code = "deny"` |
| `crates/aifina-rs/crates/aifina-store-sqlite/src/standalone_db_opener.rs` | `StorageSafetyGate` -> `sqlite3_key_v2` -> 3 fail-closed барьера -> `LocalImmediateTx` -> `shutdown_graceful` / `suspend_storage` | локальный `// SAFETY:` только на `sqlite3_key_v2` |
| `crates/aifina-rs/crates/aifina-store-sqlite/src/three_slot_keystore.rs` | 3-слотовый `<db>.aifina.keystore` (`XChaCha20-Poly1305` + AAD + Argon2id + BIP-39) + `ExternalRetentionKeyringPort` | `#![forbid(unsafe_code)]` |
| `crates/aifina-rs/crates/aifina-store-sqlite/src/os_secret_store.rs` | Реализации `OsSecretStorePort` (`SLOT_1_OS_VAULT`) на Win / macOS / Linux / iOS / Android | локальный `// SAFETY:` на Win32 DPAPI / JNI |
| `crates/aifina-rs/crates/aifina-store-sqlite/src/encrypted_vacuum_backup.rs` | Онлайн-бэкап `VACUUM INTO` (0 `retention-keyring`, Zip-Slip guard, проверка отсутствия plaintext-заголовка) | `#![forbid(unsafe_code)]` |
| `crates/aifina-rs/crates/aifina-store-sqlite/tests/standalone_sqlite3mc_keystore_and_clone_guard.rs` | CI-гейт линковки `sqlite3mc >= 2.7.1`, SQLite `>= 3.54.0`, 3 слота, WAL lifecycle, `VACUUM INTO` | test |

### 1.2. Точные манифесты `Cargo.toml`

```toml
# crates/aifina-rs/crates/aifina-libsqlite3-sys/Cargo.toml
[package]
name = "libsqlite3-sys"
version = "0.40.0"
edition = "2024"
rust-version = "1.99.1"
links = "sqlite3"
build = "build.rs"
publish = false

[features]
default = ["modern_sqlite", "sqlite3mc"]
modern_sqlite = []
# Основной production-профиль: sqlite3mc 2.7.1 + SQLite 3.54.1 (ChaCha20-Poly1305, 0 OpenSSL)
sqlite3mc = ["dep:sqlite3mc-src"]
# Резервный профиль (строго по объективному триггеру v2/05 §1.1): SQLCipher 4.21.0 + LibTomCrypt 1.18.2
# Имеет строгий приоритет над `sqlite3mc` в build.rs: rusqlite тянет default-фичи этого крейта через унификацию.
fallback-sqlcipher = ["dep:sqlcipher-src"]
# Пробросы совместимости с rusqlite = "=0.43.0"
bundled_bindings = []
backup = []
blob = []
collation = []
column_decltype = []
functions = []
hooks = []
limits = []
preupdate_hook = []
serialize = []
sqlcipher = []
unlock_notify = []
vtab = []

[build-dependencies]
cc = { version = "1.2", features = ["parallel"] }
sha2 = "0.10"
sqlite3mc-src = { version = "=207.1.0", optional = true }
sqlcipher-src = { version = "=421.0.0", optional = true }
```

```toml
# crates/aifina-rs/crates/aifina-store-sqlite/Cargo.toml
[package]
name = "aifina-store-sqlite"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
publish = false

[features]
default = ["storage-safety-gate"]
storage-safety-gate = []

[dependencies]
aifina-core.workspace = true
aifina-ports.workspace = true
rusqlite = { workspace = true }          # "=0.43.0", default-features = false, ["functions","vtab","backup","blob","limits","modern_sqlite"]
libsqlite3-sys = { workspace = true, features = ["sqlite3mc"] } # "=0.40.0" (workspace: default-features = false!), patched -> crates/aifina-libsqlite3-sys
sea-query = { workspace = true }         # "1.0.2"
sea-query-rusqlite = "0.8.0"
serde.workspace = true
serde_json.workspace = true
serde_json_canonicalizer.workspace = true # "=0.4.1"
jiff.workspace = true                    # "0.2"
blake3.workspace = true
sha2.workspace = true
hkdf = "0.12"
chacha20poly1305.workspace = true
argon2.workspace = true
ed25519-dalek.workspace = true
zeroize.workspace = true
hex.workspace = true
subtle.workspace = true
thiserror.workspace = true
tracing.workspace = true
tokio.workspace = true
tokio-util.workspace = true

[target.'cfg(target_os = "windows")'.dependencies]
windows-sys.workspace = true             # "0.59", ["Win32_Security_Cryptography","Win32_Foundation","Win32_System_Memory"]

[target.'cfg(target_os = "macos")'.dependencies]
apple-native-keyring-store.workspace = true # "1.0.3", ["protected","keychain"]
security-framework.workspace = true         # "3.7.0"

[target.'cfg(target_os = "ios")'.dependencies]
security-framework.workspace = true         # "3.7.0"

[target.'cfg(target_os = "linux")'.dependencies]
oo7.workspace = true                        # "0.7.0", default-features = false, ["tokio","native_crypto"]
linux-keyutils-keyring-store.workspace = true # "1.0.0"
nix.workspace = true

[target.'cfg(target_os = "android")'.dependencies]
android-native-keyring-store.workspace = true # "1.0.0"
ndk-context.workspace = true                  # "=0.1.1"
jni.workspace = true                          # "=0.21.1"
```

---

## 2. Готовые контракты, структуры и алгоритмы (Blueprint)

### 2.1. Полный `crates/aifina-libsqlite3-sys/build.rs` и `src/lib.rs`

```rust
// crates/aifina-rs/crates/aifina-libsqlite3-sys/build.rs
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

fn parse_semver3(ver: &str) -> (u32, u32, u32) {
    let mut it = ver.split('.').map(|s| {
        s.chars()
            .take_while(|c| c.is_ascii_digit())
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
    assert!(source.is_file(), "amalgamation source missing: {}", source.display());
}

fn verify_vendor_sha256(amalgamation_c: &Path) {
    use sha2::{Digest, Sha256};
    let expected = env::var("AIFINA_SQLITE3MC_SHA256").expect(
        "AIFINA_SQLITE3MC_SHA256 is mandatory when AIFINA_SQLITE3MC_VENDOR_DIR is set",
    );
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

    // rusqlite включает default-фичи libsqlite3-sys (=> `sqlite3mc` активен через унификацию фич),
    // поэтому XOR-assert сделал бы `fallback-sqlcipher` несобираемым: fallback имеет строгий приоритет.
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
        // Обязательные флаги SQLite 3.54.1 (v2/05 §1.2, паритет с PG 19)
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
            // На musl намеренно не задаём HAVE_MALLOC_USABLE_SIZE и HAVE_STRCHRNUL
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
            // Google Play API 35+ (с 01.02.2027) 16 KiB ELF alignment: `cargo:rustc-link-arg` из build.rs
            // ЗАВИСИМОСТИ не пробрасывается в финальный cdylib `aifina-client-bridge` (только в цели
            // этого пакета), поэтому флаги задаются строго в `.cargo/config.toml` (материал #29 §2.1).
        }
        other => panic!("Unsupported AiFina target_os: {other} ({target})"),
    }

    #[cfg(feature = "sqlite3mc")]
    if use_mc {
        let (src_dir, c_file, h_file) = if let Ok(vendor) = env::var("AIFINA_SQLITE3MC_VENDOR_DIR") {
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
```

```rust
// crates/aifina-rs/crates/aifina-libsqlite3-sys/src/lib.rs
#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals, clippy::all)]
include!("bindgen_3_54_1.rs");

// Обязательная API-поверхность upstream `libsqlite3-sys 0.40.0`, которую использует `rusqlite =0.43.0`
// (`ffi::Error`, `ffi::ErrorCode`, `ffi::code_to_str`, `SQLITE_STATIC()`, `SQLITE_TRANSIENT()`):
// без неё патч `[patch.crates-io]` не компилирует rusqlite. `src/error.rs` — дословная копия upstream (MIT).
mod error;
pub use error::*;

#[must_use]
pub fn SQLITE_STATIC() -> sqlite3_destructor_type {
    None
}

#[must_use]
#[allow(unsafe_code)]
pub fn SQLITE_TRANSIENT() -> sqlite3_destructor_type {
    // SAFETY: SQLite трактует указатель-сентинел `-1` как SQLITE_TRANSIENT и никогда его не вызывает.
    Some(unsafe { std::mem::transmute::<isize, unsafe extern "C" fn(*mut std::ffi::c_void)>(-1_isize) })
}

unsafe extern "C" {
    pub fn sqlite3_key_v2(
        db: *mut sqlite3,
        zDbName: *const std::ffi::c_char,
        pKey: *const std::ffi::c_void,
        nKey: std::ffi::c_int,
    ) -> std::ffi::c_int;

    pub fn sqlite3_rekey_v2(
        db: *mut sqlite3,
        zDbName: *const std::ffi::c_char,
        pKey: *const std::ffi::c_void,
        nKey: std::ffi::c_int,
    ) -> std::ffi::c_int;

    #[cfg(all(feature = "sqlite3mc", not(feature = "fallback-sqlcipher")))]
    pub fn sqlite3mc_cipher_index(cipher_name: *const std::ffi::c_char) -> std::ffi::c_int;
}
```

### 2.2. Открытие соединения (`sqlite3_key_v2`, 3 барьера, `LocalImmediateTx`, `shutdown_graceful` / `suspend_storage`)

```rust
// crates/aifina-rs/crates/aifina-store-sqlite/src/standalone_db_opener.rs
#![deny(unsafe_code)]

use std::ffi::{CString, c_int};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use rusqlite::{Connection, ErrorCode, OpenFlags, TransactionBehavior};
use tokio::sync::{Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::storage_safety_gate::{StorageSafetyGate, StorageSafetyGuard};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncProfile {
    Normal,
    StrictPowerLoss, // PRAGMA synchronous = FULL
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceProfile {
    Desktop, // cache_size = -64000 (64 MiB)
    Mobile,  // cache_size = -16000 (16 MiB)
}

#[derive(Debug, thiserror::Error)]
pub enum SqliteOpenError {
    #[error("storage safety gate rejected path: {0}")]
    UnsafeFs(String),
    #[error("invalid 32-byte DEK format")]
    InvalidDek,
    #[error("sqlite3mc_not_linked: {0}")]
    CodecNotLinked(String),
    #[error("invalid DEK or corrupted page-1 Poly1305 MAC: {0}")]
    AuthFailed(String),
    #[error("sqlite_foreign_keys_disabled")]
    ForeignKeysDisabled,
    #[error("database shutting down or suspended")]
    Unavailable,
    #[error("wal checkpoint incomplete: busy={busy}, log={log}, checkpointed={checkpointed}")]
    WalCheckpointIncomplete { busy: i64, log: i64, checkpointed: i64 },
    #[error("sqlite busy snapshot after bounded retries")]
    BusySnapshotExhausted,
    #[error("sqlite backend error: {0}")]
    Backend(String),
}

/// Открытие зашифрованного соединения строго ДО любого SELECT:
/// 1) StorageSafetyGate (запрет SMB/NFS/WebDAV/облачных дисков + .aifina.lock)
/// 2) libsqlite3_sys::sqlite3_key_v2 (обход rusqlite #1923/#1924, 0 pragma_update("key"))
/// 3) 3 Fail-Closed барьера: `PRAGMA cipher;` == 'chacha20' & json_valid(_, 1), sqlite_master MAC, foreign_keys == 1
pub fn open_hardened_connection(
    path: &Path,
    dek: &Zeroizing<[u8; 32]>,
    read_only: bool,
    sync_profile: SyncProfile,
    device_profile: DeviceProfile,
) -> Result<(Connection, Option<StorageSafetyGuard>), SqliteOpenError> {
    let lock_guard = if read_only {
        StorageSafetyGate::check(path, false)
            .map_err(|e| SqliteOpenError::UnsafeFs(e.to_string()))?;
        None
    } else {
        Some(
            StorageSafetyGate::check(path, true)
                .map_err(|e| SqliteOpenError::UnsafeFs(e.to_string()))?,
        )
    };

    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX | OpenFlags::SQLITE_OPEN_URI
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI
    };
    let conn = Connection::open_with_flags(path, flags)
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;

    // Кодируем сырой 32-байтный DEK в raw:hex:<64_lowercase_hex> без KDF (Zeroizing очистит память при drop)
    let mut raw_key = Zeroizing::new(String::with_capacity(8 + 64));
    raw_key.push_str("raw:hex:");
    for b in dek.iter() {
        use std::fmt::Write;
        let _ = write!(&mut *raw_key, "{b:02x}");
    }

    // Кодек-прагмы до установки ключа — строго execute_batch (ЗАПРЕЩЁН pragma_update("key")!)
    conn.execute_batch("PRAGMA cipher = 'chacha20'; PRAGMA legacy = 0;")
        .map_err(|e| SqliteOpenError::CodecNotLinked(e.to_string()))?;

    let db_name = CString::new("main").map_err(|_| SqliteOpenError::InvalidDek)?;
    // SAFETY: `conn.handle()` возвращает валидный `*mut sqlite3` на время жизни `conn`;
    // `db_name` NUL-терминирован; `raw_key` указывает на инициализированные `raw_key.len()` байт.
    // `#[allow]` обязателен: файл под `#![deny(unsafe_code)]` (иначе ошибка компиляции).
    #[allow(unsafe_code)]
    let rc = unsafe {
        libsqlite3_sys::sqlite3_key_v2(
            conn.handle(),
            db_name.as_ptr(),
            raw_key.as_ptr().cast(),
            raw_key.len() as c_int,
        )
    };
    drop(raw_key);
    if rc != libsqlite3_sys::SQLITE_OK {
        return Err(SqliteOpenError::AuthFailed(format!("sqlite3_key_v2 rc={rc}")));
    }

    // БАРЬЕР 1: гарантия реальной линковки sqlite3mc (ChaCha20) + SQLite >= 3.54 + JSON1
    // Кастомные прагмы sqlite3mc идут через SQLITE_FCNTL_PRAGMA: table-valued `pragma_cipher` НЕ существует.
    let cipher: String = conn
        .query_row("PRAGMA cipher;", [], |r| r.get(0))
        .map_err(|e| SqliteOpenError::CodecNotLinked(e.to_string()))?;
    if cipher != "chacha20" {
        return Err(SqliteOpenError::CodecNotLinked(format!("expected chacha20, got {cipher}")));
    }
    let json_ok: i64 = conn
        // Флаг 1 = строгий RFC 8259 текст (флаг 8 = strict JSONB BLOB -> на тексте всегда 0)
        .query_row("SELECT json_valid('{\"ok\":true}', 1);", [], |r| r.get(0))
        .map_err(|e| SqliteOpenError::CodecNotLinked(e.to_string()))?;
    if json_ok != 1 {
        return Err(SqliteOpenError::CodecNotLinked("JSON1 strict validation failed".into()));
    }

    // БАРЬЕР 2: верификация Poly1305 MAC первой страницы (или инициализация криптозаголовка новой БД)
    let _: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master;", [], |r| r.get(0))
        .map_err(|e| SqliteOpenError::AuthFailed(e.to_string()))?;

    // Харденинг + WAL + БАРЬЕР 3 (foreign_keys == 1)
    let sync_sql = match sync_profile {
        SyncProfile::Normal => "NORMAL",
        SyncProfile::StrictPowerLoss => "FULL",
    };
    let cache_kib = match device_profile {
        DeviceProfile::Desktop => -64_000,
        DeviceProfile::Mobile => -16_000,
    };
    let mut prologue = format!(
        "PRAGMA trusted_schema = OFF;
         PRAGMA cell_size_check = ON;
         PRAGMA memory_security = ON;
         PRAGMA secure_delete = ON;
         PRAGMA temp_store = MEMORY;
         PRAGMA foreign_keys = ON;
         PRAGMA defer_foreign_keys = OFF;
         PRAGMA busy_timeout = 5000;
         PRAGMA cache_size = {cache_kib};"
    );
    if !read_only {
        prologue.push_str(&format!(
            "\nPRAGMA journal_mode = WAL;
             PRAGMA synchronous = {sync_sql};
             PRAGMA wal_autocheckpoint = 1000;
             PRAGMA locking_mode = NORMAL;"
             // НЕ EXCLUSIVE: в WAL он навсегда блокирует RO-пул `readers` того же процесса;
             // межпроцессная эксклюзивность обеспечена `.aifina.lock` (StorageSafetyGate).
        ));
    }
    conn.execute_batch(&prologue)
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;

    let fk_enabled: i64 = conn
        .query_row("SELECT foreign_keys FROM pragma_foreign_keys;", [], |r| r.get(0))
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
    if fk_enabled != 1 {
        return Err(SqliteOpenError::ForeignKeysDisabled);
    }

    Ok((conn, lock_guard))
}

/// Управляемый жизненный цикл SQLite + WAL (Desktop shutdown_graceful & Mobile suspend_storage)
pub struct SqliteLifecycleHost {
    db_path: PathBuf,
    sync_profile: SyncProfile,
    device_profile: DeviceProfile,
    shutting_down: AtomicBool,
    open_connections: AtomicUsize,
    root_cancel: CancellationToken,
    /// Сериализует suspend/resume/shutdown: Android `onPause` -> `onResume` без await даёт гонку,
    /// при которой запоздалый suspend закрывает только что переоткрытое соединение.
    lifecycle: Mutex<()>,
    writer: Arc<Mutex<Option<(Connection, Option<StorageSafetyGuard>)>>>,
    readers: Arc<Mutex<Vec<Connection>>>,
}

impl SqliteLifecycleHost {
    /// Открытие пишущей транзакции строго через BEGIN IMMEDIATE (0 SQLITE_BUSY_SNAPSHOT от апгрейда)
    pub async fn begin_immediate_write(&self) -> Result<LocalImmediateTx, SqliteOpenError> {
        if self.shutting_down.load(Ordering::Acquire) {
            return Err(SqliteOpenError::Unavailable);
        }
        let guard = Arc::clone(&self.writer).lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let Some((conn, _)) = guard.as_ref() else {
                return Err(SqliteOpenError::Unavailable);
            };
            let mut attempts = 0u8;
            loop {
                match conn.execute_batch("BEGIN IMMEDIATE;") {
                    Ok(()) => return Ok(LocalImmediateTx { guard: Some(guard) }),
                    Err(rusqlite::Error::SqliteFailure(err, _))
                        if (err.extended_code == 517 || err.code == ErrorCode::DatabaseBusy)
                            && attempts < 5 =>
                    {
                        attempts += 1;
                        std::thread::sleep(Duration::from_millis(4 * u64::from(attempts)));
                    }
                    Err(rusqlite::Error::SqliteFailure(err, _)) if err.extended_code == 517 => {
                        return Err(SqliteOpenError::BusySnapshotExhausted);
                    }
                    Err(e) => return Err(SqliteOpenError::Backend(e.to_string())),
                }
            }
        })
        .await
        .map_err(|e| SqliteOpenError::Backend(e.to_string()))?
    }

    /// Desktop ShutdownMode::FullTerminate (timeout_ms: 2500) + Mobile suspend_storage (0xdead10cc guard):
    /// гарантирует open_sqlite_connections == 0 и (busy == 0 && log == checkpointed)
    pub async fn suspend_or_shutdown(&self, close_permanently: bool) -> Result<(), SqliteOpenError> {
        let _lc = self.lifecycle.lock().await;
        self.shutting_down.store(true, Ordering::Release);
        if close_permanently {
            self.root_cancel.cancel();
        }
        // 1. Закрыть все читающие соединения (сброс MVCC reader end-marks)
        {
            let mut r = self.readers.lock().await;
            let count = r.len();
            r.clear();
            self.open_connections.fetch_sub(count, Ordering::AcqRel);
        }
        // 2. На пишущем соединении выполнить WAL TRUNCATE + optimize и закрыть дескриптор
        let mut w = self.writer.lock().await;
        if let Some((conn, lock_guard)) = w.take() {
            self.open_connections.fetch_sub(1, Ordering::AcqRel);
            let res = tokio::task::spawn_blocking(move || {
                let (busy, log, checkpointed): (i64, i64, i64) = conn
                    .query_row("PRAGMA wal_checkpoint(TRUNCATE);", [], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                if busy != 0 || log != checkpointed {
                    return Err(SqliteOpenError::WalCheckpointIncomplete {
                        busy,
                        log,
                        checkpointed,
                    });
                }
                conn.execute_batch("PRAGMA optimize;")
                    .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
                drop(conn);
                drop(lock_guard);
                Ok(())
            })
            .await
            .map_err(|e| SqliteOpenError::Backend(e.to_string()))?;
            res?;
        }
        debug_assert_eq!(self.open_connections.load(Ordering::Acquire), 0);
        Ok(())
    }

    /// Mobile onResume: повторное открытие после suspend_storage()
    pub async fn resume_storage(&self, dek: &Zeroizing<[u8; 32]>) -> Result<(), SqliteOpenError> {
        let _lc = self.lifecycle.lock().await;
        if self.root_cancel.is_cancelled() {
            return Err(SqliteOpenError::Unavailable); // после FullTerminate resume запрещён
        }
        if self.writer.lock().await.is_some() {
            self.shutting_down.store(false, Ordering::Release);
            return Ok(()); // идемпотентно: повторный onResume не берёт `.aifina.lock` второй раз
        }
        let (conn, guard) = open_hardened_connection(
            &self.db_path,
            dek,
            false,
            self.sync_profile,
            self.device_profile,
        )?;
        let mut w = self.writer.lock().await;
        *w = Some((conn, guard));
        self.open_connections.fetch_add(1, Ordering::AcqRel);
        self.shutting_down.store(false, Ordering::Release);
        Ok(())
    }

    pub fn open_connection_count(&self) -> usize {
        self.open_connections.load(Ordering::Acquire)
    }
}

pub struct LocalImmediateTx {
    guard: Option<OwnedMutexGuard<Option<(Connection, Option<StorageSafetyGuard>)>>>,
}

impl LocalImmediateTx {
    pub fn conn(&self) -> Result<&Connection, SqliteOpenError> {
        self.guard
            .as_ref()
            .and_then(|g| g.as_ref().map(|(c, _)| c))
            .ok_or(SqliteOpenError::Unavailable)
    }

    pub fn commit(mut self) -> Result<(), SqliteOpenError> {
        let guard = self.guard.take().ok_or(SqliteOpenError::Unavailable)?;
        let (conn, _) = guard.as_ref().ok_or(SqliteOpenError::Unavailable)?;
        conn.execute_batch("COMMIT;").map_err(|e| {
            // guard уже извлечён -> Drop не откатит: без явного ROLLBACK соединение остаётся
            // внутри транзакции и каждый следующий BEGIN IMMEDIATE падает.
            if !conn.is_autocommit() {
                let _ = conn.execute_batch("ROLLBACK;");
            }
            SqliteOpenError::Backend(format!("commit/deferred FK failed: {e}"))
        })
    }
}

impl Drop for LocalImmediateTx {
    fn drop(&mut self) {
        if let Some(guard) = self.guard.take()
            && let Some((conn, _)) = guard.as_ref()
        {
            let _ = conn.execute_batch("ROLLBACK;");
        }
    }
}
```

### 2.3. 3-слотовый `.aifina.keystore` (`XChaCha20-Poly1305` + `AAD` + `Argon2id` + BIP-39)

```rust
// crates/aifina-rs/crates/aifina-store-sqlite/src/three_slot_keystore.rs
#![forbid(unsafe_code)]

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

/// 80-байтный секретный материал БД: никогда не выводится напрямую из пароля!
#[derive(Zeroize, ZeroizeOnDrop)]
pub struct MasterKeyBundle {
    pub dek: [u8; 32],         // 256-bit SQLite3MC ChaCha20 DEK
    pub dmk: [u8; 32],         // 256-bit PII Vault DMK
    pub cipher_salt: [u8; 16], // 128-bit CSPRNG salt
}

impl MasterKeyBundle {
    pub fn to_bytes(&self) -> Zeroizing<[u8; 80]> {
        let mut out = Zeroizing::new([0u8; 80]);
        out[..32].copy_from_slice(&self.dek);
        out[32..64].copy_from_slice(&self.dmk);
        out[64..80].copy_from_slice(&self.cipher_salt);
        out
    }

    pub fn from_bytes(raw: &[u8]) -> Result<Self, KeystoreError> {
        if raw.len() != 80 {
            return Err(KeystoreError::CorruptedPayload);
        }
        let mut dek = [0u8; 32];
        let mut dmk = [0u8; 32];
        let mut cipher_salt = [0u8; 16];
        dek.copy_from_slice(&raw[..32]);
        dmk.copy_from_slice(&raw[32..64]);
        cipher_salt.copy_from_slice(&raw[64..80]);
        Ok(Self { dek, dmk, cipher_salt })
    }
}

pub const MIN_ARGON2_MEMORY_KIB: u32 = 65_536; // 64 MiB — неснижаемый порог
pub const MIN_ARGON2_ITERATIONS: u32 = 3;
pub const MIN_ARGON2_PARALLELISM: u32 = 4;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SlotKind {
    Slot1OsVault,
    Slot2MasterPassword,
    Slot3RecoveryMnemonic,
}

impl SlotKind {
    pub const fn aad_tag(self) -> &'static str {
        match self {
            Self::Slot1OsVault => "SLOT_1_OS_VAULT",
            Self::Slot2MasterPassword => "SLOT_2_MASTER_PASSWORD",
            Self::Slot3RecoveryMnemonic => "SLOT_3_RECOVERY_MNEMONIC",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Argon2ParamsDto {
    pub memory_kib: u32,
    pub iterations: u32,
    pub parallelism: u32,
    pub salt_hex: String, // 32 hex chars = 16 bytes CSPRNG
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeystoreSlot {
    pub slot_kind: SlotKind,
    pub nonce_hex: String,      // 48 hex chars = 24 bytes XChaCha20 nonce
    pub ciphertext_hex: String, // 80 B plaintext + 16 B Poly1305 MAC = 96 B (192 hex chars)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub argon2: Option<Argon2ParamsDto>,
}

/// Канонический RFC 8785 JCS файл `<db>.aifina.keystore` (права 0600 на POSIX, запись tmp + fsync + rename)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreeSlotKeystoreFile {
    pub format_version: String, // "aifina.keystore.v1"
    pub canonical_db_id: String,
    pub slots: Vec<KeystoreSlot>,
}

#[derive(Debug, thiserror::Error)]
pub enum KeystoreError {
    #[error("weak argon2id parameters rejected (min 64MiB, t=3, p=4)")]
    WeakArgon2Params,
    #[error("slot authentication or AAD mismatch")]
    AadOrAuthFailed,
    #[error("invalid 24-word BIP-39 mnemonic checksum")]
    InvalidRecoveryMnemonic,
    #[error("corrupted keystore payload")]
    CorruptedPayload,
    #[error("slot not found: {0:?}")]
    SlotNotFound(SlotKind),
    #[error("os secret store error: {0}")]
    OsVault(String),
}

pub fn derive_argon2id_kek(
    secret: &[u8],
    params: &Argon2ParamsDto,
) -> Result<Zeroizing<[u8; 32]>, KeystoreError> {
    if params.memory_kib < MIN_ARGON2_MEMORY_KIB
        || params.iterations < MIN_ARGON2_ITERATIONS
        || params.parallelism < MIN_ARGON2_PARALLELISM
    {
        return Err(KeystoreError::WeakArgon2Params);
    }
    let salt = hex::decode(&params.salt_hex).map_err(|_| KeystoreError::CorruptedPayload)?;
    if salt.len() != 16 {
        return Err(KeystoreError::CorruptedPayload);
    }
    let cfg = Params::new(params.memory_kib, params.iterations, params.parallelism, Some(32))
        .map_err(|_| KeystoreError::WeakArgon2Params)?;
    let mut kek = Zeroizing::new([0u8; 32]);
    Argon2::new(Algorithm::Argon2id, Version::V0x13, cfg)
        .hash_password_into(secret, &salt, kek.as_mut())
        .map_err(|_| KeystoreError::CorruptedPayload)?;
    Ok(kek)
}

pub fn seal_slot(
    canonical_db_id: &str,
    slot_kind: SlotKind,
    kek: &Zeroizing<[u8; 32]>,
    nonce_24: [u8; 24],
    bundle: &MasterKeyBundle,
    argon2: Option<Argon2ParamsDto>,
) -> Result<KeystoreSlot, KeystoreError> {
    let aad = format!("{canonical_db_id}:{}:v1", slot_kind.aad_tag());
    let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(&kek[..]));
    let pt = bundle.to_bytes();
    let ct = cipher
        .encrypt(
            XNonce::from_slice(&nonce_24),
            Payload { msg: pt.as_ref(), aad: aad.as_bytes() },
        )
        .map_err(|_| KeystoreError::AadOrAuthFailed)?;
    Ok(KeystoreSlot {
        slot_kind,
        nonce_hex: hex::encode(nonce_24),
        ciphertext_hex: hex::encode(ct),
        argon2,
    })
}

pub fn open_slot(
    canonical_db_id: &str,
    slot: &KeystoreSlot,
    kek: &Zeroizing<[u8; 32]>,
) -> Result<MasterKeyBundle, KeystoreError> {
    let aad = format!("{canonical_db_id}:{}:v1", slot.slot_kind.aad_tag());
    let nonce_bytes = hex::decode(&slot.nonce_hex).map_err(|_| KeystoreError::CorruptedPayload)?;
    let ct = hex::decode(&slot.ciphertext_hex).map_err(|_| KeystoreError::CorruptedPayload)?;
    if nonce_bytes.len() != 24 || ct.len() != 96 {
        return Err(KeystoreError::CorruptedPayload);
    }
    let cipher = XChaCha20Poly1305::new(chacha20poly1305::Key::from_slice(&kek[..]));
    let pt = Zeroizing::new(
        cipher
            .decrypt(
                XNonce::from_slice(&nonce_bytes),
                Payload { msg: &ct, aad: aad.as_bytes() },
            )
            .map_err(|_| KeystoreError::AadOrAuthFailed)?,
    );
    MasterKeyBundle::from_bytes(&pt)
}
```

### 2.4. `OsSecretStorePort` на 5 ОС (`SLOT_1_OS_VAULT`) и `EncryptedVacuumBackup`

```rust
// Контракт (0 I/O, `#![forbid(unsafe_code)]`, по `v2/05 §2.1`):
//   crates/aifina-rs/crates/aifina-ports/src/os_secret_store.rs
// 5-ОС реализации импортируют трейт и живут в:
//   crates/aifina-rs/crates/aifina-store-sqlite/src/os_secret_store.rs
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
pub enum OsSecretError {
    #[error("os vault unavailable (fallback to SLOT_2_MASTER_PASSWORD): {0}")]
    OsVaultUnavailable(String),
    #[error("os vault unreadable (e.g. AD password reset; rebind via SLOT_2): {0}")]
    OsVaultUnreadable(String),
    #[error("secret not found for key {0}")]
    NotFound(String),
}

/// Синхронный (dyn-совместимый) порт: вызывается строго из `tokio::task::spawn_blocking`.
/// Async-бэкенды (Linux `oo7`) исполняются на собственном `current_thread` рантайме внутри
/// blocking-потока с `timeout(1500 ms)` — `Handle::block_on` из async-контекста паникует.
pub trait OsSecretStorePort: Send + Sync {
    fn put_kek(&self, key_id: &str, kek: &Zeroizing<[u8; 32]>) -> Result<(), OsSecretError>;
    fn get_kek(&self, key_id: &str) -> Result<Zeroizing<[u8; 32]>, OsSecretError>;
    fn delete_kek(&self, key_id: &str) -> Result<(), OsSecretError>;
}
```

| ОС | Реализация `OsSecretStorePort` (`v2/05 §2.1`) | Конкретные параметры и инварианты |
| --- | --- | --- |
| **Windows 10/11** | `windows-sys 0.59`: `CryptProtectData` / `CryptUnprotectData` (без `windows-native-keyring-store`) | `Scope::User`, `CRYPTPROTECT_UI_FORBIDDEN`, доп. энтропия `b"aifina.slot1.v2"`, атомарная запись `%LOCALAPPDATA%\AiFina\vault\slot1.dpapi` (tmp + `fsync` + rename, 0 лимита 2 560 Б CredMan), сериализация `Mutex`, освобождение буфера через `LocalFree` после копирования в `Zeroizing<[u8; 32]>`. |
| **macOS 12+** | `apple-native-keyring-store 1.0.3` (`["protected","keychain"]`) + `security-framework 3.7.0` | Подписанный бандл: `protected::Store` (Data Protection Keychain, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly`). Developer ID вне App Store: `keychain::Store` с неизменным **Designated Requirement** между релизами. При `-34018` в dev-сборке → локальный `keychain::Store`. |
| **Linux (Astra SE 1.7/1.8, РЕД ОС 7.3/8, Headless)** | Tier 1: `oo7 0.7.0` (`["tokio","native_crypto"]`); Tier 2: `linux-keyutils-keyring-store 1.0.0` | `tokio::time::timeout(Duration::from_millis(1500), oo7::Keyring::new())` (XDG Secret Portal / D-Bus `org.freedesktop.secrets`). При отсутствии D-Bus (Astra Fly DE / headless) -> `OsVaultUnavailable` -> ввод `SLOT_2_MASTER_PASSWORD` + опциональный RAM-кэш в `keyutils` на время смены (**запрещено** делать `keyutils` единственным постоянным носителем!). |
| **iOS 15+** | Прямой `security-framework 3.7.0` (`SecItemAdd`/`CopyMatching`/`Delete`) | `kSecClassGenericPassword`, `kSecAttrAccessibleWhenUnlockedThisDeviceOnly` (0 iCloud/бэкапов). На заблокированном устройстве `SecItemCopyMatching` -> `errSecInteractionNotAllowed (-25308)` -> `OsVaultUnavailable`: поэтому `resume_storage` использует `Zeroizing` DEK, удерживаемый в памяти процесса с момента unlock (повторное чтение `SLOT_1` в фоне запрещено). Небэкапируемый маркер в `Application Support` (`NSURLIsExcludedFromBackupKey=true`) чистит старый `SLOT_1` после переустановки. `HumanActorProof`: Secure Enclave ECDSA P-256 (`kSecAttrTokenIDSecureEnclave`, `.biometryCurrentSet | .privateKeyUsage`). |
| **Android API 29+** | `android-native-keyring-store 1.0.0` + `ndk-context =0.1.1` + `jni =0.21.1` | Android Keystore (`AES/GCM/NoPadding`, `setUnlockedDeviceRequired(true)`). Вызов `initializeNdkContext(applicationContext)` в `MainActivity.onCreate()` до первого обращения Rust. `HumanActorProof`: Kotlin/JNI `BiometricPrompt.CryptoObject(Signature)` ECDSA P-256 в **StrongBox** (fallback **TEE**), `AUTH_BIOMETRIC_STRONG`, `setInvalidatedByBiometricEnrollment(true)`. |

#### Онлайн-бэкап `EncryptedVacuumBackup` (`VACUUM INTO`, 0 `retention-keyring`, Zip-Slip guard)

```rust
// crates/aifina-rs/crates/aifina-store-sqlite/src/encrypted_vacuum_backup.rs
use std::path::{Component, Path};
use rusqlite::Connection;
use zeroize::Zeroizing;

/// `live_conn` — пишущее соединение `SqliteLifecycleHost` (под `writer`-мьютексом, ВНЕ `BEGIN IMMEDIATE`).
/// Второе `open_hardened_connection(read_only = false)` к живой БД запрещено: `.aifina.lock` уже
/// захвачен хостом -> `UnsafeFs`. `staging_bak_path` не должен существовать (`VACUUM INTO` требует пустую цель).
pub fn create_encrypted_vacuum_snapshot(
    live_conn: &Connection,
    staging_bak_path: &Path,
    backup_dek: &Zeroizing<[u8; 32]>,
) -> Result<(), String> {
    if !live_conn.is_autocommit() {
        return Err("VACUUM_INTO_INSIDE_TRANSACTION".into());
    }
    live_conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);")
        .map_err(|e| e.to_string())?;

    let mut hex_bak = Zeroizing::new(String::with_capacity(64));
    for b in backup_dek.iter() {
        use std::fmt::Write;
        let _ = write!(&mut *hex_bak, "{b:02x}");
    }
    // RFC 3986 URI-путь: `%`, `?`, `#` кодируются (иначе обрезка пути/параметров), `'` удваивается для
    // SQL-литерала, Windows `C:\x` -> `file:///C:/x`.
    let raw_path = staging_bak_path
        .to_str()
        .ok_or("non-utf8 staging path")?
        .replace('\\', "/");
    let mut uri_path = String::with_capacity(raw_path.len() + 8);
    for ch in raw_path.chars() {
        match ch {
            '%' => uri_path.push_str("%25"),
            '?' => uri_path.push_str("%3F"),
            '#' => uri_path.push_str("%23"),
            '\'' => uri_path.push_str("''"),
            c => uri_path.push(c),
        }
    }
    let scheme = if uri_path.starts_with('/') { "file:" } else { "file:///" };
    let sql = Zeroizing::new(format!(
        "VACUUM main INTO '{scheme}{uri_path}?cipher=chacha20&key=raw:hex:{hex_bak}';"
    ));
    live_conn.execute_batch(&sql).map_err(|e| e.to_string())?;
    drop(sql);
    drop(hex_bak);

    // Проверка отсутствия открытого заголовка SQLite format 3\0 и PRAGMA quick_check == 'ok'
    let head = std::fs::read(staging_bak_path).map_err(|e| e.to_string())?;
    if head.len() < 4096 || &head[..16] == b"SQLite format 3\0" {
        return Err("BACKUP_PLAINTEXT_HEADER_LEAK".into());
    }
    let (verify_conn, _) = crate::standalone_db_opener::open_hardened_connection(
        staging_bak_path,
        backup_dek,
        true,
        crate::standalone_db_opener::SyncProfile::Normal,
        crate::standalone_db_opener::DeviceProfile::Desktop,
    )
    .map_err(|e| e.to_string())?;
    let qc: String = verify_conn
        .query_row("PRAGMA quick_check;", [], |r| r.get(0))
        .map_err(|e| e.to_string())?;
    if qc != "ok" {
        return Err(format!("BACKUP_QUICK_CHECK_FAILED: {qc}"));
    }
    Ok(())
}

/// Обязательный барьер Zip-Slip при распаковке архива .aifina-backup (и TUF .aup)
pub fn validate_archive_entry_path(rel: &Path) -> Result<(), String> {
    if rel.is_absolute() {
        return Err(format!("ZIP_SLIP_ABSOLUTE_PATH: {}", rel.display()));
    }
    for comp in rel.components() {
        match comp {
            Component::Normal(_) => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) | Component::CurDir => {
                return Err(format!("ZIP_SLIP_FORBIDDEN_COMPONENT: {}", rel.display()));
            }
        }
    }
    Ok(())
}
```

> **Состав архива `.aifina-backup`:** `backup-manifest.jcs.json`, `db.aifina` (из `VACUUM INTO`), `db.aifina.keystore` (**строго БЕЗ `retention-keyring`!** — для 152-ФЗ крипто-шредирования ПДн поверх исторических бэкапов), `cas/sha256/*`, `cas-manifest.jcs.json`, `regcontent/*.atcp`, `tuf-state.jcs.json`, `external-receipts-ledger.jcs.json`.

---

## 3. Машины состояний, лимиты, CVE-обходы и платформенные инварианты

### 3.1. Закрываемые CVE и критические баги 2026 года

| Идентификатор | Суть дефекта | Механический обход в AiFina 2.0 |
| --- | --- | --- |
| **`RUSTSEC-2026-0459` / `CVE-2026-119375`** | В SQLite `< 3.54.0` (`sqlite3WalReadFrame`) пара `.db` + `-wal` с меньшим `page_size` раскрывает неинициализированную память кучи через `substr()`. | `sqlite3mc-src = "=207.1.0"` (SQLite `3.54.1`) + assert `SQLITE_VERSION_NUMBER >= 3_054_000` в `build.rs` и runtime-проверка `sqlite_version() >= 3.54.0`. |
| **`RUSTSEC-2026-0502`** | `sqlcipher-src < 420.0.0` бандлил SQLite `3.53.4`. | Резервная фича `fallback-sqlcipher` зафиксирована строго на `sqlcipher-src = "=421.0.0"` (SQLCipher `4.21.0` + SQLite `3.54.1` + LibTomCrypt `1.18.2`). |
| **`rusqlite #1923 / #1924`** | В `rusqlite >= 0.41` метод `pragma_update` валидирует имя по `pragma_pragma_list` и ломает `PRAGMA key`. | Полный запрет `pragma_update(None, "key", ...)`: ключ передаётся через `libsqlite3_sys::sqlite3_key_v2`, кодек-прагмы — через `execute_batch` до первого `SELECT`. |
| **`sqlite3mc #309` & `< 2.7.0` hwaccel** | Потеря transient-параметров при `sqlite3_rekey` и ошибки `_mm_aesimc_si128` на gcc/clang без `-maes`. | Пин `sqlite3mc 2.7.1` + флаг `SQLITE3MC_OMIT_AES_HARDWARE_SUPPORT=1` + `HAVE_CIPHER_RC4=0`. |
| **`RUNNINGBOARD 0xdead10cc` (iOS)** | ОС убивает приложение в фоне при удержании файлового дескриптора/lock SQLite на диске. | В `AppLifecycleListener.onHidden` открывается `beginBackgroundTask("aifina_wal_suspend")` -> `suspend_storage()` закрывает все соединения (`open_sqlite_connections == 0`); БД хранится вне App Group Container (`plaintext_header_size = 0`). |
| **Windows `0xC0000005` (`window_manager`)** | Вызов `windowManager.destroy()` крашит `flutter_windows.dll` при закрытии окна. | `windowManager.setPreventClose(true)` -> `shutdown_graceful(2500)` -> `setPreventClose(false); await windowManager.close();` (запрет `destroy()` в CI). |
| **Android 16 KiB ELF (с 01.02.2027)** | Google Play отклоняет `.so` без 16 KiB выравнивания сегментов `LOAD`. | `-Wl,-z,max-page-size=16384 -Wl,-z,common-page-size=16384` в `.cargo/config.toml` `[target.{aarch64,x86_64}-linux-android] rustflags` (build.rs зависимости не пробрасывает `rustc-link-arg` в cdylib) + `android:allowBackup="false"` в `AndroidManifest.xml`. |

### 3.2. Таблица кодов ошибок RFC 9457 (`ProblemDetails` + `hint`)

| `type` (`urn:aifina:problem:*`) | `code` | HTTP | Причина и обязательный `hint` |
| --- | --- | --- | --- |
| `urn:aifina:problem:infra:storage-unsafe-fs` | `aifina.infra.storage_unsafe_fs` | `400` / `423` | Путь на SMB/NFS/WebDAV/OneDrive/Dropbox/Яндекс.Диск/iCloud или занят `.aifina.lock`. `hint`: «Переместите каталог БД на локальный накопитель и закройте второй экземпляр AiFina». |
| `urn:aifina:problem:infra:sqlite3mc-not-linked` | `aifina.infra.sqlite3mc_not_linked` | `500` | `PRAGMA cipher; != 'chacha20'`, `sqlite_version() < 3.54.0` или сломан `json_valid(_, 1)`. `hint`: «Пересоберите бинарник с workspace-патчем libsqlite3-sys (sqlite3mc 2.7.1)». |
| `urn:aifina:problem:auth:keystore-unlock-failed` | `aifina.auth.keystore_unlock_failed` | `401` | Неверный пароль, повреждён Poly1305 MAC или подменены `AAD` / `canonical_db_id`. `hint`: «Проверьте мастер-пароль или восстановите доступ через 24-словный BIP-39 Recovery Key». |
| `urn:aifina:problem:auth:os-vault-unavailable` | `aifina.auth.os_vault_unavailable` | `503` | Недоступен D-Bus/Secret Portal (`> 1500 ms`) или сброшен DPAPI после смены пароля AD. `hint`: «Выполните вход через SLOT_2_MASTER_PASSWORD и перепривяжите SLOT_1_OS_VAULT». |
| `urn:aifina:problem:infra:sqlite-fk-disabled` | `aifina.infra.sqlite_foreign_keys_disabled` | `500` | `pragma_foreign_keys != 1` (риск коммита проводки без `fin_entry_seal`). `hint`: «Проверьте флаги сборки SQLITE_DEFAULT_FOREIGN_KEYS=1». |
| `urn:aifina:problem:backup:cas-blob-corrupt` | `aifina.backup.cas_blob_missing_or_corrupt` | `422` | Отсутствует блоб CAS, не совпал `BLAKE3` или обнаружен Zip-Slip. `hint`: «Архив .aifina-backup повреждён; выберите предыдущую проверенную копию». |
| `urn:aifina:problem:runtime:shutting_down` | `aifina.runtime.shutting_down` | `503` | Поступила команда после старта `shutdown_graceful` / `suspend_storage`. `hint`: «Повторите операцию после повторного открытия приложения». |

### 3.3. Жёсткие лимиты и тайминги

- Резерв страницы шифрования `sqlite3mc 2.7.1` (`ChaCha20-Poly1305`): **32 Б / 4096 Б** (`0.78%`; полезно `4064 Б`) против `80 Б` (`1.95%`) у `fallback-sqlcipher`.
- Таймауты: `busy_timeout = 5000 ms`, `oo7::Keyring::new()` `<= 1500 ms`, `shutdown_graceful(timeout_ms: 2500)` (`tokio_rt.shutdown_timeout(1500ms)`), retry старта `BEGIN IMMEDIATE` на коде `517`: до `5` попыток (`4..20 ms`).
- Кэш страниц: `-64000` (`64 MiB`) на Desktop, `-16000` (`16 MiB`) на Mobile; `wal_autocheckpoint = 1000` страниц; смена `page_size` через `VACUUM INTO` в WAL-режиме запрещена (сохранять `page_size = 4096`).

---

## 4. Матрица верификации и тестов

### 4.1. Обязательные тесты (`standalone_sqlite3mc_keystore_and_clone_guard.rs`)

| Имя тест-функции | Входные данные / инъекция | Ожидаемый ассерт |
| --- | --- | --- |
| `ci_gate_sqlite3mc_2_7_1_and_sqlite_3_54_plus` | `sqlite3_libversion_number()`, `sqlite3mc_cipher_index(c"chacha20")`, `c"rc4"`, `PRAGMA compile_options`, запись файла БД + чтение первых 16 Б | `>= 3_054_000`, `chacha20 > 0`, `rc4 == -1`, `sqlite_version() >= (3,54,0)`, `sqlite3mc_version() >= (2,7,1)`, наличие `DQS=0`, `ENABLE_FTS5`, `OMIT_LOAD_EXTENSION`, `SECURE_DELETE`, `TEMP_STORE=3`, `THREADSAFE=1`, `USE_URI`, `json_valid('{"ok":true}',1) == 1`, `&disk[..16] != b"SQLite format 3\0"` |
| `cve_2026_119375_mismatched_wal_page_size_rejected` | Подмена `-wal` файла с меньшим `page_size` рядом с зашифрованной БД | Отказ по ошибке целостности/Poly1305 MAC, `0` байт утечки неинициализированной памяти |
| `opener_rejects_unsafe_fs_before_creating_db` | Путь внутри `.yandexdisk` / занятый `.aifina.lock` | `Err(SqliteOpenError::UnsafeFs(_))`, файл `.aifina` **не создан** на диске |
| `opener_three_barriers_fail_closed` | Неверный `DEK`; симуляция `foreign_keys = 0` | `Err(SqliteOpenError::AuthFailed(_))` / `Err(SqliteOpenError::ForeignKeysDisabled)` |
| `keystore_three_slots_aad_and_argon2_min_params` | Расшифровка `SLOT_1`/`SLOT_2`/`SLOT_3`; подмена `canonical_db_id`; перенос слота; `memory_kib = 16384`; смена пароля | Успешное открытие всеми 3 слотами, `AadOrAuthFailed` при подмене AAD, `WeakArgon2Params` при ослаблении, смена пароля не перешифровывает `.aifina` |
| `wal_busy_snapshot_zero_under_4_writers_8_readers` | 4 конкурирующих писателя через `begin_immediate_write()` + 8 RO-читателей | `0` ошибок `SQLITE_BUSY_SNAPSHOT (517)` и `0` потерянных записей |
| `suspend_storage_and_shutdown_graceful_zero_fds` | Активные читатели + запись в WAL -> `suspend_or_shutdown(false)` -> `resume_storage(&dek)` | `open_connection_count() == 0`, `(busy, log, checkpointed)` с `busy == 0 && log == checkpointed`, после `resume` данные читаются |
| `encrypted_vacuum_backup_excludes_retention_keyring_and_blocks_zip_slip` | Живая WAL-БД + крипто-шреддинг ПДн; архив с `../evil` и с 1-байтовой порчей CAS | Бэкап без `SQLite format 3\0`, `PRAGMA quick_check == 'ok'`, нет `retention-keyring`, Zip-Slip отклонён, 1-байтовая порча -> `BACKUP_CAS_BLOB_MISSING_OR_CORRUPT` |

### 4.2. Исполняемые команды проверки

```bash
MANIFEST="crates/aifina-rs/Cargo.toml"
# 1. Бан pragma_update("key") (#1923/#1924), Litestream и windowManager.destroy()
! grep -rnE 'pragma_update\([^)]*"key"|litestream' crates/aifina-rs/crates/aifina-store-sqlite/src
grep -F "sqlite3_key_v2" crates/aifina-rs/crates/aifina-store-sqlite/src/standalone_db_opener.rs >/dev/null
grep -F "PRAGMA cipher;" crates/aifina-rs/crates/aifina-store-sqlite/src/standalone_db_opener.rs >/dev/null
! grep -rnF 'windowManager.destroy(' apps/aifina-client/lib

# 2. Сборка, lint и тесты libsqlite3-sys + aifina-store-sqlite
cargo fmt --manifest-path "$MANIFEST" --all -- --check
cargo clippy --manifest-path "$MANIFEST" -p libsqlite3-sys -p aifina-store-sqlite --all-targets -- -D warnings
cargo test --manifest-path "$MANIFEST" -p libsqlite3-sys -p aifina-store-sqlite

# 3. Аудит таблицы импорта (0 OpenSSL, 0 системного libsqlite3; на Android: 16 KiB LOAD align 2**14)
# Linux:   ldd <bin> | grep -E 'libssl|libcrypto|libsqlite3' && exit 1 || true
# macOS:   otool -L <bin> | grep -E 'libssl|libcrypto|libsqlite3' && exit 1 || true
# Android: llvm-objdump -p <lib.so> | grep -E 'LOAD.*align 2\*\*14'
```
