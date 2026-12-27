/// Live HTTP implementation of [MonthCloseReadinessDataSource] (`J09a`).
///
/// Bound strictly to real `crates/aifina-api` routes:
/// - `GET /api/v1/metadata/views/analytics.month_close_findings?filters=...`
/// - `GET /api/v1/ledger/periods/{periodId}/preflight?bookCode=...`
/// - `POST /api/v1/reports/query`
/// - `POST /api/v1/reports/export/{pdf|xlsx}`
/// - `GET /api/v1/actions/{intentKey}/result?commandKey=ledger.month_close.run`
///
/// Strictly read-only (zero `ledger.month_close.run` writes) and zero `double`/`num` for money.
library;

import 'dart:convert';

import '../transport/aifina_transport.dart';
import 'month_close_readiness_controller.dart';

ProblemDetails _orgMismatch(String detail) => ProblemDetails(
  type: 'urn:aifina:problem:client:org_mismatch',
  code: 'aifina.auth.permission_denied',
  status: 403,
  title: 'Forbidden',
  detail: detail,
  retryable: false,
);

ProblemDetails _invalidPeriod() => const ProblemDetails(
  type: 'urn:aifina:problem:client:invalid_period',
  code: 'aifina.validation.invalid_payload',
  status: 422,
  title: 'Invalid period',
  detail: 'Выберите период в формате ГГГГ-ММ перед проверкой готовности.',
  retryable: false,
);

Map<String, Object?> _unwrapEnvelope(Map<String, Object?> raw) {
  final data = raw['data'];
  if (data is Map<Object?, Object?>) {
    return Map<String, Object?>.from(data);
  }
  return raw;
}

bool _isAuthProblem(ProblemDetails error) =>
    error.status == 401 ||
    error.status == 403 ||
    error.code.startsWith('aifina.auth.') ||
    error.code.startsWith('axioma.auth.');

({String start, String end})? _periodDateRange(String postingPeriod) {
  final match = RegExp(r'^(\d{4})-(\d{2})$').firstMatch(postingPeriod.trim());
  if (match == null) return null;
  final year = int.tryParse(match.group(1)!);
  final month = int.tryParse(match.group(2)!);
  if (year == null || month == null || month < 1 || month > 12) return null;
  final lastDay = DateTime.utc(year, month + 1, 0).day;
  final mm = month.toString().padLeft(2, '0');
  final dd = lastDay.toString().padLeft(2, '0');
  return (start: '$year-$mm-01', end: '$year-$mm-$dd');
}

String _bookTitleFor(String bookCode) => switch (bookCode.toUpperCase()) {
  'RSBU' => 'РСБУ',
  'MGMT' => 'Управленческий',
  'IFRS' => 'МСФО',
  _ => bookCode,
};

final RegExp _kAccountUlidRe = RegExp(r'^acc_[0-7][0-9A-HJKMNP-TV-Z]{25}$');

({String minor, String currency}) _extractMoney(Object? raw, String fallbackCurrency) {
  if (raw is Map<Object?, Object?>) {
    final minor = raw['minor'];
    final currency = raw['currency'];
    if (minor is String && minor.isNotEmpty) {
      return (
        minor: minor,
        currency: currency is String && currency.isNotEmpty ? currency : fallbackCurrency,
      );
    }
  }
  if (raw is String && RegExp(r'^(?:0|-?[1-9][0-9]{0,18})$').hasMatch(raw)) {
    return (minor: raw, currency: fallbackCurrency);
  }
  return (minor: '', currency: fallbackCurrency);
}

/// Extracts net closing balance (`closingDr - closingCr`) using exact integer [BigInt] math
/// from live `statement.rs` report rows, falling back to single-field shapes when absent.
({String minor, String currency}) _extractClosingBalance(
  Map<String, Object?> row,
  String fallbackCurrency,
) {
  if (row.containsKey('closingDr') || row.containsKey('closingCr')) {
    final dr = _extractMoney(row['closingDr'], fallbackCurrency);
    final cr = _extractMoney(row['closingCr'], fallbackCurrency);
    final hasDr = dr.minor.isNotEmpty;
    final hasCr = cr.minor.isNotEmpty;
    if (hasDr && hasCr && dr.currency != cr.currency) {
      return (minor: '', currency: fallbackCurrency);
    }
    final drVal = hasDr ? BigInt.tryParse(dr.minor) : BigInt.zero;
    final crVal = hasCr ? BigInt.tryParse(cr.minor) : BigInt.zero;
    if (drVal == null || crVal == null) {
      return (minor: '', currency: fallbackCurrency);
    }
    final resolvedCurrency = hasDr ? dr.currency : (hasCr ? cr.currency : fallbackCurrency);
    return (minor: (drVal - crVal).toString(), currency: resolvedCurrency);
  }
  return _extractMoney(
    row['closingBalance'] ?? row['balance'] ?? row['amount'],
    fallbackCurrency,
  );
}

bool _rowMatchesPeriod(Map<String, Object?> row, ({String start, String end}) range) {
  final period = row['period'];
  if (period is Map) {
    return period['start']?.toString() == range.start && period['end']?.toString() == range.end;
  }
  return false;
}

bool _hasNonZeroBalance(Map<String, Object?> row, String fallbackCurrency) {
  final bal = _extractClosingBalance(row, fallbackCurrency);
  final parsed = BigInt.tryParse(bal.minor);
  return parsed != null && parsed != BigInt.zero;
}

bool _hasValidMagic(String format, List<int> bytes) {
  if (bytes.length < 4) return false;
  final isZip = bytes[0] == 0x50 && bytes[1] == 0x4B && bytes[2] == 0x03 && bytes[3] == 0x04;
  if (format == 'xlsx') return isZip;
  if (bytes.length < 5) return false;
  final isPdf = bytes[0] == 0x25 &&
      bytes[1] == 0x50 &&
      bytes[2] == 0x44 &&
      bytes[3] == 0x46 &&
      bytes[4] == 0x2D;
  return isPdf || isZip;
}

/// Strictly read-only HTTP data source over `aifina-api` for month-close readiness (`J09a`).
final class HttpMonthCloseReadinessDataSource implements MonthCloseReadinessDataSource {
  const HttpMonthCloseReadinessDataSource(this._api, {this.currency = 'RUB'});

  final HttpPersonaTransport _api;
  final String currency;

  @override
  Future<McReadinessSnapshot> loadReadiness({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
  }) async {
    if (_periodDateRange(postingPeriod) == null) {
      throw _invalidPeriod();
    }
    final filtersJson = jsonEncode(<String, Object?>{
      'bookCode': bookCode,
      'postingPeriod': postingPeriod,
    });
    try {
      final raw = await _api.request(
        'metadata/views/analytics.month_close_findings'
        '?filters=${Uri.encodeQueryComponent(filtersJson)}',
      );
      final data = _unwrapEnvelope(raw);
      final respOrg = data['orgId'];
      if (orgId.isNotEmpty && respOrg is String && respOrg.isNotEmpty && respOrg != orgId) {
        throw _orgMismatch('Month-close findings response belongs to a different organization.');
      }
      final snapshot = McReadinessSnapshot.fromBackendJson(
        data,
        expectedOrgId: orgId,
        expectedBookCode: bookCode,
        bookTitle: _bookTitleFor(bookCode),
        expectedPeriod: postingPeriod,
      );
      if (snapshot == null) {
        throw _orgMismatch('Month-close findings contain rows from a different organization.');
      }
      return snapshot;
    } on ProblemDetails catch (copilotErr) {
      if (_isAuthProblem(copilotErr) || !copilotErr.code.startsWith('aifina.copilot.')) {
        rethrow;
      }
      return _fallbackWithPreflight(
        orgId: orgId,
        bookCode: bookCode,
        postingPeriod: postingPeriod,
        copilotErr: copilotErr,
      );
    }
  }

  /// When copilot facts fail (`aifina.copilot.*`), keep ledger preflight blockers visible alongside
  /// the separate copilot source error so a missing copilot input never lifts a book block (`Z157`).
  Future<McReadinessSnapshot> _fallbackWithPreflight({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required ProblemDetails copilotErr,
  }) async {
    final preRaw = await _api.request(
      'ledger/periods/${Uri.encodeComponent(postingPeriod)}/preflight'
      '?bookCode=${Uri.encodeQueryComponent(bookCode)}',
    );
    final pre = _unwrapEnvelope(preRaw);
    final rawFindings = pre['findings'];
    final rows = <McFindingItem>[];
    if (rawFindings is List) {
      for (final entry in rawFindings) {
        if (entry is Map) {
          rows.add(
            McFindingItem.fromBackendJson(
              Map<String, Object?>.from(entry),
              expectedOrgId: orgId,
              expectedBookCode: bookCode,
              expectedPeriod: postingPeriod,
            ),
          );
        }
      }
    }
    final checks = pre['checksEvaluated'] is int ? pre['checksEvaluated'] as int : 0;
    final passed = pre['passed'] == true;
    return McReadinessSnapshot(
      orgId: orgId,
      bookCode: bookCode,
      bookTitle: _bookTitleFor(bookCode),
      postingPeriod: postingPeriod,
      scheduleSha256: '',
      packSha256: '',
      checksEvaluated: checks,
      passed: false,
      rows: rows,
      sourceErrors: <McSourceError>[
        McSourceError(
          sourceKey: 'analytics.month_close_findings',
          code: copilotErr.code,
          message: copilotErr.detail.isNotEmpty
              ? copilotErr.detail
              : 'Источник помощника недоступен; блокировка книги сохранена.',
          blocksClose: true,
        ),
        if (!passed && rows.isEmpty)
          const McSourceError(
            sourceKey: 'fin.month_close_preflight',
            code: 'aifina.ledger.preflight_blocked',
            message: 'Предпроверка книги не пройдена.',
            blocksClose: true,
          ),
      ],
    );
  }

  @override
  Future<McDrilldownDetail?> loadDrilldown({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required McFindingItem finding,
    String? selectedCandidateId,
  }) async {
    final range = _periodDateRange(postingPeriod);
    if (range == null) throw _invalidPeriod();
    final route = finding.actionRoute;
    final targetId = (selectedCandidateId != null && selectedCandidateId.isNotEmpty)
        ? selectedCandidateId
        : (finding.findingRef?.origin.objectId.isNotEmpty == true
              ? finding.findingRef!.origin.objectId
              : finding.objectRef);
    final isPeriodReconciliation = route == 'ledger.period.reconciliation';
    final hasExplicitCandidate = selectedCandidateId != null && selectedCandidateId.isNotEmpty;
    // `reports.reconciliation` in statement.rs is counterparty settlement reconciliation requiring
    // partyId, contractId, and roles; period reconciliation uses `reports.osv`. For account OSV,
    // `reports.account_osv` requires a valid prefixed `AccountId` ULID in filters.
    final viewKey =
        (route == 'ledger.account.entries' && _kAccountUlidRe.hasMatch(targetId))
            ? 'reports.account_osv'
            : 'reports.osv';
    final filters = <String, Object?>{
      'bookCode': bookCode,
      'currency': currency,
      'period': <String, String>{'start': range.start, 'end': range.end},
      if (viewKey == 'reports.account_osv') 'accountId': targetId,
    };
    final raw = await _api.request(
      'reports/query',
      body: <String, Object?>{
        'viewKey': viewKey,
        'filters': filters,
        'limit': 200,
      },
    );
    final data = _unwrapEnvelope(raw);
    final respOrg = data['orgId'];
    if (orgId.isNotEmpty && respOrg is String && respOrg.isNotEmpty && respOrg != orgId) {
      throw _orgMismatch('Drill-down report belongs to a different organization.');
    }
    final rawRows = data['rows'];
    if (rawRows is! List || rawRows.isEmpty) {
      return null;
    }
    Map<String, Object?>? matched;
    int? matchedIndex;
    Map<String, Object?>? firstPeriodRow;
    int? firstPeriodIndex;
    for (var i = 0; i < rawRows.length; i++) {
      final entry = rawRows[i];
      if (entry is! Map) continue;
      final row = Map<String, Object?>.from(entry);
      final id = (row['id'] ?? row['accountId'] ?? row['documentId'] ?? row['docId'] ?? '')
          .toString();
      if (hasExplicitCandidate) {
        if (id == targetId || row['accountCode']?.toString() == targetId) {
          matched = row;
          matchedIndex = i + 1;
          break;
        }
      } else if (isPeriodReconciliation) {
        if (targetId.isNotEmpty && id == targetId) {
          matched = row;
          matchedIndex = i + 1;
          break;
        }
        if (_rowMatchesPeriod(row, range)) {
          firstPeriodRow ??= row;
          firstPeriodIndex ??= i + 1;
          final hasWarning = row['warning'] is String && (row['warning'] as String).isNotEmpty;
          if (hasWarning || _hasNonZeroBalance(row, currency)) {
            matched = row;
            matchedIndex = i + 1;
            break;
          }
        }
      } else if (targetId.isEmpty || id == targetId || row['accountCode']?.toString() == targetId) {
        matched = row;
        matchedIndex = i + 1;
        break;
      }
    }
    if (matched == null && !hasExplicitCandidate && isPeriodReconciliation) {
      matched = firstPeriodRow;
      matchedIndex = firstPeriodIndex;
    }
    if (matched == null) {
      // Never auto-substitute a different object when the requested target disappeared.
      return null;
    }
    final totalRows = data['totalRows'] is int ? data['totalRows'] as int : rawRows.length;
    final money = _extractClosingBalance(matched, currency);
    final rawCandidates = <McCandidateItem>[];
    final rowDocId = (matched['documentId'] ?? matched['docId'] ?? '').toString();
    final rowAcct = (matched['accountCode'] ?? matched['accountId'] ?? targetId).toString();
    return McDrilldownDetail(
      orgId: orgId,
      findingKey: finding.findingKey,
      route: route,
      title: finding.displayPairLabel,
      accountCode: rowAcct,
      documentId: rowDocId,
      positionIndex: matchedIndex,
      totalRows: totalRows,
      amountMinor: money.minor,
      balanceMinor: money.minor,
      currency: money.currency,
      candidates: rawCandidates,
      note: finding.message,
    );
  }

  @override
  Future<McExportOutcome> exportReport({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required String format,
  }) async {
    final range = _periodDateRange(postingPeriod);
    if (range == null) throw _invalidPeriod();
    final fmt = format == 'xlsx' ? 'xlsx' : 'pdf';
    try {
      final reply = await _api.exportReportBytes(
        fmt,
        <String, Object?>{
          'viewKey': 'reports.osv',
          'filters': <String, Object?>{
            'bookCode': bookCode,
            'currency': currency,
            'period': <String, String>{'start': range.start, 'end': range.end},
          },
          'limit': 1000,
          'sheetTitle': 'MonthClose_${bookCode}_$postingPeriod',
        },
      );
      if (!_hasValidMagic(fmt, reply.bytes)) {
        return McExportOutcome(
          format: fmt,
          complete: false,
          errorCode: 'aifina.client.invalid_export',
          errorMessage: 'Выгрузка прервана: неполный или некорректный файл.',
        );
      }
      return McExportOutcome(
        format: fmt,
        complete: true,
        rowCount: 0,
        lastRowId: '${reply.bytes.length}B',
      );
    } on ProblemDetails catch (err) {
      if (_isAuthProblem(err)) {
        return McExportOutcome(
          format: fmt,
          complete: false,
          errorCode: err.code.isNotEmpty ? err.code : 'aifina.auth.permission_denied',
          errorMessage: kMcExportRevokedMsg,
        );
      }
      return McExportOutcome(
        format: fmt,
        complete: false,
        errorCode: err.code,
        errorMessage: 'Выгрузка прервана без создания частичного файла.',
      );
    }
  }

  @override
  Future<McPendingRunOutcome> reconcilePendingRun({
    required String orgId,
    required String intentKey,
  }) async {
    final raw = await _api.readActionResult(
      intentKey,
      commandKey: 'ledger.month_close.run',
    );
    final data = _unwrapEnvelope(raw);
    final respOrg = data['orgId'];
    if (orgId.isNotEmpty && respOrg is String && respOrg.isNotEmpty && respOrg != orgId) {
      throw _orgMismatch('Action result belongs to a different organization.');
    }
    final rawResult = data['result'];
    final status = rawResult is String && rawResult.isNotEmpty
        ? rawResult
        : (data['status'] ?? data['outcome'] ?? 'unknown_outcome').toString();
    final normalized = status.toLowerCase();
    final effects = data['effects'] is int ? data['effects'] as int : null;
    final explicitErr = (data['errorCode'] ?? data['problemCode'] ?? '').toString();
    final errCode = explicitErr.isNotEmpty
        ? explicitErr
        : switch (normalized) {
            'rejected_no_effect' => 'aifina.ledger.rejected_no_effect',
            'unknown_outcome' => 'aifina.ledger.unknown_outcome',
            _ => '',
          };
    final rawNote = (data['notes'] ?? data['detail'] ?? data['message'] ?? '').toString();
    final note = effects == null
        ? rawNote
        : (rawNote.isNotEmpty ? '$rawNote (effects=$effects)' : 'effects=$effects');
    final confirmedAccepted = normalized == 'accepted' && (effects == null || effects >= 1);
    return McPendingRunOutcome(
      intentKey: intentKey,
      status: status,
      errorCode: errCode,
      note: note,
      sendCount: 1,
      recheckRequired: !confirmedAccepted,
    );
  }
}
