/* ============================================================================
 * AiFina 2.0 — Pure C11 FFI Contract (`crates/aifina-rs/crates/aifina-ffi/include/aifina_rs_ffi.h`)
 * Target Consumer: Dart ^3.13.0 Native Assets (`hook/build.dart`, `@Native` FFI)
 *                  invoked exclusively inside background worker `Isolate`s.
 * Normative Sources: ADR-002, ADR-005, ADR-007, ADR-029, ADR-035, ADR-058, ADR-073
 * ============================================================================
 * ABI & Memory Ownership Invariants:
 *   1. Zero-Float Law: NO `float` or `double` crosses this ABI. Monetary values,
 *      tax rates (`rate_nano`), and quantities (`qty_micro`) inside JSON payloads
 *      are encoded as exact RFC 8785 JCS integers (or decimal strings outside
 *      `±(2^53 - 1)` per RFC 7493 / ADR-003).
 *   2. Caller-Owned Input Slices (`AifinaRsSlice`): borrowed read-only for the
 *      duration of the synchronous C call; Rust never mutates or frees them.
 *   3. Callee-Allocated Output Buffers (`AifinaRsBuffer`): allocated by the Rust
 *      allocator and transferred to Dart. Every non-NULL `out_*->ptr` MUST be
 *      released exactly once by calling `aifina_rs_free_buffer(*out_buf)`.
 *   4. Zero-Unwind Guarantee: every `extern "C"` entrypoint wraps execution in
 *      `std::panic::catch_unwind`, returning `AIFINA_RS_ERR_PANIC_CAUGHT (255)`
 *      instead of unwinding across the Dart VM / C11 stack frame.
 * ============================================================================ */

#ifndef AIFINA_RS_FFI_H
#define AIFINA_RS_FFI_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#if defined(_WIN32) || defined(__CYGWIN__)
  #if defined(AIFINA_RS_BUILDING_DLL)
    #define AIFINA_FFI_EXPORT __declspec(dllexport)
  #else
    #define AIFINA_FFI_EXPORT __declspec(dllimport)
  #endif
#elif defined(__GNUC__) || defined(__clang__)
  #define AIFINA_FFI_EXPORT __attribute__((visibility("default")))
#else
  #define AIFINA_FFI_EXPORT
#endif

#ifdef __cplusplus
extern "C" {
#endif

/**
 * Borrowed, read-only byte slice passed from Dart (`Pointer<Uint8>`) into Rust.
 * If `len == 0`, `ptr` may be NULL or non-NULL and is never dereferenced.
 */
typedef struct AifinaRsSlice {
    const uint8_t *ptr;
    size_t         len;
} AifinaRsSlice;

/**
 * Owned byte buffer allocated by Rust (`Vec<u8>::into_raw_parts`) and returned
 * to Dart. Must be freed via `aifina_rs_free_buffer` when `ptr != NULL`.
 * On 64-bit targets (`LP64`/`LLP64`), `sizeof(AifinaRsBuffer) == 32` bytes
 * (`8 + 8 + 8 + 4 + 4` explicit `_reserved` padding — zero implicit ABI padding).
 */
typedef struct AifinaRsBuffer {
    uint8_t *ptr;
    size_t   len;
    size_t   cap;
    int32_t  status_code;
    uint32_t _reserved;
} AifinaRsBuffer;

#if defined(__STDC_VERSION__) && (__STDC_VERSION__ >= 201112L)
_Static_assert(sizeof(AifinaRsSlice)  == 2 * sizeof(size_t), "AifinaRsSlice ABI size mismatch");
_Static_assert(sizeof(AifinaRsBuffer) == 3 * sizeof(size_t) + 8, "AifinaRsBuffer ABI size mismatch (32B on 64-bit)");
#endif

/**
 * Canonical 10-operation op_code table (`RustComputePort` parity with Cloud Sidecar).
 */
typedef enum AifinaRsOpCode {
    AIFINA_OP_RENDER_TYPST_PDFA      = 0x0101,
    AIFINA_OP_STREAM_ZIP64_XLSX      = 0x0102,
    AIFINA_OP_PARSE_CALAMINE_SHEET   = 0x0103,
    AIFINA_OP_VALIDATE_XML_XSD       = 0x0201, /* Pure XML/encoding/XSD; KsRuleAst runs in Dart (ADR-002) */
    AIFINA_OP_UNPACK_1C_CONTAINER    = 0x0202,
    AIFINA_OP_ENHANCE_CADES_X_LONG   = 0x0301,
    AIFINA_OP_VALIDATE_MCHD_003      = 0x0302,
    AIFINA_OP_STORAGE_SAFETY_CHECK   = 0x0303,
    AIFINA_OP_WASM_EVAL_HOOK         = 0x0401,
    AIFINA_OP_QUERY_ARROW_OLAP       = 0x0501
} AifinaRsOpCode;

/**
 * Deterministic status codes returned by all `aifina_rs_*` entrypoints (`int32_t`).
 */
typedef enum AifinaRsStatus {
    /* 0: Success */
    AIFINA_RS_OK                                = 0,

    /* 1..9: Generic ABI / Marshalling Errors */
    AIFINA_RS_ERR_NULL_PTR                      = 1,
    AIFINA_RS_ERR_INVALID_UTF8                  = 2,
    AIFINA_RS_ERR_INVALID_JCS_INPUT             = 3,

    /* 10..19: StorageSafetyGate (`ADR-005` pre-sqlite3_open_v2 checks) */
    AIFINA_RS_ERR_STORAGE_NETWORK_FS_BLOCKED    = 10, /* SMB/CIFS/NFS/WebDAV/AFS/9p/sshfs */
    AIFINA_RS_ERR_STORAGE_CLOUD_SYNC_BLOCKED    = 11, /* OneDrive/Dropbox/Yandex.Disk/iCloud */
    AIFINA_RS_ERR_STORAGE_LOCK_CONTENTION       = 12, /* `<db>.aifina.lock` already held */
    AIFINA_RS_ERR_STORAGE_IO                    = 13,

    /* 20..29: Typst 0.15.1 PDF/A & O(1) Streaming ZIP64 XLSX (`ADR-007`) */
    AIFINA_RS_ERR_TYPST_COMPILE_FAILED          = 20,
    AIFINA_RS_ERR_PDFA_CONFORMANCE_FAILED       = 21,
    AIFINA_RS_ERR_XLSX_STREAM_IO_FAILED         = 22,
    AIFINA_RS_ERR_XLSX_LIMIT_EXCEEDED           = 23,

    /* 30..39: Offline FNS/SFR XSD, GNIVC Lexical Types & Zip-Bomb Guard (`ADR-029`, `ADR-073`) */
    AIFINA_RS_ERR_ZIP_BOMB_OR_PATH_TRAVERSAL    = 30,
    AIFINA_RS_ERR_XML_MALFORMED_OR_ENCODING     = 31,
    AIFINA_RS_ERR_XSD_SCHEMA_VIOLATION          = 32,
    AIFINA_RS_ERR_RESERVED_33                   = 33, /* Reserved; KsRuleAst evaluated solely in Dart */

    /* 40..49: GOST R 34.10/34.11, CAdES-X Long Type 1 / CAdES-A & MChD 003 (`ADR-035`) */
    AIFINA_RS_ERR_GOST_SIGNATURE_INVALID        = 40,
    AIFINA_RS_ERR_CADES_TSP_OCSP_INVALID        = 41,
    AIFINA_RS_ERR_MCHD_003_VALIDATION_FAILED    = 42,
    AIFINA_RS_ERR_PKCS11_TOKEN_FAILURE          = 43,

    /* 50..59: WASI 0.2 Wasmtime Hook Sandbox (`ADR-058`, `ADR-070`) */
    AIFINA_RS_ERR_WASM_INVALID_MODULE           = 50,
    AIFINA_RS_ERR_WASM_FUEL_EXHAUSTED           = 51, /* > max_fuel (default 10_000_000) */
    AIFINA_RS_ERR_WASM_EPOCH_TIMEOUT            = 52, /* > timeout_ms (default 15 ms) */
    AIFINA_RS_ERR_WASM_MEMORY_LIMIT_EXCEEDED    = 53, /* > max_memory_mib (default 16 MiB) */
    AIFINA_RS_ERR_WASM_TRAP                     = 54,

    /* 60..69: Columnar Arrow / DuckDB OLAP & 1C Container Unpacker (`ADR-055`, `ADR-072`) */
    AIFINA_RS_ERR_OLAP_QUERY_FAILED             = 60,
    AIFINA_RS_ERR_AFMIG_CONTAINER_INVALID       = 61,

    /* 255: Fatal internal panic intercepted by `catch_unwind` */
    AIFINA_RS_ERR_PANIC_CAUGHT                  = 255
} AifinaRsStatus;

/**
 * PDF/A output conformance profiles for `aifina_rs_render_typst_pdfa`.
 */
typedef enum AifinaRsPdfaProfile {
    AIFINA_RS_PDFA_2U_ARCHIVAL      = 2, /* Statutory forms, KUDiR, BFO, Acts */
    AIFINA_RS_PDFA_3U_HYBRID_XML    = 3  /* Hybrid UPD 5.03 / UKD 5.02 with `#pdf.attach` XML */
} AifinaRsPdfaProfile;

/**
 * Target archival signature profile for `aifina_rs_enhance_cades_x_long`.
 */
typedef enum AifinaRsCadesProfile {
    AIFINA_RS_CADES_X_LONG_TYPE_1   = 1, /* Initial TSP + OCSP chain enrichment */
    AIFINA_RS_CADES_A_ARCHIVE_V3    = 2  /* Periodic ATSHashIndexV3 Streebog-256 restamp */
} AifinaRsCadesProfile;

/* ----------------------------------------------------------------------------
 * 1. Memory Deallocation
 * ---------------------------------------------------------------------------- */

/**
 * Releases a buffer previously populated by any `aifina_rs_*` function.
 * Safe no-op if `buffer.ptr == NULL`. Zeroizes sensitive heap pages when tagged.
 */
AIFINA_FFI_EXPORT void aifina_rs_free_buffer(AifinaRsBuffer buffer);

/* ----------------------------------------------------------------------------
 * 2. Standalone SQLite `StorageSafetyGate` (`ADR-005`, pre-`sqlite3_open_v2`)
 * ---------------------------------------------------------------------------- */

/**
 * Canonicalizes `db_utf8_path` (`realpath` / `GetFinalPathNameByHandleW`),
 * rejects network filesystems (`SMB2/CIFS`, `NFS`, `WebDAV`, `sshfs`, `9p`) and
 * cloud sync folders (`OneDrive`, `Dropbox`, `Yandex.Disk`, `iCloud`), and
 * optionally acquires an exclusive non-blocking OS lock on `<db>.aifina.lock`.
 *
 * Writes an RFC 8785 JCS diagnostic report into `out_diagnostic_jcs`.
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_check_storage_safety(
    const char     *db_utf8_path,
    bool            acquire_exclusive_lock,
    AifinaRsBuffer *out_diagnostic_jcs
);

/* ----------------------------------------------------------------------------
 * 3. Typst 0.15.1 PDF/A-2u & PDF/A-3u + O(1) ZIP64 OOXML `.xlsx` (`ADR-007`)
 * ---------------------------------------------------------------------------- */

/**
 * Compiles a sandboxed Typst 0.15.1 template (`PackagePolicy::deny_all()`,
 * pre-warmed `.atcp` `FontBook`, GOST R 56042-2014 `ST00012` QR & `PDF417`)
 * into `PDF/A-2u` (`pdfa_profile == 2`) or hybrid `PDF/A-3u` (`pdfa_profile == 3`)
 * with `embedded_xml_win1251` attached when `embedded_xml_win1251.len > 0`.
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_render_typst_pdfa(
    AifinaRsSlice   template_bundle,
    AifinaRsSlice   inputs_jcs,
    AifinaRsSlice   embedded_xml_win1251,
    uint8_t         pdfa_profile,
    AifinaRsBuffer *out_pdf_bytes,
    AifinaRsBuffer *out_diagnostic_jcs
);

/**
 * Opaque streaming ZIP64 OOXML `.xlsx` session handle owned by Rust and driven
 * in bounded row batches (`<= 256 KiB` / `1,000` rows per call) from Dart so
 * end-to-end Dart+Rust peak RSS stays `O(1)` (`<= 32 MiB`) even on `350,000+` rows.
 * Must be closed via `aifina_rs_xlsx_finish` or `aifina_rs_xlsx_abort` (bound to
 * Dart `NativeFinalizer` for leak-free cancellation).
 */
typedef struct AifinaRsXlsxWriter AifinaRsXlsxWriter;

/**
 * Opens a streaming ZIP64 `.xlsx` writer. If `nullable_output_utf8_path != NULL`,
 * compressed chunks stream directly to that file; if `NULL`, chunks are returned
 * in `out_zip_chunk` buffers for zero-disk HTTP streaming.
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_xlsx_begin(
    AifinaRsSlice        workbook_spec_jcs,
    const char          *nullable_output_utf8_path,
    AifinaRsXlsxWriter **out_writer,
    AifinaRsBuffer      *out_diagnostic_jcs
);

/**
 * Appends a bounded batch of NDJSON rows (`int64` minor units formatted via
 * sign + `unsigned_abs()` decomposition; IEEE-754 `<v>` guard at `10^15 - 1`).
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_xlsx_push_batch(
    AifinaRsXlsxWriter *writer,
    AifinaRsSlice       rows_ndjson_batch,
    AifinaRsBuffer     *out_zip_chunk
);

/**
 * Flushes remaining sheet XML, writes ZIP64 Central Directory + EOCD, frees
 * `writer`, and returns final bytes (if in-memory mode) and JCS statistics.
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_xlsx_finish(
    AifinaRsXlsxWriter *writer,
    AifinaRsBuffer     *out_final_zip_chunk,
    AifinaRsBuffer     *out_stats_jcs
);

/**
 * Aborts an in-progress XLSX export, closes descriptors, unlinks any partial
 * output file, and frees `writer`. Safe no-op if `writer == NULL`.
 */
AIFINA_FFI_EXPORT void aifina_rs_xlsx_abort(AifinaRsXlsxWriter *writer);

/* ----------------------------------------------------------------------------
 * 4. Offline FNS/SFR XML & XSD Structural Validator (`ADR-002`, `ADR-029`)
 * ---------------------------------------------------------------------------- */

/**
 * Validates `xml_bytes` (`windows-1251` or `UTF-8`, `0` network access, XXE/DOCTYPE
 * forbidden) against the pinned `.atcp` XSD catalog (`ON_NSCHFDOPPR` 5.03,
 * `ON_NKORSCHFDOPPR` 5.02, NDS 5.12, 6-NDFL, RSV, EFS-1, BFO 5.11, `ON_DOCNPNO` 5.03)
 * and extracts canonical cell coordinates if requested. Statutory Control Ratios
 * (`KsRuleAst`) are evaluated exclusively in Dart (`StatutoryKsValidationService`).
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_validate_xml_xsd(
    AifinaRsSlice   xml_bytes,
    AifinaRsSlice   xsd_catalog_pack,
    AifinaRsBuffer *out_report_jcs
);

/* ----------------------------------------------------------------------------
 * 5. Split GOST UKEP (`CAdES-X Long Type 1` / `CAdES-A`) & MChD 003 (`ADR-035`)
 * ---------------------------------------------------------------------------- */

/**
 * Verifies a client-created detached GOST R 34.10-2012 / Streebog-256 `CAdES-BES`
 * signature (`cades_bes_der`) over `content_bytes` and enriches it with RFC 3161
 * TSP timestamp + OCSP revocation proofs (`tsp_ocsp_bundle_jcs`) into archival
 * `CAdES-X Long Type 1` (`target_profile == 1`) or `CAdES-A` (`target_profile == 2`).
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_enhance_cades_x_long(
    AifinaRsSlice   content_bytes,
    AifinaRsSlice   cades_bes_der,
    AifinaRsSlice   tsp_ocsp_bundle_jcs,
    uint8_t         target_profile,
    AifinaRsBuffer *out_cades_der,
    AifinaRsBuffer *out_audit_jcs
);

/**
 * Executes the 7-step cryptographic & semantic validation of Machine-Readable
 * Power of Attorney `MChD 003` (`EMCHD_1` XML + detached principal UKEP `.sig`)
 * against `trusted_fns_roots_der` at `as_of_utc_iso` (`YYYY-MM-DDTHH:MM:SSZ`)
 * and checks required ESNSI authority code (`required_authority_code`).
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_validate_mchd_003(
    AifinaRsSlice   mchd_xml_bytes,
    AifinaRsSlice   mchd_detached_sig_der,
    AifinaRsSlice   trusted_fns_roots_der,
    const char     *as_of_utc_iso,
    const char     *required_authority_code,
    AifinaRsBuffer *out_verdict_jcs
);

/* ----------------------------------------------------------------------------
 * 6. Deterministic WASI 0.2 Hook Sandbox (`ADR-058`, `ADR-070`)
 * ---------------------------------------------------------------------------- */

/**
 * Executes a pure transformation hook `entrypoint_name` inside an air-gapped
 * `wasmtime` WASI 0.2 component (`0` filesystem mounts, `0` sockets), strictly
 * bounded by `max_fuel` (canonical ceiling `10000000` instructions),
 * `max_memory_mib` (canonical ceiling `16` MiB), and wall-clock `timeout_ms`
 * (epoch interruption, canonical ceiling `15` ms).
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_run_wasm_hook(
    AifinaRsSlice   wasm_component_bytes,
    const char     *entrypoint_name,
    AifinaRsSlice   input_jcs,
    uint64_t        max_fuel,
    uint32_t        max_memory_mib,
    uint32_t        timeout_ms,
    AifinaRsBuffer *out_result_jcs
);

/* ----------------------------------------------------------------------------
 * 7. Calamine Sheet Parser, 1C `.afmig` Unpacker & Arrow/DuckDB OLAP (`0x0103`, `0x0202`, `0x0501`)
 * ---------------------------------------------------------------------------- */

/**
 * Parses an `.xlsx`/`.xls`/`.ods` workbook (`calamine =0.26.1`) with merged-cell
 * normalization and Zip-bomb defense (`<= 50x` ratio, `0` macros) into NDJSON.
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_parse_calamine_sheet(
    AifinaRsSlice   workbook_bytes,
    AifinaRsSlice   parse_options_jcs,
    AifinaRsBuffer *out_rows_ndjson
);

/**
 * Streams and verifies a 1C migration package (`.afmig/1` or `EnterpriseData 1.5..1.20`)
 * checking `SHA-256` manifest digests and Zip-bomb limits (`<= 50x`) in O(1) RAM.
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_unpack_1c_container(
    const char     *container_utf8_path,
    const char     *staging_dir_utf8_path,
    AifinaRsSlice   unpack_policy_jcs,
    AifinaRsBuffer *out_manifest_jcs
);

/**
 * Executes a read-only vectorized Arrow / feature-gated DuckDB analytical or
 * 3-Gate 1C OSV reconciliation query (`> 10M` rows) returning exact JCS integers.
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_query_arrow_olap(
    AifinaRsSlice   olap_plan_jcs,
    AifinaRsSlice   arrow_ipc_or_parquet_refs,
    AifinaRsBuffer *out_result_jcs
);

/**
 * Unified unary dispatcher (`RustComputePort`) multiplexing `AifinaRsOpCode`
 * operations (`0x0101..0x0501`) with identical wire semantics to `crates/aifina-sidecar`.
 */
AIFINA_FFI_EXPORT int32_t aifina_rs_call_unary(
    uint16_t        op_code,
    AifinaRsSlice   req_jcs,
    AifinaRsSlice   req_blob,
    AifinaRsBuffer *out_resp_jcs,
    AifinaRsBuffer *out_resp_blob
);

#ifdef __cplusplus
} /* extern "C" */
#endif

#endif /* AIFINA_RS_FFI_H */
