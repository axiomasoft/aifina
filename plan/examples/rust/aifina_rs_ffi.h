/* ============================================================================
 * AiFina 2.0 — Architecture & Deprecation Notice (`aifina_rs_ffi.h`)
 * Status: DEPRECATED LEGACY C11 FFI HEADER (Retained as Reference Stub for Links)
 * Normative Sources:
 *   - plan/00-ARCHITECTURE-OVERRIDE.md (§2, §3, §5 Reuse First)
 *   - plan/specs/v2/01-rust-erp-sdk-structure-naming-and-pins.md (§1, §4, §5)
 *   - plan/specs/v2/02-universal-tax-engine-and-packs.md (§4.2 WIT)
 *   - plan/specs/v2/03-studio-managed-forms-and-3level-sdk.md (§3.1 WIT, §4 OEM)
 * ============================================================================
 *
 * WHY THIS HAND-ROLLED C11 FFI CONTRACT WAS REPLACED IN AIFINA 2.0:
 *   1. Thick Unified Rust Core (0% Dart Server):
 *      All accounting, ledger, tax, Managed Forms 2.0 schemas, HTTP/WS/MCP
 *      server (`crates/aifina-api` / `crates/aifina-server`), SQLite/PG storage
 *      ports (`aifina-store-sqlite`, `aifina-store-pg`), and TUF launcher
 *      (`aifina-launcher`) live directly inside the unified Rust Cargo workspace
 *      (`crates/aifina-rs`). Legacy `crates/aifina-ffi/src/lib.rs`,
 *      `packages/aifina_rust_bridge`, `RustComputePort`, and HTTP business
 *      routes in `aifina-sidecar` are REMOVED.
 *
 *   2. Rust <-> Thin Flutter (Native Desktop & Mobile Offline ONLY):
 *      `apps/aifina-client` communicates with `crates/aifina-client-bridge` via
 *      auto-generated `flutter_rust_bridge >= 2.13.0` Native C-ABI bindings:
 *        - `RustOpaque<GridSession>` for 100k+ row virtualized `AxDataGrid`
 *        - `ZeroCopyBuffer<Vec<u8>>` for PDF/XLSX/attachment byte streams
 *        - Wire money strictly `{ "currency": "RUB", "minor": "1250050" }`
 *        - ZERO Flutter Web / ZERO FRB-WASM (`apps/aifina-web` uses React 19
 *          over HTTPS/WS + OpenAPI 3.1 from `crates/aifina-api`).
 *
 *   3. WASM Plugins & Country Packs (WASI 0.2 Component Model):
 *      Deterministic sandboxed extensions run on `Wasmtime =51.0.1`
 *      (`crates/aifina-wasm-host`) using versioned WIT interfaces — NOT C11:
 *        - `contracts/wit/aifina-tax.wit`  (`aifina:tax@1.0.0`, batch prefetch)
 *        - `contracts/wit/aifina-docs.wit` (`aifina:docs@1.0.0`, posting hooks)
 *
 *   4. Headless OEM Bindings (Level 3 SDK):
 *      Direct Rust crates, Mozilla `UniFFI` (Python/Swift/Kotlin/Go/C#/Node),
 *      or `Kiota` / `openapi-generator` over `contracts/openapi/aifina-v1.openapi.json`.
 *
 *   5. Internal Narrow C-ABI Wrappers Kept Inside Rust Infra Crates ONLY:
 *      - `crates/aifina-store-sqlite`: `storage_safety_gate.rs` (preserved from
 *        legacy `aifina-ffi`, OS `statfs`/`fcntl` pre-open checks) + upstream
 *        `sqlite3mc 2.7.1` amalgamation over SQLite `>= 3.54` compiled via `cc`.
 *      - `crates/aifina-crypto-gost`: `pkcs11_bridge.rs` (preserved from legacy
 *        `aifina-ffi`), `cryptoki >= 0.12.1`, and `libcades` (CryptoPro SKZI)
 *        behind the pure-Rust `CryptoProvider` port trait (`crates/aifina-ports`).
 *      - `crates/aifina-xml-xsd`: `<= 200 LOC` wrapper over `libxml2`
 *        (`XML_PARSE_NONET`, forbidding `XML_PARSE_NOENT`, `XML_PARSE_DTDLOAD`,
 *        and `<!DOCTYPE>`) executed exclusively inside `crates/aifina-parser-sandbox`
 *        (`bwrap` / `sandbox-exec` / Windows `JobObject`).
 * ============================================================================ */

#ifndef AIFINA_RS_FFI_H
#define AIFINA_RS_FFI_H

#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/**
 * Legacy manual C11 FFI is disabled in AiFina 2.0.
 * Use generated `flutter_rust_bridge` v2 (`crates/aifina-client-bridge`) for
 * Native Flutter Desktop/Mobile offline calls, HTTPS/WS OpenAPI 3.1
 * (`crates/aifina-api`) for Cloud/On-Prem/React Web, and WIT (`contracts/wit/`)
 * for WASI 0.2 plugins.
 */
#define AIFINA_LEGACY_MANUAL_C11_FFI_DEPRECATED 1

/**
 * Canonical StorageSafetyGate status codes preserved in
 * `crates/aifina-store-sqlite/src/storage_safety_gate.rs` (pre-open checks).
 */
typedef enum AifinaStorageSafetyCode {
    AIFINA_STORAGE_OK                  = 0,
    AIFINA_STORAGE_NETWORK_FS_BLOCKED  = 10, /* SMB/CIFS/NFS/WebDAV/AFS/9p/sshfs */
    AIFINA_STORAGE_CLOUD_SYNC_BLOCKED  = 11, /* OneDrive/Dropbox/Yandex.Disk/iCloud */
    AIFINA_STORAGE_LOCK_CONTENTION     = 12, /* <db>.aifina.lock already held */
    AIFINA_STORAGE_IO_ERROR            = 13
} AifinaStorageSafetyCode;

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* AIFINA_RS_FFI_H */
