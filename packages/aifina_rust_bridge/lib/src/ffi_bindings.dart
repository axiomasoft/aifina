import 'dart:ffi';
import 'dart:typed_data';

import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:ffi/ffi.dart';

/// Native Assets `@Native` asset identifier registered by `hook/build.dart`.
const String aifinaFfiAssetId =
    'package:aifina_rust_bridge/src/ffi_bindings.dart';

/// Canonical C11 borrowed byte slice (`AifinaRsSlice`, 16 bytes on 64-bit).
final class AifinaRsSlice extends Struct {
  /// Pointer to caller-owned bytes (may be `nullptr` when `len == 0`).
  external Pointer<Uint8> ptr;

  /// Byte length of the slice.
  @Size()
  external int len;
}

/// Canonical C11 owned byte buffer (`AifinaRsBuffer`, 32 bytes on 64-bit).
final class AifinaRsBuffer extends Struct {
  /// Rust-allocated heap pointer; MUST be released via [aifinaRsFreeBuffer].
  external Pointer<Uint8> ptr;

  /// Valid byte length.
  @Size()
  external int len;

  /// Allocated capacity.
  @Size()
  external int cap;

  /// Deterministic status code (`AifinaRsStatus`).
  @Int32()
  external int statusCode;

  /// Explicit zero alignment padding.
  @Uint32()
  external int reserved;
}

/// Opaque streaming ZIP64 `.xlsx` writer handle (`AifinaRsXlsxWriter`).
final class AifinaRsXlsxWriter extends Opaque {}

/// Canonical 10-operation op_code table (`AifinaRsOpCode`) plus diagnostic fault-injection.
abstract final class AifinaRsOpCode {
  /// Typst 0.15.1 PDF/A-2u / PDF/A-3u rendering (`0x0101`).
  static const int renderTypstPdfA = 0x0101;

  /// Streaming ZIP64 `.xlsx` (`0x0102`).
  static const int streamZip64Xlsx = 0x0102;

  /// Bounded `calamine` sheet parser (`0x0103`).
  static const int parseCalamineSheet = 0x0103;

  /// Pure XML/encoding/XSD validator (`0x0201`).
  static const int validateXmlXsd = 0x0201;

  /// 1C `.afmig` / EnterpriseData / ClientBank unpacker (`0x0202`).
  static const int unpack1cContainer = 0x0202;

  /// Split GOST CAdES-X Long Type 1 / CAdES-A enhancer (`0x0301`).
  static const int enhanceCadesXLong = 0x0301;

  /// 7-step MChD 003 (`EMCHD_1`) validator (`0x0302`).
  static const int validateMchd003 = 0x0302;

  /// Local SQLite `StorageSafetyGate` (`0x0303`).
  static const int storageSafetyCheck = 0x0303;

  /// Deterministic WASI 0.2 WASM hook evaluator (`0x0401`).
  static const int wasmEvalHook = 0x0401;

  /// Process-wide atomic WASM `KillSwitch` control (`0x0402`, `ADR-070`, `M3`).
  static const int wasmKillSwitch = 0x0402;

  /// Vectorized Apache Arrow 54.2 / 3-Gate OLAP query (`0x0501`).
  static const int queryArrowOlap = 0x0501;

  /// Diagnostic `--release` fault-injection panic op_code (`catch_unwind -> 255`).
  static const int diagFaultInjectPanic = 0xFFFF;
}

/// Deterministic status codes (`AifinaRsStatus` in `aifina_rs_ffi.h`).
abstract final class AifinaRsStatus {
  /// Success (`0`).
  static const int ok = 0;

  /// Null pointer passed across C11 FFI (`1`).
  static const int errNullPtr = 1;

  /// Invalid UTF-8 string (`2`).
  static const int errInvalidUtf8 = 2;

  /// Invalid JCS/JSON input (`3`).
  static const int errInvalidJcsInput = 3;

  /// Network filesystem blocked (`10`).
  static const int errStorageNetworkFsBlocked = 10;

  /// Cloud sync folder blocked (`11`).
  static const int errStorageCloudSyncBlocked = 11;

  /// Lock file already held (`12`).
  static const int errStorageLockContention = 12;

  /// Storage I/O failure (`13`).
  static const int errStorageIo = 13;

  /// Typst compile failed (`20`).
  static const int errTypstCompileFailed = 20;

  /// PDF/A conformance failed (`21`).
  static const int errPdfaConformanceFailed = 21;

  /// XLSX stream I/O failed (`22`).
  static const int errXlsxStreamIoFailed = 22;

  /// XLSX limit exceeded (`23`).
  static const int errXlsxLimitExceeded = 23;

  /// Zip-bomb or path traversal (`30`).
  static const int errZipBombOrPathTraversal = 30;

  /// XML malformed, XXE/DOCTYPE, or unsupported encoding (`31`).
  static const int errXmlMalformedOrEncoding = 31;

  /// XSD structural schema violation (`32`).
  static const int errXsdSchemaViolation = 32;

  /// GOST signature invalid (`40`).
  static const int errGostSignatureInvalid = 40;

  /// CAdES TSP/OCSP invalid (`41`).
  static const int errCadesTspOcspInvalid = 41;

  /// MChD 003 validation failed (`42`).
  static const int errMchd003ValidationFailed = 42;

  /// PKCS#11 hardware token failure (`43`).
  static const int errPkcs11TokenFailure = 43;

  /// Invalid WASM module or forbidden WASI import (`50`).
  static const int errWasmInvalidModule = 50;

  /// Deterministic WASM fuel limit exhausted (`51`).
  static const int errWasmFuelExhausted = 51;

  /// Wall-clock epoch timeout (`52`, maps to `INFRA_RETRYABLE` `503`).
  static const int errWasmEpochTimeout = 52;

  /// Linear memory `<= 16 MiB` limit exceeded (`53`).
  static const int errWasmMemoryLimitExceeded = 53;

  /// Unhandled guest WASM trap (`54`).
  static const int errWasmTrap = 54;

  /// Arrow/DuckDB OLAP query failed (`60`).
  static const int errOlapQueryFailed = 60;

  /// Invalid 1C `.afmig` container (`61`).
  static const int errAfmigContainerInvalid = 61;

  /// Fatal internal panic intercepted by `catch_unwind` (`255`).
  static const int errPanicCaught = 255;
}

// ============================================================================
// Exact 15 `@Native` C11 FFI Symbols matching `include/aifina_rs_ffi.h`
// ============================================================================

/// 1. Releases a Rust-allocated [AifinaRsBuffer] (zeroizing its heap bytes).
@Native<Void Function(AifinaRsBuffer)>(
  symbol: 'aifina_rs_free_buffer',
  assetId: aifinaFfiAssetId,
)
external void aifinaRsFreeBuffer(AifinaRsBuffer buffer);

/// 2. Pre-`sqlite3_open_v2` `StorageSafetyGate`.
@Native<Int32 Function(Pointer<Utf8>, Bool, Pointer<AifinaRsBuffer>)>(
  symbol: 'aifina_rs_check_storage_safety',
  assetId: aifinaFfiAssetId,
)
external int aifinaRsCheckStorageSafety(
  Pointer<Utf8> dbUtf8Path,
  bool acquireExclusiveLock,
  Pointer<AifinaRsBuffer> outDiagnosticJcs,
);

/// 3. Sandboxed Typst 0.15.1 PDF/A-2u / PDF/A-3u compiler.
@Native<
  Int32 Function(
    AifinaRsSlice,
    AifinaRsSlice,
    AifinaRsSlice,
    Uint8,
    Pointer<AifinaRsBuffer>,
    Pointer<AifinaRsBuffer>,
  )
>(symbol: 'aifina_rs_render_typst_pdfa', assetId: aifinaFfiAssetId)
external int aifinaRsRenderTypstPdfa(
  AifinaRsSlice templateBundle,
  AifinaRsSlice inputsJcs,
  AifinaRsSlice embeddedXmlWin1251,
  int pdfaProfile,
  Pointer<AifinaRsBuffer> outPdfBytes,
  Pointer<AifinaRsBuffer> outDiagnosticJcs,
);

/// 4. Opens a streaming ZIP64 `.xlsx` writer session.
@Native<
  Int32 Function(
    AifinaRsSlice,
    Pointer<Utf8>,
    Pointer<Pointer<AifinaRsXlsxWriter>>,
    Pointer<AifinaRsBuffer>,
  )
>(symbol: 'aifina_rs_xlsx_begin', assetId: aifinaFfiAssetId)
external int aifinaRsXlsxBegin(
  AifinaRsSlice workbookSpecJcs,
  Pointer<Utf8> nullableOutputUtf8Path,
  Pointer<Pointer<AifinaRsXlsxWriter>> outWriter,
  Pointer<AifinaRsBuffer> outDiagnosticJcs,
);

/// 5. Pushes a bounded NDJSON row batch into the streaming ZIP64 `.xlsx` writer.
@Native<
  Int32 Function(
    Pointer<AifinaRsXlsxWriter>,
    AifinaRsSlice,
    Pointer<AifinaRsBuffer>,
  )
>(symbol: 'aifina_rs_xlsx_push_batch', assetId: aifinaFfiAssetId)
external int aifinaRsXlsxPushBatch(
  Pointer<AifinaRsXlsxWriter> writer,
  AifinaRsSlice rowsNdjsonBatch,
  Pointer<AifinaRsBuffer> outZipChunk,
);

/// 6. Finalizes the streaming ZIP64 `.xlsx` archive and frees `writer`.
@Native<
  Int32 Function(
    Pointer<AifinaRsXlsxWriter>,
    Pointer<AifinaRsBuffer>,
    Pointer<AifinaRsBuffer>,
  )
>(symbol: 'aifina_rs_xlsx_finish', assetId: aifinaFfiAssetId)
external int aifinaRsXlsxFinish(
  Pointer<AifinaRsXlsxWriter> writer,
  Pointer<AifinaRsBuffer> outFinalZipChunk,
  Pointer<AifinaRsBuffer> outStatsJcs,
);

/// 7. Aborts a streaming XLSX session and frees `writer` (bound to `NativeFinalizer`).
@Native<Void Function(Pointer<AifinaRsXlsxWriter>)>(
  symbol: 'aifina_rs_xlsx_abort',
  assetId: aifinaFfiAssetId,
)
external void aifinaRsXlsxAbort(Pointer<AifinaRsXlsxWriter> writer);

/// 8. Pure offline FNS/SFR XML/encoding/XSD validator (`0%` KsRuleAst in Rust).
@Native<Int32 Function(AifinaRsSlice, AifinaRsSlice, Pointer<AifinaRsBuffer>)>(
  symbol: 'aifina_rs_validate_xml_xsd',
  assetId: aifinaFfiAssetId,
)
external int aifinaRsValidateXmlXsd(
  AifinaRsSlice xmlBytes,
  AifinaRsSlice xsdCatalogPack,
  Pointer<AifinaRsBuffer> outReportJcs,
);

/// 9. Split GOST UKEP CAdES-X Long Type 1 / CAdES-A enhancer.
@Native<
  Int32 Function(
    AifinaRsSlice,
    AifinaRsSlice,
    AifinaRsSlice,
    Uint8,
    Pointer<AifinaRsBuffer>,
    Pointer<AifinaRsBuffer>,
  )
>(symbol: 'aifina_rs_enhance_cades_x_long', assetId: aifinaFfiAssetId)
external int aifinaRsEnhanceCadesXLong(
  AifinaRsSlice contentBytes,
  AifinaRsSlice cadesBesDer,
  AifinaRsSlice tspOcspBundleJcs,
  int targetProfile,
  Pointer<AifinaRsBuffer> outCadesDer,
  Pointer<AifinaRsBuffer> outAuditJcs,
);

/// 10. 7-step MChD 003 (`EMCHD_1`) historical crypto-semantic validator.
@Native<
  Int32 Function(
    AifinaRsSlice,
    AifinaRsSlice,
    AifinaRsSlice,
    Pointer<Utf8>,
    Pointer<Utf8>,
    Pointer<AifinaRsBuffer>,
  )
>(symbol: 'aifina_rs_validate_mchd_003', assetId: aifinaFfiAssetId)
external int aifinaRsValidateMchd003(
  AifinaRsSlice mchdXmlBytes,
  AifinaRsSlice mchdDetachedSigDer,
  AifinaRsSlice trustedFnsRootsDer,
  Pointer<Utf8> asOfUtcIso,
  Pointer<Utf8> requiredAuthorityCode,
  Pointer<AifinaRsBuffer> outVerdictJcs,
);

/// 11. Deterministic WASI 0.2 / Core WASM hook sandbox evaluator.
@Native<
  Int32 Function(
    AifinaRsSlice,
    Pointer<Utf8>,
    AifinaRsSlice,
    Uint64,
    Uint32,
    Uint32,
    Pointer<AifinaRsBuffer>,
  )
>(symbol: 'aifina_rs_run_wasm_hook', assetId: aifinaFfiAssetId)
external int aifinaRsRunWasmHook(
  AifinaRsSlice wasmComponentBytes,
  Pointer<Utf8> entrypointName,
  AifinaRsSlice inputJcs,
  int maxFuel,
  int maxMemoryMib,
  int timeoutMs,
  Pointer<AifinaRsBuffer> outResultJcs,
);

/// 12. Bounded `calamine` spreadsheet parser.
@Native<Int32 Function(AifinaRsSlice, AifinaRsSlice, Pointer<AifinaRsBuffer>)>(
  symbol: 'aifina_rs_parse_calamine_sheet',
  assetId: aifinaFfiAssetId,
)
external int aifinaRsParseCalamineSheet(
  AifinaRsSlice workbookBytes,
  AifinaRsSlice parseOptionsJcs,
  Pointer<AifinaRsBuffer> outRowsNdjson,
);

/// 13. Streaming 1C `.afmig` container unpacker.
@Native<
  Int32 Function(
    Pointer<Utf8>,
    Pointer<Utf8>,
    AifinaRsSlice,
    Pointer<AifinaRsBuffer>,
  )
>(symbol: 'aifina_rs_unpack_1c_container', assetId: aifinaFfiAssetId)
external int aifinaRsUnpack1cContainer(
  Pointer<Utf8> containerUtf8Path,
  Pointer<Utf8> stagingDirUtf8Path,
  AifinaRsSlice unpackPolicyJcs,
  Pointer<AifinaRsBuffer> outManifestJcs,
);

/// 14. Vectorized Apache Arrow 54.2 / 3-Gate 1C OLAP query engine.
@Native<Int32 Function(AifinaRsSlice, AifinaRsSlice, Pointer<AifinaRsBuffer>)>(
  symbol: 'aifina_rs_query_arrow_olap',
  assetId: aifinaFfiAssetId,
)
external int aifinaRsQueryArrowOlap(
  AifinaRsSlice olapPlanJcs,
  AifinaRsSlice arrowIpcOrParquetRefs,
  Pointer<AifinaRsBuffer> outResultJcs,
);

/// 15. Unified unary C11 multiplexer (`AifinaRsOpCode` `0x0101..0x0501` + `0xFFFF`).
@Native<
  Int32 Function(
    Uint16,
    AifinaRsSlice,
    AifinaRsSlice,
    Pointer<AifinaRsBuffer>,
    Pointer<AifinaRsBuffer>,
  )
>(symbol: 'aifina_rs_call_unary', assetId: aifinaFfiAssetId)
external int aifinaRsCallUnary(
  int opCode,
  AifinaRsSlice reqJcs,
  AifinaRsSlice reqBlob,
  Pointer<AifinaRsBuffer> outRespJcs,
  Pointer<AifinaRsBuffer> outRespBlob,
);

/// Native function pointer to `aifina_rs_xlsx_abort` suitable for [NativeFinalizer].
Pointer<NativeFinalizerFunction> get aifinaRsXlsxAbortFinalizerPtr =>
    Native.addressOf<NativeFunction<Void Function(Pointer<AifinaRsXlsxWriter>)>>(
      aifinaRsXlsxAbort,
    ).cast<NativeFinalizerFunction>();

/// Copies a Rust-owned [AifinaRsBuffer] into a Dart [Uint8List] without freeing it.
Uint8List copyAifinaBufferBytes(AifinaRsBuffer buf) {
  if (buf.ptr == nullptr || buf.len == 0) {
    return Uint8List(0);
  }
  return Uint8List.fromList(buf.ptr.asTypedList(buf.len));
}

/// Allocates a native [AifinaRsSlice] backed by [arena] holding [bytes].
Pointer<AifinaRsSlice> allocSlice(Arena arena, Uint8List bytes) {
  final slice = arena<AifinaRsSlice>();
  if (bytes.isEmpty) {
    slice.ref.ptr = nullptr;
    slice.ref.len = 0;
  } else {
    final buf = arena<Uint8>(bytes.length);
    buf.asTypedList(bytes.length).setAll(0, bytes);
    slice.ref.ptr = buf;
    slice.ref.len = bytes.length;
  }
  return slice;
}

/// Canonical status-code-to-[Failure] mapper shared identically by both
/// `FfiRustComputeAdapter` and `SidecarRustComputeAdapter` (`P1.4 §3.5`).
Failure mapAifinaStatusToFailure(
  int statusCode,
  String message, {
  String? timeoutOutcome,
}) {
  if (statusCode == AifinaRsStatus.errWasmEpochTimeout) {
    return InfraFailure(
      message: message,
      retryable: true,
      details: <String, Object?>{
        'status_code': statusCode,
        'http_status': 503,
        'timeout_outcome': timeoutOutcome ?? 'INFRA_RETRYABLE',
      },
    );
  }
  if (statusCode == AifinaRsStatus.errPanicCaught) {
    return InfraFailure(
      message: message,
      retryable: false,
      details: <String, Object?>{'status_code': statusCode},
    );
  }
  if (statusCode == AifinaRsStatus.errStorageLockContention) {
    return ConflictFailure(
      message: message,
      details: <String, Object?>{'status_code': statusCode},
    );
  }
  if (statusCode == AifinaRsStatus.errStorageNetworkFsBlocked ||
      statusCode == AifinaRsStatus.errStorageCloudSyncBlocked ||
      statusCode == AifinaRsStatus.errStorageIo ||
      statusCode == AifinaRsStatus.errXlsxStreamIoFailed ||
      statusCode == AifinaRsStatus.errPkcs11TokenFailure) {
    return InfraFailure(
      message: message,
      retryable:
          statusCode == AifinaRsStatus.errStorageIo ||
          statusCode == AifinaRsStatus.errXlsxStreamIoFailed,
      details: <String, Object?>{'status_code': statusCode},
    );
  }
  return ValidationFailure(
    message: message,
    code: 'aifina_rs_status_$statusCode',
    details: <String, Object?>{'status_code': statusCode},
  );
}

/// Encodes bytes to lowercase hexadecimal string.
String encodeHex(Uint8List bytes) {
  const digits = '0123456789abcdef';
  final out = StringBuffer();
  for (final b in bytes) {
    out
      ..write(digits[b >> 4])
      ..write(digits[b & 0x0f]);
  }
  return out.toString();
}

/// Decodes a lowercase/uppercase hexadecimal string into a [Uint8List].
Uint8List decodeHex(String hex) {
  if (hex.isEmpty) {
    return Uint8List(0);
  }
  if (hex.length.isOdd) {
    throw FormatException('Odd-length hex string: ${hex.length}');
  }
  final out = Uint8List(hex.length ~/ 2);
  for (var i = 0; i < out.length; i++) {
    out[i] = int.parse(hex.substring(i * 2, i * 2 + 2), radix: 16);
  }
  return out;
}

/// Formats Unix epoch seconds into strict UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`).
String formatEpochSecondsUtcIso(int epochSeconds) {
  final dt = DateTime.fromMillisecondsSinceEpoch(
    epochSeconds * 1000,
    isUtc: true,
  );
  final y = dt.year.toString().padLeft(4, '0');
  final mo = dt.month.toString().padLeft(2, '0');
  final d = dt.day.toString().padLeft(2, '0');
  final h = dt.hour.toString().padLeft(2, '0');
  final mi = dt.minute.toString().padLeft(2, '0');
  final s = dt.second.toString().padLeft(2, '0');
  return '$y-$mo-${d}T$h:$mi:${s}Z';
}
