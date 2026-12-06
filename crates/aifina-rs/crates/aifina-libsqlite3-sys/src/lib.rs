//! AiFina 2.0 single `links = "sqlite3"` owner crate (`sqlite3mc 2.7.1` on SQLite `3.54.1`).
//!
//! Patched via `[patch.crates-io]` in `crates/aifina-rs/Cargo.toml` so every workspace crate
//! linking `rusqlite = "=0.43.0"` shares one statically compiled ChaCha20-Poly1305 SQLite3MC
//! binary with zero OpenSSL dependency and pre-generated SQLite `3.54.1` bindings.

#![allow(
    non_camel_case_types,
    non_snake_case,
    non_upper_case_globals,
    clippy::all
)]

#[allow(unsafe_code)]
mod error;
pub use error::*;

#[allow(unsafe_code, dead_code)]
mod bindings {
    include!("bindgen_3_54_1.rs");
}
pub use bindings::*;

#[must_use]
pub fn SQLITE_STATIC() -> sqlite3_destructor_type {
    None
}

#[must_use]
#[allow(unsafe_code)]
pub fn SQLITE_TRANSIENT() -> sqlite3_destructor_type {
    // SAFETY: SQLite treats sentinel pointer `-1` as SQLITE_TRANSIENT and never invokes it.
    Some(unsafe {
        core::mem::transmute::<isize, unsafe extern "C" fn(*mut core::ffi::c_void)>(-1_isize)
    })
}

#[allow(unsafe_code)]
impl Default for sqlite3_vtab {
    fn default() -> Self {
        // SAFETY: `sqlite3_vtab` is a C struct where all-zero is a valid initial representation.
        unsafe { core::mem::zeroed() }
    }
}

#[allow(unsafe_code)]
impl Default for sqlite3_vtab_cursor {
    fn default() -> Self {
        // SAFETY: `sqlite3_vtab_cursor` is a C struct where all-zero is a valid initial state.
        unsafe { core::mem::zeroed() }
    }
}

#[allow(unsafe_code)]
unsafe extern "C" {
    pub fn sqlite3_key_v2(
        db: *mut sqlite3,
        zDbName: *const core::ffi::c_char,
        pKey: *const core::ffi::c_void,
        nKey: core::ffi::c_int,
    ) -> core::ffi::c_int;

    pub fn sqlite3_rekey_v2(
        db: *mut sqlite3,
        zDbName: *const core::ffi::c_char,
        pKey: *const core::ffi::c_void,
        nKey: core::ffi::c_int,
    ) -> core::ffi::c_int;

    #[cfg(all(feature = "sqlite3mc", not(feature = "fallback-sqlcipher")))]
    pub fn sqlite3mc_cipher_index(cipher_name: *const core::ffi::c_char) -> core::ffi::c_int;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(unsafe_code)]
    fn sqlite3mc_version_and_ciphers_verified() {
        // SAFETY: `sqlite3_libversion_number` is a pure C getter with no preconditions.
        let ver = unsafe { sqlite3_libversion_number() };
        assert!(
            ver >= 3_054_000,
            "expected SQLite >= 3.54.0 (CVE-2026-119375), got {ver}"
        );

        #[cfg(all(feature = "sqlite3mc", not(feature = "fallback-sqlcipher")))]
        {
            // SAFETY: NUL-terminated static C strings passed to read-only cipher lookup.
            let chacha_idx = unsafe { sqlite3mc_cipher_index(c"chacha20".as_ptr()) };
            let rc4_idx = unsafe { sqlite3mc_cipher_index(c"rc4".as_ptr()) };
            assert!(chacha_idx > 0, "chacha20 cipher must be enabled");
            assert_eq!(rc4_idx, -1, "legacy rc4 cipher must be disabled");
        }
    }
}
