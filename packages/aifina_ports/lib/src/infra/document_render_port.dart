import 'dart:typed_data';

import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

/// Statutory form or report template identifier.
enum StatutoryFormTemplate {
  /// УПД 5.03.
  upd503,

  /// УКД 5.02.
  ukd502,

  /// Счёт на оплату с QR ST00012.
  invoiceQrSt00012,

  /// КУДиР.
  kudir,

  /// Бухгалтерская (финансовая) отчётность с PDF417.
  bfoPdf417,

  /// Произвольная табличная форма.
  genericTable,
}

/// High-level request to render a statutory PDF/A form.
@immutable
final class StatutoryPdfRenderRequest {
  /// Creates a statutory PDF render request.
  const StatutoryPdfRenderRequest({
    required this.orgId,
    required this.template,
    required this.canonicalPayloadJcs,
    this.embeddedXmlBytes,
    this.pdfA3uHybrid = false,
  });

  /// Tenant identifier.
  final OrgId orgId;

  /// Statutory form template.
  final StatutoryFormTemplate template;

  /// RFC 8785 canonical JSON payload for the template.
  final String canonicalPayloadJcs;

  /// Optional embedded XML for hybrid PDF/A-3u.
  final Uint8List? embeddedXmlBytes;

  /// Whether to produce PDF/A-3u instead of PDF/A-2u.
  final bool pdfA3uHybrid;
}

/// Rendered statutory PDF/A artifact.
@immutable
final class StatutoryPdfArtifact {
  /// Creates a statutory PDF artifact.
  const StatutoryPdfArtifact({
    required this.pdfBytes,
    required this.sha256Hex,
    required this.profile,
    required this.renderDurationMs,
  });

  /// Raw PDF/A bytes.
  final Uint8List pdfBytes;

  /// SHA-256 hex digest of `pdfBytes`.
  final String sha256Hex;

  /// PDF/A profile string (`PDF/A-2u` or `PDF/A-3u`).
  final String profile;

  /// Render duration in milliseconds.
  final int renderDurationMs;
}

/// High-level request to export a tabular report as ZIP64 `.xlsx`.
@immutable
final class TabularExportSpec {
  /// Creates a tabular export spec.
  const TabularExportSpec({
    required this.orgId,
    required this.sheetTitle,
    required this.columnHeaders,
    this.includeSubtotalFormulas = true,
  });

  /// Tenant identifier.
  final OrgId orgId;

  /// Worksheet title.
  final String sheetTitle;

  /// Ordered column headers.
  final List<String> columnHeaders;

  /// Whether to emit live `SUBTOTAL(9, ...)` summary formulas.
  final bool includeSubtotalFormulas;
}

/// High-level facade for rendering statutory forms and tabular exports.
abstract interface class DocumentRenderPort {
  /// Renders a statutory form into PDF/A-2u or hybrid PDF/A-3u.
  Future<Result<StatutoryPdfArtifact>> renderStatutoryPdf(
    StatutoryPdfRenderRequest request,
  );

  /// Streams a ZIP64 `.xlsx` export for structured tabular rows.
  Stream<Uint8List> exportTabularXlsx(
    TabularExportSpec spec,
    Stream<List<String>> rows,
  );
}
