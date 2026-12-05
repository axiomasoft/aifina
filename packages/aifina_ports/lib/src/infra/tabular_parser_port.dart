import 'package:axioma_contracts/axioma_contracts.dart';
import 'package:meta/meta.dart';

import 'package:aifina_ports/src/infra/file_custody_port.dart';

/// Anti-Zip-bomb and memory-ceiling limits for tabular parsing.
@immutable
final class TabularParseLimits {
  /// Creates tabular parse limits with canonical safety defaults.
  const TabularParseLimits({
    this.maxCompressedBytes = hardMaxCompressedBytes,
    this.maxRows = hardMaxRows,
    this.maxExpansionRatio = 50,
  });

  /// Hard ceiling on compressed input size (128 MiB).
  static const int hardMaxCompressedBytes = 128 * 1024 * 1024;

  /// Hard ceiling on parsed row count (500,000 rows).
  static const int hardMaxRows = 500000;

  /// Maximum allowed input size in bytes (default 128 MiB, clamped to 128 MiB).
  final int maxCompressedBytes;

  /// Maximum allowed row count (default 500,000 rows, clamped to 500,000).
  final int maxRows;

  /// Maximum allowed Zip decompression ratio (default 50x).
  final int maxExpansionRatio;

  /// Effective compressed byte limit clamped to [0, hardMaxCompressedBytes].
  int get effectiveMaxCompressedBytes {
    if (maxCompressedBytes <= 0) return 0;
    return maxCompressedBytes > hardMaxCompressedBytes
        ? hardMaxCompressedBytes
        : maxCompressedBytes;
  }

  /// Effective row limit clamped to [0, hardMaxRows].
  int get effectiveMaxRows {
    if (maxRows <= 0) return 0;
    return maxRows > hardMaxRows ? hardMaxRows : maxRows;
  }
}

/// Request to stream rows from a spreadsheet stored in custody.
@immutable
final class TabularParseRequest {
  /// Creates a tabular parse request.
  const TabularParseRequest({
    required this.orgId,
    required this.blobRef,
    this.sheetName,
    this.limits = const TabularParseLimits(),
  });

  /// Tenant identifier.
  final OrgId orgId;

  /// Reference to immutable spreadsheet blob (`vault://sha256/...`).
  final CustodyBlobRef blobRef;

  /// Optional sheet name; defaults to the first sheet.
  final String? sheetName;

  /// Anti-Zip-bomb and row-count limits.
  final TabularParseLimits limits;
}

/// Single parsed row from a spreadsheet stream.
@immutable
final class TabularRow {
  /// Creates a parsed tabular row.
  const TabularRow({
    required this.rowIndex,
    required this.cells,
  });

  /// Zero-based row index in the sheet.
  final int rowIndex;

  /// Ordered stringified cell values (exact decimal strings for numbers).
  final List<String> cells;
}

/// Port for bounded streaming parsing of tabular spreadsheets (.xlsx/.ods/.csv).
abstract interface class TabularParserPort {
  /// Streams spreadsheet rows while enforcing anti-Zip-bomb limits.
  Stream<Result<TabularRow>> streamSpreadsheetRows(
    TabularParseRequest request,
  );
}
