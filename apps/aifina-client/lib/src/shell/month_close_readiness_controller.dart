/// Controller and wire-contract models for month-close readiness drill-down (`J09a`).
///
/// Mirrors the live Rust backend contracts:
/// - `crates/aifina-ledger/src/domain/month_close/finding_ref.rs` (`FindingReferenceV2`,
///   exact 7-pair `LEDGER_TO_COPILOT_MAP`, `KNOWN_CATALOG_REVISIONS`, v1 read-only downgrade)
/// - `crates/aifina-analytics/src/adapters/month_close.rs` (`MonthCloseFindingsReport`)
/// - `crates/aifina-api/src/mcp/close_findings_guard.rs` (strips mutating keys, downgrades
///   unscoped / legacy findings to read-only with `refreshRequired: true`)
/// - Zero `double`/`num` for money (strict canonical minor-unit decimal strings).
/// - Zero write/close commands (`ledger.month_close.run` is never invoked here).
library;

import 'package:flutter/foundation.dart';

import '../transport/aifina_transport.dart';

const String kMcSchemaVersionV2 = '2';
const String kMcLedgerCatalog = 'ledger_precheck';
const String kMcLedgerRevision = 'mc-36-l1';
const String kMcCopilotCatalog = 'analytics_copilot';
const String kMcCopilotRevision = 'mc-36-a1';
const String kMcTranslationVersion = 'l1-to-a1.v1';

const Map<String, ({String displayCode, String actionRoute})> kMcLedgerToCopilotMap = {
  'MC-01': (displayCode: 'MC-02', actionRoute: 'ledger.account.entries'),
  'MC-07': (displayCode: 'MC-08', actionRoute: 'ledger.ar.advances'),
  'MC-08': (displayCode: 'MC-09', actionRoute: 'ledger.ap.advances'),
  'MC-12': (displayCode: 'MC-01', actionRoute: 'ledger.period.reconciliation'),
  'MC-18': (displayCode: 'MC-07', actionRoute: 'ledger.bank.statement_gap'),
  'MC-24': (displayCode: 'MC-04', actionRoute: 'ledger.transit.items'),
  'MC-29': (displayCode: 'MC-30', actionRoute: 'ledger.fx.rates'),
};

const Set<String> _kForbiddenMutatingKeys = {
  'fixCommand',
  'autoFixCommand',
  'commandKey',
  'mutation',
};

final RegExp _kMinorStrRe = RegExp(r'^(?:0|-?[1-9][0-9]{0,18})$');
final RegExp _kSafeCodeRe = RegExp(r'^(?:aifina|axioma)\.[a-z0-9_.-]{1,96}$');
final RegExp _kSafeRefRe = RegExp(r'^[A-Za-z0-9._:-]{1,64}$');

const String kMcUnconfiguredMsg =
    'Источник проверки готовности не подключён. Показано безопасное состояние без действий закрытия.';
const String kMcForbiddenMsg =
    'Доступ к проверке готовности закрыт. Недоступные основания скрыты, фильтры сохранены.';
const String kMcMissingCandidateMsg =
    'Выбранное основание больше недоступно или удалено. Автоматическая подмена запрещена.';
const String kMcForeignOrgMsg =
    'Ответ относится к другой организации и отброшен. Показана только текущая область.';
const String kMcSourceUnavailableEmptyMsg =
    'Невозможно подтвердить отсутствие препятствий: один или несколько источников недоступны.';
const String kMcExportRevokedMsg =
    'Доступ отозван во время выгрузки. Частичный файл не создан; позиция и фильтр сохранены.';

String _safeErrCode(Object error) {
  if (error is ProblemDetails && _kSafeCodeRe.hasMatch(error.code)) {
    return error.code;
  }
  return '';
}

String _safeErrRef(Object error) {
  if (error is ProblemDetails && _kSafeRefRe.hasMatch(error.traceId.trim())) {
    return error.traceId.trim();
  }
  return '';
}

bool _isAuthErr(Object error) {
  if (error is! ProblemDetails) return false;
  return error.status == 401 ||
      error.status == 403 ||
      error.code.startsWith('aifina.auth.') ||
      error.code.startsWith('axioma.auth.');
}

bool isKnownCatalogRevision(String catalog, String revision) =>
    (catalog == kMcLedgerCatalog && revision == kMcLedgerRevision) ||
    (catalog == kMcCopilotCatalog && revision == kMcCopilotRevision);

/// Strips injected mutating keys mirroring `close_findings_guard.rs`.
Map<String, Object?> sanitizeFindingPayload(Map<String, Object?> raw) {
  final out = Map<String, Object?>.from(raw);
  for (final k in _kForbiddenMutatingKeys) {
    out.remove(k);
  }
  return out;
}

enum McFindingSeverity { blocking, warning }

enum McFindingSourceKind { ledgerPrecheck, copilotPredicate, signedPackRule }

enum McSourceFilter { all, ledger, copilot, unmapped }

enum McReadinessStatus { idle, unconfigured, loading, ready, empty, forbidden, error }

enum McDrilldownStatus { none, loading, open, missing, forbidden, error }

final class McFindingOriginKey {
  const McFindingOriginKey({
    required this.orgId,
    required this.bookCode,
    required this.postingPeriod,
    required this.checkVersion,
    required this.catalog,
    required this.revision,
    required this.sourceCode,
    required this.objectKind,
    required this.objectId,
  });

  final String orgId;
  final String bookCode;
  final String postingPeriod;
  final String checkVersion;
  final String catalog;
  final String revision;
  final String sourceCode;
  final String objectKind;
  final String objectId;

  static McFindingOriginKey? fromJson(Object? raw) {
    if (raw is! Map) return null;
    String s(String key) => raw[key] is String ? raw[key] as String : '';
    final sourceCode = s('sourceCode');
    final catalog = s('catalog');
    final revision = s('revision');
    if (sourceCode.isEmpty || catalog.isEmpty || revision.isEmpty) return null;
    return McFindingOriginKey(
      orgId: s('orgId'),
      bookCode: s('bookCode'),
      postingPeriod: s('postingPeriod'),
      checkVersion: s('checkVersion'),
      catalog: catalog,
      revision: revision,
      sourceCode: sourceCode,
      objectKind: s('objectKind'),
      objectId: s('objectId'),
    );
  }
}

final class McFindingTranslation {
  const McFindingTranslation({
    required this.targetCatalog,
    required this.targetRevision,
    required this.displayCode,
    required this.translationVersion,
  });

  final String targetCatalog;
  final String targetRevision;
  final String displayCode;
  final String translationVersion;

  static McFindingTranslation? fromJson(Object? raw) {
    if (raw is! Map) return null;
    String s(String key) => raw[key] is String ? raw[key] as String : '';
    final display = s('displayCode');
    if (display.isEmpty) return null;
    return McFindingTranslation(
      targetCatalog: s('targetCatalog'),
      targetRevision: s('targetRevision'),
      displayCode: display,
      translationVersion: s('translationVersion'),
    );
  }
}

final class McFindingRefV2 {
  const McFindingRefV2({
    required this.schemaVersion,
    required this.origin,
    this.translation,
    required this.severity,
    required this.source,
    required this.actionRoute,
  });

  final String schemaVersion;
  final McFindingOriginKey origin;
  final McFindingTranslation? translation;
  final McFindingSeverity severity;
  final McFindingSourceKind source;
  final String actionRoute;

  bool get isValidV2 {
    if (schemaVersion != kMcSchemaVersionV2 ||
        !isKnownCatalogRevision(origin.catalog, origin.revision)) {
      return false;
    }
    final tr = translation;
    if (tr == null) return true;
    if (origin.catalog != kMcLedgerCatalog ||
        !isKnownCatalogRevision(tr.targetCatalog, tr.targetRevision) ||
        tr.translationVersion != kMcTranslationVersion) {
      return false;
    }
    final mapped = kMcLedgerToCopilotMap[origin.sourceCode];
    return mapped != null && mapped.displayCode == tr.displayCode;
  }

  bool get isUnscoped => origin.orgId.isEmpty && origin.bookCode.isEmpty;

  static McFindingRefV2? fromJson(Object? raw) {
    if (raw is! Map) return null;
    final origin = McFindingOriginKey.fromJson(raw['origin']);
    if (origin == null) return null;
    final ver = raw['schemaVersion'] is String ? raw['schemaVersion'] as String : '';
    final sevRaw = raw['severity'] is String ? (raw['severity'] as String).toUpperCase() : '';
    final srcRaw = raw['source'] is String ? (raw['source'] as String).toUpperCase() : '';
    final severity =
        sevRaw == 'WARNING' ? McFindingSeverity.warning : McFindingSeverity.blocking;
    final source = switch (srcRaw) {
      'COPILOT_PREDICATE' => McFindingSourceKind.copilotPredicate,
      'SIGNED_PACK_RULE' => McFindingSourceKind.signedPackRule,
      _ => McFindingSourceKind.ledgerPrecheck,
    };
    final route = raw['actionRoute'] is String ? raw['actionRoute'] as String : '';
    return McFindingRefV2(
      schemaVersion: ver,
      origin: origin,
      translation: McFindingTranslation.fromJson(raw['translation']),
      severity: severity,
      source: source,
      actionRoute: route,
    );
  }
}

/// Candidate row, document, or conflicting version attached to a finding.
final class McCandidateItem {
  const McCandidateItem({
    required this.id,
    required this.label,
    this.versionTag = '',
    this.amountMinor = '',
    this.currency = 'RUB',
    this.positionIndex,
  });

  final String id;
  final String label;
  final String versionTag;
  final String amountMinor;
  final String currency;
  final int? positionIndex;

  bool get hasValidAmount => amountMinor.isEmpty || _kMinorStrRe.hasMatch(amountMinor);
}

final class McSourceError {
  const McSourceError({
    required this.sourceKey,
    required this.code,
    required this.message,
    this.blocksClose = true,
  });

  final String sourceKey;
  final String code;
  final String message;
  final bool blocksClose;
}

final class McPendingRunOutcome {
  const McPendingRunOutcome({
    required this.intentKey,
    required this.status,
    this.errorCode = '',
    this.note = '',
    this.sendCount = 1,
    this.recheckRequired = true,
  });

  final String intentKey;
  final String status;
  final String errorCode;
  final String note;
  final int sendCount;
  final bool recheckRequired;
}

final class McFindingItem {
  const McFindingItem({
    required this.findingKey,
    required this.ruleCode,
    required this.severity,
    required this.objectRef,
    required this.message,
    this.findingRef,
    this.ownerRole = 'chief_accountant',
    this.count = 1,
    this.isUnmappedBlocker = false,
    this.readOnly = true,
    this.originConfirmed = false,
    this.refreshRequired = false,
    this.unknownRevision = false,
    this.coverageSummary = '',
    this.reconciliationVersion = '',
    this.candidates = const <McCandidateItem>[],
  });

  final String findingKey;
  final String ruleCode;
  final McFindingSeverity severity;
  final String objectRef;
  final String message;
  final McFindingRefV2? findingRef;
  final String ownerRole;
  final int count;
  final bool isUnmappedBlocker;
  final bool readOnly;
  final bool originConfirmed;
  final bool refreshRequired;
  final bool unknownRevision;
  final String coverageSummary;
  final String reconciliationVersion;
  final List<McCandidateItem> candidates;

  String get displayPairLabel {
    final ref = findingRef;
    if (ref == null) return '$ruleCode (v1 без версии)';
    if (unknownRevision) {
      return '${ref.origin.sourceCode} (${ref.origin.catalog}@${ref.origin.revision} — незнакомая редакция)';
    }
    final tr = ref.translation;
    if (tr != null) {
      return 'L1 ${ref.origin.sourceCode} → A1 ${tr.displayCode}';
    }
    if (isUnmappedBlocker) {
      return 'L1 ${ref.origin.sourceCode} (без пары A1)';
    }
    return '${ref.origin.sourceCode} (${sourceLabel})';
  }

  String get sourceLabel {
    final ref = findingRef;
    if (ref == null) return 'Неподтверждённый v1';
    return switch (ref.source) {
      McFindingSourceKind.ledgerPrecheck => 'Книга L1',
      McFindingSourceKind.copilotPredicate => 'Помощник A1',
      McFindingSourceKind.signedPackRule => 'Налоговый пакет',
    };
  }

  String get actionRoute {
    final ref = findingRef;
    if (ref == null || !originConfirmed || unknownRevision) return '';
    return ref.actionRoute;
  }

  bool get canDrillDown => originConfirmed && !unknownRevision && actionRoute.isNotEmpty;

  /// Parses one raw row from Rust `analytics.month_close_findings` safely.
  factory McFindingItem.fromBackendJson(
    Map<String, Object?> raw, {
    required String expectedOrgId,
    required String expectedBookCode,
    required String expectedPeriod,
    bool isUnmappedBlocker = false,
  }) {
    final clean = sanitizeFindingPayload(raw);
    final ruleCode = clean['rule_code'] is String
        ? clean['rule_code'] as String
        : (clean['ruleCode'] is String ? clean['ruleCode'] as String : '');
    final sevRaw = clean['severity'] is String
        ? (clean['severity'] as String).toUpperCase()
        : 'BLOCKING';
    final severity =
        sevRaw == 'WARNING' ? McFindingSeverity.warning : McFindingSeverity.blocking;
    final objectRef = clean['object_ref'] is String
        ? clean['object_ref'] as String
        : (clean['objectRef'] is String ? clean['objectRef'] as String : '');
    final message = clean['message'] is String ? clean['message'] as String : '';
    final rawRef = clean['finding_ref'] ?? clean['findingRef'];
    final parsedRef = McFindingRefV2.fromJson(rawRef);

    var originConfirmed = false;
    var refreshRequired = false;
    var unknownRevision = false;
    if (parsedRef == null) {
      // Legacy v1 without finding_ref: read-only only, never guess a fix.
      refreshRequired = true;
    } else if (!parsedRef.isValidV2) {
      unknownRevision = true;
      refreshRequired = true;
    } else if (parsedRef.isUnscoped) {
      refreshRequired = true;
    } else if (parsedRef.origin.orgId == expectedOrgId &&
        parsedRef.origin.bookCode == expectedBookCode &&
        parsedRef.origin.postingPeriod == expectedPeriod) {
      originConfirmed = true;
    } else {
      refreshRequired = true;
    }

    final keySource = parsedRef != null
        ? '${parsedRef.origin.catalog}:${parsedRef.origin.revision}:${parsedRef.origin.sourceCode}:$objectRef'
        : 'v1:$ruleCode:$objectRef';

    return McFindingItem(
      findingKey: keySource,
      ruleCode: ruleCode,
      severity: severity,
      objectRef: objectRef,
      message: message,
      findingRef: parsedRef,
      isUnmappedBlocker: isUnmappedBlocker,
      readOnly: true,
      originConfirmed: originConfirmed,
      refreshRequired: refreshRequired,
      unknownRevision: unknownRevision,
    );
  }
}

final class McReadinessSnapshot {
  const McReadinessSnapshot({
    required this.orgId,
    required this.bookCode,
    required this.bookTitle,
    required this.postingPeriod,
    required this.scheduleSha256,
    required this.packSha256,
    required this.checksEvaluated,
    required this.passed,
    required this.rows,
    this.unmappedLedgerBlockers = const <McFindingItem>[],
    this.sourceErrors = const <McSourceError>[],
    this.pendingRun,
    this.reconciliationVersion = '',
    this.factSliceLabel = '',
  });

  final String orgId;
  final String bookCode;
  final String bookTitle;
  final String postingPeriod;
  final String scheduleSha256;
  final String packSha256;
  final int checksEvaluated;
  final bool passed;
  final List<McFindingItem> rows;
  final List<McFindingItem> unmappedLedgerBlockers;
  final List<McSourceError> sourceErrors;
  final McPendingRunOutcome? pendingRun;
  final String reconciliationVersion;
  final String factSliceLabel;

  List<McFindingItem> get allFindings => [...rows, ...unmappedLedgerBlockers];

  int get blockingCount =>
      allFindings.where((f) => f.severity == McFindingSeverity.blocking).length;

  int get warningCount =>
      allFindings.where((f) => f.severity == McFindingSeverity.warning).length;

  bool get hasBlockingSourceError => sourceErrors.any((e) => e.blocksClose);

  bool get closeAllowed =>
      passed &&
      blockingCount == 0 &&
      unmappedLedgerBlockers.isEmpty &&
      !hasBlockingSourceError &&
      pendingRun == null;

  /// Parses live Rust `analytics.month_close_findings` payload.
  /// Returns `null` if any finding explicitly belongs to a foreign organization.
  static McReadinessSnapshot? fromBackendJson(
    Map<String, Object?> raw, {
    required String expectedOrgId,
    required String expectedBookCode,
    required String bookTitle,
    required String expectedPeriod,
  }) {
    final clean = sanitizeFindingPayload(raw);
    final rawRows = clean['rows'];
    final rawUnmapped = clean['unmappedLedgerBlockers'];
    final parsedRows = <McFindingItem>[];
    final parsedUnmapped = <McFindingItem>[];

    bool isForeign(Map<String, Object?> row) {
      final ref = McFindingRefV2.fromJson(row['finding_ref'] ?? row['findingRef']);
      if (ref == null || ref.origin.orgId.isEmpty) return false;
      return ref.origin.orgId != expectedOrgId;
    }

    if (rawRows is List) {
      for (final entry in rawRows) {
        if (entry is Map) {
          final map = Map<String, Object?>.from(entry);
          if (isForeign(map)) return null;
          parsedRows.add(
            McFindingItem.fromBackendJson(
              map,
              expectedOrgId: expectedOrgId,
              expectedBookCode: expectedBookCode,
              expectedPeriod: expectedPeriod,
            ),
          );
        }
      }
    }
    if (rawUnmapped is List) {
      for (final entry in rawUnmapped) {
        if (entry is Map) {
          final map = Map<String, Object?>.from(entry);
          if (isForeign(map)) return null;
          parsedUnmapped.add(
            McFindingItem.fromBackendJson(
              map,
              expectedOrgId: expectedOrgId,
              expectedBookCode: expectedBookCode,
              expectedPeriod: expectedPeriod,
              isUnmappedBlocker: true,
            ),
          );
        }
      }
    }
    final passedFlag = clean['passed'] == true;
    final checks = clean['checksEvaluated'] is int ? clean['checksEvaluated'] as int : 0;
    return McReadinessSnapshot(
      orgId: expectedOrgId,
      bookCode: expectedBookCode,
      bookTitle: bookTitle,
      postingPeriod:
          clean['postingPeriod'] is String ? clean['postingPeriod'] as String : expectedPeriod,
      scheduleSha256:
          clean['scheduleSha256'] is String ? clean['scheduleSha256'] as String : '',
      packSha256: clean['packSha256'] is String ? clean['packSha256'] as String : '',
      checksEvaluated: checks,
      passed: passedFlag && parsedUnmapped.isEmpty,
      rows: parsedRows,
      unmappedLedgerBlockers: parsedUnmapped,
    );
  }
}

final class McDrilldownDetail {
  const McDrilldownDetail({
    required this.orgId,
    required this.findingKey,
    required this.route,
    required this.title,
    this.accountCode = '',
    this.documentId = '',
    this.ownerRole = '',
    this.itemCount,
    this.originalVersion = '',
    this.linkedPartKey = '',
    this.linkedDecisionId = '',
    this.positionIndex,
    this.totalRows = 0,
    this.amountMinor = '',
    this.balanceMinor = '',
    this.currency = 'RUB',
    this.candidates = const <McCandidateItem>[],
    this.note = '',
  });

  final String orgId;
  final String findingKey;
  final String route;
  final String title;
  final String accountCode;
  final String documentId;
  final String ownerRole;
  final int? itemCount;
  final String originalVersion;
  final String linkedPartKey;
  final String linkedDecisionId;
  final int? positionIndex;
  final int totalRows;
  final String amountMinor;
  final String balanceMinor;
  final String currency;
  final List<McCandidateItem> candidates;
  final String note;
}

final class McExportOutcome {
  const McExportOutcome({
    required this.format,
    required this.complete,
    this.rowCount = 0,
    this.lastRowId = '',
    this.errorCode = '',
    this.errorMessage = '',
  });

  final String format;
  final bool complete;
  final int rowCount;
  final String lastRowId;
  final String errorCode;
  final String errorMessage;
}

/// Abstract read-only data source for month-close readiness, drilldown, export, and key lookup.
abstract interface class MonthCloseReadinessDataSource {
  Future<McReadinessSnapshot> loadReadiness({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
  });

  Future<McDrilldownDetail?> loadDrilldown({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required McFindingItem finding,
    String? selectedCandidateId,
  });

  Future<McExportOutcome> exportReport({
    required String orgId,
    required String bookCode,
    required String postingPeriod,
    required String format,
  });

  Future<McPendingRunOutcome> reconcilePendingRun({
    required String orgId,
    required String intentKey,
  });
}

/// Host-side controller kept in `_Shell` outside destroyed panel widgets.
final class MonthCloseReadinessController {
  int _contextEpoch = 0;
  int _readinessSeq = 0;
  int _drilldownSeq = 0;
  int _exportSeq = 0;
  int _reconcileSeq = 0;

  String _activeOrgId = '';
  String _bookCode = 'RSBU';
  String _bookTitle = 'РСБУ';
  String _postingPeriod = '2026-12';
  String _permissionsVersion = '';
  String _filterQuery = '';
  McSourceFilter _sourceFilter = McSourceFilter.all;
  String _selectedFindingKey = '';
  String _selectedCandidateId = '';
  int? _savedPositionIndex;

  McReadinessStatus _status = McReadinessStatus.idle;
  McDrilldownStatus _drilldownStatus = McDrilldownStatus.none;
  McReadinessSnapshot? _snapshot;
  McDrilldownDetail? _drilldown;
  McExportOutcome? _exportOutcome;
  McPendingRunOutcome? _pendingRun;
  bool _reconciling = false;
  bool _exporting = false;
  String _errorCode = '';
  String _errorMessage = '';
  String _supportRef = '';
  String _drilldownError = '';
  String _drilldownErrorCode = '';
  String _drilldownSupportRef = '';
  List<String> _lastRemovedKeys = const <String>[];

  McReadinessStatus get status => _status;
  McDrilldownStatus get drilldownStatus => _drilldownStatus;
  String get bookCode => _bookCode;
  String get bookTitle => _bookTitle;
  String get postingPeriod => _postingPeriod;
  String get filterQuery => _filterQuery;
  McSourceFilter get sourceFilter => _sourceFilter;
  String get selectedFindingKey => _selectedFindingKey;
  String get selectedCandidateId => _selectedCandidateId;
  int? get savedPositionIndex => _savedPositionIndex;
  McReadinessSnapshot? get snapshot => _snapshot;
  McDrilldownDetail? get drilldown => _drilldown;
  McExportOutcome? get exportOutcome => _exportOutcome;
  McPendingRunOutcome? get pendingRun => _pendingRun;
  bool get reconciling => _reconciling;
  bool get exporting => _exporting;
  String get errorCode => _errorCode;
  String get errorMessage => _errorMessage;
  String get supportRef => _supportRef;
  String get drilldownError => _drilldownError;
  String get drilldownErrorCode => _drilldownErrorCode;
  String get drilldownSupportRef => _drilldownSupportRef;
  List<String> get lastRemovedKeys => List<String>.unmodifiable(_lastRemovedKeys);

  List<McFindingItem> get filteredFindings {
    final snap = _snapshot;
    if (snap == null) return const <McFindingItem>[];
    final q = _filterQuery.trim().toLowerCase();
    return snap.allFindings.where((item) {
      final matchesSource = switch (_sourceFilter) {
        McSourceFilter.all => true,
        McSourceFilter.ledger =>
          !item.isUnmappedBlocker &&
              (item.findingRef?.source == McFindingSourceKind.ledgerPrecheck ||
                  item.findingRef == null),
        McSourceFilter.copilot =>
          item.findingRef?.source == McFindingSourceKind.copilotPredicate ||
              item.findingRef?.source == McFindingSourceKind.signedPackRule,
        McSourceFilter.unmapped => item.isUnmappedBlocker,
      };
      if (!matchesSource) return false;
      if (q.isEmpty) return true;
      return item.ruleCode.toLowerCase().contains(q) ||
          item.displayPairLabel.toLowerCase().contains(q) ||
          item.objectRef.toLowerCase().contains(q) ||
          item.message.toLowerCase().contains(q) ||
          item.ownerRole.toLowerCase().contains(q);
    }).toList(growable: false);
  }

  void setFilter(String value) {
    _filterQuery = value;
  }

  void setSourceFilter(McSourceFilter value) {
    _sourceFilter = value;
  }

  void selectBook({required String code, required String title}) {
    if (_bookCode == code && _bookTitle == title) return;
    _bookCode = code;
    _bookTitle = title;
    _selectedFindingKey = '';
    _selectedCandidateId = '';
    _drilldown = null;
    _drilldownStatus = McDrilldownStatus.none;
    _drilldownError = '';
    _drilldownErrorCode = '';
    _drilldownSupportRef = '';
  }

  void clearOnContextChange({
    required String orgId,
    required String period,
    required String permissionsVersion,
  }) {
    _contextEpoch++;
    _readinessSeq++;
    _drilldownSeq++;
    _exportSeq++;
    _reconcileSeq++;
    _activeOrgId = orgId;
    if (period.isNotEmpty) _postingPeriod = period;
    _permissionsVersion = permissionsVersion;
    _filterQuery = '';
    _sourceFilter = McSourceFilter.all;
    _selectedFindingKey = '';
    _selectedCandidateId = '';
    _savedPositionIndex = null;
    _status = McReadinessStatus.idle;
    _drilldownStatus = McDrilldownStatus.none;
    _snapshot = null;
    _drilldown = null;
    _exportOutcome = null;
    _pendingRun = null;
    _reconciling = false;
    _exporting = false;
    _errorCode = '';
    _errorMessage = '';
    _supportRef = '';
    _drilldownError = '';
    _drilldownErrorCode = '';
    _drilldownSupportRef = '';
    _lastRemovedKeys = const <String>[];
  }

  void clearOnRevocation({
    String message = kMcForbiddenMsg,
    String code = '',
    String supportRef = '',
  }) {
    _contextEpoch++;
    _readinessSeq++;
    _drilldownSeq++;
    _exportSeq++;
    _reconcileSeq++;
    _permissionsVersion = '';
    // Preserve filter per spec ("При отказе — сохранить фильтры, скрыть недоступное основание").
    _drilldown = null;
    _drilldownStatus = McDrilldownStatus.forbidden;
    _drilldownError = message;
    _drilldownErrorCode = code;
    _drilldownSupportRef = supportRef;
    _exportOutcome = null;
    _snapshot = null;
    _pendingRun = null;
    _reconciling = false;
    _exporting = false;
    _status = McReadinessStatus.forbidden;
    _errorCode = code;
    _errorMessage = message;
    _supportRef = supportRef;
  }

  void closeDrilldown() {
    _drilldownSeq++;
    _drilldown = null;
    _drilldownStatus = McDrilldownStatus.none;
    _drilldownError = '';
    _drilldownErrorCode = '';
    _drilldownSupportRef = '';
  }

  Future<void> loadReadiness(
    MonthCloseReadinessDataSource? source, {
    required String orgId,
    required String period,
    required String permissionsVersion,
    required VoidCallback onChanged,
  }) async {
    if (source == null) {
      _status = McReadinessStatus.unconfigured;
      _errorMessage = kMcUnconfiguredMsg;
      onChanged();
      return;
    }
    if (period.trim().isEmpty) {
      _status = McReadinessStatus.error;
      _errorCode = 'aifina.validation.invalid_payload';
      _errorMessage = 'Выберите период перед проверкой готовности.';
      onChanged();
      return;
    }
    final changedOrg = _activeOrgId.isNotEmpty && _activeOrgId != orgId;
    final changedPerm = _permissionsVersion.isNotEmpty &&
        permissionsVersion.isNotEmpty &&
        _permissionsVersion != permissionsVersion;
    if (changedOrg || changedPerm) {
      clearOnContextChange(
        orgId: orgId,
        period: period,
        permissionsVersion: permissionsVersion,
      );
    } else {
      _activeOrgId = orgId;
      if (period.isNotEmpty) _postingPeriod = period;
      _permissionsVersion = permissionsVersion;
    }

    final prevKeys = _snapshot?.allFindings.map((f) => f.findingKey).toSet() ?? const <String>{};
    final epoch = _contextEpoch;
    final seq = ++_readinessSeq;
    _status = McReadinessStatus.loading;
    _errorCode = '';
    _errorMessage = '';
    _supportRef = '';
    onChanged();

    try {
      final snap = await source.loadReadiness(
        orgId: orgId,
        bookCode: _bookCode,
        postingPeriod: _postingPeriod,
      );
      if (epoch != _contextEpoch || seq != _readinessSeq || _activeOrgId != orgId) {
        return;
      }
      if (snap.orgId != orgId) {
        _errorMessage = kMcForeignOrgMsg;
        _errorCode = 'aifina.auth.org_mismatch';
        _status = McReadinessStatus.error;
        onChanged();
        return;
      }
      // Compute exact diff so only fixed reasons are marked removed.
      final nextKeys = snap.allFindings.map((f) => f.findingKey).toSet();
      _lastRemovedKeys = prevKeys.isEmpty
          ? const <String>[]
          : prevKeys.where((k) => !nextKeys.contains(k)).toList(growable: false);
      _snapshot = snap;
      _pendingRun = snap.pendingRun ?? _pendingRun;
      if (_selectedFindingKey.isNotEmpty && !nextKeys.contains(_selectedFindingKey)) {
        _drilldown = null;
        _drilldownStatus = McDrilldownStatus.none;
      }
      _status = snap.allFindings.isEmpty && snap.sourceErrors.isEmpty
          ? McReadinessStatus.empty
          : McReadinessStatus.ready;
      onChanged();
    } catch (e) {
      if (epoch != _contextEpoch || seq != _readinessSeq) return;
      if (_isAuthErr(e)) {
        clearOnRevocation(code: _safeErrCode(e), supportRef: _safeErrRef(e));
      } else {
        _errorCode = _safeErrCode(e);
        _supportRef = _safeErrRef(e);
        _errorMessage = e is ProblemDetails && e.detail.isNotEmpty
            ? e.detail
            : 'Не удалось загрузить проверку готовности.';
        _status = McReadinessStatus.error;
      }
      onChanged();
    }
  }

  Future<void> openDrilldown(
    MonthCloseReadinessDataSource? source, {
    required String orgId,
    required McFindingItem finding,
    String? candidateId,
    required VoidCallback onChanged,
  }) async {
    if (source == null) {
      _drilldownStatus = McDrilldownStatus.error;
      _drilldownError = kMcUnconfiguredMsg;
      onChanged();
      return;
    }
    _selectedFindingKey = finding.findingKey;
    _selectedCandidateId = candidateId ?? '';
    final findingOrg = finding.findingRef?.origin.orgId ?? '';
    if (orgId.isNotEmpty && findingOrg.isNotEmpty && findingOrg != orgId) {
      _drilldown = null;
      _drilldownStatus = McDrilldownStatus.forbidden;
      _drilldownError = kMcForeignOrgMsg;
      onChanged();
      return;
    }
    if (!finding.canDrillDown) {
      _drilldown = null;
      _drilldownStatus = McDrilldownStatus.open;
      _drilldownError = finding.unknownRevision
          ? 'Незнакомая редакция каталога: исправление наугад запрещено, доступно только чтение.'
          : 'Происхождение v1 не подтверждено: обновите проверку перед переходом к исправлению.';
      onChanged();
      return;
    }

    final epoch = _contextEpoch;
    final seq = ++_drilldownSeq;
    _drilldownStatus = McDrilldownStatus.loading;
    _drilldownError = '';
    _drilldownErrorCode = '';
    _drilldownSupportRef = '';
    onChanged();

    try {
      final detail = await source.loadDrilldown(
        orgId: orgId,
        bookCode: _bookCode,
        postingPeriod: _postingPeriod,
        finding: finding,
        selectedCandidateId: candidateId,
      );
      if (epoch != _contextEpoch || seq != _drilldownSeq || _activeOrgId != orgId) {
        return;
      }
      if (detail == null) {
        // Never auto-substitute a vanished object.
        _drilldown = null;
        _drilldownStatus = McDrilldownStatus.missing;
        _drilldownError = kMcMissingCandidateMsg;
        onChanged();
        return;
      }
      if (detail.orgId != orgId) {
        _drilldown = null;
        _drilldownStatus = McDrilldownStatus.forbidden;
        _drilldownError = kMcForeignOrgMsg;
        onChanged();
        return;
      }
      _drilldown = detail;
      if (detail.positionIndex != null) {
        _savedPositionIndex = detail.positionIndex;
      }
      _drilldownStatus = McDrilldownStatus.open;
      onChanged();
    } catch (e) {
      if (epoch != _contextEpoch || seq != _drilldownSeq) return;
      _drilldown = null;
      _drilldownErrorCode = _safeErrCode(e);
      _drilldownSupportRef = _safeErrRef(e);
      if (_isAuthErr(e)) {
        _drilldownStatus = McDrilldownStatus.forbidden;
        _drilldownError = kMcForbiddenMsg;
      } else {
        _drilldownStatus = McDrilldownStatus.error;
        _drilldownError = e is ProblemDetails && e.detail.isNotEmpty
            ? e.detail
            : 'Не удалось открыть основание.';
      }
      onChanged();
    }
  }

  Future<void> exportReport(
    MonthCloseReadinessDataSource? source, {
    required String orgId,
    required String format,
    required VoidCallback onChanged,
  }) async {
    if (source == null) return;
    final epoch = _contextEpoch;
    final seq = ++_exportSeq;
    _exporting = true;
    _exportOutcome = null;
    onChanged();
    try {
      final outcome = await source.exportReport(
        orgId: orgId,
        bookCode: _bookCode,
        postingPeriod: _postingPeriod,
        format: format,
      );
      if (epoch != _contextEpoch || seq != _exportSeq || _activeOrgId != orgId) {
        return;
      }
      _exporting = false;
      _exportOutcome = outcome.complete
          ? outcome
          : McExportOutcome(
              format: format,
              complete: false,
              errorCode: outcome.errorCode,
              errorMessage: outcome.errorMessage.isNotEmpty
                  ? outcome.errorMessage
                  : kMcExportRevokedMsg,
            );
      onChanged();
    } catch (e) {
      if (epoch != _contextEpoch || seq != _exportSeq) return;
      _exporting = false;
      if (_isAuthErr(e)) {
        _exportOutcome = McExportOutcome(
          format: format,
          complete: false,
          errorCode: _safeErrCode(e).isNotEmpty ? _safeErrCode(e) : 'aifina.auth.permission_denied',
          errorMessage: kMcExportRevokedMsg,
        );
      } else {
        _exportOutcome = McExportOutcome(
          format: format,
          complete: false,
          errorCode: _safeErrCode(e),
          errorMessage: 'Выгрузка прервана без создания частичного файла.',
        );
      }
      onChanged();
    }
  }

  Future<void> reconcilePending(
    MonthCloseReadinessDataSource? source, {
    required String orgId,
    required VoidCallback onChanged,
  }) async {
    final pending = _pendingRun;
    if (source == null || pending == null || pending.intentKey.isEmpty) return;
    final epoch = _contextEpoch;
    final seq = ++_reconcileSeq;
    _reconciling = true;
    onChanged();
    try {
      final result = await source.reconcilePendingRun(
        orgId: orgId,
        intentKey: pending.intentKey,
      );
      if (epoch != _contextEpoch || seq != _reconcileSeq || _activeOrgId != orgId) {
        return;
      }
      _reconciling = false;
      _pendingRun = result;
      onChanged();
    } catch (e) {
      if (epoch != _contextEpoch || seq != _reconcileSeq) return;
      _reconciling = false;
      if (_isAuthErr(e)) {
        clearOnRevocation(code: _safeErrCode(e), supportRef: _safeErrRef(e));
      } else {
        _errorCode = _safeErrCode(e);
        _errorMessage = 'Не удалось сверить исход по ключу ${pending.intentKey}.';
      }
      onChanged();
    }
  }
}
