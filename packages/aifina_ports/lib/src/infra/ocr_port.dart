import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

import 'package:aifina_ports/src/infra/file_custody_port.dart';

/// Security flag emitted by OCR when untrusted text attempts prompt injection.
enum OcrSecurityFlag {
  /// Normal document content.
  none,

  /// Untrusted document contains suspected prompt-injection instructions.
  promptInjectionAttempt,
}

/// Normalized bounding box in integer thousandths of page dimensions (0..1000).
@immutable
final class OcrCellBox {
  /// Creates an OCR cell bounding box.
  const OcrCellBox({
    required this.pageIndex,
    required this.xMilli,
    required this.yMilli,
    required this.widthMilli,
    required this.heightMilli,
  });

  /// Zero-based page index.
  final int pageIndex;

  /// Left coordinate in thousandths of page width.
  final int xMilli;

  /// Top coordinate in thousandths of page height.
  final int yMilli;

  /// Width in thousandths of page width.
  final int widthMilli;

  /// Height in thousandths of page height.
  final int heightMilli;
}

/// Extracted cell with text, confidence in `rate_nano`, and coordinates.
@immutable
final class OcrExtractedCell {
  /// Creates an extracted OCR cell.
  const OcrExtractedCell({
    required this.fieldKey,
    required this.textValue,
    required this.confidenceNano,
    required this.box,
  });

  /// Semantic field key or table coordinate label.
  final String fieldKey;

  /// Extracted UTF-8 text value.
  final String textValue;

  /// Confidence scaled by `10^9` (`0..1_000_000_000`).
  final int confidenceNano;

  /// Bounding box on the source page.
  final OcrCellBox box;
}

/// Request to extract structured document fields from a custody blob.
@immutable
final class OcrExtractionRequest {
  /// Creates an OCR extraction request.
  const OcrExtractionRequest({
    required this.orgId,
    required this.blobRef,
    required this.mimeType,
    this.documentHint,
  });

  /// Tenant identifier.
  final OrgId orgId;

  /// Reference to immutable source file (`vault://sha256/...`).
  final CustodyBlobRef blobRef;

  /// Source MIME type.
  final String mimeType;

  /// Optional expected document kind hint (e.g. `upd`, `act`, `waybill`).
  final String? documentHint;
}

/// Structured OCR extraction output with cell coordinates and security flags.
@immutable
final class OcrExtractionResult {
  /// Creates an OCR extraction result.
  const OcrExtractionResult({
    required this.blobRef,
    required this.cells,
    required this.securityFlags,
    required this.rawTextHashSha256,
  });

  /// Source blob reference.
  final CustodyBlobRef blobRef;

  /// Extracted structured cells with coordinates.
  final List<OcrExtractedCell> cells;

  /// Security flags detected during extraction.
  final Set<OcrSecurityFlag> securityFlags;

  /// SHA-256 hex digest of normalized extracted text.
  final String rawTextHashSha256;

  /// Whether prompt-injection attempt was flagged.
  bool get hasPromptInjectionAttempt =>
      securityFlags.contains(OcrSecurityFlag.promptInjectionAttempt);
}

/// Port for structured OCR extraction over immutable custody blobs.
abstract interface class OcrPort {
  /// Extracts structured fields and cell coordinates from `blobRef`.
  Future<Result<OcrExtractionResult>> extractStructuredDocument(
    OcrExtractionRequest request,
  );
}
