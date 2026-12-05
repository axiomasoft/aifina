import 'dart:typed_data';

import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

/// Request for Typst 0.15.1 rendering into PDF/A-2u or hybrid PDF/A-3u.
@immutable
final class TypstRenderRequest {
  /// Creates a Typst PDF/A render request.
  const TypstRenderRequest({
    required this.templateId,
    required this.payloadJcs,
    this.embeddedXmlBytes,
    this.hybridPdfA3u = false,
  });

  /// Template identifier inside the `.atcp` RAM cache.
  final String templateId;

  /// Canonical RFC 8785 JSON payload.
  final String payloadJcs;

  /// Optional XML attachment (e.g. УПД 5.03) for hybrid PDF/A-3u.
  final Uint8List? embeddedXmlBytes;

  /// True for PDF/A-3u hybrid, false for PDF/A-2u.
  final bool hybridPdfA3u;
}

/// Rendered PDF/A artifact produced by `aifina-render`.
@immutable
final class RenderedPdfArtifact {
  /// Creates a rendered PDF artifact with an unmodifiable byte view.
  RenderedPdfArtifact({
    required Uint8List pdfBytes,
    required this.sha256Hex,
    required this.pageCount,
    required this.elapsedMicros,
  }) : pdfBytes = Uint8List.fromList(pdfBytes).asUnmodifiableView();

  /// Raw PDF/A-2u or PDF/A-3u bytes (unmodifiable).
  final Uint8List pdfBytes;

  /// SHA-256 hex digest of `pdfBytes`.
  final String sha256Hex;

  /// Total rendered page count.
  final int pageCount;

  /// Elapsed render time in microseconds.
  final int elapsedMicros;
}

/// Workbook specification for streaming ZIP64 `.xlsx` generation.
@immutable
final class XlsxStreamSpec {
  /// Creates an XLSX stream specification.
  const XlsxStreamSpec({
    required this.sheetName,
    required this.headers,
    this.withSubtotalRow = true,
  });

  /// Target worksheet name.
  final String sheetName;

  /// Column headers.
  final List<String> headers;

  /// Whether to emit live `SUBTOTAL(9, ...)` formulas.
  final bool withSubtotalRow;
}

/// Batch of NDJSON-encoded rows (<= 256 KiB / <= 1,000 rows) for XLSX writer.
@immutable
final class XlsxRowBatch {
  /// Creates an XLSX row batch.
  const XlsxRowBatch({
    required this.ndjsonBytes,
    required this.rowCount,
  });

  /// UTF-8 NDJSON payload (money/decimal values represented as exact strings or integers).
  final Uint8List ndjsonBytes;

  /// Number of rows in this batch.
  final int rowCount;
}

/// Request for pure structural XML/encoding/XSD validation (zero KsRuleAst in Rust).
@immutable
final class XmlXsdValidationRequest {
  /// Creates an XML/XSD validation request.
  const XmlXsdValidationRequest({
    required this.xmlBytes,
    required this.xsdSchemaId,
    required this.expectedEncoding,
  });

  /// Raw XML document bytes (e.g. `windows-1251` or `utf-8`).
  final Uint8List xmlBytes;

  /// XSD schema identifier from `.atcp` v2 catalog.
  final String xsdSchemaId;

  /// Expected XML encoding (`windows-1251` or `utf-8`).
  final String expectedEncoding;
}

/// Single XSD/XML structural violation.
@immutable
final class XmlXsdDiagnostic {
  /// Creates an XML/XSD diagnostic item.
  const XmlXsdDiagnostic({
    required this.line,
    required this.column,
    required this.xpath,
    required this.message,
  });

  /// 1-based line coordinate.
  final int line;

  /// 1-based column coordinate.
  final int column;

  /// Approximate XPath or element path.
  final String xpath;

  /// Diagnostic description.
  final String message;
}

/// Report from `validateXmlXsd`.
@immutable
final class XmlXsdValidationReport {
  /// Creates an XML/XSD validation report.
  const XmlXsdValidationReport({
    required this.valid,
    required this.detectedEncoding,
    required this.diagnostics,
  });

  /// True when XML structure, encoding, and XSD pass without XXE/DOCTYPE.
  final bool valid;

  /// Detected byte encoding.
  final String detectedEncoding;

  /// Structural/XSD diagnostics (empty when valid).
  final List<XmlXsdDiagnostic> diagnostics;
}

/// Supported 1C / spreadsheet container formats for `unpack1cContainer`.
enum Unpack1cFormat {
  /// `.afmig` migration archive.
  afmig,

  /// 1C EnterpriseData XML.
  enterpriseDataXml,

  /// 1CClientBankExchange 1.03 text exchange.
  clientBankExchange103,

  /// Spreadsheet `.xlsx` via calamine.
  xlsxCalamine,
}

/// Request to unpack and normalize a 1C or spreadsheet container.
@immutable
final class Unpack1cRequest {
  /// Creates an unpack request.
  const Unpack1cRequest({
    required this.format,
    required this.containerBytes,
    this.maxExpansionRatio = 50,
  });

  /// Container format.
  final Unpack1cFormat format;

  /// Raw container bytes.
  final Uint8List containerBytes;

  /// Anti-Zip-bomb expansion ceiling.
  final int maxExpansionRatio;
}

/// Normalized batch emitted while unpacking a 1C container.
@immutable
final class Unpacked1cRecordBatch {
  /// Creates an unpacked 1C record batch.
  const Unpacked1cRecordBatch({
    required this.batchIndex,
    required this.recordsJcs,
    required this.recordCount,
    required this.detectedEncoding,
  });

  /// Zero-based batch sequence index.
  final int batchIndex;

  /// Canonical JSON array of normalized records (exact integer/string amounts).
  final String recordsJcs;

  /// Number of records in this batch.
  final int recordCount;

  /// Auto-detected byte encoding.
  final String detectedEncoding;
}

/// Request to enhance a detached CAdES-BES signature to CAdES-X Long Type 1 / CAdES-A.
@immutable
final class CadesEnhanceRequest {
  /// Creates a CAdES enhancement request.
  const CadesEnhanceRequest({
    required this.detachedCadesBesBytes,
    required this.tspResponseBytes,
    required this.ocspOrCrlBytes,
    this.upgradeToCadesA = false,
  });

  /// Client-produced detached CAdES-BES CMS bytes.
  final Uint8List detachedCadesBesBytes;

  /// RFC 3161 TSP response bytes.
  final Uint8List tspResponseBytes;

  /// OCSP or CRL revocation evidence bytes.
  final Uint8List ocspOrCrlBytes;

  /// Whether to append CAdES-A archive timestamp.
  final bool upgradeToCadesA;
}

/// Enhanced CAdES container returned by `aifina-crypto-gost`.
@immutable
final class EnhancedCadesContainer {
  /// Creates an enhanced CAdES container.
  const EnhancedCadesContainer({
    required this.enhancedCmsBytes,
    required this.profile,
    required this.tspTimestampEpochSeconds,
  });

  /// Enhanced CMS signature bytes.
  final Uint8List enhancedCmsBytes;

  /// Resulting profile (`CAdES-X-Long-Type-1` or `CAdES-A`).
  final String profile;

  /// Extracted TSP `T_sig` in Unix epoch seconds.
  final int tspTimestampEpochSeconds;
}

/// Request for cryptographic and structural MCHD 003 (`EMCHD_1`) validation.
@immutable
final class MchdValidationRequest {
  /// Creates an MCHD 003 validation request.
  const MchdValidationRequest({
    required this.mchdXmlBytes,
    required this.signatureBytes,
    required this.signingTimeEpochSeconds,
    this.revokedEffectiveAtEpochSeconds,
  });

  /// Raw `EMCHD_1.xml` bytes.
  final Uint8List mchdXmlBytes;

  /// Detached signature bytes over `EMCHD_1.xml`.
  final Uint8List signatureBytes;

  /// Signing timestamp `T_sig` from TSP in Unix epoch seconds.
  final int signingTimeEpochSeconds;

  /// Optional revocation effective timestamp from CPRR FNS.
  final int? revokedEffectiveAtEpochSeconds;
}

/// Verdict of MCHD 003 validation.
enum MchdVerdictStatus {
  /// Valid at `T_sig`.
  valid,

  /// Cryptographically invalid or expired/revoked at `T_sig`.
  invalid,

  /// Interval `[t_precheck, T_tsp]` is ambiguous.
  intervalAmbiguous,
}

/// Result of MCHD 003 cryptographic and delegation-chain validation.
@immutable
final class MchdCryptoVerdict {
  /// Creates an MCHD crypto verdict.
  const MchdCryptoVerdict({
    required this.status,
    required this.mchdGuid,
    required this.validFromEpochSeconds,
    required this.validToEpochSeconds,
    required this.reasonCode,
  });

  /// Validation verdict status.
  final MchdVerdictStatus status;

  /// Extracted MCHD UUID/GUID.
  final String mchdGuid;

  /// Validity start in Unix epoch seconds.
  final int validFromEpochSeconds;

  /// Validity end in Unix epoch seconds.
  final int validToEpochSeconds;

  /// Machine-readable reason code (`OK`, `MCHD_EXPIRED`, `MCHD_INTERVAL_AMBIGUOUS`, etc.).
  final String reasonCode;
}

/// Request to check local filesystem safety before `sqlite3_open_v2`.
@immutable
final class StorageSafetyCheckRequest {
  /// Creates a storage safety check request.
  const StorageSafetyCheckRequest({
    required this.databasePath,
    this.acquireLock = true,
  });

  /// Target `.aifina` SQLite database path.
  final String databasePath;

  /// Whether to acquire `.aifina.lock` advisory/file lock.
  final bool acquireLock;
}

/// Filesystem safety classification.
enum StorageSafetyStatus {
  /// Local non-synced filesystem; safe for WAL/sqlite3mc.
  safeLocal,

  /// Network or cloud-synced folder (SMB/CIFS/NFS/WebDAV/OneDrive/iCloud/etc.).
  unsafeNetworkOrCloudSync,

  /// Lock file already held by another process.
  lockedByAnotherProcess,
}

/// Verdict from `checkStorageSafety`.
@immutable
final class StorageSafetyVerdict {
  /// Creates a storage safety verdict.
  const StorageSafetyVerdict({
    required this.status,
    required this.filesystemKind,
    required this.lockAcquired,
    this.diagnostic,
  });

  /// Safety status.
  final StorageSafetyStatus status;

  /// Detected filesystem or sync-root kind.
  final String filesystemKind;

  /// Whether `.aifina.lock` was acquired.
  final bool lockAcquired;

  /// Optional diagnostic explanation.
  final String? diagnostic;
}

/// Request to execute a sandboxed WASI 0.2 `module_hooks.wasm` hook.
@immutable
final class WasmHookInvocation {
  /// Creates a WASM hook invocation request.
  const WasmHookInvocation({
    required this.wasmModuleBytes,
    required this.hookFunctionName,
    required this.prefetchSnapshotJcs,
    this.fuelLimit = 10000000,
    this.memoryLimitBytes = 16 * 1024 * 1024,
    this.timeoutMillis = 15,
  });

  /// Compiled `wasm32-wasip2` module bytes.
  final Uint8List wasmModuleBytes;

  /// Exported hook function name.
  final String hookFunctionName;

  /// Read-only prefetched context snapshot in RFC 8785 JCS.
  final String prefetchSnapshotJcs;

  /// Instruction fuel ceiling (default 10M).
  final int fuelLimit;

  /// Linear memory ceiling in bytes (default 16 MiB).
  final int memoryLimitBytes;

  /// Epoch timeout in milliseconds (default 15 ms).
  final int timeoutMillis;
}

/// Output from a sandboxed WASM hook execution.
@immutable
final class WasmHookOutput {
  /// Creates a WASM hook output.
  const WasmHookOutput({
    required this.resultJcs,
    required this.fuelConsumed,
    required this.elapsedMicros,
  });

  /// Canonical JSON result returned by the hook.
  final String resultJcs;

  /// Fuel instructions consumed.
  final int fuelConsumed;

  /// Execution duration in microseconds.
  final int elapsedMicros;
}

/// Request for vectorized Apache Arrow 54.2 / DuckDB OLAP query.
@immutable
final class ArrowOlapQueryRequest {
  /// Creates an Arrow OLAP query request.
  const ArrowOlapQueryRequest({
    required this.orgId,
    required this.compiledPlanJcs,
    required this.arrowInputStreamBytes,
  });

  /// Tenant identifier.
  final OrgId orgId;

  /// Compiled query plan from `AxiomaQueryCompiler` in RFC 8785 JCS.
  final String compiledPlanJcs;

  /// Input Arrow IPC stream bytes (strictly `Int64` / `Decimal128`, zero floats).
  final Uint8List arrowInputStreamBytes;
}

/// Result of a vectorized Arrow OLAP query.
@immutable
final class ArrowIpcBatchResult {
  /// Creates an Arrow IPC batch result.
  const ArrowIpcBatchResult({
    required this.arrowIpcStreamBytes,
    required this.rowCount,
    required this.elapsedMicros,
  });

  /// Output Arrow IPC stream bytes.
  final Uint8List arrowIpcStreamBytes;

  /// Number of result rows.
  final int rowCount;

  /// Execution time in microseconds.
  final int elapsedMicros;
}

/// Unified Dart <-> Rust compute port (`crates/aifina-rs`, ADR-002).
///
/// Zero accounting, tax, or `KsRuleAst` logic lives in Rust.
abstract interface class RustComputePort {
  /// 1. Renders RF statutory forms into PDF/A-2u or hybrid PDF/A-3u via Typst 0.15.1.
  Future<Result<RenderedPdfArtifact>> renderTypstPdfA(
    TypstRenderRequest request,
  );

  /// 2. Streams ZIP64 OOXML `.xlsx` chunks from bounded NDJSON row batches.
  Stream<Uint8List> streamXlsxZip64(
    XlsxStreamSpec spec,
    Stream<XlsxRowBatch> rows,
  );

  /// 3. Pure offline XML/encoding/XSD validation against `.atcp` v2 schemas.
  Future<Result<XmlXsdValidationReport>> validateXmlXsd(
    XmlXsdValidationRequest request,
  );

  /// 4. Streams unpacked & normalized records from 1C V8 / `.afmig` / `.xlsx` containers.
  Stream<Unpacked1cRecordBatch> unpack1cContainer(Unpack1cRequest request);

  /// 5. Enhances detached CAdES-BES with TSP and OCSP/CRL into CAdES-X Long Type 1 / CAdES-A.
  Future<Result<EnhancedCadesContainer>> enhanceCadesXLong(
    CadesEnhanceRequest request,
  );

  /// 6. Cryptographically and structurally validates MCHD 003 (`EMCHD_1`) at `T_sig`.
  Future<Result<MchdCryptoVerdict>> validateMchd003(
    MchdValidationRequest request,
  );

  /// 7. Checks storage safety (blocks network/cloud-synced folders) and acquires `.aifina.lock`.
  Future<Result<StorageSafetyVerdict>> checkStorageSafety(
    StorageSafetyCheckRequest request,
  );

  /// 8. Executes a sandboxed WASI 0.2 `module_hooks.wasm` hook under strict resource caps.
  Future<Result<WasmHookOutput>> runWasmHook(WasmHookInvocation invocation);

  /// 9. Executes a vectorized analytical query over Apache Arrow 54.2 IPC streams.
  Future<Result<ArrowIpcBatchResult>> queryArrowOlap(
    ArrowOlapQueryRequest request,
  );
}
